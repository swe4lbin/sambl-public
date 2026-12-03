//! Milliseconds the machine was awake: a monotonic clock that stops while
//! the PC sleeps or hibernates.
//!
//! `Instant` on Windows (QueryPerformanceCounter) keeps counting through a
//! suspend, so an age measured with it after a night's sleep is the whole
//! night: the daemon's background-thread heartbeats looked 952 minutes old
//! after a resume, and the supervisor killed a healthy daemon. Ages that
//! mean "how long has this thread not run" use this clock instead.

/// Awake milliseconds since some fixed origin; never decreases.
#[cfg(windows)]
pub fn awake_millis() -> u64 {
    #[link(name = "kernel32")]
    extern "system" {
        fn QueryUnbiasedInterruptTime(time: *mut u64) -> i32;
    }
    let mut time = 0u64;
    // SAFETY: the call writes one u64 through a valid pointer.
    if unsafe { QueryUnbiasedInterruptTime(&mut time) } != 0 {
        time / 10_000 // 100 ns units
    } else {
        fallback()
    }
}

/// Elsewhere `Instant` already stops during suspend (CLOCK_MONOTONIC on
/// Linux, CLOCK_UPTIME_RAW on macOS).
#[cfg(not(windows))]
pub fn awake_millis() -> u64 {
    fallback()
}

fn fallback() -> u64 {
    static ORIGIN: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
    ORIGIN
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// Awake milliseconds as a value: the PC's own ([`awake_millis`]), or a
/// test's. Time limits that must not fire the moment the PC wakes (the
/// daemon's check, setup, ssh and Git limits; the CLI's waits) take their
/// [`Deadline`]s from one, so tests replace it instead of suspending.
#[derive(Clone, Default)]
pub struct AwakeClock {
    /// `None`: [`awake_millis`].
    source: Option<Source>,
}

type Source = std::sync::Arc<dyn Fn() -> u64 + Send + Sync>;

impl std::fmt::Debug for AwakeClock {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.source.is_some() {
            "AwakeClock(fake)"
        } else {
            "AwakeClock(system)"
        })
    }
}

impl AwakeClock {
    pub fn system() -> Self {
        Self::default()
    }

    /// A test's clock: awake milliseconds from any origin, never less than
    /// the reading before.
    pub fn fake(source: impl Fn() -> u64 + Send + Sync + 'static) -> Self {
        Self {
            source: Some(std::sync::Arc::new(source)),
        }
    }

    pub fn now_ms(&self) -> u64 {
        match &self.source {
            Some(source) => source(),
            None => awake_millis(),
        }
    }

    /// `after` of awake time from now.
    pub fn deadline(&self, after: std::time::Duration) -> Deadline {
        let after = u64::try_from(after.as_millis()).unwrap_or(u64::MAX);
        Deadline {
            at: self.now_ms().saturating_add(after),
            clock: self.clone(),
        }
    }
}

/// A moment in awake time: a time limit.
#[derive(Clone, Debug)]
pub struct Deadline {
    clock: AwakeClock,
    at: u64,
}

impl Deadline {
    pub fn passed(&self) -> bool {
        self.clock.now_ms() >= self.at
    }

    /// Awake time left (zero once passed).
    pub fn remaining(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.at.saturating_sub(self.clock.now_ms()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn awake_time_advances_and_never_goes_back() {
        let before = awake_millis();
        std::thread::sleep(std::time::Duration::from_millis(60));
        let after = awake_millis();
        assert!(after >= before + 40, "{before} -> {after}");
        assert!(after < before + 10_000, "{before} -> {after}");
    }
}
