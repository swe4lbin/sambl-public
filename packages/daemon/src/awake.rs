//! Time limits that count only the time the PC was awake.
//!
//! `Instant` on Windows keeps counting through a suspend, so a limit
//! measured with it fires the moment the PC wakes after a long sleep:
//! check-346584 lost its e2e scripts to its 90 min limit right after a
//! three-hour sleep. Every limit that kills a process (check commands,
//! setup commands, ssh and Git calls) is a [`Deadline`] on an
//! [`AwakeClock`] instead, which reads `sambl_natives::awake` (it stops
//! while the PC sleeps or hibernates). Tests replace the clock
//! ([`AwakeClock::fake`]); none needs a real suspend.
//!
//! Durations shown to the user (check logs, progress) stay wall time
//! ([`Stopwatch::elapsed`]): they say when things happened, and a check
//! that slept through the night did take the night.

use std::time::{Duration, Instant};

/// The clock and its deadlines live in `sambl_natives::awake`, shared with
/// the CLI's waits.
pub(crate) use sambl_natives::awake::{AwakeClock, Deadline};

/// A [`Stopwatch`] started now on `clock`.
pub(crate) fn stopwatch(clock: &AwakeClock) -> Stopwatch {
    Stopwatch {
        wall: Instant::now(),
        awake: clock.now_ms(),
        clock: clock.clone(),
    }
}

/// Time since a start, both as wall time (to show) and awake time (to
/// count against a limit).
#[derive(Clone, Debug)]
pub(crate) struct Stopwatch {
    wall: Instant,
    awake: u64,
    clock: AwakeClock,
}

impl Stopwatch {
    /// Wall time: what the user is shown.
    pub(crate) fn elapsed(&self) -> Duration {
        self.wall.elapsed()
    }

    /// Awake time: what counts against a limit.
    pub(crate) fn awake(&self) -> Duration {
        Duration::from_millis(self.clock.now_ms().saturating_sub(self.awake))
    }

    pub(crate) fn spent(&self) -> Spent {
        Spent {
            wall: self.elapsed(),
            awake: self.awake(),
        }
    }
}

/// A span measured both ways ([`Stopwatch::spent`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Spent {
    pub(crate) wall: Duration,
    pub(crate) awake: Duration,
}

impl std::ops::AddAssign for Spent {
    fn add_assign(&mut self, other: Self) {
        self.wall += other.wall;
        self.awake += other.awake;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    #[test]
    fn a_deadline_counts_only_awake_time() {
        let now = Arc::new(AtomicU64::new(1_000));
        let clock = {
            let now = Arc::clone(&now);
            AwakeClock::fake(move || now.load(Ordering::SeqCst))
        };
        let deadline = clock.deadline(Duration::from_secs(90 * 60));
        let watch = stopwatch(&clock);
        // Hours of wall time asleep: the awake clock stood still.
        assert!(!deadline.passed());
        assert_eq!(deadline.remaining(), Duration::from_secs(90 * 60));
        now.fetch_add(89 * 60_000, Ordering::SeqCst);
        assert!(!deadline.passed());
        assert_eq!(watch.awake(), Duration::from_secs(89 * 60));
        now.fetch_add(60_000, Ordering::SeqCst);
        assert!(deadline.passed());
        assert_eq!(deadline.remaining(), Duration::ZERO);
    }

    #[test]
    fn the_system_clock_advances() {
        let clock = AwakeClock::system();
        let deadline = clock.deadline(Duration::from_millis(30));
        assert!(!deadline.passed());
        std::thread::sleep(Duration::from_millis(80));
        assert!(deadline.passed());
        assert!(stopwatch(&clock).awake() < Duration::from_secs(1));
    }
}
