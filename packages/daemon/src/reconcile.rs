//! Crash atomicity and the startup reconcile. A transition that moves Git
//! and the journal (a worker's merge, a landing) writes a durable intent to
//! `journal_meta` before Git moves and drops it once the journal recorded
//! the outcome in one batch. A restart that finds an intent asks Git what
//! happened and finishes or forgets the transition; it also repairs stage
//! rows left without an attempt and merges a crash left half done, and
//! reports (instead of failing on) records it cannot read.

use crate::*;
use serde::{Deserialize, Serialize};

const PENDING_DONE: &str = "pending-done:";
const PENDING_LANDING: &str = "pending-landing:";
/// Attention item listing what the startup reconcile skipped or repaired.
pub(crate) const RECOVERY_ATTENTION_ID: &str = "restart-recovery";

/// A `worker done` between its Git merge and its journal record.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PendingDone {
    pub run_id: RunId,
    pub outcome: AttemptStatus,
    pub summary: String,
    /// The worker's handover (`worker done --handover`); older records
    /// have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handover: Option<String>,
    /// Each worker tip that the merge brings into its target.
    pub tips: Vec<DoneTip>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct DoneTip {
    /// A directory of the repository (stable across the worker's checkout).
    pub repo: String,
    pub tip: String,
    /// The branch the merge goes into (`HEAD` when it has none).
    pub target: String,
}

/// A landing between moving Git and recording `run-landed`.
#[derive(Debug, Serialize, Deserialize)]
pub(crate) struct PendingLanding {
    pub run_id: RunId,
    pub repo: String,
    pub repo_dir: String,
    pub worktree: String,
    pub base_branch: String,
    pub base_sha: String,
    pub plan_branch: String,
    pub plan_sha: String,
}

/// The daemon's own merge messages: the only merges a restart may abort.
fn daemon_merge_message(message: &str) -> bool {
    let first = message.lines().next().unwrap_or_default();
    first.starts_with("merge sambl/") || first.starts_with("sambl: bring ")
}

impl Daemon {
    fn pending_done_key(attempt_id: &str) -> String {
        format!("{PENDING_DONE}{attempt_id}")
    }

    fn pending_landing_key(run_id: &RunId, repo: &str) -> String {
        format!("{PENDING_LANDING}{}:{repo}", run_id.0)
    }

    /// The worker tips `attempt`'s merge at done brings into their targets.
    /// A checkout already gone, or a worker that works on its target itself,
    /// has none: nothing is merged for it.
    pub(crate) fn done_tips(&self, attempt: &StageAttempt) -> Vec<DoneTip> {
        let head = |path: &Path| {
            path.exists()
                .then(|| worktrees::rev_parse(path, "HEAD").ok())
                .flatten()
        };
        let mut tips = Vec::new();
        match Self::plan_checkout(attempt) {
            Some(checkout) if checkout.in_plan_worktree() => {}
            Some(checkout) => {
                let Ok(Some(run)) = self.journal.run(&attempt.run_id) else {
                    return tips;
                };
                if checkout.repos.is_empty() {
                    let plan_branch = checkout.plan_branch.clone().expect("plan checkout");
                    let repo = run
                        .branches
                        .iter()
                        .find(|plan| plan.plan_branch == plan_branch)
                        .map(|plan| plan.worktree.clone())
                        .unwrap_or_else(|| checkout.path.clone());
                    if let Some(tip) = head(Path::new(&checkout.path)) {
                        tips.push(DoneTip {
                            repo,
                            tip,
                            target: plan_branch,
                        });
                    }
                }
                for repo in &checkout.repos {
                    let (Some(plan), Some(dir)) = (
                        run.branches.iter().find(|plan| plan.repo == repo.repo),
                        Self::repo_dir(&run, &repo.repo),
                    ) else {
                        continue;
                    };
                    if let Some(tip) = head(Path::new(&repo.path)) {
                        tips.push(DoneTip {
                            repo: dir.to_string_lossy().into_owned(),
                            tip,
                            target: plan.plan_branch.clone(),
                        });
                    }
                }
            }
            None => {
                let (path, _) = self.attempt_checkout(attempt);
                let root = self.cwd_for_run(&attempt.run_id);
                if let Some(tip) = head(&path) {
                    tips.push(DoneTip {
                        target: worktrees::current_branch(Path::new(&root))
                            .unwrap_or_else(|| "HEAD".into()),
                        repo: root,
                        tip,
                    });
                }
            }
        }
        tips
    }

    /// Record, durably and before Git moves, that `attempt` is finishing.
    pub(crate) fn record_pending_done(
        &self,
        attempt: &StageAttempt,
        outcome: AttemptStatus,
        summary: &str,
        handover: Option<&str>,
    ) -> Result<(), DaemonError> {
        let pending = PendingDone {
            run_id: attempt.run_id.clone(),
            outcome,
            summary: summary.to_string(),
            handover: handover.map(str::to_string),
            tips: self.done_tips(attempt),
        };
        let value = serde_json::to_string(&pending)
            .map_err(|error| DaemonError::Rejected(error.to_string()))?;
        self.journal
            .set_meta(&Self::pending_done_key(&attempt.id), Some(&value))?;
        Ok(())
    }

    pub(crate) fn clear_pending_done(&self, attempt_id: &str) {
        if let Err(error) = self
            .journal
            .set_meta(&Self::pending_done_key(attempt_id), None)
        {
            tracing::warn!(attempt = attempt_id, %error, "could not clear the pending done");
        }
    }

    /// The events that finish `attempt` as `outcome`: the orchestrator's
    /// `worker_done` message (with the attempt's `handover`, if any), the
    /// attempt and its stage. Appended together.
    pub(crate) fn completion_events(
        &mut self,
        attempt: &StageAttempt,
        stage: &Stage,
        outcome: AttemptStatus,
        (summary, handover): (&str, Option<&str>),
        exit_reason: Option<String>,
    ) -> (OrchestrationMessage, Vec<Event>) {
        let stage_status = if outcome == AttemptStatus::Succeeded {
            StageStatus::Done
        } else {
            StageStatus::Failed
        };
        let done = stage_status == StageStatus::Done;
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: attempt.run_id.clone(),
            from: attempt
                .agent_id
                .as_ref()
                .map_or_else(|| "daemon".into(), |agent| agent.0.clone()),
            to: "orchestrator".into(),
            message_type: "worker_done".into(),
            subject: format!("{} completed", stage.title),
            body: crate::handover::with_handover(summary, handover),
            stage_id: Some(stage.id.clone()),
            attempt_id: Some(attempt.id.clone()),
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        let events = vec![
            Event::MessageCreated {
                message: message.clone(),
            },
            Event::AttemptFinished {
                attempt_id: attempt.id.clone(),
                status: outcome,
                finished_at: Self::now_millis().to_string(),
                exit_reason,
            },
            Event::StageUpdated {
                run_id: attempt.run_id.clone(),
                stage_id: stage.id.clone(),
                status: stage_status,
                progress: if done { 1.0 } else { stage.progress },
                done_items: if done {
                    stage.total_items
                } else {
                    stage.done_items
                },
                total_items: stage.total_items,
            },
        ];
        (message, events)
    }

    /// Finish the `worker done`s a crash interrupted. One whose merge is in
    /// Git (every recorded tip is in its target) is recorded as the worker
    /// reported it; one whose merge never happened is forgotten, and the
    /// attempt recovers like any interrupted worker.
    pub(crate) fn settle_pending_dones(&mut self, problems: &mut Vec<String>) {
        let pending = match self.journal.meta_with_prefix(PENDING_DONE) {
            Ok(pending) => pending,
            Err(error) => {
                problems.push(format!("pending worker completions unreadable: {error}"));
                return;
            }
        };
        for (key, value) in pending {
            let attempt_id = key.trim_start_matches(PENDING_DONE).to_string();
            if let Err(error) = self.settle_pending_done(&attempt_id, &value) {
                problems.push(format!("worker completion of {attempt_id}: {error}"));
            }
            self.clear_pending_done(&attempt_id);
        }
    }

    fn settle_pending_done(&mut self, attempt_id: &str, value: &str) -> Result<(), DaemonError> {
        let pending: PendingDone = serde_json::from_str(value)
            .map_err(|error| DaemonError::Rejected(format!("unreadable record: {error}")))?;
        let Some(attempt) = self.journal.attempt(attempt_id)? else {
            return Ok(());
        };
        if !matches!(
            attempt.status,
            AttemptStatus::Created | AttemptStatus::Running
        ) {
            // The journal recorded it after all.
            return Ok(());
        }
        let landed = pending.tips.iter().all(|tip| {
            let repo = Path::new(&tip.repo);
            repo.exists() && worktrees::is_merged_into(repo, &tip.tip, &tip.target)
        });
        if !landed {
            tracing::info!(
                attempt = attempt_id,
                "interrupted worker done never merged; recovering the attempt"
            );
            return Ok(());
        }
        let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
        let stage_status = if pending.outcome == AttemptStatus::Succeeded {
            StageStatus::Done
        } else {
            StageStatus::Failed
        };
        if !Self::legal_stage_transition(stage.status, stage_status) {
            return Ok(());
        }
        tracing::info!(
            attempt = attempt_id,
            "worker done merged before the restart; recording it"
        );
        let summary = if pending.summary.trim().is_empty() {
            "worker done was merged before the daemon restarted; recorded at restart".to_string()
        } else {
            pending.summary.clone()
        };
        let (_, mut events) = self.completion_events(
            &attempt,
            &stage,
            pending.outcome,
            (&summary, pending.handover.as_deref()),
            Some(summary.clone()),
        );
        if let Some(handover) = &pending.handover {
            events.push(crate::handover::handover_event(&attempt, Some(handover)));
        }
        if let Some(agent) = &attempt.agent_id {
            events.push(Event::AgentExited {
                agent_id: agent.clone(),
                code: 999,
            });
        }
        self.journal.append_all(&events)?;
        Ok(())
    }

    /// Stage rows a crash left behind: a stage Running with no attempt in
    /// flight. Its latest attempt says what happened: succeeded finishes the
    /// stage, anything else queues it again (or fails it once its retries
    /// are used up), and no attempt at all queues it.
    pub(crate) fn reconcile_stage_rows(&mut self, problems: &mut Vec<String>) {
        let (Ok(stages_by_run), Ok(attempts)) = (self.stages_by_run(), self.journal.attempts())
        else {
            problems.push("stage rows could not be read for the restart check".into());
            return;
        };
        for (run_id, stage) in stages_by_run {
            if stage.status != StageStatus::Running || Self::is_auto_verify(&stage) {
                continue;
            }
            let mut own: Vec<&StageAttempt> = attempts
                .iter()
                .filter(|attempt| attempt.run_id == run_id && attempt.stage_id == stage.id)
                .collect();
            if own.iter().any(|attempt| {
                matches!(
                    attempt.status,
                    AttemptStatus::Created | AttemptStatus::Running
                )
            }) {
                continue;
            }
            own.sort_by_key(|attempt| attempt.number);
            let status = match own.last() {
                Some(last) if last.status == AttemptStatus::Succeeded => StageStatus::Done,
                Some(last) if Self::counted_attempts(&attempts, last) >= MAX_ATTEMPTS => {
                    StageStatus::Failed
                }
                _ => StageStatus::Queued,
            };
            tracing::warn!(run = %run_id.0, stage = %stage.id.0, ?status, "stage was running with no attempt in flight; repaired at restart");
            let done = status == StageStatus::Done;
            if let Err(error) = self.journal.append(&Event::StageUpdated {
                run_id: run_id.clone(),
                stage_id: stage.id.clone(),
                status,
                progress: if done { 1.0 } else { stage.progress },
                done_items: if done {
                    stage.total_items
                } else {
                    stage.done_items
                },
                total_items: stage.total_items,
            }) {
                problems.push(format!("stage {} of {}: {error}", stage.id.0, run_id.0));
            }
        }
    }

    fn stages_by_run(&self) -> Result<Vec<(RunId, Stage)>, DaemonError> {
        let mut out = Vec::new();
        for run in self.journal.runs()? {
            for stage in self.journal.stages_of_run(&run.id)? {
                out.push((run.id.clone(), stage));
            }
        }
        Ok(out)
    }

    /// A merge the daemon started in a plan worktree and a crash left
    /// unfinished (`MERGE_HEAD`) refuses every later merge there. Aborted at
    /// startup, unless a worker of the plan works in that checkout (its own
    /// merge, e.g. resolving a landing conflict, is its work) or the merge is
    /// not the daemon's: those are reported instead.
    pub(crate) fn clean_interrupted_merges(&mut self, problems: &mut Vec<String>) {
        let (Ok(runs), Ok(attempts)) = (self.journal.runs(), self.journal.attempts()) else {
            return;
        };
        for run in runs {
            let worker_inside = attempts.iter().any(|attempt| {
                attempt.run_id == run.id
                    && matches!(
                        attempt.status,
                        AttemptStatus::Created | AttemptStatus::Running
                    )
                    && Self::plan_checkout(attempt).is_some_and(|c| c.in_plan_worktree())
            });
            for plan in &run.branches {
                let path = Path::new(&plan.worktree);
                if !path.exists() || !worktrees::is_merging(path) {
                    continue;
                }
                let message = worktrees::merge_message(path).unwrap_or_default();
                if worker_inside || !daemon_merge_message(&message) {
                    problems.push(format!(
                        "plan checkout {} has an unfinished merge that is not the daemon's to abort; finish or abort it there (`git merge --abort`)",
                        plan.worktree
                    ));
                    continue;
                }
                match worktrees::abort_merge(path) {
                    Ok(()) => tracing::warn!(path = %plan.worktree, "aborted a merge interrupted by the restart"),
                    Err(error) => problems.push(format!(
                        "plan checkout {} has an unfinished merge that could not be aborted: {error}",
                        plan.worktree
                    )),
                }
            }
        }
    }

    /// Record, before landing moves Git, what each repo starts from.
    pub(crate) fn record_pending_landings(&self, pending: &[PendingLanding]) {
        for landing in pending {
            let key = Self::pending_landing_key(&landing.run_id, &landing.repo);
            let stored = serde_json::to_string(landing)
                .map_err(|error| error.to_string())
                .and_then(|value| {
                    self.journal
                        .set_meta(&key, Some(&value))
                        .map_err(|error| error.to_string())
                });
            if let Err(error) = stored {
                tracing::warn!(%key, %error, "could not record the pending landing");
            }
        }
    }

    pub(crate) fn clear_pending_landings(&self, run_id: &RunId) {
        let prefix = format!("{PENDING_LANDING}{}:", run_id.0);
        for (key, _) in self.journal.meta_with_prefix(&prefix).unwrap_or_default() {
            let _ = self.journal.set_meta(&key, None);
        }
    }

    /// Finish the landings a crash interrupted: a base that already moved to
    /// the plan tip is recorded as landed (so its plan worktree is swept); a
    /// plan branch left with only the base merged in is put back.
    pub(crate) fn settle_pending_landings(&mut self, problems: &mut Vec<String>) {
        for (key, value) in self
            .journal
            .meta_with_prefix(PENDING_LANDING)
            .unwrap_or_default()
        {
            match serde_json::from_str::<PendingLanding>(&value) {
                Ok(landing) => {
                    if let Err(error) = self.settle_pending_landing(&landing) {
                        problems.push(format!("landing of {}: {error}", landing.run_id.0));
                    }
                }
                Err(error) => problems.push(format!("{key}: unreadable record: {error}")),
            }
            let _ = self.journal.set_meta(&key, None);
        }
    }

    fn settle_pending_landing(&mut self, landing: &PendingLanding) -> Result<(), DaemonError> {
        let repo = Path::new(&landing.repo_dir);
        let tip = |branch: &str| worktrees::rev_parse(repo, &format!("refs/heads/{branch}")).ok();
        let (Some(base), Some(plan)) = (tip(&landing.base_branch), tip(&landing.plan_branch))
        else {
            return Ok(());
        };
        let recorded = self.journal.run(&landing.run_id)?.and_then(|run| {
            run.branches
                .into_iter()
                .find(|branch| branch.repo == landing.repo)
                .and_then(|branch| branch.landed)
        });
        if base != landing.base_sha && base == plan {
            if recorded.is_some_and(|landed| landed.to == base) {
                return Ok(());
            }
            tracing::warn!(run = %landing.run_id.0, repo = %landing.repo, "landing moved the base before a restart; recording it");
            self.journal.append(&Event::RunLanded {
                run_id: landing.run_id.clone(),
                repo: landing.repo.clone(),
                base_branch: landing.base_branch.clone(),
                from: landing.base_sha.clone(),
                to: base,
                at: Self::now_millis().to_string(),
                overrides: Vec::new(),
            })?;
            return Ok(());
        }
        // Not landed: undo the base-into-plan merge of step 2, if that is
        // all that changed and the plan checkout is clean.
        let worktree = Path::new(&landing.worktree);
        if base == landing.base_sha
            && plan != landing.plan_sha
            && worktree.exists()
            && worktrees::rev_parse(worktree, "HEAD^1").ok().as_deref()
                == Some(landing.plan_sha.as_str())
            && worktrees::log(worktree, "-1")
                .ok()
                .and_then(|log| log.into_iter().next())
                .is_some_and(|(_, subject)| subject.starts_with("sambl: bring "))
            && !worktrees::has_tracked_changes(worktree).unwrap_or(true)
        {
            tracing::warn!(run = %landing.run_id.0, repo = %landing.repo, "rolling back a landing interrupted before the base moved");
            worktrees::reset_hard(worktree, &landing.plan_sha).map_err(DaemonError::Rejected)?;
        }
        Ok(())
    }

    /// Show what the startup reconcile skipped or could not repair. Clears
    /// the item when a restart found nothing.
    pub(crate) fn report_recovery_problems(&mut self, mut problems: Vec<String>) {
        problems.extend(
            self.journal
                .take_skipped_rows()
                .into_iter()
                .map(|row| format!("unreadable journal row skipped ({row})")),
        );
        let result = if problems.is_empty() {
            self.clear_attention(RECOVERY_ATTENTION_ID).map(|_| ())
        } else {
            for problem in &problems {
                tracing::warn!(%problem, "restart recovery");
            }
            let mut shown: Vec<String> = problems.iter().take(6).cloned().collect();
            if problems.len() > 6 {
                shown.push(format!(
                    "and {} more (see the daemon log)",
                    problems.len() - 6
                ));
            }
            self.journal
                .append(&Event::AttentionUpserted {
                    item: AttentionItem {
                        id: RECOVERY_ATTENTION_ID.into(),
                        label: format!(
                            "The daemon restarted and skipped what it could not recover: {}",
                            shown.join("; ")
                        ),
                        kind: Some(RECOVERY_ATTENTION_ID.into()),
                        ..Default::default()
                    },
                })
                .map(|_| ())
                .map_err(DaemonError::from)
        };
        if let Err(error) = result {
            tracing::warn!(%error, "could not report the restart recovery");
        }
    }
}
