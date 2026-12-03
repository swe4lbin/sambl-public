//! One snapshot build shared by the requests that want the same answer.
//!
//! A full snapshot of a long-used journal decodes to well over 100 MB and
//! takes seconds to read. The CLI resends a `/cmd` it got no answer to
//! after 8 s, with the same request id, and every resend used to start a
//! build of its own beside the first (two at once peaked at 558 MiB,
//! `docs/investigations/daemon-big-allocations.md`). Now one build runs at
//! a time per view. A request joins the build under way when that build
//! answers it: a resend (same request id), or a request that finds the
//! journal where that build began (it reads what its own build would).
//! A finished build answers resends of its own request for [`KEEP`] more;
//! others read afresh, so the daemon state a snapshot carries (memory,
//! release states) is never older than the request. Anything else waits
//! for the build under way to end and then reads its own: never two
//! builds of one view at once.

use sambl_wire::Snapshot;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// How long a finished build still answers resends of its request: past
/// the CLI's 8 s resend, so a resend that arrives just after its build
/// ended is answered too. The snapshot is dropped after that (a timer),
/// so it holds no memory once its readers are done.
pub(crate) const KEEP: Duration = Duration::from_secs(10);

/// Which snapshot a request asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum View {
    /// Every row (`GET /snapshot?full=1`, `/cmd` Snapshot).
    Full,
    /// The recent view the UI polls (`GET /snapshot`).
    Recent,
    /// Without messages, artifacts, finished checks and (unless `briefs`)
    /// briefs (`/cmd` SnapshotLean, the CLI's verbs).
    Lean { briefs: bool },
}

impl View {
    fn slot(self) -> usize {
        match self {
            View::Full => 0,
            View::Recent => 1,
            View::Lean { briefs: false } => 2,
            View::Lean { briefs: true } => 3,
        }
    }
}

/// What a build gave: the snapshot, or why it could not be read.
pub(crate) type Answer = Result<Arc<Snapshot>, String>;

/// A daemon's flights, one per [`View`].
#[derive(Default)]
pub(crate) struct Flights([Arc<Flight>; 4]);

impl Flights {
    pub(crate) fn of(&self, view: View) -> Arc<Flight> {
        Arc::clone(&self.0[view.slot()])
    }
}

/// The build under way and the last one of one view.
#[derive(Default)]
pub(crate) struct Flight {
    state: Mutex<State>,
    ended: Condvar,
}

#[derive(Default)]
struct State {
    /// Builds started so far: names each one.
    builds: u64,
    building: Option<Building>,
    last: Option<Last>,
    /// Answers of ended builds not yet taken by all who joined them.
    handoffs: Vec<Handoff>,
    /// Requests waiting for the build under way to end.
    waiting: usize,
}

/// What a build answers: the journal position it began at, and the
/// request that started it.
#[derive(Clone)]
struct Key {
    seq: Option<u64>,
    request_id: Option<String>,
}

impl Key {
    fn answers(&self, seq: Option<u64>, request_id: Option<&str>) -> bool {
        (request_id.is_some() && self.request_id.as_deref() == request_id)
            || (seq.is_some() && self.seq == seq)
    }
}

struct Building {
    key: Key,
    /// Requests waiting for this build's answer.
    joiners: usize,
}

struct Last {
    build: u64,
    key: Key,
    at: Instant,
    answer: Answer,
}

struct Handoff {
    build: u64,
    answer: Answer,
    left: usize,
}

/// Ends a build even when it panics, so nobody waits for it forever.
struct Ending<'a> {
    flight: &'a Flight,
    build: u64,
    key: Key,
    answer: Option<Answer>,
}

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        let answer = self
            .answer
            .take()
            .unwrap_or_else(|| Err("the snapshot build failed".into()));
        let mut state = self.flight.lock();
        let joiners = state.building.take().map_or(0, |b| b.joiners);
        if joiners > 0 {
            state.handoffs.push(Handoff {
                build: self.build,
                answer: answer.clone(),
                left: joiners,
            });
        }
        state.last = Some(Last {
            build: self.build,
            key: self.key.clone(),
            at: Instant::now(),
            answer,
        });
        self.flight.ended.notify_all();
    }
}

impl Flight {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The snapshot for a request (`request_id`, if it has one): shared as
    /// the module says, else read with `build`. `seq` gives the journal's
    /// latest seq now (`None`: unknown, never shared by position); it is
    /// read without this flight's lock held.
    pub(crate) fn get(
        self: &Arc<Self>,
        request_id: Option<&str>,
        seq: impl Fn() -> Option<u64>,
        build: impl FnOnce() -> Result<Snapshot, String>,
    ) -> Answer {
        loop {
            let now = seq();
            let mut state = self.lock();
            if let Some(last) = &state.last {
                if last.answer.is_ok()
                    && last.at.elapsed() < KEEP
                    && last.key.answers(None, request_id)
                {
                    return last.answer.clone();
                }
            }
            let current = state.builds;
            if let Some(building) = &mut state.building {
                let joins = building.key.answers(now, request_id);
                if joins {
                    building.joiners += 1;
                }
                state.waiting += 1;
                while state.building.is_some() && state.builds == current {
                    state = self.ended.wait(state).unwrap_or_else(|p| p.into_inner());
                }
                state.waiting -= 1;
                if !joins {
                    // Not its answer: look again (the journal moved).
                    continue;
                }
                let Some(at) = state.handoffs.iter().position(|h| h.build == current) else {
                    continue;
                };
                let handoff = &mut state.handoffs[at];
                let answer = handoff.answer.clone();
                handoff.left -= 1;
                if handoff.left == 0 {
                    state.handoffs.swap_remove(at);
                }
                return answer;
            }
            state.builds += 1;
            let key = Key {
                seq: now,
                request_id: request_id.map(str::to_owned),
            };
            state.building = Some(Building {
                key: key.clone(),
                joiners: 0,
            });
            // The answer kept for resends goes before a new one is read:
            // never two of them held here at once.
            let old = state.last.take();
            let number = state.builds;
            drop(state);
            drop(old);
            let mut ending = Ending {
                flight: self,
                build: number,
                key,
                answer: None,
            };
            let answer = build().map(Arc::new);
            ending.answer = Some(answer.clone());
            drop(ending);
            self.forget_later(number);
            return answer;
        }
    }

    /// Drop build `number`'s answer once [`KEEP`] has passed, unless a
    /// newer build replaced it already.
    fn forget_later(self: &Arc<Self>, number: u64) {
        let flight = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name("snapshot-forget".into())
            .spawn(move || {
                std::thread::sleep(KEEP);
                let mut state = flight.lock();
                if state.last.as_ref().is_some_and(|last| last.build == number) {
                    let old = state.last.take();
                    drop(state);
                    drop(old);
                }
            });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// An empty snapshot at `cursor`.
    fn snapshot(cursor: u64) -> Snapshot {
        serde_json::from_value(serde_json::json!({
            "cursor": cursor, "runs": [], "workspaces": [], "stages": [], "agents": [],
            "panes": [], "attention": [], "artifacts": [], "attempts": [], "messages": []
        }))
        .unwrap()
    }

    /// A resend and a request that finds the journal where the build began
    /// join the build under way; a request after a change waits for it and
    /// then reads its own.
    #[test]
    fn requests_join_the_build_that_answers_them() {
        let flight = Arc::new(Flight::default());
        let builds = Arc::new(AtomicUsize::new(0));
        let (started, wait_started) = std::sync::mpsc::channel();
        let (release, released) = std::sync::mpsc::channel::<()>();
        let first = {
            let (flight, builds) = (Arc::clone(&flight), Arc::clone(&builds));
            std::thread::spawn(move || {
                flight.get(
                    Some("r1"),
                    || Some(5),
                    move || {
                        builds.fetch_add(1, Ordering::SeqCst);
                        started.send(()).unwrap();
                        released.recv().unwrap();
                        Ok(snapshot(5))
                    },
                )
            })
        };
        wait_started.recv().unwrap();
        let ask = |request: &'static str, seq: u64| {
            let (flight, builds) = (Arc::clone(&flight), Arc::clone(&builds));
            std::thread::spawn(move || {
                flight.get(
                    Some(request),
                    move || Some(seq),
                    move || {
                        builds.fetch_add(1, Ordering::SeqCst);
                        Ok(snapshot(seq))
                    },
                )
            })
        };
        // A resend (the journal moved meanwhile), the same position, a change.
        let resend = ask("r1", 6);
        let same = ask("r2", 5);
        let moved = ask("r3", 7);
        while flight.lock().waiting < 3 {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(builds.load(Ordering::SeqCst), 1, "nobody builds beside it");
        release.send(()).unwrap();
        let first = first.join().unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &resend.join().unwrap().unwrap()));
        assert!(Arc::ptr_eq(&first, &same.join().unwrap().unwrap()));
        assert_eq!(moved.join().unwrap().unwrap().cursor, 7);
        assert_eq!(builds.load(Ordering::SeqCst), 2);
        // Just after: a resend of r3 is answered from r3's build.
        let again = flight.get(Some("r3"), || Some(8), || Ok(snapshot(8)));
        assert_eq!(again.unwrap().cursor, 7);
        // Another request at r3's position reads afresh once r3 ended.
        let fresh = flight.get(Some("r4"), || Some(7), || Ok(snapshot(70)));
        assert_eq!(fresh.unwrap().cursor, 70);
    }

    /// A failed build answers the requests that joined it, and the next
    /// request reads again.
    #[test]
    fn a_failed_build_is_not_kept() {
        let flight = Arc::new(Flight::default());
        assert!(flight
            .get(Some("r1"), || Some(1), || Err("journal busy".into()))
            .is_err());
        let next = flight.get(Some("r1"), || Some(1), || Ok(snapshot(1)));
        assert_eq!(next.unwrap().cursor, 1);
    }

    /// A build that panics still ends: the next request is not stuck.
    #[test]
    fn a_panicking_build_ends() {
        let flight = Arc::new(Flight::default());
        let panicked = {
            let flight = Arc::clone(&flight);
            std::thread::spawn(move || flight.get(None, || Some(1), || panic!("decode failed")))
                .join()
        };
        assert!(panicked.is_err());
        let next = flight.get(None, || Some(1), || Ok(snapshot(1)));
        assert_eq!(next.unwrap().cursor, 1);
    }
}
