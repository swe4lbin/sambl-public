//! The Windows kernel token leak warning (docs/daemon-ops.md, "Kernel token
//! leak"; docs/investigations/oom-2026-12-04.md). Child processes started by
//! Git for Windows' launcher or by MSYS programs leave access tokens in the
//! kernel's paged pool, and only a restart of Windows frees them: on
//! 2026-12-04 two million of them held 5-6 GiB and the daemon ran out of
//! memory.
//!
//! The maintenance thread reads the `Toke` pool tag every [`READ_EVERY`] of
//! awake time, outside the daemon lock (`sambl_natives::token_leak::read`),
//! and hands the reading to [`Daemon::apply_token_leak`], which keeps it for
//! the memory figures and, past `token_leak_warn_tokens`, raises one
//! `token-leak` brief for the user: "reboot soon". It warns again only
//! after [`TOKEN_LEAK_WARN_STEP`] more tokens, or after the count fell
//! below the threshold (a restart of Windows), which also withdraws an
//! open brief. The count it last warned at is kept in `journal_meta`, so a
//! daemon restart does not warn again.

use crate::memory::size;
use crate::{Daemon, DaemonError};
use sambl_natives::token_leak::TokenLeak;
use sambl_wire::*;
use std::time::Duration;

/// How often the maintenance thread reads the token counters (awake time).
pub(crate) const READ_EVERY: Duration = Duration::from_secs(5 * 60);

/// `journal_meta` key of the last warning ([`Warned`], JSON).
const WARNED_KEY: &str = "token_leak_warned";

/// The doc the brief links to.
const DOC: &str = "docs/investigations/oom-2026-12-04.md";

/// Test daemons (`test_mode`) read this many leaked tokens instead of the
/// machine's, and nothing without it, so e2e daemons on a leaking PC raise
/// no brief of their own.
pub const TEST_LEAKED_TOKENS_ENV: &str = "SAMBL_TEST_LEAKED_TOKENS";

/// Read the token leak now: the machine's, or in test mode
/// [`TEST_LEAKED_TOKENS_ENV`]'s (2.8 KB of pool per token, as measured).
/// Never under the daemon lock.
pub(crate) fn read_now() -> Option<TokenLeak> {
    if crate::test_mode::active() {
        let tokens: u64 = std::env::var(TEST_LEAKED_TOKENS_ENV)
            .ok()?
            .trim()
            .parse()
            .ok()?;
        return Some(TokenLeak {
            tokens,
            token_bytes: tokens.saturating_mul(1_000),
            companion_bytes: tokens.saturating_mul(1_800),
        });
    }
    sambl_natives::token_leak::read()
}

/// The reading the daemon keeps, and when it was taken.
#[derive(Default)]
pub(crate) struct TokenLeakWatch {
    /// Awake ms (`CheckRunner::awake`) of the last reading.
    read_at: Option<u64>,
    /// The latest reading; `None` off Windows or before the first.
    pub(crate) latest: Option<TokenLeak>,
}

/// The last warning, kept across daemon restarts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct Warned {
    /// Leaked tokens when it warned.
    tokens: u64,
    /// The brief it raised.
    brief_id: Option<String>,
}

/// What a reading does to the warning.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Step {
    /// Nothing changes.
    Keep,
    /// Raise a brief (replacing an open earlier one).
    Warn,
    /// Forget the warning and withdraw its brief: back below the threshold
    /// (a restart of Windows freed the tokens), or the warning is off.
    Clear,
}

/// What `tokens` leaked does with `threshold` (0 = off), given the count
/// the last warning was raised at (pure, for tests).
pub(crate) fn step(tokens: u64, threshold: u64, warned_at: Option<u64>) -> Step {
    if threshold == 0 || tokens < threshold {
        return if warned_at.is_some() {
            Step::Clear
        } else {
            Step::Keep
        };
    }
    match warned_at {
        None => Step::Warn,
        Some(at) if tokens >= at.saturating_add(TOKEN_LEAK_WARN_STEP) => Step::Warn,
        Some(_) => Step::Keep,
    }
}

/// `n` with thousands separators: 1,612,345.
pub(crate) fn grouped(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, digit) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

/// The brief's title.
pub(crate) fn brief_title(leak: &TokenLeak) -> String {
    format!(
        "Windows kernel memory is leaking ({} tokens, ~{}): reboot soon",
        grouped(leak.tokens),
        size(leak.bytes())
    )
}

/// The brief's text.
pub(crate) fn brief_body(leak: &TokenLeak, threshold: u64) -> String {
    format!(
        "Child processes started by Git for Windows' launcher or by MSYS programs (Git Bash) leave an access token behind in the Windows kernel's paged pool (pool tag `Toke`). {} leaked tokens and their companion tags hold about {} of it now, and every such start adds more.\n\n\
         Only a restart of Windows frees them. On 2026-12-04, 2 million leaked tokens held 5-6 GiB and the Sambl daemon ran out of memory.\n\n\
         Sambl warns again after {} more, or after a restart once the count passes {} again (setting `token_leak_warn_tokens`, 0 = off). Background: {DOC}",
        grouped(leak.tokens),
        size(leak.bytes()),
        grouped(TOKEN_LEAK_WARN_STEP),
        grouped(threshold),
    )
}

impl Daemon {
    /// Whether the token counters are due to be read again (maintenance
    /// thread, every round; the read itself runs outside the lock).
    pub(crate) fn token_leak_read_due(&mut self) -> bool {
        let now = self.checks.awake.now_ms();
        let due = self
            .memory
            .token_leak
            .read_at
            .is_none_or(|at| now.saturating_sub(at) >= READ_EVERY.as_millis() as u64);
        if due {
            self.memory.token_leak.read_at = Some(now);
        }
        due
    }

    /// The latest reading of the token leak.
    pub(crate) fn token_leak(&self) -> Option<TokenLeak> {
        self.memory.token_leak.latest
    }

    /// `token_leak_warn_tokens` in effect (0 = off).
    pub(crate) fn token_leak_threshold(&self) -> Result<u64, DaemonError> {
        Ok(self
            .journal
            .global_settings()?
            .token_leak_warn_tokens
            .unwrap_or(DEFAULT_TOKEN_LEAK_WARN_TOKENS))
    }

    fn token_leak_warned(&self) -> Result<Option<Warned>, DaemonError> {
        Ok(self
            .journal
            .meta(WARNED_KEY)?
            .and_then(|json| serde_json::from_str(&json).ok()))
    }

    /// Keep a reading and raise, keep or withdraw the `token-leak` brief.
    /// `None` (off Windows, or the read failed) changes nothing.
    pub(crate) fn apply_token_leak(
        &mut self,
        reading: Option<TokenLeak>,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(leak) = reading else {
            return Ok(Vec::new());
        };
        self.memory.token_leak.latest = Some(leak);
        let threshold = self.token_leak_threshold()?;
        let warned = self.token_leak_warned()?;
        let mut seqs = Vec::new();
        match step(leak.tokens, threshold, warned.as_ref().map(|w| w.tokens)) {
            Step::Keep => {}
            Step::Clear => {
                let reason = if threshold == 0 {
                    "the kernel token leak warning is off".to_string()
                } else {
                    format!(
                        "leaked kernel tokens are down to {} (Windows restarted)",
                        grouped(leak.tokens)
                    )
                };
                tracing::info!(tokens = leak.tokens, threshold, "{reason}");
                if let Some(id) = warned.and_then(|warned| warned.brief_id) {
                    seqs.extend(self.withdraw_open_brief(&id, reason)?);
                }
                self.journal.set_meta(WARNED_KEY, None)?;
            }
            Step::Warn => {
                let Some(run_id) = self.machine_brief_run()? else {
                    tracing::warn!(
                        tokens = leak.tokens,
                        bytes = leak.bytes(),
                        "Windows kernel tokens are leaking past the warning threshold, but there is no plan to brief in yet"
                    );
                    return Ok(seqs);
                };
                if let Some(id) = warned.and_then(|warned| warned.brief_id) {
                    seqs.extend(self.withdraw_open_brief(
                        &id,
                        "a newer token leak warning replaces it".into(),
                    )?);
                }
                tracing::warn!(
                    tokens = leak.tokens,
                    bytes = leak.bytes(),
                    threshold,
                    "Windows kernel tokens are leaking: raising the reboot-soon brief"
                );
                let (brief_id, raised) = self.create_brief(
                    crate::briefs::NewBrief {
                        permission: None,
                        run_id,
                        from: BRIEF_FROM_DAEMON.into(),
                        attempt_id: None,
                        stage_id: None,
                        to: Some(BriefTarget::User),
                        urgency: BriefUrgency::Soon,
                        title: brief_title(&leak),
                        blocks: vec![BriefBlock::Markdown {
                            text: brief_body(&leak, threshold),
                        }],
                        answer_spec: None,
                        default_answer: None,
                        timeout_secs: None,
                        needs_desk: false,
                        kind: Some(BRIEF_KIND_TOKEN_LEAK.into()),
                        actions: Vec::new(),
                    },
                    None,
                )?;
                seqs.extend(raised);
                let warned = Warned {
                    tokens: leak.tokens,
                    brief_id: Some(brief_id),
                };
                self.journal.set_meta(
                    WARNED_KEY,
                    Some(&serde_json::to_string(&warned).unwrap_or_default()),
                )?;
            }
        }
        Ok(seqs)
    }

    /// Withdraw `id` if it is still open (answered or dismissed ones stay).
    fn withdraw_open_brief(&mut self, id: &str, reason: String) -> Result<Vec<u64>, DaemonError> {
        let open = self
            .journal
            .brief(id)?
            .is_some_and(|brief| brief.status == BriefStatus::Open);
        if !open {
            return Ok(Vec::new());
        }
        self.withdraw_brief(id, Some(reason))
    }

    /// The run a machine-wide brief goes in: the Coordinator's of the
    /// newest live plan's workspace, else that plan's own.
    pub(crate) fn machine_brief_run(&self) -> Result<Option<RunId>, DaemonError> {
        let runs = self.journal.runs()?;
        let Some(run) = runs.iter().rev().find(|run| !run.archived) else {
            return Ok(None);
        };
        let coordinator =
            crate::role_panes::role_run_id(&workspace_key(&run.root, &run.id), COORDINATOR_ROLE);
        Ok(Some(if self.role_of_run(&coordinator).is_some() {
            coordinator
        } else {
            run.id.clone()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::awake::AwakeClock;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    const M: u64 = 1_000_000;

    fn leak(tokens: u64) -> Option<TokenLeak> {
        Some(TokenLeak {
            tokens,
            // About 2.8 KB per token with its companions, as measured.
            token_bytes: tokens * 1_000,
            companion_bytes: tokens * 1_800,
        })
    }

    #[test]
    fn the_step_warns_once_per_crossing_and_again_after_another_half_million() {
        let t = 1_500_000;
        assert_eq!(step(M, t, None), Step::Keep, "below");
        assert_eq!(step(t, t, None), Step::Warn, "crossing");
        assert_eq!(step(1_999_999, t, Some(t)), Step::Keep, "no repeat");
        assert_eq!(step(2 * M, t, Some(t)), Step::Warn, "+500k");
        assert_eq!(step(200_000, t, Some(2 * M)), Step::Clear, "rebooted");
        assert_eq!(step(200_000, t, None), Step::Keep);
        assert_eq!(step(5 * M, 0, None), Step::Keep, "off");
        assert_eq!(step(5 * M, 0, Some(t)), Step::Clear, "turned off");
    }

    #[test]
    fn counts_read_with_thousands_separators() {
        assert_eq!(grouped(0), "0");
        assert_eq!(grouped(999), "999");
        assert_eq!(grouped(1_000), "1,000");
        assert_eq!(grouped(1_612_345), "1,612,345");
        let title = brief_title(&leak(1_612_345).unwrap());
        assert_eq!(
            title,
            "Windows kernel memory is leaking (1,612,345 tokens, ~4.2 GiB): reboot soon"
        );
    }

    #[test]
    fn the_reading_is_due_every_five_awake_minutes() {
        let dir = crate::checks_tests::Dir::new("token-leak-due");
        let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let now = Arc::clone(&clock);
        daemon.checks.awake = AwakeClock::fake(move || now.load(Ordering::SeqCst));
        assert!(daemon.token_leak_read_due(), "the first round reads");
        assert!(!daemon.token_leak_read_due());
        clock.fetch_add(READ_EVERY.as_millis() as u64 - 1, Ordering::SeqCst);
        assert!(!daemon.token_leak_read_due());
        clock.fetch_add(1, Ordering::SeqCst);
        assert!(daemon.token_leak_read_due());
    }

    #[test]
    fn the_brief_is_raised_once_per_crossing_and_survives_a_restart() {
        let dir = crate::checks_tests::Dir::new("token-leak-brief");
        let root = dir.0.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let journal = dir.0.join("journal.db");
        let mut daemon = Daemon::open(&journal).unwrap();
        crate::checks_tests::plan(&mut daemon, &root, TestingSettings::default());
        let open = |daemon: &Daemon| daemon.open_daemon_briefs(BRIEF_KIND_TOKEN_LEAK).unwrap();
        let ids = |briefs: &[Brief]| briefs.iter().map(|b| b.id.clone()).collect::<Vec<_>>();

        // No reading (off Windows): nothing.
        daemon.apply_token_leak(None).unwrap();
        assert!(daemon.token_leak().is_none());
        // Below the default threshold: kept, no brief.
        daemon.apply_token_leak(leak(M)).unwrap();
        assert_eq!(daemon.token_leak().unwrap().tokens, M);
        assert!(open(&daemon).is_empty());

        // Crossing: one brief, for the user.
        daemon.apply_token_leak(leak(1_600_000)).unwrap();
        let first = open(&daemon);
        assert_eq!(first.len(), 1);
        assert_eq!(first[0].to, BriefTarget::User);
        assert_eq!(first[0].urgency, BriefUrgency::Soon);
        assert!(
            first[0].title.contains("1,600,000 tokens"),
            "{}",
            first[0].title
        );
        let BriefBlock::Markdown { text } = &first[0].blocks[0] else {
            panic!("{:?}", first[0].blocks);
        };
        assert!(
            text.contains("Only a restart of Windows frees them"),
            "{text}"
        );
        assert!(text.contains(DOC), "{text}");

        // Still above, growing less than 500k: no repeat.
        daemon.apply_token_leak(leak(2_000_000)).unwrap();
        assert_eq!(ids(&open(&daemon)), ids(&first));

        // A restart of the daemon keeps the state: no new brief.
        drop(daemon);
        let mut daemon = Daemon::open(&journal).unwrap();
        daemon.apply_token_leak(leak(2_050_000)).unwrap();
        assert_eq!(ids(&open(&daemon)), ids(&first));

        // Another 500k past the last warning: a new brief replaces it.
        daemon.apply_token_leak(leak(2_100_000)).unwrap();
        let second = open(&daemon);
        assert_eq!(second.len(), 1);
        assert_ne!(second[0].id, first[0].id);
        assert!(second[0].title.contains("2,100,000 tokens"));
        let old = daemon.journal.brief(&first[0].id).unwrap().unwrap();
        assert_eq!(old.status, BriefStatus::Withdrawn);

        // Windows restarted: the open brief goes.
        daemon.apply_token_leak(leak(30_000)).unwrap();
        assert!(open(&daemon).is_empty());
        let gone = daemon.journal.brief(&second[0].id).unwrap().unwrap();
        assert_eq!(gone.status, BriefStatus::Withdrawn);

        // And crossing again warns again.
        daemon.apply_token_leak(leak(1_500_000)).unwrap();
        assert_eq!(open(&daemon).len(), 1);
    }

    #[test]
    fn a_zero_threshold_never_warns_and_a_lower_one_warns_sooner() {
        let dir = crate::checks_tests::Dir::new("token-leak-setting");
        let root = dir.0.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
        crate::checks_tests::plan(&mut daemon, &root, TestingSettings::default());
        let set = |daemon: &mut Daemon, tokens: u64| {
            let mut settings = daemon.journal.global_settings().unwrap();
            settings.token_leak_warn_tokens = Some(tokens);
            daemon.execute(Command::SettingsSet { settings }).unwrap();
        };
        let open = |daemon: &Daemon| daemon.open_daemon_briefs(BRIEF_KIND_TOKEN_LEAK).unwrap();
        set(&mut daemon, 0);
        daemon.apply_token_leak(leak(9 * M)).unwrap();
        assert!(open(&daemon).is_empty());
        set(&mut daemon, 100_000);
        daemon.apply_token_leak(leak(200_000)).unwrap();
        assert_eq!(open(&daemon).len(), 1);
        // Turned off: the open brief goes too.
        set(&mut daemon, 0);
        daemon.apply_token_leak(leak(200_000)).unwrap();
        assert!(open(&daemon).is_empty());
    }

    #[test]
    fn the_memory_figures_carry_the_latest_reading() {
        let dir = crate::checks_tests::Dir::new("token-leak-figures");
        let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
        let limits = daemon.memory_limits().unwrap();
        assert_eq!(limits.leaked_tokens, None);
        daemon.apply_token_leak(leak(M)).unwrap();
        let limits = daemon.memory_limits().unwrap();
        assert_eq!(limits.leaked_tokens, Some(M));
        assert_eq!(limits.leaked_token_bytes, Some(2_800 * M));
        assert_eq!(limits.token_leak_warn, Some(DEFAULT_TOKEN_LEAK_WARN_TOKENS));
    }
}
