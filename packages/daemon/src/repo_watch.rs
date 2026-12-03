//! A landing preview's or landing check's Git work, one thread per repo and
//! bounded in time.
//!
//! 2026-11-24: `sambl plan preview` never answered for some repos of a
//! nine-repo plan: previews piled up behind Rust std's process-start lock
//! and none finished. Now each repo's work runs on its own thread under a
//! [`Watch`], and the caller waits for it until a deadline. Every git
//! process the work starts (`worktrees::git`, `deploy::git`) is counted and
//! named in the watch, so a repo still running at the deadline is reported
//! with the step and the git command it was at, and the git calls it would
//! make after that fail at once instead of adding to the queue. A git
//! process already running is left to end on its own; nobody waits for it.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use crate::awake::AwakeClock;

/// How long a landing preview or landing check waits for a repo's Git work.
/// Well below the CLI's patience (`SAMBL_CMD_PATIENCE_SECS`, 300 s) so the
/// error reaches it, and far above a normal preview (5-15 s per repo on the
/// loaded machine of 2026-11-24).
pub(crate) const REPO_DEADLINE: Duration = Duration::from_secs(120);

/// What one repo's work is doing; shared with the waiting caller.
#[derive(Default)]
struct Watch {
    /// The step under way ([`step`]) and the git command running, if any.
    at: Mutex<(&'static str, Option<String>)>,
    /// The caller gave up: git calls from here on fail at once.
    abandoned: AtomicBool,
    /// Git processes started.
    spawns: AtomicUsize,
}

thread_local! {
    static WATCH: RefCell<Option<Arc<Watch>>> = const { RefCell::new(None) };
}

/// Name the step the current repo's work is at (no-op off a watched thread).
pub(crate) fn step(name: &'static str) {
    WATCH.with_borrow(|watch| {
        if let Some(watch) = watch {
            let mut at = watch.at.lock().unwrap_or_else(|p| p.into_inner());
            *at = (name, None);
        }
    });
}

/// Clears the running git command from the watch when it ends.
pub(crate) struct GitRunning(Option<Arc<Watch>>);

impl Drop for GitRunning {
    fn drop(&mut self) {
        if let Some(watch) = &self.0 {
            watch.at.lock().unwrap_or_else(|p| p.into_inner()).1 = None;
        }
    }
}

/// Called before a git process starts: counted and named as running until
/// the returned guard drops. `Err` once the caller gave up on this work.
pub(crate) fn git_starting(args: &[&str]) -> Result<GitRunning, String> {
    WATCH.with_borrow(|watch| {
        let Some(watch) = watch else {
            return Ok(GitRunning(None));
        };
        if watch.abandoned.load(Ordering::SeqCst) {
            return Err(
                "git not started: the landing preview or check gave up on this repo at its deadline"
                    .into(),
            );
        }
        watch.spawns.fetch_add(1, Ordering::SeqCst);
        watch.at.lock().unwrap_or_else(|p| p.into_inner()).1 =
            Some(format!("git {}", args.join(" ")));
        Ok(GitRunning(Some(Arc::clone(watch))))
    })
}

/// One repo's work as the caller saw it.
pub(crate) struct Finished<T> {
    /// `None`: still running at the deadline.
    pub(crate) value: Option<T>,
    pub(crate) ms: u64,
    /// Git processes it started.
    pub(crate) git: usize,
    /// Where it was at the deadline ("reading the branches (`git ...`)").
    pub(crate) at: String,
}

type Work<T> = Box<dyn FnOnce() -> T + Send>;

/// Run each piece of `work` on its own thread and wait for all of them,
/// but no longer than `deadline` of `awake` time in all: a PC that slept
/// meanwhile does not fail the landing the moment it wakes. Results come
/// back in `work`'s order; work still running then is abandoned (see the
/// module docs).
pub(crate) fn run_each<T: Send + 'static>(
    work: Vec<(String, Work<T>)>,
    deadline: Duration,
    awake: &AwakeClock,
) -> Vec<Finished<T>> {
    let started = Instant::now();
    let until = awake.deadline(deadline);
    let (tx, rx) = mpsc::channel::<(usize, T, u64)>();
    let mut watches = Vec::new();
    let mut done: Vec<Option<(T, u64)>> = Vec::new();
    for (at, (name, work)) in work.into_iter().enumerate() {
        let watch = Arc::new(Watch::default());
        watches.push(Arc::clone(&watch));
        done.push(None);
        let tx = tx.clone();
        let spawned = std::thread::Builder::new()
            .name(format!("sambld-repo-{name}"))
            .spawn(move || {
                WATCH.set(Some(watch));
                let value = work();
                let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                let _ = tx.send((at, value, ms));
            });
        if let Err(error) = spawned {
            tracing::warn!(repo = %name, %error, "could not start a thread for a repo's Git work");
        }
    }
    drop(tx);
    let mut left = done.len();
    while left > 0 && !until.passed() {
        // Short waits: the deadline is awake time, the wait is not.
        match rx.recv_timeout(until.remaining().min(Duration::from_millis(200))) {
            Ok((at, value, ms)) => {
                done[at] = Some((value, ms));
                left -= 1;
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    let ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    done.into_iter()
        .zip(watches)
        .map(|(done, watch)| {
            if done.is_none() {
                watch.abandoned.store(true, Ordering::SeqCst);
            }
            let at = match &*watch.at.lock().unwrap_or_else(|p| p.into_inner()) {
                (step, Some(git)) => format!("{step} (`{git}`)"),
                (step, None) => (*step).to_string(),
            };
            let (value, ms) = match done {
                Some((value, ms)) => (Some(value), ms),
                None => (None, ms),
            };
            Finished {
                value,
                ms,
                git: watch.spawns.load(Ordering::SeqCst),
                at,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn work_past_the_deadline_is_named_with_its_step_and_stops_starting_git() {
        let (release, wait) = mpsc::channel::<()>();
        let (after, after_rx) = mpsc::channel();
        let work: Vec<(String, Work<&'static str>)> = vec![
            (
                "fast".into(),
                Box::new(|| {
                    step("reading the branches");
                    drop(git_starting(&["rev-parse", "HEAD"]).unwrap());
                    "fast done"
                }),
            ),
            (
                "slow".into(),
                Box::new(move || {
                    step("listing the worktrees");
                    let running = git_starting(&["worktree", "list"]).unwrap();
                    let _ = wait.recv();
                    drop(running);
                    after.send(git_starting(&["status"]).is_err()).unwrap();
                    "slow done"
                }),
            ),
        ];
        let started = Instant::now();
        let finished = run_each(work, Duration::from_millis(300), &AwakeClock::system());
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(finished[0].value, Some("fast done"));
        assert_eq!(finished[0].git, 1);
        assert!(finished[1].value.is_none());
        assert_eq!(
            finished[1].at,
            "listing the worktrees (`git worktree list`)"
        );
        release.send(()).unwrap();
        assert!(
            after_rx.recv().unwrap(),
            "abandoned work starts no more git"
        );
    }

    #[test]
    fn time_the_pc_slept_does_not_count_against_the_deadline() {
        // Asleep: wall time passes, awake time stands still.
        let asleep = AwakeClock::fake(|| 1_000);
        let work: Vec<(String, Work<&'static str>)> = vec![(
            "slept".into(),
            Box::new(|| {
                std::thread::sleep(Duration::from_millis(600));
                "done after the wake"
            }),
        )];
        let finished = run_each(work, Duration::from_millis(300), &asleep);
        assert_eq!(finished[0].value, Some("done after the wake"));

        // Awake time still runs out: an hour per wall millisecond.
        let origin = Instant::now();
        let awake = AwakeClock::fake(move || origin.elapsed().as_millis() as u64 * 3_600_000);
        let (release, wait) = mpsc::channel::<()>();
        let work: Vec<(String, Work<&'static str>)> = vec![(
            "stuck".into(),
            Box::new(move || {
                let _ = wait.recv();
                "too late"
            }),
        )];
        let started = Instant::now();
        let finished = run_each(work, REPO_DEADLINE, &awake);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(finished[0].value.is_none());
        drop(release);
    }

    #[test]
    fn unwatched_threads_start_git_freely() {
        assert!(git_starting(&["status"]).is_ok());
        step("ignored");
    }
}
