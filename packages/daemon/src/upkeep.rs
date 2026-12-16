//! Journal upkeep on the maintenance thread: pane rows nothing can bring
//! back are closed, superseded rows compacted, and the WAL checkpointed and
//! cut back (`docs/verification/perf/README.md`, "Journal decoding,
//! compaction and growth").

use crate::{family, Daemon, DaemonError};
use sambl_wire::{messages_waiting_attention_id, Event, PaneId};
use std::collections::HashSet;

/// How often the maintenance thread runs [`Daemon::maintain_journal`].
pub(crate) const JOURNAL_UPKEEP: std::time::Duration = std::time::Duration::from_secs(10 * 60);

impl Daemon {
    /// Every [`JOURNAL_UPKEEP`] (and on the first maintenance round after a
    /// start): close dead panes, compact, checkpoint. Errors are logged; the
    /// next round tries again.
    pub(crate) fn maintain_journal(&mut self) {
        if self
            .journal_upkeep
            .is_some_and(|at| at.elapsed() < JOURNAL_UPKEEP)
        {
            return;
        }
        self.journal_upkeep = Some(std::time::Instant::now());
        match self.close_dead_panes() {
            Ok(seqs) if !seqs.is_empty() => {
                tracing::info!(closed = seqs.len(), "closed panes that can never resume")
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "closing dead panes failed"),
        }
        if let Err(error) = self.journal.compact_progress() {
            tracing::warn!(%error, "journal compaction failed");
        }
        match self.journal.checkpoint() {
            Ok(true) => {}
            // A CLI reading the journal holds part of the WAL: next time.
            Ok(false) => tracing::debug!("journal checkpoint left the WAL in use by a reader"),
            Err(error) => tracing::warn!(%error, "journal checkpoint failed"),
        }
    }

    /// Close the panes nothing can bring back: in an archived plan (or the
    /// subplan of an archived parent), awake, and without a live agent: a
    /// finished worker's pane, an exited terminal. Waking refuses a pane that
    /// is not asleep, and restart recovery resumes only live agents and
    /// sleeping panes, so such a row only grew the panes table (221 of 323
    /// rows on the live journal, 2026-10-02). Sleeping panes stay (restoring
    /// the plan can wake them), and so does a pane with queued messages, a
    /// wake in flight or an active attempt.
    pub(crate) fn close_dead_panes(&mut self) -> Result<Vec<u64>, DaemonError> {
        let runs = self.journal.runs()?;
        let archived: HashSet<&str> = runs
            .iter()
            .filter(|run| family::effectively_archived(&runs, run))
            .map(|run| run.id.0.as_str())
            .collect();
        if archived.is_empty() {
            return Ok(Vec::new());
        }
        let with_agent: HashSet<PaneId> = self
            .journal
            .agents()?
            .into_iter()
            .map(|agent| agent.pane_id)
            .collect();
        let queued: HashSet<PaneId> = self
            .pending()?
            .iter()
            .map(|(_, pane)| pane.clone())
            .collect();
        let active_panes: HashSet<String> = self
            .journal
            .active_attempts()?
            .into_iter()
            .map(|attempt| format!("pane-{}", attempt.id))
            .collect();
        let dead: Vec<PaneId> = self
            .journal
            .panes()?
            .into_iter()
            .filter(|pane| {
                archived.contains(pane.run_id.0.as_str())
                    && pane.sleeping.is_none()
                    && !with_agent.contains(&pane.id)
                    && !queued.contains(&pane.id)
                    && !active_panes.contains(&pane.id.0)
                    && !self.sleep.waking.contains_key(&pane.id.0)
                    && !self.sleep.queue.iter().any(|wake| wake.pane_id == pane.id)
            })
            .map(|pane| pane.id)
            .collect();
        let mut seqs = Vec::new();
        let mut closed = Vec::new();
        for pane_id in dead {
            self.forget_pane(&pane_id);
            seqs.extend(self.clear_attention(&messages_waiting_attention_id(&pane_id))?);
            if let Some(file) = self.screen_file(&pane_id) {
                let _ = std::fs::remove_file(file);
            }
            closed.push(Event::PaneClosed { pane_id });
        }
        // One commit (one fsync) for all of them: the first round after an
        // upgrade closes a couple of hundred under the lock.
        seqs.extend(self.journal.append_all(&closed)?);
        Ok(seqs)
    }
}

#[cfg(test)]
mod tests {
    use crate::*;

    fn spawned(agent: &str, pane: &str, run: &str) -> Event {
        Event::AgentSpawned {
            agent: Agent {
                id: AgentId(agent.into()),
                profile: "omp".into(),
                run_id: RunId(run.into()),
                pane_id: PaneId(pane.into()),
            },
            pane: Pane {
                id: PaneId(pane.into()),
                run_id: RunId(run.into()),
                title: "worker".into(),
                restart: None,
                sleeping: None,
                trust_accepted: None,
                usage_limit: None,
                account_move: None,
            },
        }
    }

    fn plan(daemon: &mut Daemon, id: &str) {
        daemon
            .journal
            .append(&Event::RunCreated {
                run: Run {
                    id: RunId(id.into()),
                    title: id.into(),
                    status: RunStatus::Running,
                    pipeline: Pipeline::default(),
                    root: String::new(),
                    archived: false,
                    settings: PlanSettings::default(),
                    paused: false,
                    paused_at: None,
                    paused_by: None,
                    base_branches: Vec::new(),
                    branches: Vec::new(),
                    workspace_repos: None,
                    parent: None,
                    waits: Vec::new(),
                    notes: String::new(),
                    slider_suggestions: Vec::new(),
                    forked_from: None,
                    ownership: Default::default(),
                    kind: RunKind::Plan,
                    session: None,
                    last_user_contact: None,
                    contact_recorded: false,
                    kept: false,
                },
            })
            .unwrap();
    }

    fn pane_ids(daemon: &Daemon) -> Vec<String> {
        let mut ids: Vec<String> = daemon
            .journal
            .panes()
            .unwrap()
            .into_iter()
            .map(|pane| pane.id.0)
            .collect();
        ids.sort();
        ids
    }

    #[test]
    fn dead_panes_of_archived_plans_close_and_the_rest_stay() {
        let mut daemon = Daemon::in_memory().unwrap();
        plan(&mut daemon, "live");
        plan(&mut daemon, "old");
        let j = &mut daemon.journal;
        // old: a finished worker's pane, an exited terminal, a sleeping
        // pane, one with a live agent; live: an exited terminal.
        for (agent, pane, run, exits) in [
            ("a1", "pane-attempt-1", "old", true),
            ("a2", "old-shell", "old", true),
            ("a3", "old-asleep", "old", true),
            ("a4", "old-running", "old", false),
            ("a5", "live-shell", "live", true),
        ] {
            j.append(&spawned(agent, pane, run)).unwrap();
            if exits {
                j.append(&Event::AgentExited {
                    agent_id: AgentId(agent.into()),
                    code: 0,
                })
                .unwrap();
            }
        }
        j.append(&Event::PaneSlept {
            pane_id: PaneId("old-asleep".into()),
            sleep: PaneSleep {
                reason: SleepReason::Archived,
                at: "1".into(),
                screen: String::new(),
                cannot_resume: None,
            },
        })
        .unwrap();
        // Nothing is archived yet: nothing closes.
        assert!(daemon.close_dead_panes().unwrap().is_empty());
        daemon
            .journal
            .append(&Event::RunArchived {
                run_id: RunId("old".into()),
                archived: true,
            })
            .unwrap();
        assert_eq!(daemon.close_dead_panes().unwrap().len(), 2);
        assert_eq!(
            pane_ids(&daemon),
            ["live-shell", "old-asleep", "old-running"]
        );
        assert!(daemon.close_dead_panes().unwrap().is_empty());
        // The first maintenance round does the same, then waits its turn.
        daemon.maintain_journal();
        assert!(daemon.journal_upkeep.is_some());
    }
}
