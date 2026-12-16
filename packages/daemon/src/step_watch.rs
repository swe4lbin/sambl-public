//! A check step's own limits besides the whole check's deadline
//! (ADR-007): the no-output watchdog and the per-command limit. Both count
//! this PC's awake time (`AwakeClock`), like the deadline.
//!
//! check-350892 stopped advancing at Karma test 5542 of 10605 and ran on
//! for four hours until the connection broke, holding the shared host: a
//! command that prints nothing for long is stopped, and so is one that runs
//! past a limit of its own. Either way the step ends `Timeout` (the UI
//! shows "Timed out", as for a command stopped at the check's deadline)
//! and its detail names the last line it printed, so the hung test is
//! visible without opening the log.

use crate::awake::{AwakeClock, Deadline};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::Duration;

/// How long a check command may print nothing, by default.
pub(crate) const NO_OUTPUT_DEFAULT: Duration = Duration::from_secs(20 * 60);

/// Output lines kept for the log and the step's detail.
const TAIL_LINES: usize = 20;

/// A line kept is cut to this many bytes (a command that prints megabytes
/// without a newline must not grow the tail).
const LINE_MAX: usize = 2048;

/// The limits of one check step besides the whole check's deadline.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StepLimits {
    /// The command is stopped once it printed nothing for this long.
    pub no_output: Option<Duration>,
    /// The command is stopped once it ran this long, whatever the check's
    /// deadline (off by default: the deadline alone applies).
    pub command: Option<Duration>,
}

impl Default for StepLimits {
    fn default() -> Self {
        Self {
            no_output: Some(NO_OUTPUT_DEFAULT),
            command: None,
        }
    }
}

/// A limit of `minutes`, 0 = off.
fn minutes(minutes: u32) -> Option<Duration> {
    (minutes > 0).then(|| Duration::from_secs(u64::from(minutes) * 60))
}

impl StepLimits {
    /// From the testing settings' minutes, 0 = off.
    pub(crate) fn from_minutes(no_output: u32, command: u32) -> Self {
        Self {
            no_output: minutes(no_output),
            command: minutes(command),
        }
    }

    /// These limits with a command's own (`CheckCommand::limits`) on top.
    pub(crate) fn with_own(self, own: &sambl_wire::CommandLimits) -> Self {
        let limit = minutes;
        Self {
            no_output: own.no_output_minutes.map_or(self.no_output, limit),
            command: own.command_limit_minutes.map_or(self.command, limit),
        }
    }

    /// "no output 20 min, command limit off", for the check log.
    pub(crate) fn describe(&self) -> String {
        let text = |limit: Option<Duration>| match limit {
            Some(limit) => crate::setup::human(limit),
            None => "off".into(),
        };
        format!(
            "no output {}, command limit {}",
            text(self.no_output),
            text(self.command)
        )
    }
}

/// What a step's output readers share with its wait loop: when it last
/// printed, and its last lines.
pub(crate) struct Watch {
    clock: AwakeClock,
    /// Awake milliseconds of the last output (the step's start before any).
    heard_at: AtomicU64,
    tail: Mutex<Tail>,
}

impl Watch {
    pub(crate) fn new(clock: &AwakeClock) -> Self {
        Self {
            clock: clock.clone(),
            heard_at: AtomicU64::new(clock.now_ms()),
            tail: Mutex::new(Tail::default()),
        }
    }

    /// Output that is not the command's own (ssh's stderr): it still shows
    /// the step is alive.
    pub(crate) fn heard(&self) {
        self.heard_at
            .fetch_max(self.clock.now_ms(), Ordering::SeqCst);
    }

    /// The command's output.
    pub(crate) fn output(&self, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        self.heard();
        self.tail
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(bytes);
    }

    /// Awake time since the last output.
    pub(crate) fn silent_for(&self) -> Duration {
        Duration::from_millis(
            self.clock
                .now_ms()
                .saturating_sub(self.heard_at.load(Ordering::SeqCst)),
        )
    }

    /// The command's last output lines, escape sequences taken out, the
    /// line it was still printing last.
    pub(crate) fn last_lines(&self) -> Vec<String> {
        self.tail
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .lines()
    }
}

/// The last lines of a stream of bytes. A `\r` without `\n` starts the
/// line over, as a terminal shows it (progress counters).
#[derive(Default)]
struct Tail {
    lines: VecDeque<Vec<u8>>,
    current: Vec<u8>,
    carriage: bool,
}

impl Tail {
    fn push(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            match byte {
                b'\n' => {
                    self.carriage = false;
                    let line = std::mem::take(&mut self.current);
                    if self.lines.len() == TAIL_LINES {
                        self.lines.pop_front();
                    }
                    self.lines.push_back(line);
                }
                b'\r' => self.carriage = true,
                byte => {
                    if std::mem::take(&mut self.carriage) {
                        self.current.clear();
                    }
                    if self.current.len() < LINE_MAX {
                        self.current.push(byte);
                    }
                }
            }
        }
    }

    fn lines(&self) -> Vec<String> {
        let mut lines: Vec<String> = self
            .lines
            .iter()
            .chain((!self.current.is_empty()).then_some(&self.current))
            .map(|line| plain(&String::from_utf8_lossy(line)))
            .collect();
        let extra = lines.len().saturating_sub(TAIL_LINES);
        lines.drain(..extra);
        lines
    }
}

/// `text` without terminal escape sequences (colors, cursor moves) and
/// other control characters, trailing blanks trimmed.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.next_if_eq(&'[').is_some() {
                // CSI: parameters up to a final byte in @..~.
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else if c == '\t' || !c.is_control() {
            out.push(c);
        }
    }
    out.trim_end().to_string()
}

/// The limits running for one step: the earlier of the check's deadline
/// and its own command limit, and the no-output watchdog.
pub(crate) struct Running<'a> {
    check: &'a Deadline,
    /// Its deadline, its length, and whether it comes before the check's.
    command: Option<(Deadline, Duration, bool)>,
    no_output: Option<Duration>,
}

impl<'a> Running<'a> {
    pub(crate) fn start(limits: &StepLimits, clock: &AwakeClock, check: &'a Deadline) -> Self {
        Self {
            check,
            command: limits
                .command
                .map(|limit| (clock.deadline(limit), limit, limit < check.remaining())),
            no_output: limits.no_output,
        }
    }

    /// Awake time left until the earlier limit: what the runner on the host
    /// enforces on its own (plus a minute).
    pub(crate) fn remaining(&self) -> Duration {
        let check = self.check.remaining();
        match &self.command {
            Some((deadline, ..)) => check.min(deadline.remaining()),
            None => check,
        }
    }

    /// Why the step must stop now, if it must: `timed_out` is the check
    /// deadline's own text.
    pub(crate) fn passed(
        &self,
        watch: &Watch,
        command: &str,
        timed_out: &dyn Fn() -> String,
    ) -> Option<String> {
        let own = self
            .command
            .as_ref()
            .filter(|(deadline, ..)| deadline.passed());
        let check = self.check.passed();
        match own {
            // Both passed (the clock jumped): the one that came first.
            Some((_, limit, first)) if *first || !check => Some(format!(
                "{} ran past its {} limit",
                short(command),
                crate::setup::human(*limit)
            )),
            _ if check => Some(timed_out()),
            _ => self
                .no_output
                .filter(|limit| watch.silent_for() >= *limit)
                .map(|limit| {
                    format!(
                        "no output for {} in {}",
                        crate::setup::human(limit),
                        short(command)
                    )
                }),
        }
    }
}

/// `command` cut to fit a phone line.
pub(crate) fn short(command: &str) -> String {
    const MAX: usize = 60;
    let command = command.split_whitespace().collect::<Vec<_>>().join(" ");
    if command.chars().count() <= MAX {
        command
    } else {
        let cut: String = command.chars().take(MAX - 1).collect();
        format!("{}…", cut.trim_end())
    }
}

/// What goes into the log after a step a limit stopped: the command's
/// last output lines as they were when it was stopped.
pub(crate) fn stopped_tail(lines: &[String]) -> String {
    let mut tail = String::from("\n# last output before it was stopped:\n");
    for line in lines {
        tail.push_str(&format!("# | {line}\n"));
    }
    if lines.is_empty() {
        tail.push_str("# (none)\n");
    }
    tail
}

/// `detail` with the last non-empty line the command printed, cut short.
pub(crate) fn with_last_line(detail: String, lines: &[String]) -> String {
    const MAX: usize = 160;
    match lines
        .iter()
        .rev()
        .map(|line| line.trim())
        .find(|line| !line.is_empty())
    {
        Some(line) => {
            let line = if line.chars().count() <= MAX {
                line.to_string()
            } else {
                let cut: String = line.chars().take(MAX - 1).collect();
                format!("{cut}…")
            };
            format!("{detail}; last output: {line}")
        }
        None => format!("{detail}; it printed nothing"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn manual() -> (AwakeClock, Arc<AtomicU64>) {
        let now = Arc::new(AtomicU64::new(5_000));
        let clock = {
            let now = Arc::clone(&now);
            AwakeClock::fake(move || now.load(Ordering::SeqCst))
        };
        (clock, now)
    }

    #[test]
    fn the_tail_keeps_the_last_lines_as_a_terminal_shows_them() {
        let mut tail = Tail::default();
        for n in 0..30 {
            tail.push(format!("line {n}\n").as_bytes());
        }
        tail.push(b"\x1b[32mExecuted 1 of 9\r\x1b[32mExecuted 2 of 9\x1b[0m\r");
        tail.push(b"Executed 3 of 9");
        let lines = tail.lines();
        assert_eq!(lines.len(), TAIL_LINES);
        assert_eq!(lines[0], "line 11");
        assert_eq!(lines.last().unwrap(), "Executed 3 of 9");
        tail.push(b" (skipped 1)\r\n\n");
        let lines = tail.lines();
        assert_eq!(lines[TAIL_LINES - 2], "Executed 3 of 9 (skipped 1)");
        assert_eq!(lines[TAIL_LINES - 1], "");
        assert_eq!(
            with_last_line("stopped".into(), &lines),
            "stopped; last output: Executed 3 of 9 (skipped 1)"
        );
        assert_eq!(
            with_last_line("stopped".into(), &[]),
            "stopped; it printed nothing"
        );
    }

    #[test]
    fn the_watchdog_counts_awake_time_since_the_last_output() {
        let (clock, now) = manual();
        let check = clock.deadline(Duration::from_secs(3600));
        let limits = StepLimits {
            no_output: Some(Duration::from_secs(60)),
            command: None,
        };
        let running = Running::start(&limits, &clock, &check);
        let watch = Watch::new(&clock);
        let timed_out = || "timed out".to_string();
        now.fetch_add(59_000, Ordering::SeqCst);
        assert_eq!(running.passed(&watch, "ng test", &timed_out), None);
        watch.output(b"x");
        now.fetch_add(59_000, Ordering::SeqCst);
        assert_eq!(running.passed(&watch, "ng test", &timed_out), None);
        watch.heard();
        now.fetch_add(60_000, Ordering::SeqCst);
        assert_eq!(
            running.passed(&watch, "ng test", &timed_out).as_deref(),
            Some("no output for 1 min in ng test")
        );
        assert_eq!(running.remaining(), Duration::from_secs(3600 - 178));
    }

    #[test]
    fn the_earlier_of_the_command_limit_and_the_check_deadline_applies() {
        let (clock, now) = manual();
        let check = clock.deadline(Duration::from_secs(600));
        let timed_out = || "timed out after 10 min".to_string();
        let watch = Watch::new(&clock);
        let own = StepLimits {
            no_output: None,
            command: Some(Duration::from_secs(120)),
        };
        let running = Running::start(&own, &clock, &check);
        assert_eq!(running.remaining(), Duration::from_secs(120));
        now.fetch_add(119_000, Ordering::SeqCst);
        assert_eq!(running.passed(&watch, "npm test", &timed_out), None);
        // The clock jumps past both: the command limit came first.
        now.fetch_add(3_600_000, Ordering::SeqCst);
        assert_eq!(
            running.passed(&watch, "npm test", &timed_out).as_deref(),
            Some("npm test ran past its 2 min limit")
        );

        let late = StepLimits {
            no_output: None,
            command: Some(Duration::from_secs(3600)),
        };
        let check = clock.deadline(Duration::from_secs(600));
        let running = Running::start(&late, &clock, &check);
        assert_eq!(running.remaining(), Duration::from_secs(600));
        now.fetch_add(7_200_000, Ordering::SeqCst);
        assert_eq!(
            running.passed(&watch, "npm test", &timed_out).as_deref(),
            Some("timed out after 10 min")
        );
    }

    #[test]
    fn a_commands_own_limits_beat_the_settings_and_zero_is_off() {
        let settings = StepLimits::from_minutes(20, 0);
        assert_eq!(settings, StepLimits::default());
        assert_eq!(settings.describe(), "no output 20 min, command limit off");
        let own = sambl_wire::CommandLimits {
            no_output_minutes: Some(5),
            command_limit_minutes: None,
        };
        assert_eq!(
            settings.with_own(&own),
            StepLimits {
                no_output: Some(Duration::from_secs(300)),
                command: None,
            }
        );
        let off = sambl_wire::CommandLimits {
            no_output_minutes: Some(0),
            command_limit_minutes: Some(60),
        };
        assert_eq!(
            StepLimits::from_minutes(20, 90).with_own(&off),
            StepLimits {
                no_output: None,
                command: Some(Duration::from_secs(3600)),
            }
        );
        assert_eq!(
            settings.with_own(&sambl_wire::CommandLimits::default()),
            settings
        );
    }

    #[test]
    fn long_commands_are_cut_for_a_phone_line() {
        assert_eq!(
            short("  npx   ng test\n --watch=false "),
            "npx ng test --watch=false"
        );
        let long = format!("cd /d C:\\x && {}", "y".repeat(100));
        let cut = short(&long);
        assert_eq!(cut.chars().count(), 60);
        assert!(cut.ends_with('…'));
    }
}
