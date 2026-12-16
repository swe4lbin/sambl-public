//! The `memory-wait` brief: heavy work (a check, a setup command, a
//! worker's start) waits for memory in its queue without telling anyone
//! (`memory::admit`), and only a wait of `memory_wait_brief_minutes`
//! (default 45, awake time) without a break raises one brief for all
//! plans, to the user: what waits, the free commit and the floors, the
//! agent panes by commit with their idle minutes, the biggest processes
//! outside Sambl, and the kernel's paged pool when it is large. "Sleep idle
//! panes now" puts panes idle 5 minutes or more to sleep (never workers or
//! keep-awake roles); "Keep waiting" (or any other end of the brief)
//! snoozes it for one more period. It is withdrawn once nothing waits
//! (docs/investigations/oom-2026-12-04.md, "Stage 3").

use crate::memory::{size, wait_brief_due, Held, HELD_STALE};
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::time::Duration;

/// Panes idle this long are put to sleep by "Sleep idle panes now".
pub(crate) const SLEEP_IDLE_AFTER: Duration = Duration::from_secs(5 * 60);

/// Kernel paged pool above this is named in the brief.
const PAGED_POOL_NAMED: u64 = 4 << 30;

/// Most lines of each list in the brief.
const LIST_MAX: usize = 8;

/// The brief's state (in memory only: a restart starts the count again).
#[derive(Default)]
pub(crate) struct WaitBrief {
    /// The open brief raised for the current wait.
    raised: Option<String>,
    /// Awake ms until which no new brief is raised ("Keep waiting").
    snoozed_until: Option<u64>,
    /// An open brief of an earlier daemon was looked for.
    looked: bool,
}

/// What the brief lists, gathered under the lock.
#[derive(Clone)]
pub(crate) struct WaitFacts {
    pub waiting: Vec<Held>,
    pub status: Option<sambl_natives::memory::MemoryStatus>,
    /// What the page file can still add, counted as the gates count it
    /// (`crate::pagefile`).
    pub growth: crate::pagefile::Growth,
    pub floors: crate::memory::Floors,
    /// Live agent panes: (pane, plan title, commit, idle minutes).
    pub panes: Vec<(String, String, u64, u64)>,
    pub outside: Vec<sambl_natives::memory::ProcessCommit>,
    pub paged_pool: Option<u64>,
}

/// The brief's text, from `facts` (pure, for tests).
pub(crate) fn wait_body(facts: &WaitFacts, now: u64) -> String {
    let mut text = String::from("Heavy work waits for memory:\n");
    for held in facts.waiting.iter().take(LIST_MAX) {
        let minutes = now.saturating_sub(held.since) / 60_000;
        text.push_str(&format!(
            "- {} for {minutes} min: {}\n",
            held.what, held.reason
        ));
    }
    if facts.waiting.len() > LIST_MAX {
        text.push_str(&format!("- and {} more\n", facts.waiting.len() - LIST_MAX));
    }
    if let Some(status) = &facts.status {
        text.push_str(&format!(
            "\nFree commit: {} of {}{}. Heavy work starts above {} free (agents keep {}, the daemon {}).\n",
            size(status.commit_free),
            size(status.commit_limit),
            crate::pagefile::growth_text(facts.growth.bytes, facts.growth.disk_free),
            size(facts.floors.heavy()),
            size(facts.floors.agents),
            size(facts.floors.daemon)
        ));
    }
    if !facts.panes.is_empty() {
        text.push_str("\nAgent panes by commit:\n");
        for (pane, plan, commit, idle) in facts.panes.iter().take(LIST_MAX) {
            text.push_str(&format!(
                "- {pane} ({plan}): {}, idle {idle} min\n",
                size(*commit)
            ));
        }
    }
    if !facts.outside.is_empty() {
        text.push_str("\nBiggest processes outside Sambl:\n");
        for process in &facts.outside {
            text.push_str(&format!(
                "- {} (pid {}): {}\n",
                process.image,
                process.pid,
                size(process.commit)
            ));
        }
    }
    if let Some(pool) = facts.paged_pool.filter(|pool| *pool > PAGED_POOL_NAMED) {
        text.push_str(&format!(
            "\nThe kernel's paged pool holds {} (a driver leak, most likely): a restart of Windows frees about {}.\n",
            size(pool),
            size(pool.saturating_sub(1 << 30))
        ));
    }
    text.push_str(&format!(
        "\nSleep idle panes now: panes idle {} min or more go to sleep (never workers or keep-awake roles); they wake again on their next message. Keep waiting: asked again after another period. Work that fits starts by itself either way.",
        SLEEP_IDLE_AFTER.as_secs() / 60
    ));
    text
}

impl Daemon {
    /// The period `memory_wait_brief_minutes` gives (zero = never).
    fn wait_brief_after(&self) -> Result<Duration, DaemonError> {
        let minutes = self
            .journal
            .global_settings()?
            .memory_wait_brief_minutes
            .unwrap_or(DEFAULT_MEMORY_WAIT_BRIEF_MINUTES);
        Ok(Duration::from_secs(u64::from(minutes) * 60))
    }

    /// Raise the `memory-wait` brief once heavy work waited long enough,
    /// withdraw it once nothing waits (maintenance thread, every round:
    /// cheap while nothing waits).
    pub(crate) fn sync_memory_wait_brief(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.checks.awake.now_ms();
        let stale = HELD_STALE.as_millis() as u64;
        self.memory
            .held
            .retain(|_, held| now.saturating_sub(held.seen) < stale);
        if !self.memory.wait_brief.looked {
            self.memory.wait_brief.looked = true;
            self.memory.wait_brief.raised = self
                .open_daemon_briefs(BRIEF_KIND_MEMORY_WAIT)?
                .into_iter()
                .next()
                .map(|brief| brief.id);
        }
        let mut seqs = Vec::new();
        // Ended some other way (answered, dismissed): one more period.
        if let Some(id) = self.memory.wait_brief.raised.clone() {
            let open = self
                .journal
                .brief(&id)?
                .is_some_and(|brief| brief.status == BriefStatus::Open);
            if !open {
                self.memory.wait_brief.raised = None;
                let after = self.wait_brief_after()?.as_millis() as u64;
                self.memory.wait_brief.snoozed_until = Some(now.saturating_add(after));
            }
        }
        if self.memory.held.is_empty() {
            self.memory.wait_brief.snoozed_until = None;
            if let Some(id) = self.memory.wait_brief.raised.take() {
                seqs.extend(self.withdraw_brief(&id, Some("nothing waits for memory now".into()))?);
            }
            return Ok(seqs);
        }
        let Some(oldest) = self
            .memory
            .held
            .values()
            .min_by_key(|held| held.since)
            .cloned()
        else {
            return Ok(seqs);
        };
        let briefed = self.memory.wait_brief.raised.is_some()
            || self
                .memory
                .wait_brief
                .snoozed_until
                .is_some_and(|until| now < until);
        let waited = Duration::from_millis(now.saturating_sub(oldest.since));
        if !wait_brief_due(waited, self.wait_brief_after()?, briefed) {
            return Ok(seqs);
        }
        let facts = self.wait_facts()?;
        let body = wait_body(&facts, now);
        tracing::warn!(
            waiting = facts.waiting.len(),
            minutes = waited.as_secs() / 60,
            memory = %self.memory.state(),
            "heavy work waited long for memory: raising the memory-wait brief"
        );
        let action = |id: &str, label: &str, recommended: bool| BriefAction {
            id: id.into(),
            label: label.into(),
            command: None,
            recommended,
        };
        let (brief_id, raised) = self.create_brief(
            crate::briefs::NewBrief {
                permission: None,
                run_id: oldest.run_id.clone(),
                from: BRIEF_FROM_DAEMON.into(),
                attempt_id: None,
                stage_id: None,
                to: Some(BriefTarget::User),
                urgency: BriefUrgency::Soon,
                title: format!(
                    "{} {} waited {} min for memory: sleep idle panes?",
                    facts.waiting.len(),
                    if facts.waiting.len() == 1 {
                        "start has"
                    } else {
                        "starts have"
                    },
                    waited.as_secs() / 60
                ),
                blocks: vec![BriefBlock::Markdown { text: body }],
                answer_spec: Some(BriefAnswerKind::Action),
                default_answer: None,
                timeout_secs: None,
                needs_desk: false,
                kind: Some(BRIEF_KIND_MEMORY_WAIT.into()),
                actions: vec![
                    action("sleep-idle", "Sleep idle panes now", true),
                    action("keep-waiting", "Keep waiting", false),
                ],
            },
            None,
        )?;
        self.memory.wait_brief.raised = Some(brief_id);
        seqs.extend(raised);
        Ok(seqs)
    }

    /// What the brief lists, now.
    fn wait_facts(&self) -> Result<WaitFacts, DaemonError> {
        let mut waiting: Vec<Held> = self.memory.held.values().cloned().collect();
        waiting.sort_by_key(|held| held.since);
        let status = self.memory.machine_status_now();
        let floors = self.current_floors()?;
        let global = self.journal.global_settings()?;
        let growth = status.map_or_else(Default::default, |status| {
            let headroom = self.commit_headroom(&global, &status);
            crate::pagefile::Growth {
                bytes: headroom.growth,
                disk_free: headroom.disk_free,
            }
        });
        let runs = self.journal.runs()?;
        let agents = self.journal.agents()?;
        let now = self.now();
        let mut panes: Vec<(String, String, u64, u64)> = self
            .memory
            .agent_commits()
            .into_iter()
            .filter_map(|(agent_id, commit)| {
                let agent = agents.iter().find(|agent| agent.id.0 == agent_id)?;
                let plan = runs
                    .iter()
                    .find(|run| run.id == agent.run_id)
                    .map(|run| run.title.trim().to_string())
                    .filter(|title| !title.is_empty())
                    .unwrap_or_else(|| agent.run_id.0.clone());
                let idle = self.pane_idle_ms(&agent.pane_id, &agent.id, now) / 60_000;
                Some((agent.pane_id.0.clone(), plan, commit, idle))
            })
            .collect();
        panes.sort_by_key(|pane| std::cmp::Reverse(pane.2));
        let outside = sambl_natives::memory::biggest_processes(5, |pid| {
            pid == std::process::id() || self.memory.in_budget(pid)
        });
        Ok(WaitFacts {
            waiting,
            status,
            growth,
            floors,
            panes,
            outside,
            paged_pool: sambl_natives::memory::kernel_paged_pool(),
        })
    }

    /// What answering the `memory-wait` brief does: "sleep-idle" puts the
    /// idle panes to sleep. Either answer snoozes it (the next sync sees
    /// it closed).
    pub(crate) fn answer_memory_wait(
        &mut self,
        action: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        if action != Some("sleep-idle") {
            return Ok(Vec::new());
        }
        let (seqs, slept) = self.sleep_idle_panes_now(SLEEP_IDLE_AFTER.as_millis() as u64)?;
        tracing::info!(slept, "memory-wait brief: idle panes put to sleep");
        Ok(seqs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::awake::AwakeClock;
    use crate::memory::{Floors, FreeMemory};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    const MINUTE: u64 = 60_000;

    #[test]
    fn the_brief_lists_what_waits_the_memory_the_panes_and_the_pool() {
        let gib = 1u64 << 30;
        let facts = WaitFacts {
            waiting: vec![Held {
                what: "check-12 (a check) of plan \"Shop\" (run-7)".into(),
                run_id: RunId("run-7".into()),
                reason: "waiting: memory, 2.0 GiB free".into(),
                since: 0,
                seen: 50 * MINUTE,
                fits_since: None,
                settle: 0,
            }],
            status: Some(sambl_natives::memory::MemoryStatus {
                total_ram: 14 * gib,
                commit_limit: 36 * gib,
                commit_free: 2 * gib,
                ram_free: gib,
            }),
            growth: Default::default(),
            floors: Floors {
                daemon: 1536 << 20,
                agents: 1792 << 20,
            },
            panes: vec![("pane-orchestrator-9".into(), "Shop".into(), 600 << 20, 42)],
            outside: vec![sambl_natives::memory::ProcessCommit {
                pid: 4242,
                image: "vmmemWSL".into(),
                commit: 2 * gib,
            }],
            paged_pool: Some(10 * gib),
        };
        let body = wait_body(&facts, 46 * MINUTE);
        for line in [
            "- check-12 (a check) of plan \"Shop\" (run-7) for 46 min: waiting: memory, 2.0 GiB free",
            "Free commit: 2.0 GiB of 36.0 GiB. Heavy work starts above 3.2 GiB free (agents keep 1.8 GiB, the daemon 1.5 GiB).",
            "- pane-orchestrator-9 (Shop): 600 MiB, idle 42 min",
            "- vmmemWSL (pid 4242): 2.0 GiB",
            "The kernel's paged pool holds 10.0 GiB",
        ] {
            assert!(body.contains(line), "{line}\nnot in\n{body}");
        }
        // With the page file's growth counted, the brief says it.
        let grown = WaitFacts {
            growth: crate::pagefile::Growth {
                bytes: 26 * gib,
                disk_free: Some(36 * gib),
            },
            ..facts.clone()
        };
        assert!(wait_body(&grown, 46 * MINUTE).contains(
            "Free commit: 2.0 GiB of 36.0 GiB, 26.0 GiB more as the pagefile grows (disk 36.0 GiB free). Heavy work"
        ));
        // A small pool is not named.
        let facts = WaitFacts {
            paged_pool: Some(gib),
            ..facts
        };
        assert!(!wait_body(&facts, 46 * MINUTE).contains("paged pool"));
    }

    #[test]
    fn a_long_wait_raises_one_brief_snoozed_by_keep_waiting_and_withdrawn_once_nothing_waits() {
        let dir = crate::checks_tests::Dir::new("memory-wait-brief");
        let root = dir.0.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
        let run = crate::checks_tests::plan(&mut daemon, &root, TestingSettings::default());
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let now = Arc::clone(&clock);
        daemon.checks.awake = AwakeClock::fake(move || now.load(Ordering::SeqCst));
        // 2 GiB free: nothing above the 2 GiB heavy floor, so a check
        // waits even with nothing else running.
        daemon.set_memory_probe(|| {
            Some(FreeMemory {
                commit: 2 << 30,
                ram: 8 << 30,
                ..Default::default()
            })
        });
        let open = |daemon: &Daemon| daemon.open_daemon_briefs(BRIEF_KIND_MEMORY_WAIT).unwrap();
        // It starts waiting now.
        daemon
            .start_memory_hold("check-1", &run.id, None, "a check", Some(1 << 30))
            .unwrap();
        // Waits `minutes` more, looked at again every two minutes.
        let wait = |daemon: &mut Daemon, minutes: u64| {
            for _ in 0..minutes / 2 {
                clock.fetch_add(2 * MINUTE, Ordering::SeqCst);
                let held = daemon
                    .start_memory_hold("check-1", &run.id, None, "a check", Some(1 << 30))
                    .unwrap();
                assert!(held.is_some());
                daemon.sync_memory_wait_brief().unwrap();
            }
        };
        wait(&mut daemon, 44);
        assert!(open(&daemon).is_empty(), "not before 45 min");
        wait(&mut daemon, 2);
        let raised = open(&daemon);
        assert_eq!(raised.len(), 1);
        let brief = &raised[0];
        assert_eq!(brief.to, BriefTarget::User);
        assert!(
            brief.title.contains("waited 46 min for memory"),
            "{}",
            brief.title
        );
        assert_eq!(
            brief
                .actions
                .iter()
                .map(|a| a.id.as_str())
                .collect::<Vec<_>>(),
            ["sleep-idle", "keep-waiting"]
        );
        wait(&mut daemon, 10);
        assert_eq!(open(&daemon).len(), 1, "one brief per wait");

        // Keep waiting: asked again only after another period.
        daemon
            .execute(Command::BriefAnswer {
                brief_id: brief.id.clone(),
                answer: BriefAnswer {
                    action: Some("keep-waiting".into()),
                    ..Default::default()
                },
                by: None,
                by_id: None,
            })
            .unwrap();
        // The maintenance thread sees it answered at once.
        daemon.sync_memory_wait_brief().unwrap();
        wait(&mut daemon, 44);
        assert!(open(&daemon).is_empty(), "snoozed");
        wait(&mut daemon, 2);
        let again = open(&daemon);
        assert_eq!(again.len(), 1);

        // It starts: the brief goes.
        daemon.forget_memory_hold("check-1");
        daemon.sync_memory_wait_brief().unwrap();
        assert!(open(&daemon).is_empty());
        let gone = daemon.journal.brief(&again[0].id).unwrap().unwrap();
        assert_eq!(gone.status, BriefStatus::Withdrawn);

        // A held start nobody looks at again (a setup whose CLI gave up)
        // stops counting after three minutes.
        daemon
            .start_memory_hold("setup a b", &run.id, None, "a setup command", Some(1 << 30))
            .unwrap();
        clock.fetch_add(4 * MINUTE, Ordering::SeqCst);
        daemon.sync_memory_wait_brief().unwrap();
        assert!(daemon.memory.held.is_empty());
    }

    #[test]
    fn a_zero_period_never_briefs() {
        let dir = crate::checks_tests::Dir::new("memory-wait-never");
        let root = dir.0.join("root");
        std::fs::create_dir_all(&root).unwrap();
        let mut daemon = Daemon::open(&dir.0.join("journal.db")).unwrap();
        let run = crate::checks_tests::plan(&mut daemon, &root, TestingSettings::default());
        let mut settings = daemon.journal.global_settings().unwrap();
        settings.memory_wait_brief_minutes = Some(0);
        daemon.execute(Command::SettingsSet { settings }).unwrap();
        let clock = Arc::new(AtomicU64::new(0));
        let now = Arc::clone(&clock);
        daemon.checks.awake = AwakeClock::fake(move || now.load(Ordering::SeqCst));
        daemon.set_memory_probe(|| {
            Some(FreeMemory {
                commit: 0,
                ram: 0,
                ..Default::default()
            })
        });
        for _ in 0..100 {
            clock.fetch_add(2 * MINUTE, Ordering::SeqCst);
            daemon
                .start_memory_hold("check-1", &run.id, None, "a check", Some(1 << 30))
                .unwrap();
            daemon.sync_memory_wait_brief().unwrap();
        }
        assert!(daemon
            .open_daemon_briefs(BRIEF_KIND_MEMORY_WAIT)
            .unwrap()
            .is_empty());
    }
}
