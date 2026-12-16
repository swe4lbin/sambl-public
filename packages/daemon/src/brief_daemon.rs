//! Briefs the daemon raises itself (`from: "daemon"`, always for the user):
//!
//! - "Accept N proposed stages?": one approval brief per plan while it has
//!   proposed stages and auto-accept for stages is off, a checklist with a
//!   line per stage. Accept all, or pick: checked stages are accepted, the
//!   rest removed.
//! - Workspace knowledge proposals: one approval brief per workspace, the
//!   same way (checked proposals accepted, the rest rejected). A worker's
//!   proposal waits for the escalation timeout first: its orchestrator
//!   reviews workers' proposals. Auto-accepted proposals never get here.
//! - "Land <plan> into <base>?" once every stage of a plan is done and its
//!   plan branch has commits to land, with the landing preview: Land, Not
//!   yet, Ask the orchestrator. One per plan tip: answering "Not yet" is
//!   not asked again until the plan branch moves.
//! - Done reports: a worker's `worker_done` raises an fyi brief with its
//!   summary and "Propose follow-up", "Ask why" (both go to the
//!   orchestrator) and "OK". A newer report of the stage replaces it, and
//!   the land brief replaces a plan's reports. Plan branches merge worker
//!   results by themselves, so no report offers a merge.
//!
//! A changed set of proposed stages or knowledge proposals waits
//! [`SETTLE_MS`] before its brief is raised again, so a burst of `sambl
//! plan add` makes one brief. The brief closes when its set empties.
//!
//! Dismissed (`BriefDismiss`), a land brief counts as "Not yet" for its
//! tip, a done report as "OK", and a proposal brief is not raised again
//! until its set changes; nothing is accepted or rejected.

use crate::{worktrees, Daemon, DaemonError, LandingInputs};
use sambl_wire::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};

/// How long a changed set waits before its brief is raised again.
pub(crate) const SETTLE_MS: u64 = 15_000;
/// How often the daemon looks at plans for its briefs.
const SYNC_EVERY_MS: u64 = 5_000;
/// Most commits and files a land brief lists per repo.
const LAND_LIST_MAX: usize = 15;
/// The journal events that change a brief.
const BRIEF_EVENTS: [&str; 9] = [
    "brief-created",
    "brief-answered",
    "brief-withdrawn",
    "brief-escalated",
    "brief-needs-desk",
    "brief-expired",
    "brief-delivered",
    "brief-dismissed",
    "brief-restored",
];
/// The journal events that change a knowledge proposal.
const PROPOSAL_EVENTS: [&str; 2] = ["knowledge-proposed", "knowledge-proposal-resolved"];

#[derive(Default)]
pub(crate) struct DaemonBriefs {
    last_sync: Option<u64>,
    /// The journal seq and plan tips the plans were last synced at: with
    /// neither changed and nothing settling, a round skips them.
    plans_synced: Option<(u64, String)>,
    /// Brief scope ("stages:<run>", "knowledge:<workspace>") -> the item ids
    /// last seen and since when.
    seen: HashMap<String, (Vec<String>, u64)>,
    /// Run -> the plan tips its land brief was last decided for.
    land_checked: HashMap<String, String>,
    /// Land briefs waiting for their preview (run, plan tips): serving, the
    /// maintenance thread runs its Git outside the lock (`take_land_previews`).
    land_previews: Vec<(RunId, String)>,
    /// Briefs whose answer is carried out stepwise right now (`http`): their
    /// plan's land brief is left alone until the answer is recorded.
    answering: std::collections::HashSet<String>,
    /// Edited Coordinator charters ("<workspace> <updated_at>") already
    /// looked at for the new built-in lines (`Daemon::offer_charter`).
    pub(crate) charters_checked: std::collections::HashSet<String>,
    /// Every brief as the syncs look back at it ([`BriefLog`]).
    log: BriefLog,
    /// Serving: plan branch tips by (checkout, branch), read from ref files
    /// by the maintenance thread outside the lock (`take_plan_tips`): about
    /// 0.2 s of file reads under the lock every round with 333 plan
    /// branches on a cloud-synced folder (2026-11-24).
    tips: HashMap<(PathBuf, String), Option<String>>,
    tips_read_at: Option<u64>,
    /// The pending knowledge proposals and the journal seq they were read
    /// at: read again only once a proposal event was journaled since.
    proposals: Option<(u64, Vec<KnowledgeProposal>)>,
}

/// A brief as the syncs look back at it: whether one was dismissed for
/// the same list, or a plan tip was asked about already.
#[derive(Clone)]
pub(crate) struct PastBrief {
    from_daemon: bool,
    kind: Option<String>,
    run_id: Option<RunId>,
    status: BriefStatus,
    checklist: Vec<String>,
    land_key: Option<String>,
}

impl PastBrief {
    fn of(brief: &Brief) -> Self {
        Self {
            from_daemon: brief.from == BRIEF_FROM_DAEMON,
            kind: brief.kind.clone(),
            run_id: brief.run_id.clone(),
            status: brief.status,
            checklist: checklist_ids(brief),
            land_key: land_brief_key(brief),
        }
    }
}

/// Every journaled brief, oldest first, read once and then kept in step
/// with the brief events journaled since: reading every brief ever made
/// for each look back held the lock about 1 s every 5 s (4,278 briefs,
/// 13.8 MB, 2026-11-24).
#[derive(Default)]
struct BriefLog {
    /// The journal seq it is current at; `None` until first read.
    seq: Option<u64>,
    /// How often every brief was read (once per daemon).
    loads: u32,
    order: Vec<String>,
    by_id: HashMap<String, PastBrief>,
}

/// The plan tips to read outside the lock (`Daemon::take_plan_tips`).
pub(crate) struct PlanTipsJob(Vec<(PathBuf, String)>);

/// A [`PlanTipsJob`] read, for `Daemon::apply_plan_tips`.
pub(crate) struct PlanTipsRead(Vec<((PathBuf, String), Option<String>)>);

impl PlanTipsJob {
    /// The file reads.
    pub(crate) fn run(self) -> PlanTipsRead {
        PlanTipsRead(
            self.0
                .into_iter()
                .map(|(dir, branch)| {
                    let tip = worktrees::branch_tip_from_files(&dir, &branch);
                    ((dir, branch), tip)
                })
                .collect(),
        )
    }
}

/// A land brief's preview, taken outside the daemon lock: the journal
/// reads were made under it (`Daemon::take_land_previews`).
pub(crate) struct LandPreviewJob {
    run_id: RunId,
    key: String,
    inputs: Result<LandingInputs, DaemonError>,
}

/// A [`LandPreviewJob`] run, for `Daemon::apply_land_preview`.
pub(crate) struct LandPreview {
    run_id: RunId,
    key: String,
    preview: Result<LandingPreview, DaemonError>,
}

impl LandPreviewJob {
    /// The Git work.
    pub(crate) fn run(self) -> LandPreview {
        let started = std::time::Instant::now();
        let preview = self.inputs.and_then(|inputs| inputs.preview());
        tracing::info!(
            run = %self.run_id.0,
            ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            ok = preview.is_ok(),
            "land brief preview done"
        );
        LandPreview {
            preview,
            run_id: self.run_id,
            key: self.key,
        }
    }
}

/// The checklist item ids of a brief.
fn checklist_ids(brief: &Brief) -> Vec<String> {
    brief
        .blocks
        .iter()
        .flat_map(|block| match block {
            BriefBlock::Checklist { items } => items.iter().map(|item| item.id.clone()).collect(),
            _ => Vec::new(),
        })
        .collect()
}

/// "Accept all" / "Pick" over a checklist that starts all checked.
fn pick_blocks(items: Vec<BriefChecklistItem>) -> Vec<BriefBlock> {
    vec![
        BriefBlock::Choice {
            options: vec![
                BriefOption {
                    id: "accept-all".into(),
                    label: "Accept all".into(),
                    description: None,
                },
                BriefOption {
                    id: "pick".into(),
                    label: "Accept only the checked ones".into(),
                    description: Some("The others are removed".into()),
                },
            ],
            recommended: Some("accept-all".into()),
        },
        BriefBlock::Checklist { items },
    ]
}

/// The ids an approval answer accepts: all with "accept-all", else the
/// checked ones.
fn accepted_ids(answer: &BriefAnswer, ids: &[String]) -> Vec<String> {
    if answer.choice.as_deref() == Some("accept-all") {
        ids.to_vec()
    } else {
        ids.iter()
            .filter(|id| answer.checked.contains(id))
            .cloned()
            .collect()
    }
}

fn first_line(text: &str, max: usize) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line.unwrap_or_default();
    match line.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_string(),
    }
}

/// Where a plan branch's tip is read: its checkout and branch name.
fn tip_source(run: &Run, branch: &PlanRepoBranch) -> (PathBuf, String) {
    let checkout = if branch.worktree.is_empty() {
        Path::new(&run.root).join(&branch.repo)
    } else {
        Path::new(&branch.worktree).to_path_buf()
    };
    (checkout, branch.plan_branch.clone())
}

/// `repo=sha` of each plan branch tip, read from ref files (cheap).
fn plan_tips(run: &Run) -> Vec<(String, Option<String>)> {
    run.branches
        .iter()
        .map(|branch| {
            let (checkout, name) = tip_source(run, branch);
            (
                branch.repo.clone(),
                worktrees::branch_tip_from_files(&checkout, &name),
            )
        })
        .collect()
}

/// [`Daemon::plan_finished`] with `run`'s stages read already.
fn plan_finished_in(run: &Run, stages: &[Stage]) -> bool {
    !run.pipeline.stages.is_empty()
        && !run.branches.is_empty()
        && run.pipeline.stages.iter().all(|id| {
            stages
                .iter()
                .any(|stage| stage.id == *id && stage.status == StageStatus::Done)
        })
}

fn tips_key(tips: &[(String, Option<String>)]) -> String {
    tips.iter()
        .map(|(repo, sha)| format!("{repo}={}", sha.as_deref().unwrap_or("?")))
        .collect::<Vec<_>>()
        .join(",")
}

/// The plan tips a land brief was raised for, from its Land action.
fn land_brief_key(brief: &Brief) -> Option<String> {
    brief
        .actions
        .iter()
        .find_map(|action| match &action.command {
            Some(Command::RunLand { expect, .. }) => Some(
                expect
                    .iter()
                    .map(|expect| format!("{}={}", expect.repo, expect.plan_sha))
                    .collect::<Vec<_>>()
                    .join(","),
            ),
            _ => None,
        })
}

impl Daemon {
    /// Raise, replace or close the daemon's own briefs; from the poll, at
    /// most every [`SYNC_EVERY_MS`].
    pub(crate) fn sync_daemon_briefs(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let state = &mut self.briefs.daemon;
        if state
            .last_sync
            .is_some_and(|last| now < last.saturating_add(SYNC_EVERY_MS) && now >= last)
        {
            return Ok(Vec::new());
        }
        state.last_sync = Some(now);
        let mut seqs = Vec::new();
        self.brief_lap("daemon_briefs");
        let runs = self.journal.runs()?;
        let global = self.journal.global_settings()?;
        self.brief_lap("sync_runs");
        // Read once for all plans: each plan read and parsed every open
        // brief twice, about 0.4 s under the lock every round with 88 open
        // plans (2026-11-05). A plan's sync only changes its own briefs.
        let plans: Vec<&Run> = runs
            .iter()
            .filter(|run| run.kind == RunKind::Plan && !run.archived)
            .collect();
        // Nothing journaled and no plan branch moved since the last full
        // round, and no list settling: the plans' briefs stand. Every round
        // read each open plan's stages twice, about 0.3 s under the lock
        // every 5 s with 88 open plans (2026-11-05).
        let plan_tips: Vec<Vec<(String, Option<String>)>> =
            plans.iter().map(|run| self.cached_plan_tips(run)).collect();
        // Branches of plans no longer open are not read again.
        let wanted: std::collections::HashSet<(PathBuf, String)> = plans
            .iter()
            .flat_map(|run| run.branches.iter().map(|branch| tip_source(run, branch)))
            .collect();
        self.briefs
            .daemon
            .tips
            .retain(|source, _| wanted.contains(source));
        let tips: String = plans
            .iter()
            .zip(&plan_tips)
            .map(|(run, tips)| format!("{}:{}", run.id.0, tips_key(tips)))
            .collect::<Vec<_>>()
            .join(";");
        self.brief_lap("sync_plan_tips");
        let settling = self
            .briefs
            .daemon
            .seen
            .keys()
            .any(|scope| scope.starts_with("stages:"));
        let unchanged = self
            .briefs
            .daemon
            .plans_synced
            .as_ref()
            .is_some_and(|(seq, synced)| {
                *synced == tips && self.journal.latest_seq().ok() == Some(*seq)
            });
        if !unchanged || settling {
            let open: Vec<Brief> = self
                .journal
                .open_briefs()?
                .into_iter()
                .filter(|brief| brief.from == BRIEF_FROM_DAEMON)
                .collect();
            for (run, tips) in plans.iter().zip(&plan_tips) {
                let stages = self.journal.stages_of_run(&run.id)?;
                seqs.extend(self.sync_proposed_stages(run, &global, &open, &stages)?);
                seqs.extend(self.sync_land_brief(run, &open, &stages, tips)?);
            }
            self.briefs.daemon.plans_synced = Some((self.journal.latest_seq()?, tips));
        }
        self.brief_lap("sync_plans");
        seqs.extend(self.sync_knowledge_brief(&runs, &global)?);
        self.brief_lap("sync_knowledge");
        Ok(seqs)
    }

    /// `run`'s briefs of `kind` among the open daemon briefs `open`.
    fn run_daemon_briefs(open: &[Brief], kind: &str, run: &Run) -> Vec<Brief> {
        open.iter()
            .filter(|brief| {
                brief.kind.as_deref() == Some(kind) && brief.run_id.as_ref() == Some(&run.id)
            })
            .cloned()
            .collect()
    }

    /// The open daemon brief of `kind` for `run_id` (any run when `None`
    /// and `workspace` names the scope instead).
    pub(crate) fn open_daemon_briefs(&self, kind: &str) -> Result<Vec<Brief>, DaemonError> {
        Ok(self
            .journal
            .open_briefs()?
            .into_iter()
            .filter(|brief| brief.from == BRIEF_FROM_DAEMON && brief.kind.as_deref() == Some(kind))
            .collect())
    }

    /// The newest daemon brief of `kind` that `mine` picks, whatever its
    /// status.
    fn latest_daemon_brief(
        &mut self,
        kind: &str,
        mine: impl Fn(&PastBrief) -> bool,
    ) -> Result<Option<PastBrief>, DaemonError> {
        let log = self.brief_log()?;
        Ok(log
            .order
            .iter()
            .rev()
            .filter_map(|id| log.by_id.get(id))
            .find(|brief| brief.from_daemon && brief.kind.as_deref() == Some(kind) && mine(brief))
            .cloned())
    }

    /// The [`BriefLog`], brought up to date with the brief events journaled
    /// since it was: each changed brief read again by id.
    fn brief_log(&mut self) -> Result<&BriefLog, DaemonError> {
        let latest = self.journal.latest_seq()?;
        let changed: Vec<String> = match self.briefs.daemon.log.seq {
            None => {
                let briefs = self.journal.briefs()?;
                // The one other reader of every brief, from the same read.
                self.seed_undelivered(&briefs);
                let log = &mut self.briefs.daemon.log;
                log.loads += 1;
                for brief in briefs {
                    log.order.push(brief.id.clone());
                    log.by_id.insert(brief.id.clone(), PastBrief::of(&brief));
                }
                Vec::new()
            }
            Some(seq) if seq == latest => Vec::new(),
            Some(seq) => self
                .journal
                .events_of_kinds_after(seq, &BRIEF_EVENTS)?
                .into_iter()
                .filter_map(|event| match event.event {
                    Event::BriefCreated { brief } => Some(brief.id),
                    Event::BriefAnswered { brief_id, .. }
                    | Event::BriefWithdrawn { brief_id, .. }
                    | Event::BriefEscalated { brief_id, .. }
                    | Event::BriefNeedsDesk { brief_id, .. }
                    | Event::BriefExpired { brief_id, .. }
                    | Event::BriefDelivered { brief_id, .. }
                    | Event::BriefDismissed { brief_id, .. }
                    | Event::BriefRestored { brief_id, .. } => Some(brief_id),
                    _ => None,
                })
                .collect(),
        };
        for id in changed {
            let brief = self.journal.brief(&id)?;
            let log = &mut self.briefs.daemon.log;
            match brief {
                Some(brief) => {
                    if !log.by_id.contains_key(&id) {
                        log.order.push(id.clone());
                    }
                    log.by_id.insert(id, PastBrief::of(&brief));
                }
                None => {
                    log.by_id.remove(&id);
                }
            }
        }
        let log = &mut self.briefs.daemon.log;
        log.seq = Some(latest);
        Ok(log)
    }

    /// How often every brief was read (tests: once per daemon).
    #[cfg(test)]
    pub(crate) fn brief_log_loads(&self) -> u32 {
        self.briefs.daemon.log.loads
    }

    /// [`plan_tips`]; serving, as the maintenance thread last read them
    /// outside the lock (`take_plan_tips`), reading here only a branch it
    /// has not read yet.
    fn cached_plan_tips(&mut self, run: &Run) -> Vec<(String, Option<String>)> {
        if !self.serving {
            return plan_tips(run);
        }
        run.branches
            .iter()
            .map(|branch| {
                let tip = self
                    .briefs
                    .daemon
                    .tips
                    .entry(tip_source(run, branch))
                    .or_insert_with_key(|(checkout, name)| {
                        worktrees::branch_tip_from_files(checkout, name)
                    })
                    .clone();
                (branch.repo.clone(), tip)
            })
            .collect()
    }

    /// The plan tips the daemon's briefs use, to read again outside the
    /// lock, at most every [`SYNC_EVERY_MS`].
    pub(crate) fn take_plan_tips(&mut self) -> Option<PlanTipsJob> {
        let now = self.now();
        let state = &mut self.briefs.daemon;
        if state.tips.is_empty()
            || state
                .tips_read_at
                .is_some_and(|at| now < at.saturating_add(SYNC_EVERY_MS) && now >= at)
        {
            return None;
        }
        state.tips_read_at = Some(now);
        Some(PlanTipsJob(state.tips.keys().cloned().collect()))
    }

    /// Plan tips read outside the lock, for the branches still wanted.
    pub(crate) fn apply_plan_tips(&mut self, read: PlanTipsRead) {
        for (source, tip) in read.0 {
            if let Some(slot) = self.briefs.daemon.tips.get_mut(&source) {
                *slot = tip;
            }
        }
    }

    /// The pending knowledge proposals, read again only once a proposal
    /// event was journaled since: decoding every proposal ever made (2,329,
    /// 4.7 MB) every round cost tens of ms under the lock (2026-11-24).
    fn pending_proposals(&mut self) -> Result<Vec<KnowledgeProposal>, DaemonError> {
        let latest = self.journal.latest_seq()?;
        let current = match &self.briefs.daemon.proposals {
            Some((seq, _)) if *seq == latest => true,
            Some((seq, _)) => self
                .journal
                .events_of_kinds_after(*seq, &PROPOSAL_EVENTS)?
                .is_empty(),
            None => false,
        };
        let pending = match self.briefs.daemon.proposals.take() {
            Some((_, pending)) if current => pending,
            _ => self.journal.knowledge_proposals(true)?,
        };
        self.briefs.daemon.proposals = Some((latest, pending.clone()));
        Ok(pending)
    }

    /// Keep `current` (open briefs of one scope) in step with `ids`: close
    /// them when `ids` is empty, else replace them by `raise()` once `ids`
    /// held still for [`SETTLE_MS`]. `latest` is the scope's newest brief:
    /// when it was dismissed for the same `ids`, nothing is raised.
    fn settle_brief(
        &mut self,
        scope: String,
        ids: Vec<String>,
        current: Vec<Brief>,
        latest: Option<PastBrief>,
        raise: impl FnOnce(&mut Self) -> Result<Vec<u64>, DaemonError>,
    ) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let mut seqs = Vec::new();
        if ids.is_empty() {
            self.briefs.daemon.seen.remove(&scope);
            for brief in current {
                seqs.extend(self.withdraw_daemon_brief(&brief, "nothing left to decide")?);
            }
            return Ok(seqs);
        }
        let dismissed = latest.is_some_and(|latest| {
            latest.status == BriefStatus::Dismissed && latest.checklist == ids
        });
        if (current.len() == 1 && checklist_ids(&current[0]) == ids)
            || (current.is_empty() && dismissed)
        {
            self.briefs.daemon.seen.remove(&scope);
            return Ok(seqs);
        }
        let since = match self.briefs.daemon.seen.get(&scope) {
            Some((seen, since)) if *seen == ids => *since,
            _ => {
                self.briefs.daemon.seen.insert(scope, (ids, now));
                return Ok(seqs);
            }
        };
        if now.saturating_sub(since) < SETTLE_MS {
            return Ok(seqs);
        }
        self.briefs.daemon.seen.remove(&scope);
        for brief in current {
            seqs.extend(self.withdraw_daemon_brief(&brief, "replaced by a newer list")?);
        }
        seqs.extend(raise(self)?);
        Ok(seqs)
    }

    pub(crate) fn withdraw_daemon_brief(
        &mut self,
        brief: &Brief,
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        self.withdraw_brief(&brief.id, Some(why.into()))
    }

    pub(crate) fn raise_daemon_brief(
        &mut self,
        new: crate::briefs::NewBrief,
    ) -> Result<Vec<u64>, DaemonError> {
        Ok(self.create_brief(new, None)?.1)
    }

    fn sync_proposed_stages(
        &mut self,
        run: &Run,
        global: &GlobalSettings,
        open: &[Brief],
        stages: &[Stage],
    ) -> Result<Vec<u64>, DaemonError> {
        let proposed: Vec<Stage> = if run.settings.effective_auto_accept_stages(global) {
            Vec::new()
        } else {
            run.pipeline
                .stages
                .iter()
                .filter_map(|id| stages.iter().find(|stage| stage.id == *id))
                .filter(|stage| !stage.accepted && stage.status == StageStatus::Queued)
                .cloned()
                .collect()
        };
        let current = Self::run_daemon_briefs(open, BRIEF_KIND_PROPOSED_STAGES, run);
        let ids: Vec<String> = proposed.iter().map(|stage| stage.id.0.clone()).collect();
        // Only a non-empty set looks at the latest brief: reading every
        // brief for each open plan every round starved the daemon lock.
        let latest = if ids.is_empty() {
            None
        } else {
            self.latest_daemon_brief(BRIEF_KIND_PROPOSED_STAGES, |brief| {
                brief.run_id.as_ref() == Some(&run.id)
            })?
        };
        let run_id = run.id.clone();
        self.settle_brief(
            format!("stages:{}", run.id.0),
            ids,
            current,
            latest,
            |daemon| {
                let n = proposed.len();
                let mut text = String::new();
                for stage in &proposed {
                    text.push_str(&format!("- **{}**", stage.title.trim()));
                    let spec = first_line(&stage.spec, 200);
                    if !spec.is_empty() {
                        text.push_str(&format!(": {spec}"));
                    }
                    text.push('\n');
                }
                let items = proposed
                    .iter()
                    .map(|stage| BriefChecklistItem {
                        id: stage.id.0.clone(),
                        label: stage.title.trim().to_string(),
                        checked: true,
                    })
                    .collect();
                let mut blocks = vec![BriefBlock::Markdown { text }];
                blocks.extend(pick_blocks(items));
                daemon.raise_daemon_brief(crate::briefs::NewBrief {
                    permission: None,
                    run_id,
                    from: BRIEF_FROM_DAEMON.into(),
                    attempt_id: None,
                    stage_id: None,
                    to: Some(BriefTarget::User),
                    urgency: BriefUrgency::Soon,
                    title: format!(
                        "Accept {n} proposed stage{}?",
                        if n == 1 { "" } else { "s" }
                    ),
                    blocks,
                    answer_spec: Some(BriefAnswerKind::Checklist),
                    default_answer: None,
                    timeout_secs: None,
                    needs_desk: false,
                    kind: Some(BRIEF_KIND_PROPOSED_STAGES.into()),
                    actions: Vec::new(),
                })
            },
        )
    }

    fn sync_knowledge_brief(
        &mut self,
        runs: &[Run],
        global: &GlobalSettings,
    ) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let window = self.escalation_ms()?;
        let pending = self.pending_proposals()?;
        self.brief_lap("know_pending");
        let mut workspaces: Vec<String> = pending
            .iter()
            .map(|proposal| proposal.workspace_id.clone())
            .collect();
        let open = self.open_daemon_briefs(BRIEF_KIND_KNOWLEDGE)?;
        self.brief_lap("know_open");
        // A brief's workspace is its run's.
        let workspace_of = |run_id: Option<&RunId>| {
            run_id.and_then(|run_id| {
                runs.iter()
                    .find(|run| run.id == *run_id)
                    .map(|run| workspace_key(&run.root, &run.id))
            })
        };
        workspaces.extend(
            open.iter()
                .filter_map(|brief| workspace_of(brief.run_id.as_ref())),
        );
        // Read once, for every run asked whether it has an orchestrator.
        let mut panes: Option<Vec<Pane>> = None;
        workspaces.sort();
        workspaces.dedup();
        let mut seqs = Vec::new();
        for workspace in workspaces {
            let mut has_orchestrator = HashMap::new();
            let mut listed = Vec::new();
            for proposal in pending.iter().filter(|p| p.workspace_id == workspace) {
                let source = proposal
                    .source
                    .run_id
                    .as_ref()
                    .and_then(|run_id| runs.iter().find(|run| run.id == *run_id));
                // Auto-accept resolves its plan's proposals, except new
                // entries with possible duplicates: those wait for a person.
                let held = proposal.target.is_none() && !proposal.possible_duplicates.is_empty();
                if !held
                    && source
                        .is_some_and(|run| run.settings.effective_auto_accept_knowledge(global))
                {
                    continue;
                }
                // A worker's proposal is its orchestrator's to review first,
                // for the escalation window (awake time: the orchestrator
                // slept with the PC): only then do the panes matter.
                let proposed_at = proposal.proposed_at.parse::<u64>().unwrap_or(0);
                let triaged = matches!(
                    proposal.author.role,
                    KnowledgeRole::Worker | KnowledgeRole::Agent
                ) && !self.deadline_passed(
                    now,
                    proposed_at,
                    proposed_at.saturating_add(window),
                ) && match source {
                    Some(run) => match has_orchestrator.get(&run.id.0) {
                        Some(has) => *has,
                        None => {
                            let panes = match &mut panes {
                                Some(panes) => panes,
                                None => panes.insert(self.journal.panes()?),
                            };
                            let has = crate::briefs::has_orchestrator_in(run, panes);
                            has_orchestrator.insert(run.id.0.clone(), has);
                            has
                        }
                    },
                    None => false,
                };
                if triaged {
                    continue;
                }
                listed.push(proposal.clone());
            }
            let current: Vec<Brief> = open
                .iter()
                .filter(|brief| {
                    workspace_of(brief.run_id.as_ref()).as_deref() == Some(workspace.as_str())
                })
                .cloned()
                .collect();
            let run_id = listed
                .iter()
                .find_map(|proposal| proposal.source.run_id.clone())
                .filter(|run_id| runs.iter().any(|run| run.id == *run_id))
                .or_else(|| {
                    runs.iter()
                        .find(|run| !run.archived && workspace_key(&run.root, &run.id) == workspace)
                        .map(|run| run.id.clone())
                });
            let Some(run_id) = run_id else { continue };
            self.brief_lap("know_listed");
            let ids: Vec<String> = listed.iter().map(|p| p.id.0.clone()).collect();
            let latest = if ids.is_empty() {
                None
            } else {
                self.latest_daemon_brief(BRIEF_KIND_KNOWLEDGE, |brief| {
                    workspace_of(brief.run_id.as_ref()).as_deref() == Some(workspace.as_str())
                })?
            };
            seqs.extend(self.settle_brief(
                format!("knowledge:{workspace}"),
                ids,
                current,
                latest,
                |daemon| {
                    let n = listed.len();
                    let mut text = String::new();
                    for proposal in &listed {
                        let what = match (&proposal.target, proposal.retire) {
                            (Some(target), true) => format!("retire {}", target.0),
                            (Some(target), false) => format!("replace {}", target.0),
                            (None, _) => "new".into(),
                        };
                        text.push_str(&format!(
                            "- **{}** ({what}): {}\n  Why: {}\n",
                            proposal.title.trim(),
                            first_line(&proposal.body, 240),
                            first_line(&proposal.reason, 200)
                        ));
                        if !proposal.possible_duplicates.is_empty() {
                            let ids: Vec<&str> = proposal
                                .possible_duplicates
                                .iter()
                                .map(|id| id.0.as_str())
                                .collect();
                            text.push_str(&format!(
                                "  Possible duplicate of {}: left unchecked; accept it only if it says something new.\n",
                                ids.join(", ")
                            ));
                        }
                    }
                    let items = listed
                        .iter()
                        .map(|proposal| BriefChecklistItem {
                            id: proposal.id.0.clone(),
                            label: proposal.title.trim().to_string(),
                            checked: proposal.target.is_some()
                                || proposal.possible_duplicates.is_empty(),
                        })
                        .collect();
                    let mut blocks = vec![BriefBlock::Markdown { text }];
                    blocks.extend(pick_blocks(items));
                    // A possible duplicate is left unchecked: accepting all
                    // would take it too.
                    let held = listed.iter().any(|proposal| {
                        proposal.target.is_none() && !proposal.possible_duplicates.is_empty()
                    });
                    for block in &mut blocks {
                        if let (BriefBlock::Choice { recommended, .. }, true) = (block, held) {
                            *recommended = Some("pick".into());
                        }
                    }
                    daemon.raise_daemon_brief(crate::briefs::NewBrief {
                        permission: None,
                        run_id,
                        from: BRIEF_FROM_DAEMON.into(),
                        attempt_id: None,
                        stage_id: None,
                        to: Some(BriefTarget::User),
                        urgency: BriefUrgency::Soon,
                        title: format!(
                            "Accept {n} workspace knowledge proposal{}?",
                            if n == 1 { "" } else { "s" }
                        ),
                        blocks,
                        answer_spec: Some(BriefAnswerKind::Checklist),
                        default_answer: None,
                        timeout_secs: None,
                        needs_desk: false,
                        kind: Some(BRIEF_KIND_KNOWLEDGE.into()),
                        actions: Vec::new(),
                    })
                },
            )?);
        }
        Ok(seqs)
    }

    /// The land brief of a plan whose every stage is done.
    fn sync_land_brief(
        &mut self,
        run: &Run,
        open: &[Brief],
        stages: &[Stage],
        tips: &[(String, Option<String>)],
    ) -> Result<Vec<u64>, DaemonError> {
        let current = Self::run_daemon_briefs(open, BRIEF_KIND_LAND, run);
        // Its Land is being carried out: once landed, the brief is recorded
        // answered, not withdrawn under it.
        if current
            .iter()
            .any(|brief| self.briefs.daemon.answering.contains(&brief.id))
        {
            return Ok(Vec::new());
        }
        let finished = plan_finished_in(run, stages);
        let landed = run.branches.iter().zip(tips).all(|(branch, (_, tip))| {
            tip.is_none()
                || branch
                    .landed
                    .as_ref()
                    .is_some_and(|landed| Some(&landed.to) == tip.as_ref())
        });
        let key = tips_key(tips);
        let mut seqs = Vec::new();
        if !finished || landed {
            self.briefs.daemon.land_checked.remove(&run.id.0);
            for brief in current {
                let why = if landed {
                    "the plan was landed"
                } else {
                    "the plan has unfinished stages again"
                };
                seqs.extend(self.withdraw_daemon_brief(&brief, why)?);
            }
            return Ok(seqs);
        }
        if self.briefs.daemon.land_checked.get(&run.id.0) == Some(&key) {
            return Ok(seqs);
        }
        self.briefs
            .daemon
            .land_checked
            .insert(run.id.0.clone(), key.clone());
        let mut stale = Vec::new();
        for brief in current {
            if land_brief_key(&brief).as_deref() == Some(key.as_str()) {
                return Ok(seqs);
            }
            stale.push(brief);
        }
        for brief in &stale {
            seqs.extend(self.withdraw_daemon_brief(brief, "the plan branch moved")?);
        }
        // Asked for this tip already ("Not yet", dismissed, or landed by
        // hand since).
        let asked = self.brief_log()?.by_id.values().any(|brief| {
            brief.run_id.as_ref() == Some(&run.id)
                && brief.kind.as_deref() == Some(BRIEF_KIND_LAND)
                && matches!(brief.status, BriefStatus::Answered | BriefStatus::Dismissed)
                && brief.land_key.as_deref() == Some(key.as_str())
        });
        if asked {
            return Ok(seqs);
        }
        // The preview runs Git, seconds for a big multi-repo plan: serving,
        // the maintenance thread takes it outside the lock and the brief is
        // raised from there (`apply_land_preview`).
        if self.serving {
            let queued = &mut self.briefs.daemon.land_previews;
            queued.retain(|(id, _)| *id != run.id);
            queued.push((run.id.clone(), key));
            return Ok(seqs);
        }
        let preview = self.land_preview(&run.id, None);
        seqs.extend(self.raise_previewed_land_brief(run, preview)?);
        Ok(seqs)
    }

    /// Mark `brief_id`'s answer as being carried out stepwise (`http`), or
    /// no longer.
    pub(crate) fn set_brief_answering(&mut self, brief_id: &str, answering: bool) {
        let set = &mut self.briefs.daemon.answering;
        if answering {
            set.insert(brief_id.to_string());
        } else {
            set.remove(brief_id);
        }
    }

    /// Whether every stage of the plan is done (and it has plan branches).
    fn plan_finished(&self, run: &Run) -> Result<bool, DaemonError> {
        Ok(plan_finished_in(run, &self.journal.stages_of_run(&run.id)?))
    }

    fn raise_previewed_land_brief(
        &mut self,
        run: &Run,
        preview: Result<LandingPreview, DaemonError>,
    ) -> Result<Vec<u64>, DaemonError> {
        let preview = match preview {
            Ok(preview) => preview,
            Err(error) => {
                tracing::warn!(run = %run.id.0, %error, "no landing preview for the land brief");
                return Ok(Vec::new());
            }
        };
        // A repo that could not be previewed would make the brief offer a
        // landing that is refused: the next poll tries again.
        if !preview.failed.is_empty() {
            let repos: Vec<&str> = preview
                .failed
                .iter()
                .map(|failed| failed.repo.as_str())
                .collect();
            tracing::warn!(run = %run.id.0, repos = %repos.join(","), "land brief waits: repos not previewed");
            return Ok(Vec::new());
        }
        if preview.repos.iter().all(|repo| repo.commits.is_empty()) {
            return Ok(Vec::new());
        }
        self.raise_land_brief(run, &preview)
    }

    /// The land briefs' queued previews, their journal reads made here
    /// (under the lock); the maintenance thread runs their Git without it.
    pub(crate) fn take_land_previews(&mut self) -> Vec<LandPreviewJob> {
        std::mem::take(&mut self.briefs.daemon.land_previews)
            .into_iter()
            .map(|(run_id, key)| LandPreviewJob {
                inputs: self.land_preview_job(&run_id, None),
                run_id,
                key,
            })
            .collect()
    }

    /// Raise the land brief a preview was taken for, unless the plan moved
    /// on meanwhile (other plan tips, a stage reopened, archived, a brief
    /// raised or decided since): the next poll decides again then.
    pub(crate) fn apply_land_preview(
        &mut self,
        taken: LandPreview,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(run) = self
            .run_by_id(&taken.run_id)
            .filter(|run| run.kind == RunKind::Plan && !run.archived)
        else {
            return Ok(Vec::new());
        };
        let current = self.briefs.daemon.land_checked.get(&run.id.0) == Some(&taken.key)
            && tips_key(&plan_tips(&run)) == taken.key
            && self.plan_finished(&run)?
            && !self
                .open_daemon_briefs(BRIEF_KIND_LAND)?
                .iter()
                .any(|brief| brief.run_id.as_ref() == Some(&run.id));
        if !current {
            return Ok(Vec::new());
        }
        self.raise_previewed_land_brief(&run, taken.preview)
    }

    fn raise_land_brief(
        &mut self,
        run: &Run,
        preview: &LandingPreview,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        // The land brief sums up the plan's done reports.
        for report in self
            .open_daemon_briefs(BRIEF_KIND_DONE_REPORT)?
            .into_iter()
            .filter(|brief| brief.run_id.as_ref() == Some(&run.id))
        {
            seqs.extend(self.withdraw_daemon_brief(&report, "the plan is ready to land")?);
        }
        let mut bases: Vec<&str> = preview
            .repos
            .iter()
            .map(|repo| repo.base_branch.as_str())
            .collect();
        bases.dedup();
        let into = match bases.as_slice() {
            [one] => (*one).to_string(),
            _ => "their bases".into(),
        };
        let multi = preview.repos.iter().any(|repo| !repo.repo.is_empty());
        let rows = preview
            .repos
            .iter()
            .map(|repo| {
                vec![
                    if repo.repo.is_empty() {
                        ".".into()
                    } else {
                        repo.repo.clone()
                    },
                    format!("{} ← {}", repo.base_branch, repo.plan_branch),
                    repo.commits.len().to_string(),
                    repo.files.len().to_string(),
                    if repo.blocking.is_empty() {
                        "ready".into()
                    } else {
                        first_line(&repo.blocking.join("; "), 160)
                    },
                ]
            })
            .collect();
        let mut text = String::new();
        for repo in &preview.repos {
            if repo.commits.is_empty() {
                continue;
            }
            if multi {
                text.push_str(&format!("**{}**\n", repo.repo));
            }
            for commit in repo.commits.iter().take(LAND_LIST_MAX) {
                let sha: String = commit.sha.chars().take(8).collect();
                text.push_str(&format!("- `{sha}` {}\n", commit.subject.trim()));
            }
            if repo.commits.len() > LAND_LIST_MAX {
                text.push_str(&format!(
                    "- and {} more commits\n",
                    repo.commits.len() - LAND_LIST_MAX
                ));
            }
            let files: Vec<String> = repo
                .files
                .iter()
                .take(LAND_LIST_MAX)
                .map(|file| format!("`{file}`"))
                .collect();
            text.push_str(&format!("Files: {}", files.join(", ")));
            if repo.files.len() > LAND_LIST_MAX {
                text.push_str(&format!(" and {} more", repo.files.len() - LAND_LIST_MAX));
            }
            text.push_str("\n\n");
        }
        text.push_str(&preview.confirmation);
        let expect = preview
            .repos
            .iter()
            .map(|repo| LandExpectation {
                repo: repo.repo.clone(),
                base_sha: repo.base_sha.clone(),
                plan_sha: repo.plan_sha.clone(),
            })
            .collect();
        let actions = vec![
            BriefAction {
                id: "land".into(),
                label: "Land".into(),
                command: Some(Command::RunLand {
                    run_id: run.id.clone(),
                    repos: None,
                    expect,
                    skip_verify: None,
                    allow_failed: None,
                    by: None,
                }),
                recommended: true,
            },
            BriefAction {
                id: "not-yet".into(),
                label: "Not yet".into(),
                command: None,
                recommended: false,
            },
            BriefAction {
                id: "ask".into(),
                label: "Ask the orchestrator".into(),
                command: None,
                recommended: false,
            },
        ];
        seqs.extend(self.raise_daemon_brief(crate::briefs::NewBrief {
            permission: None,
            run_id: run.id.clone(),
            from: BRIEF_FROM_DAEMON.into(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Soon,
            title: format!("Land {} into {into}?", run.title.trim()),
            blocks: vec![
                BriefBlock::Table {
                    columns: ["Repo", "Branches", "Commits", "Files", "Status"]
                        .map(String::from)
                        .to_vec(),
                    rows,
                },
                BriefBlock::Markdown { text },
                BriefBlock::TextInput {
                    label: "Question for the orchestrator (with Ask)".into(),
                    placeholder: None,
                    multiline: true,
                },
            ],
            answer_spec: Some(BriefAnswerKind::Action),
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            kind: Some(BRIEF_KIND_LAND.into()),
            actions,
        })?);
        Ok(seqs)
    }

    /// A worker reported done: an fyi brief with its summary for the user.
    /// A newer report of the stage replaces an open one.
    pub(crate) fn raise_done_report(
        &mut self,
        run_id: &RunId,
        stage: &Stage,
        outcome: AttemptStatus,
        summary: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        for older in self
            .open_daemon_briefs(BRIEF_KIND_DONE_REPORT)?
            .into_iter()
            .filter(|brief| brief.run_id.as_ref() == Some(run_id))
            .filter(|brief| brief.stage_id.as_ref() == Some(&stage.id))
        {
            seqs.extend(self.withdraw_daemon_brief(&older, "a newer report replaced it")?);
        }
        let succeeded = outcome == AttemptStatus::Succeeded;
        let summary = summary.trim();
        let action = |id: &str, label: &str| BriefAction {
            id: id.into(),
            label: label.into(),
            command: None,
            recommended: false,
        };
        seqs.extend(self.raise_daemon_brief(crate::briefs::NewBrief {
            permission: None,
            run_id: run_id.clone(),
            from: BRIEF_FROM_DAEMON.into(),
            attempt_id: None,
            stage_id: Some(stage.id.clone()),
            to: Some(BriefTarget::User),
            urgency: if succeeded {
                BriefUrgency::Fyi
            } else {
                BriefUrgency::Soon
            },
            title: format!(
                "{} {}",
                stage.title.trim(),
                if succeeded { "is done" } else { "failed" }
            ),
            blocks: vec![
                BriefBlock::Markdown {
                    text: if summary.is_empty() {
                        "(no summary)".into()
                    } else {
                        let mut text: String = summary.chars().take(2000).collect();
                        if summary.chars().count() > 2000 {
                            text.push('…');
                        }
                        text
                    },
                },
                BriefBlock::TextInput {
                    label: "Note for the orchestrator (optional)".into(),
                    placeholder: None,
                    multiline: true,
                },
            ],
            answer_spec: Some(BriefAnswerKind::Action),
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            kind: Some(BRIEF_KIND_DONE_REPORT.into()),
            actions: vec![
                action("follow-up", "Propose follow-up"),
                action("ask-why", "Ask why"),
                action("ok", "OK"),
            ],
        })?);
        Ok(seqs)
    }

    /// What answering a daemon brief does, as commands.
    pub(crate) fn daemon_brief_effects(
        &self,
        brief: &Brief,
        answer: &BriefAnswer,
    ) -> Result<Vec<Command>, DaemonError> {
        let Some(run_id) = brief.run_id.clone() else {
            return Ok(Vec::new());
        };
        let ids = checklist_ids(brief);
        let accepted = accepted_ids(answer, &ids);
        let note = answer
            .text
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty());
        let to_orchestrator = |subject: String, body: String| Command::MessageSend {
            run_id: run_id.clone(),
            from: "user".into(),
            to: "orchestrator".into(),
            message_type: "user_request".into(),
            subject,
            body,
            stage_id: brief.stage_id.clone(),
            attempt_id: None,
            urgent: false,
            forward_of: None,
        };
        let note_line = note
            .map(|note| format!("\nThe user adds: {note}"))
            .unwrap_or_default();
        Ok(match brief.kind.as_deref() {
            Some(BRIEF_KIND_PROPOSED_STAGES) => {
                let stages = self.journal.stages_of_run(&run_id)?;
                ids.iter()
                    .filter(|id| {
                        stages
                            .iter()
                            .any(|stage| stage.id.0 == **id && !stage.accepted)
                    })
                    .map(|id| {
                        let stage_id = StageId(id.clone());
                        if accepted.contains(id) {
                            Command::PlanAcceptProposed {
                                run_id: run_id.clone(),
                                stage_id,
                            }
                        } else {
                            Command::PlanRemoveStage {
                                run_id: run_id.clone(),
                                stage_id,
                                reason: None,
                                by: None,
                            }
                        }
                    })
                    .collect()
            }
            Some(BRIEF_KIND_KNOWLEDGE) => {
                let pending = self.journal.knowledge_proposals(true)?;
                ids.iter()
                    .filter(|id| pending.iter().any(|proposal| proposal.id.0 == **id))
                    .map(|id| Command::KnowledgeResolve {
                        proposal_id: KnowledgeProposalId(id.clone()),
                        accept: accepted.contains(id),
                        by: None,
                        edit: None,
                        note: (!accepted.contains(id))
                            .then(|| "not picked in the knowledge brief".to_string()),
                    })
                    .collect()
            }
            // A Claude account's login brief: "Open setup terminal".
            Some(BRIEF_KIND_LOGIN) if crate::claude_setup::login_brief_account(brief).is_some() => {
                brief
                    .actions
                    .iter()
                    .find(|action| Some(action.id.as_str()) == answer.action.as_deref())
                    .and_then(|action| action.command.clone())
                    .into_iter()
                    .collect()
            }
            Some(BRIEF_KIND_ROLE_CLAIM | BRIEF_KIND_ROLE_CHARTER) => brief
                .actions
                .iter()
                .find(|action| Some(action.id.as_str()) == answer.action.as_deref())
                .and_then(|action| action.command.clone())
                .into_iter()
                .collect(),
            Some(BRIEF_KIND_APPROVAL) if crate::cloud::is_push_approval(brief) => {
                crate::cloud::approval_effects(brief, answer.action.as_deref())
            }
            Some(BRIEF_KIND_APPROVAL) if crate::cloud_mailbox::is_repo_approval(brief) => {
                crate::cloud_mailbox::repo_approval_effects(brief, answer.action.as_deref())
            }
            Some(BRIEF_KIND_RELEASE) => match answer.action.as_deref() {
                Some("push") => brief
                    .actions
                    .iter()
                    .find(|action| action.id == "push")
                    .and_then(|action| action.command.clone())
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            },
            Some(BRIEF_KIND_CHECK_HOST_POWER_ON) => match answer.action.as_deref() {
                Some("power-on") => brief
                    .actions
                    .iter()
                    .find(|action| action.id == "power-on")
                    .and_then(|action| action.command.clone())
                    .into_iter()
                    .collect(),
                _ => Vec::new(),
            },
            Some(BRIEF_KIND_LAND) => match answer.action.as_deref() {
                Some("land") => brief
                    .actions
                    .iter()
                    .find(|action| action.id == "land")
                    .and_then(|action| action.command.clone())
                    .into_iter()
                    .collect(),
                Some("ask") => vec![to_orchestrator(
                    format!("The user asks about landing {}", run_id.0),
                    format!(
                        "The user asks before landing this plan ({}): {}\nAnswer them in your session; when they should decide something, raise a brief.",
                        brief.title,
                        note.unwrap_or("what should they know before landing it?")
                    ),
                )],
                _ => Vec::new(),
            },
            Some(BRIEF_KIND_DONE_REPORT) => match answer.action.as_deref() {
                Some("follow-up") => vec![to_orchestrator(
                    format!("Propose a follow-up: {}", brief.title),
                    format!(
                        "The user asks you to propose a follow-up stage to '{}' (its done report, brief {}).{note_line}\nPropose it with `sambl plan add --run {} ... --proposed`.",
                        brief.title, brief.id, run_id.0
                    ),
                )],
                Some("ask-why") => vec![to_orchestrator(
                    format!("Why: {}", brief.title),
                    format!(
                        "The user asks why '{}' turned out as its done report says (brief {}).{note_line}\nLook at the stage's report and attempt, then answer them in your session.",
                        brief.title, brief.id
                    ),
                )],
                _ => Vec::new(),
            },
            _ => Vec::new(),
        })
    }

    /// Carry out a daemon brief's answer before it is journaled, but for
    /// the commands in `ran`, carried out already (stepwise).
    pub(crate) fn apply_daemon_brief(
        &mut self,
        brief: &Brief,
        answer: &BriefAnswer,
        ran: &[Command],
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        for command in self.daemon_brief_effects(brief, answer)? {
            if !crate::briefs::ran_already(ran, &command) {
                seqs.extend(self.execute(command)?);
            }
        }
        if brief.kind.as_deref() == Some(BRIEF_KIND_RELEASE)
            && answer.action.as_deref() != Some("push")
        {
            seqs.extend(self.release_declined(brief)?);
        }
        if brief.kind.as_deref() == Some(BRIEF_KIND_MEMORY_WAIT) {
            seqs.extend(self.answer_memory_wait(answer.action.as_deref())?);
        }
        Ok(seqs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    fn clocked(daemon: &mut Daemon) -> Arc<AtomicU64> {
        let clock = Arc::new(AtomicU64::new(1_000_000));
        let now = Arc::clone(&clock);
        daemon.set_clock(Arc::new(move || now.load(Ordering::SeqCst)));
        clock
    }

    fn stages_brief(daemon: &mut Daemon, run: &RunId, ids: &[&str]) -> String {
        let items = ids
            .iter()
            .map(|id| BriefChecklistItem {
                id: (*id).into(),
                label: (*id).into(),
                checked: true,
            })
            .collect();
        daemon
            .raise_daemon_brief(crate::briefs::NewBrief {
                permission: None,
                run_id: run.clone(),
                from: BRIEF_FROM_DAEMON.into(),
                attempt_id: None,
                stage_id: None,
                to: Some(BriefTarget::User),
                urgency: BriefUrgency::Soon,
                title: "Accept?".into(),
                blocks: pick_blocks(items),
                answer_spec: Some(BriefAnswerKind::Checklist),
                default_answer: None,
                timeout_secs: None,
                needs_desk: false,
                kind: Some(BRIEF_KIND_PROPOSED_STAGES.into()),
                actions: Vec::new(),
            })
            .unwrap();
        daemon.journal.briefs().unwrap().pop().unwrap().id
    }

    /// The log of past briefs is read once, then follows the brief events:
    /// a dismissal, a restore, a newer brief and a withdrawal all show, and
    /// it ends up as a fresh read of every brief would.
    #[test]
    fn the_brief_log_reads_every_brief_once_then_follows_brief_events() {
        let dir = sambl_natives::scratch::TempGuard::unique("brief-log");
        let mut daemon = Daemon::in_memory().unwrap();
        daemon
            .execute(Command::RunCreate {
                by: None,
                name: "log".into(),
                root: dir.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
            })
            .unwrap();
        let run = daemon.snapshot().unwrap().runs[0].id.clone();
        let latest = |daemon: &mut Daemon| {
            daemon
                .latest_daemon_brief(BRIEF_KIND_PROPOSED_STAGES, |brief| {
                    brief.run_id.as_ref() == Some(&run)
                })
                .unwrap()
                .map(|brief| (brief.status, brief.checklist.join(",")))
        };
        assert_eq!(latest(&mut daemon), None);
        let first = stages_brief(&mut daemon, &run, &["s1"]);
        assert_eq!(latest(&mut daemon), Some((BriefStatus::Open, "s1".into())));
        daemon
            .execute(Command::BriefDismiss {
                brief_id: first.clone(),
                by: Some(BriefResponder::User),
                by_id: None,
            })
            .unwrap();
        assert_eq!(
            latest(&mut daemon),
            Some((BriefStatus::Dismissed, "s1".into()))
        );
        daemon
            .execute(Command::BriefRestore {
                brief_id: first.clone(),
            })
            .unwrap();
        assert_eq!(latest(&mut daemon), Some((BriefStatus::Open, "s1".into())));
        let second = stages_brief(&mut daemon, &run, &["s1", "s2"]);
        daemon
            .withdraw_daemon_brief(&daemon.journal.brief(&second).unwrap().unwrap(), "gone")
            .unwrap();
        // Other events leave it as it is.
        daemon
            .journal
            .append(&Event::AttemptHeartbeat {
                attempt_id: "attempt-x".into(),
                heartbeat_at: "1".into(),
            })
            .unwrap();
        assert_eq!(
            latest(&mut daemon),
            Some((BriefStatus::Withdrawn, "s1,s2".into()))
        );
        assert_eq!(daemon.brief_log_loads(), 1);
        let log = daemon.brief_log().unwrap();
        let order = log.order.clone();
        let statuses: Vec<BriefStatus> = order.iter().map(|id| log.by_id[id].status).collect();
        let fresh = daemon.journal.briefs().unwrap();
        assert_eq!(
            order,
            fresh
                .iter()
                .map(|brief| brief.id.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            statuses,
            fresh.iter().map(|brief| brief.status).collect::<Vec<_>>()
        );
    }

    /// Serving, the plan tips come from the maintenance thread's reads
    /// outside the lock: a sync reads only a branch it never saw, a moved
    /// branch shows once the job read it, and branches of plans no longer
    /// open are dropped.
    #[test]
    fn served_syncs_take_plan_tips_read_outside_the_lock() {
        let (repo, _) = crate::tests::test_repo("plan-tips-unlocked");
        let mut daemon = Daemon::in_memory().unwrap();
        let run_id =
            crate::tests::plan_on(&mut daemon, &repo, "tips", crate::WorktreePolicy::Isolated);
        let first = crate::tests::plan_with_work(&mut daemon, &run_id, "work", &[("a.txt", "a\n")]);
        let clock = clocked(&mut daemon);
        daemon.serving = true;
        let cached = |daemon: &Daemon| -> Vec<Option<String>> {
            daemon.briefs.daemon.tips.values().cloned().collect()
        };
        assert!(daemon.take_plan_tips().is_none(), "nothing to read yet");
        daemon.sync_daemon_briefs().unwrap();
        assert_eq!(cached(&daemon), [Some(first.clone())], "read once inline");
        // The plan branch moves: the syncs keep the tip read until the job
        // reads it again.
        let plan = daemon.plan_worktree_path(&run_id);
        std::fs::write(plan.join("b.txt"), "b\n").unwrap();
        crate::tests::commit_all(&plan, "more");
        let second = crate::tests::git_out(&plan, &["rev-parse", "HEAD"]);
        assert_ne!(first, second);
        clock.fetch_add(SYNC_EVERY_MS, Ordering::SeqCst);
        daemon.sync_daemon_briefs().unwrap();
        assert_eq!(cached(&daemon), [Some(first.clone())]);
        let job = daemon.take_plan_tips().expect("due");
        assert!(daemon.take_plan_tips().is_none(), "not again until due");
        let read = job.run();
        daemon.apply_plan_tips(read);
        assert_eq!(cached(&daemon), [Some(second.clone())]);
        clock.fetch_add(SYNC_EVERY_MS, Ordering::SeqCst);
        daemon.sync_daemon_briefs().unwrap();
        let synced = daemon.briefs.daemon.plans_synced.clone().unwrap().1;
        assert!(synced.contains(&second), "{synced}");
        // A branch no plan open now wants is not read any more.
        daemon
            .briefs
            .daemon
            .tips
            .insert((repo.join("gone"), "sambl/plan/gone".into()), None);
        clock.fetch_add(SYNC_EVERY_MS, Ordering::SeqCst);
        daemon.sync_daemon_briefs().unwrap();
        assert_eq!(cached(&daemon), [Some(second)]);
        let _ = worktrees::remove(&repo, &plan, true);
        let _ = std::fs::remove_dir_all(&plan);
        let _ = std::fs::remove_dir_all(&repo);
    }

    #[test]
    fn approval_answers_accept_all_or_the_checked_ones() {
        let ids = vec!["a".to_string(), "b".to_string()];
        let all = BriefAnswer {
            choice: Some("accept-all".into()),
            ..Default::default()
        };
        assert_eq!(accepted_ids(&all, &ids), ids);
        let picked = BriefAnswer {
            choice: Some("pick".into()),
            checked: vec!["b".into()],
            ..Default::default()
        };
        assert_eq!(accepted_ids(&picked, &ids), vec!["b".to_string()]);
    }
}
