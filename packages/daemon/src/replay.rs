//! Requests applied once per idempotency key (`RpcRequest::request_id`,
//! the `request-replay` feature).
//!
//! The CLI gives up waiting for an answer after a few seconds. A command
//! that ran longer (a landing, a merge on a loaded machine) may still have
//! been applied, so a blind resend could apply it twice: a second message,
//! a second `worker done`. With a request id, the resend gets the first
//! try's answer instead: at once once it is done, after a short wait while
//! it still runs, else a [`STILL_RUNNING_CODE`] error that says to ask
//! again. The store lives outside the daemon lock, so a resend never waits
//! for the lock the first try may hold.

use sambl_wire::{RpcError, RpcResponse, STILL_RUNNING_CODE};
use std::collections::HashMap;
use std::sync::{Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::awake::AwakeClock;

/// How long answers are kept for resends, in awake time: a CLI that resends
/// right after the PC woke (its first try answered just before the sleep)
/// still gets the first answer, not a second apply.
const KEEP: Duration = Duration::from_secs(10 * 60);
/// Most answers kept; the oldest go first.
const MAX_KEPT: usize = 4096;
/// How long a resend waits for a first try still running before it is told
/// to ask again: below the CLI's read timeout.
const RESEND_WAIT: Duration = Duration::from_secs(5);

enum Entry {
    Running,
    /// The answer, and when it came (awake milliseconds).
    Done(RpcResponse, u64),
}

#[derive(Default)]
struct Replies {
    entries: Mutex<HashMap<String, Entry>>,
    finished: Condvar,
    /// What [`KEEP`] counts (tests replace it).
    awake: AwakeClock,
}

/// One store per process: request ids are unique per client process and
/// call, so daemons in one process (tests) never share one.
fn replies() -> &'static Replies {
    static REPLIES: OnceLock<Replies> = OnceLock::new();
    REPLIES.get_or_init(Replies::default)
}

/// Clears a first try's `Running` entry if its handler unwinds, so resends
/// are not told to wait for an answer that never comes.
struct Running<'a> {
    store: &'a Replies,
    key: &'a str,
    done: bool,
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        if self.done {
            return;
        }
        let store = self.store;
        let mut entries = store.entries.lock().unwrap_or_else(|p| p.into_inner());
        entries.remove(self.key);
        store.finished.notify_all();
    }
}

/// Serve `id`'s request with `serve` once per `key`; a resend (same key)
/// gets the first answer, re-addressed to its own `id`.
pub(crate) fn once(key: Option<&str>, id: u64, serve: impl FnOnce() -> RpcResponse) -> RpcResponse {
    once_in(replies(), key, id, serve)
}

fn once_in(
    store: &Replies,
    key: Option<&str>,
    id: u64,
    serve: impl FnOnce() -> RpcResponse,
) -> RpcResponse {
    let Some(key) = key.filter(|key| !key.is_empty()) else {
        return serve();
    };
    let mut entries = store.entries.lock().unwrap_or_else(|p| p.into_inner());
    let deadline = Instant::now() + RESEND_WAIT;
    loop {
        match entries.get(key) {
            None => break,
            Some(Entry::Done(response, _)) => {
                tracing::info!(
                    request = key,
                    "resent request answered with its first answer"
                );
                let mut response = response.clone();
                response.id = id;
                return response;
            }
            Some(Entry::Running) => {
                let left = deadline.saturating_duration_since(Instant::now());
                if left.is_zero() {
                    return RpcResponse {
                        jsonrpc: "2.0".into(),
                        id,
                        result: None,
                        error: Some(RpcError {
                            code: STILL_RUNNING_CODE,
                            message: format!(
                                "request {key} is still running; ask again with the same request id"
                            ),
                        }),
                    };
                }
                entries = store
                    .finished
                    .wait_timeout(entries, left)
                    .unwrap_or_else(|p| p.into_inner())
                    .0;
            }
        }
    }
    prune(&mut entries, store.awake.now_ms());
    entries.insert(key.to_string(), Entry::Running);
    drop(entries);
    let mut running = Running {
        store,
        key,
        done: false,
    };
    let response = serve();
    let mut entries = store.entries.lock().unwrap_or_else(|p| p.into_inner());
    entries.insert(
        key.to_string(),
        Entry::Done(response.clone(), store.awake.now_ms()),
    );
    running.done = true;
    store.finished.notify_all();
    response
}

/// Drop answers past [`KEEP`] at awake time `now`, and the oldest beyond
/// [`MAX_KEPT`].
fn prune(entries: &mut HashMap<String, Entry>, now: u64) {
    let keep = KEEP.as_millis() as u64;
    entries.retain(|_, entry| match entry {
        Entry::Running => true,
        Entry::Done(_, at) => now.saturating_sub(*at) < keep,
    });
    if entries.len() < MAX_KEPT {
        return;
    }
    let mut done: Vec<(String, u64)> = entries
        .iter()
        .filter_map(|(key, entry)| match entry {
            Entry::Done(_, at) => Some((key.clone(), *at)),
            Entry::Running => None,
        })
        .collect();
    done.sort_by_key(|(_, at)| *at);
    for (key, _) in done.into_iter().take(entries.len() + 1 - MAX_KEPT) {
        entries.remove(&key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::Arc;

    fn answer(id: u64, text: &str) -> RpcResponse {
        RpcResponse {
            jsonrpc: "2.0".into(),
            id,
            result: Some(serde_json::json!(text)),
            error: None,
        }
    }

    #[test]
    fn a_resend_gets_the_first_answer_and_applies_nothing_again() {
        let key = sambl_wire::fresh_request_id();
        let applied = AtomicUsize::new(0);
        let first = once(Some(&key), 1, || {
            applied.fetch_add(1, Ordering::SeqCst);
            answer(1, "first")
        });
        let again = once(Some(&key), 2, || {
            applied.fetch_add(1, Ordering::SeqCst);
            answer(2, "second")
        });
        assert_eq!(applied.load(Ordering::SeqCst), 1);
        assert_eq!(first.result, again.result);
        assert_eq!(again.id, 2, "re-addressed to the resend");
        // Without a key every request is served.
        once(None, 3, || {
            applied.fetch_add(1, Ordering::SeqCst);
            answer(3, "x")
        });
        assert_eq!(applied.load(Ordering::SeqCst), 2);
    }

    #[test]
    fn a_resend_while_the_first_try_runs_waits_for_its_answer() {
        let key = sambl_wire::fresh_request_id();
        let applied = Arc::new(AtomicUsize::new(0));
        let (started, wait) = std::sync::mpsc::channel();
        let first = {
            let key = key.clone();
            let applied = Arc::clone(&applied);
            std::thread::spawn(move || {
                once(Some(&key), 1, || {
                    applied.fetch_add(1, Ordering::SeqCst);
                    started.send(()).unwrap();
                    std::thread::sleep(Duration::from_millis(300));
                    answer(1, "slow")
                })
            })
        };
        wait.recv().unwrap();
        let again = once(Some(&key), 2, || {
            applied.fetch_add(1, Ordering::SeqCst);
            answer(2, "twice")
        });
        assert_eq!(again.result, Some(serde_json::json!("slow")));
        assert_eq!(first.join().unwrap().result, again.result);
        assert_eq!(applied.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn answers_are_kept_for_resends_for_awake_time_not_a_sleep() {
        let awake = Arc::new(AtomicU64::new(1_000));
        let store = Replies {
            awake: {
                let awake = Arc::clone(&awake);
                AwakeClock::fake(move || awake.load(Ordering::SeqCst))
            },
            ..Default::default()
        };
        let applied = AtomicUsize::new(0);
        let serve = |id: u64, key: &str| {
            once_in(&store, Some(key), id, || {
                applied.fetch_add(1, Ordering::SeqCst);
                answer(id, &format!("served {id}"))
            })
        };
        let key = sambl_wire::fresh_request_id();
        serve(1, &key);
        // Hours asleep (awake time stands still), then another request
        // prunes and the CLI resends: the first answer, nothing applied.
        serve(2, &sambl_wire::fresh_request_id());
        let again = serve(3, &key);
        assert_eq!(again.result, Some(serde_json::json!("served 1")));
        assert_eq!(applied.load(Ordering::SeqCst), 2);
        // Ten minutes awake: the answer is gone, a resend is served anew.
        awake.fetch_add(KEEP.as_millis() as u64, Ordering::SeqCst);
        serve(4, &sambl_wire::fresh_request_id());
        let late = serve(5, &key);
        assert_eq!(late.result, Some(serde_json::json!("served 5")));
    }

    #[test]
    fn a_first_try_that_panicked_leaves_the_key_free() {
        let key = sambl_wire::fresh_request_id();
        let panicked = std::panic::catch_unwind(|| {
            once(Some(&key), 1, || panic!("handler failed"));
        });
        assert!(panicked.is_err());
        let again = once(Some(&key), 2, || answer(2, "served"));
        assert_eq!(again.result, Some(serde_json::json!("served")));
    }
}

/// How long a paired device's answers are kept in the journal
/// (`durable-request-replay`): a phone's outbox may resend after a daemon
/// restart, which empties the store above.
pub(crate) const DURABLE_KEEP: Duration = Duration::from_secs(24 * 60 * 60);
/// `journal_meta` key prefix of a kept device answer.
const DURABLE_PREFIX: &str = "request-replay:";
/// Kept answers are pruned at most this often.
const DURABLE_PRUNE_EVERY_MS: u64 = 10 * 60 * 1000;

/// The `journal_meta` key of `device_id`'s request `request_id`.
pub(crate) fn durable_key(device_id: &str, request_id: &str) -> String {
    format!("{DURABLE_PREFIX}{device_id}:{request_id}")
}

#[derive(serde::Serialize, serde::Deserialize)]
struct Kept {
    /// Epoch ms.
    at: u64,
    response: RpcResponse,
}

impl crate::Daemon {
    /// The answer kept for `key` ([`durable_key`]), re-addressed to `id`.
    pub(crate) fn durable_answer(&self, key: &str, id: u64) -> Option<RpcResponse> {
        let kept: Kept = serde_json::from_str(&self.journal.meta(key).ok()??).ok()?;
        let now = crate::clock::wall_millis();
        if now.saturating_sub(kept.at) >= DURABLE_KEEP.as_millis() as u64 {
            return None;
        }
        tracing::info!(
            request = key,
            "a device's resent request answered from the journal"
        );
        let mut response = kept.response;
        response.id = id;
        Some(response)
    }

    /// Keep `response` for `key`; drop answers past [`DURABLE_KEEP`] now
    /// and then.
    pub(crate) fn keep_durable_answer(&mut self, key: &str, response: &RpcResponse) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static PRUNED_AT: AtomicU64 = AtomicU64::new(0);
        let now = crate::clock::wall_millis();
        let kept = Kept {
            at: now,
            response: response.clone(),
        };
        let value = serde_json::to_string(&kept).unwrap_or_default();
        if let Err(error) = self.journal.set_meta(key, Some(&value)) {
            tracing::warn!(request = key, %error, "a device's answer was not kept for resends");
        }
        if now.saturating_sub(PRUNED_AT.load(Ordering::Relaxed)) < DURABLE_PRUNE_EVERY_MS {
            return;
        }
        PRUNED_AT.store(now, Ordering::Relaxed);
        let old = self
            .journal
            .meta_with_prefix(DURABLE_PREFIX)
            .unwrap_or_default()
            .into_iter()
            .filter(|(_, value)| {
                serde_json::from_str::<Kept>(value).map_or(true, |kept| {
                    now.saturating_sub(kept.at) >= DURABLE_KEEP.as_millis() as u64
                })
            });
        for (key, _) in old {
            let _ = self.journal.set_meta(&key, None);
        }
    }
}
