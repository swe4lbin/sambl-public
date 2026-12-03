//! The daemon clock: epoch milliseconds that never run backwards and do not
//! mistake a suspended PC for idle agents.
//!
//! Idle sleep, stall detection, wake readiness, held-text attention and the
//! trust watch all measure durations on this clock, and its readings are
//! also journaled as times (`PaneSlept.at`, `stalled_since`), so it stays
//! close to the wall clock:
//!
//! - It advances with a monotonic clock (`Instant`), so setting the wall
//!   clock back does not stall timers (it reads ahead of the wall clock
//!   until that catches up); it never returns less than it did before.
//! - When the wall clock runs ahead of it by more than [`RESYNC_MS`] (a
//!   monotonic clock that stops during suspend, the clock set forward), it
//!   steps forward to the wall clock.
//! - Once armed (the daemon serves, and its wake pump reads the clock every
//!   half second), a reading [`SUSPEND_GAP_MS`] or more after the previous
//!   one, counting a forward step, is a suspend and resume (or a daemon
//!   stuck that long): the clock records the reading as
//!   [`resumed_at`](SteadyClock::resumed_at), and the daemon's timers count
//!   from it instead of from before the gap (`Daemon::elapsed_since`), so a
//!   resume never nudges every worker or sleeps every pane at once.
//!
//! Tests replace the clock with their own (`Daemon::set_clock`) and simulate
//! a resume with `Daemon::note_clock_gap`.

use std::sync::{Arc, Mutex};
use std::time::Instant;

/// A gap between two readings this long is a suspend and resume.
pub(crate) const SUSPEND_GAP_MS: u64 = 30_000;

/// The wall clock this far ahead makes the clock step forward to it.
pub(crate) const RESYNC_MS: u64 = 2_000;

type Source = Box<dyn Fn() -> u64 + Send + Sync>;

pub(crate) struct SteadyClock {
    /// Monotonic milliseconds from any origin.
    mono: Source,
    /// Wall-clock epoch milliseconds.
    wall: Source,
    state: Mutex<State>,
}

struct State {
    /// The wall-clock reading `base_mono` stands for.
    base_wall: u64,
    base_mono: u64,
    /// The last value returned.
    last: u64,
    /// Monotonic time of the last reading.
    seen_mono: u64,
    armed: bool,
    resumed_at: Option<u64>,
}

impl SteadyClock {
    /// `Instant` and `SystemTime`.
    pub(crate) fn system() -> Self {
        let origin = Instant::now();
        Self::with_sources(
            Box::new(move || origin.elapsed().as_millis() as u64),
            Box::new(wall_millis),
        )
    }

    pub(crate) fn with_sources(mono: Source, wall: Source) -> Self {
        let (base_mono, base_wall) = (mono(), wall());
        Self {
            mono,
            wall,
            state: Mutex::new(State {
                base_wall,
                base_mono,
                last: base_wall,
                seen_mono: base_mono,
                armed: false,
                resumed_at: None,
            }),
        }
    }

    pub(crate) fn now(&self) -> u64 {
        let (mono, wall) = ((self.mono)(), (self.wall)());
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let mut now = state.base_wall + mono.saturating_sub(state.base_mono);
        let mut gap = mono.saturating_sub(state.seen_mono);
        if wall > now + RESYNC_MS {
            gap += wall - now;
            state.base_wall = wall;
            state.base_mono = mono;
            now = wall;
        }
        let now = now.max(state.last);
        state.last = now;
        state.seen_mono = mono;
        if state.armed && gap >= SUSPEND_GAP_MS {
            tracing::warn!(
                gap_secs = gap / 1000,
                "daemon clock jumped (suspend and resume, or the daemon was stuck); idle and stall timers start over"
            );
            state.resumed_at = Some(now);
        }
        now
    }

    /// From now on, gaps between readings count as resumes. Time before
    /// arming never does.
    pub(crate) fn arm(&self) {
        let mono = (self.mono)();
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.armed = true;
        state.seen_mono = mono;
    }

    /// The reading right after the last suspend gap, if there was one.
    pub(crate) fn resumed_at(&self) -> Option<u64> {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .resumed_at
    }
}

pub(crate) fn wall_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

/// The daemon's clock: a [`SteadyClock`], or a test's own.
pub(crate) struct DaemonClock {
    read: crate::sleep::Clock,
    steady: Option<Arc<SteadyClock>>,
    /// A resume a test simulated (`Daemon::note_clock_gap`).
    noted_gap: Option<u64>,
}

impl DaemonClock {
    pub(crate) fn system() -> Self {
        let steady = Arc::new(SteadyClock::system());
        let reader = Arc::clone(&steady);
        Self {
            read: Arc::new(move || reader.now()),
            steady: Some(steady),
            noted_gap: None,
        }
    }

    pub(crate) fn now(&self) -> u64 {
        (self.read)()
    }

    /// The function form, for threads that stamp output.
    pub(crate) fn reader(&self) -> crate::sleep::Clock {
        Arc::clone(&self.read)
    }

    pub(crate) fn replace(&mut self, read: crate::sleep::Clock) {
        self.read = read;
        self.steady = None;
        self.noted_gap = None;
    }

    pub(crate) fn arm(&self) {
        if let Some(steady) = &self.steady {
            steady.arm();
        }
    }

    pub(crate) fn note_gap(&mut self) {
        self.noted_gap = Some(self.now());
    }

    pub(crate) fn resumed_at(&self) -> Option<u64> {
        let steady = self.steady.as_ref().and_then(|steady| steady.resumed_at());
        steady.max(self.noted_gap)
    }

    /// Milliseconds from `since` to `now`, counted from the last resume if
    /// `since` is older: time a suspended PC slept is not idleness.
    pub(crate) fn elapsed_since(&self, now: u64, since: u64) -> u64 {
        now.saturating_sub(since.max(self.resumed_at().unwrap_or(0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    const WALL: u64 = 1_800_000_000_000;

    struct Fake {
        mono: Arc<AtomicU64>,
        wall: Arc<AtomicU64>,
        clock: SteadyClock,
    }

    impl Fake {
        fn new() -> Self {
            let mono = Arc::new(AtomicU64::new(1_000));
            let wall = Arc::new(AtomicU64::new(WALL));
            let (m, w) = (Arc::clone(&mono), Arc::clone(&wall));
            let clock = SteadyClock::with_sources(
                Box::new(move || m.load(Ordering::SeqCst)),
                Box::new(move || w.load(Ordering::SeqCst)),
            );
            Fake { mono, wall, clock }
        }

        /// Both clocks run `ms`, in readings every half second.
        fn run(&self, ms: u64) -> u64 {
            let mut left = ms;
            let mut now = self.clock.now();
            while left > 0 {
                let step = left.min(500);
                self.mono.fetch_add(step, Ordering::SeqCst);
                self.wall.fetch_add(step, Ordering::SeqCst);
                now = self.clock.now();
                left -= step;
            }
            now
        }
    }

    #[test]
    fn follows_the_wall_clock_while_both_run() {
        let fake = Fake::new();
        fake.clock.arm();
        assert_eq!(fake.clock.now(), WALL);
        assert_eq!(fake.run(10 * 60_000), WALL + 10 * 60_000);
        assert_eq!(fake.clock.resumed_at(), None);
    }

    #[test]
    fn a_wall_clock_set_back_neither_rewinds_nor_stalls_it() {
        let fake = Fake::new();
        fake.clock.arm();
        fake.run(1_000);
        fake.wall.fetch_sub(3_600_000, Ordering::SeqCst);
        // Still counts on: a stall window ends on time.
        assert_eq!(fake.run(60_000), WALL + 61_000);
        assert_eq!(fake.clock.resumed_at(), None);
    }

    #[test]
    fn a_suspend_counted_by_the_monotonic_clock_is_a_resume() {
        // Windows: QueryPerformanceCounter runs on through sleep.
        let fake = Fake::new();
        fake.clock.arm();
        fake.run(1_000);
        fake.mono.fetch_add(8 * 3_600_000, Ordering::SeqCst);
        fake.wall.fetch_add(8 * 3_600_000, Ordering::SeqCst);
        let now = fake.clock.now();
        assert_eq!(now, WALL + 1_000 + 8 * 3_600_000);
        assert_eq!(fake.clock.resumed_at(), Some(now));
    }

    #[test]
    fn a_suspend_the_monotonic_clock_skips_steps_forward_and_is_a_resume() {
        // Linux CLOCK_MONOTONIC stops during suspend; so does a wall clock
        // set forward.
        let fake = Fake::new();
        fake.clock.arm();
        fake.run(1_000);
        fake.wall.fetch_add(3_600_000, Ordering::SeqCst);
        let now = fake.clock.now();
        assert_eq!(now, WALL + 1_000 + 3_600_000);
        assert_eq!(fake.clock.resumed_at(), Some(now));
        // Small drift steps forward without a resume.
        let fake = Fake::new();
        fake.clock.arm();
        fake.wall.fetch_add(RESYNC_MS + 500, Ordering::SeqCst);
        assert_eq!(fake.clock.now(), WALL + RESYNC_MS + 500);
        assert_eq!(fake.clock.resumed_at(), None);
    }

    #[test]
    fn gaps_count_only_once_armed() {
        let fake = Fake::new();
        fake.mono.fetch_add(3_600_000, Ordering::SeqCst);
        fake.wall.fetch_add(3_600_000, Ordering::SeqCst);
        fake.clock.now();
        assert_eq!(fake.clock.resumed_at(), None);
        // Time between the last reading and arming is no gap either.
        fake.mono.fetch_add(3_600_000, Ordering::SeqCst);
        fake.wall.fetch_add(3_600_000, Ordering::SeqCst);
        fake.clock.arm();
        fake.clock.now();
        assert_eq!(fake.clock.resumed_at(), None);
    }
}
