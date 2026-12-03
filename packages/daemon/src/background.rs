//! The serving daemon's background threads (the wake pump and the
//! maintenance thread, `http::serve_on_shared`) and their liveness.
//!
//! Each round runs under `catch_unwind`: a panic is logged and counted, and
//! the thread goes on with its next round. A panic in a handler leaves the
//! daemon mutex poisoned, which `http::lock` serves through, so without this
//! a single panic would silently end message delivery, wakes, trust answers,
//! idle sleep (pump) or exit polling and disk sweeps (maintenance) while the
//! daemon still answered `/health`.
//!
//! Every round ends with a heartbeat. `GET /health` lists each thread's last
//! beat and panics, and names a started thread whose beat is older than its
//! limit under `stalled` (dead, or stuck outside the daemon lock); the
//! supervisor counts such an answer as a failed health check
//! (`sambl_natives::health::Probe::Stalled`) and restarts the daemon after
//! as many of them as it takes for no answer at all. Ages count only time
//! the PC was awake (`sambl_natives::awake`): after a night's sleep a beat
//! is as old as it was when the PC went to sleep, not the whole night.
//!
//! A slow round is not a stuck one (2026-11-01: the supervisor killed a
//! working daemon 17 times in a day on a loaded PC). Long work in a round
//! beats as it goes ([`progress`]: each Git command, each folder a size walk
//! reads, each turn with the daemon lock), and a thread waiting its turn for
//! the daemon lock is not stalled: the lock's holder is judged instead
//! ([`LockWatch`]: `daemon-lock` under `stalled` once one holder kept it
//! past [`LOCK_STALE`]).

use std::cell::RefCell;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The wake pump runs every half second; two minutes without a round is
/// far beyond a slow one.
const PUMP_STALE: Duration = Duration::from_secs(120);

/// A maintenance round may size or delete large checkouts without the lock.
const MAINTENANCE_STALE: Duration = Duration::from_secs(30 * 60);

/// One holder of the daemon lock this long is stuck (a deadlock, or a Git
/// or file call that never returns), not slow: the slowest holds seen on a
/// PC paging hard took two minutes.
pub(crate) const LOCK_STALE: Duration = Duration::from_secs(10 * 60);

/// The phone push thread (`http::serve_on_shared`); not reported in `/health`.
pub(crate) const PUSH_STALE: Duration = Duration::from_secs(30 * 60);

/// One background thread's heartbeat.
pub(crate) struct Beat {
    name: &'static str,
    stale_after: Duration,
    /// Awake milliseconds (`sambl_natives::awake`); a test may replace it.
    now: fn() -> u64,
    started: AtomicBool,
    /// Waiting for the daemon lock: not stalled meanwhile ([`LockWatch`]).
    waiting: AtomicBool,
    /// `now` at the last finished round or progress within one (or the start).
    last: AtomicU64,
    /// Wall-clock epoch milliseconds of the same moment.
    last_wall: AtomicU64,
    panics: AtomicU64,
    last_panic: Mutex<Option<String>>,
}

impl Beat {
    pub(crate) fn new(name: &'static str, stale_after: Duration) -> Self {
        Self::with_clock(name, stale_after, sambl_natives::awake::awake_millis)
    }

    fn with_clock(name: &'static str, stale_after: Duration, now: fn() -> u64) -> Self {
        Self {
            name,
            stale_after,
            now,
            started: AtomicBool::new(false),
            waiting: AtomicBool::new(false),
            last: AtomicU64::new(0),
            last_wall: AtomicU64::new(0),
            panics: AtomicU64::new(0),
            last_panic: Mutex::new(None),
        }
    }

    fn beat(&self) {
        self.last.store((self.now)(), Ordering::SeqCst);
        self.last_wall
            .store(crate::clock::wall_millis(), Ordering::SeqCst);
    }

    fn panicked(&self, message: String) {
        self.panics.fetch_add(1, Ordering::SeqCst);
        *self.last_panic.lock().unwrap_or_else(|p| p.into_inner()) = Some(message);
    }

    /// Milliseconds since the last beat; `None` before the thread started.
    fn age_ms(&self) -> Option<u64> {
        self.started
            .load(Ordering::SeqCst)
            .then(|| (self.now)().saturating_sub(self.last.load(Ordering::SeqCst)))
    }

    fn stalled(&self) -> bool {
        !self.waiting.load(Ordering::SeqCst)
            && self
                .age_ms()
                .is_some_and(|age| age > self.stale_after.as_millis() as u64)
    }

    pub(crate) fn panics(&self) -> u64 {
        self.panics.load(Ordering::SeqCst)
    }

    fn report(&self) -> serde_json::Value {
        serde_json::json!({
            "name": self.name,
            "started": self.started.load(Ordering::SeqCst),
            "beat_at": self.last_wall.load(Ordering::SeqCst),
            "beat_ms_ago": self.age_ms(),
            "waiting_for_lock": self.waiting.load(Ordering::SeqCst),
            "stale_after_ms": self.stale_after.as_millis() as u64,
            "panics": self.panics(),
            "last_panic": *self.last_panic.lock().unwrap_or_else(|p| p.into_inner()),
        })
    }
}

/// The serving daemon's background threads, and the daemon lock.
pub(crate) struct Liveness {
    pub pump: Arc<Beat>,
    pub maintenance: Arc<Beat>,
    /// Who holds the daemon lock, and since when (`http::lock`).
    pub lock: LockWatch,
}

impl Default for Liveness {
    fn default() -> Self {
        Self {
            pump: Arc::new(Beat::new("wake-pump", PUMP_STALE)),
            maintenance: Arc::new(Beat::new("maintenance", MAINTENANCE_STALE)),
            lock: LockWatch::new(LOCK_STALE),
        }
    }
}

impl Liveness {
    fn all(&self) -> [&Beat; 2] {
        [&self.pump, &self.maintenance]
    }

    /// Names of started threads past their limit, and `daemon-lock` when
    /// one holder kept the lock past its limit.
    pub(crate) fn stalled(&self) -> Vec<&'static str> {
        let mut stalled: Vec<_> = self
            .all()
            .into_iter()
            .filter(|beat| beat.stalled())
            .map(|beat| beat.name)
            .collect();
        if self.lock.stalled() {
            stalled.push(LockWatch::NAME);
        }
        stalled
    }

    /// `threads` and `stalled` of `GET /health`.
    pub(crate) fn report(&self) -> (serde_json::Value, Vec<&'static str>) {
        let threads = self.all().into_iter().map(Beat::report).collect();
        (serde_json::Value::Array(threads), self.stalled())
    }
}

/// The daemon lock's current holder: since when (awake ms) and who. Written
/// by `http::lock` while it holds the lock, read by `/health` without it.
pub(crate) struct LockWatch {
    stale_after: Duration,
    now: fn() -> u64,
    /// `now` + 1 when taken; `0` while free.
    held_since: AtomicU64,
    holder: Mutex<Option<String>>,
}

impl LockWatch {
    pub(crate) const NAME: &'static str = "daemon-lock";

    fn new(stale_after: Duration) -> Self {
        // Test-only: debug builds take the limit from `SAMBLD_DEBUG_LOCK_STALE_MS`
        // (the supervisor's deadlock test, `SAMBLD_DEBUG_HOLD_LOCK`).
        #[cfg(debug_assertions)]
        let stale_after = std::env::var("SAMBLD_DEBUG_LOCK_STALE_MS")
            .ok()
            .and_then(|ms| ms.trim().parse().ok())
            .map_or(stale_after, Duration::from_millis);
        Self::with_clock(stale_after, sambl_natives::awake::awake_millis)
    }

    fn with_clock(stale_after: Duration, now: fn() -> u64) -> Self {
        Self {
            stale_after,
            now,
            held_since: AtomicU64::new(0),
            holder: Mutex::new(None),
        }
    }

    /// The lock was just taken by `holder` (a source location, an RPC);
    /// it counts as released once the guard drops, a panic included.
    pub(crate) fn hold(liveness: &Arc<Liveness>, holder: String) -> LockHeld {
        liveness.lock.taken(holder);
        LockHeld(Arc::clone(liveness))
    }

    fn taken(&self, holder: String) {
        *self.holder.lock().unwrap_or_else(|p| p.into_inner()) = Some(holder);
        self.held_since.store((self.now)() + 1, Ordering::SeqCst);
    }

    fn released(&self) {
        self.held_since.store(0, Ordering::SeqCst);
    }

    /// How long the current holder has had the lock; `None` while free.
    pub(crate) fn held_ms(&self) -> Option<u64> {
        match self.held_since.load(Ordering::SeqCst) {
            0 => None,
            since => Some((self.now)().saturating_sub(since - 1)),
        }
    }

    fn stalled(&self) -> bool {
        self.held_ms()
            .is_some_and(|held| held > self.stale_after.as_millis() as u64)
    }

    /// `lock` of `GET /health`.
    pub(crate) fn report(&self) -> serde_json::Value {
        let held = self.held_ms();
        let holder = held.and_then(|_| {
            self.holder
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .clone()
        });
        serde_json::json!({
            "name": Self::NAME,
            "held_ms": held,
            "holder": holder,
            "stale_after_ms": self.stale_after.as_millis() as u64,
        })
    }
}

/// See [`LockWatch::hold`].
pub(crate) struct LockHeld(Arc<Liveness>);

impl Drop for LockHeld {
    fn drop(&mut self) {
        self.0.lock.released();
    }
}

thread_local! {
    /// The heartbeat of the background thread running here, if any.
    static CURRENT: RefCell<Option<Arc<Beat>>> = const { RefCell::new(None) };
}

/// Long work in a background round moves on (a Git command finished, a size
/// walk read a folder, a turn with the daemon lock ended): the round's
/// thread beats. A no-op on other threads.
pub(crate) fn progress() {
    CURRENT.with(|current| {
        if let Some(beat) = current.borrow().as_ref() {
            beat.beat();
        }
    });
}

/// While alive, this thread's background beat (if any) waits for the
/// daemon lock and is not stalled ([`Beat::stalled`]); dropped once the
/// lock is taken, it beats.
pub(crate) struct LockWait(Option<Arc<Beat>>);

/// See [`LockWait`].
pub(crate) fn waiting_for_lock() -> LockWait {
    let beat = CURRENT.with(|current| current.borrow().clone());
    if let Some(beat) = &beat {
        beat.waiting.store(true, Ordering::SeqCst);
    }
    LockWait(beat)
}

impl Drop for LockWait {
    fn drop(&mut self) {
        if let Some(beat) = &self.0 {
            beat.waiting.store(false, Ordering::SeqCst);
            beat.beat();
        }
    }
}

/// Run `round` every `interval` on a thread of its own, forever. A panic
/// in a round is logged and counted on `beat`; the next round runs anyway.
pub(crate) fn spawn(beat: Arc<Beat>, interval: Duration, mut round: impl FnMut() + Send + 'static) {
    beat.beat();
    beat.started.store(true, Ordering::SeqCst);
    let name = beat.name;
    let spawned = std::thread::Builder::new()
        .name(format!("sambld-{name}"))
        .spawn(move || {
            CURRENT.with(|current| *current.borrow_mut() = Some(Arc::clone(&beat)));
            loop {
                std::thread::sleep(interval);
                run_round(&beat, &mut round);
            }
        });
    if let Err(error) = spawned {
        tracing::error!(%error, thread = name, "could not start a background thread");
    }
}

/// One round, panics caught.
pub(crate) fn run_round(beat: &Beat, round: &mut impl FnMut()) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(&mut *round)) {
        let message = panic_message(payload.as_ref());
        tracing::error!(thread = beat.name, panic = %message, "background thread round panicked; it goes on");
        beat.panicked(message);
    }
    beat.beat();
}

fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<&str>()
        .map(|text| text.to_string())
        .or_else(|| payload.downcast_ref::<String>().cloned())
        .unwrap_or_else(|| "a panic without a message".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::time::Instant;

    static AWAKE: AtomicU64 = AtomicU64::new(1_000_000);

    fn awake() -> u64 {
        AWAKE.load(Ordering::SeqCst)
    }

    /// A beat's age is awake time: a suspend (the awake clock standing
    /// still while `Instant` runs on) leaves it as old as before.
    #[test]
    fn a_beat_ages_only_while_the_pc_is_awake() {
        let beat = Beat::with_clock("test", Duration::from_secs(30 * 60), awake);
        beat.beat();
        beat.started.store(true, Ordering::SeqCst);
        AWAKE.fetch_add(10_000, Ordering::SeqCst);
        // A night asleep: no awake time passes.
        assert_eq!(beat.age_ms(), Some(10_000));
        assert!(!beat.stalled());
        AWAKE.fetch_add(30 * 60 * 1000, Ordering::SeqCst);
        assert!(beat.stalled(), "30 awake minutes without a round");
        beat.beat();
        assert!(!beat.stalled());
    }

    #[test]
    fn a_panicking_round_is_counted_and_the_thread_goes_on() {
        let beat = Arc::new(Beat::new("test", Duration::from_secs(60)));
        let rounds = Arc::new(AtomicUsize::new(0));
        let counted = Arc::clone(&rounds);
        spawn(Arc::clone(&beat), Duration::from_millis(5), move || {
            if counted.fetch_add(1, Ordering::SeqCst) == 0 {
                panic!("first round fails");
            }
        });
        let deadline = Instant::now() + Duration::from_secs(10);
        while rounds.load(Ordering::SeqCst) < 3 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(rounds.load(Ordering::SeqCst) >= 3, "rounds after the panic");
        assert_eq!(beat.panics(), 1);
        let report = beat.report();
        assert_eq!(report["last_panic"], "first round fails");
        assert_eq!(report["started"], true);
        assert!(!beat.stalled());
    }

    #[test]
    fn a_started_thread_without_beats_is_stalled_and_one_never_started_is_not() {
        let liveness = Liveness {
            pump: Arc::new(Beat::new("wake-pump", Duration::from_millis(20))),
            maintenance: Arc::new(Beat::new("maintenance", Duration::from_millis(20))),
            lock: LockWatch::new(Duration::from_secs(600)),
        };
        std::thread::sleep(Duration::from_millis(40));
        assert!(liveness.stalled().is_empty(), "not serving: nothing runs");
        liveness.pump.beat();
        liveness.pump.started.store(true, Ordering::SeqCst);
        assert!(liveness.stalled().is_empty());
        std::thread::sleep(Duration::from_millis(40));
        assert_eq!(liveness.stalled(), vec!["wake-pump"]);
        run_round(&liveness.pump, &mut || {});
        assert!(liveness.stalled().is_empty());
        let (threads, stalled) = liveness.report();
        assert_eq!(threads.as_array().map(Vec::len), Some(2));
        assert!(stalled.is_empty());
    }

    /// 2026-11-01: maintenance rounds sizing big checkouts on a loaded PC
    /// ran past 30 minutes and the supervisor killed a working daemon.
    /// Progress within a round keeps its thread from looking stalled.
    #[test]
    fn progress_within_a_long_round_keeps_the_thread_alive() {
        static CLOCK: AtomicU64 = AtomicU64::new(5_000_000);
        fn clock() -> u64 {
            CLOCK.load(Ordering::SeqCst)
        }
        let beat = Arc::new(Beat::with_clock(
            "maintenance",
            Duration::from_secs(60),
            clock,
        ));
        let (tx, rx) = std::sync::mpsc::channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        spawn(Arc::clone(&beat), Duration::from_millis(50), move || {
            // One long round: steps of slow work, each a progress.
            loop {
                if go_rx.recv().is_err() {
                    return;
                }
                progress();
                let _ = tx.send(());
            }
        });
        for _ in 0..3 {
            CLOCK.fetch_add(50_000, Ordering::SeqCst);
            go_tx.send(()).unwrap();
            rx.recv_timeout(Duration::from_secs(10)).unwrap();
            assert!(!beat.stalled(), "it moved on 50 s ago at most");
        }
        CLOCK.fetch_add(61_000, Ordering::SeqCst);
        assert!(beat.stalled(), "no progress for over a minute");
        progress();
        assert!(
            beat.stalled(),
            "progress on another thread is not this one's"
        );
        drop(go_tx);
    }

    /// The wake pump waits for the daemon lock every round: while it waits,
    /// the lock's holder is judged, not the pump.
    #[test]
    fn a_thread_waiting_for_the_lock_is_not_stalled_but_a_long_holder_is() {
        static CLOCK: AtomicU64 = AtomicU64::new(9_000_000);
        fn clock() -> u64 {
            CLOCK.load(Ordering::SeqCst)
        }
        let liveness = Liveness {
            pump: Arc::new(Beat::with_clock(
                "wake-pump",
                Duration::from_secs(120),
                clock,
            )),
            maintenance: Arc::new(Beat::with_clock(
                "maintenance",
                Duration::from_secs(1800),
                clock,
            )),
            lock: LockWatch::with_clock(Duration::from_secs(600), clock),
        };
        liveness.pump.beat();
        liveness.pump.started.store(true, Ordering::SeqCst);
        liveness.lock.taken("an rpc".into());
        liveness.pump.waiting.store(true, Ordering::SeqCst);
        CLOCK.fetch_add(300_000, Ordering::SeqCst);
        assert!(
            liveness.stalled().is_empty(),
            "five minutes waiting, one slow holder"
        );
        let lock = liveness.lock.report();
        assert_eq!(lock["held_ms"], 300_000);
        assert_eq!(lock["holder"], "an rpc");
        CLOCK.fetch_add(301_000, Ordering::SeqCst);
        assert_eq!(liveness.stalled(), vec![LockWatch::NAME]);
        liveness.lock.released();
        liveness.pump.waiting.store(false, Ordering::SeqCst);
        assert_eq!(
            liveness.stalled(),
            vec!["wake-pump"],
            "free lock, pump not back"
        );
        liveness.pump.beat();
        assert!(liveness.stalled().is_empty());
        assert_eq!(liveness.lock.report()["holder"], serde_json::Value::Null);
    }
}
