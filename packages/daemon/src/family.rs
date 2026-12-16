//! Subplans (docs/subplans-and-workspace-knowledge.md): a plan's parent, the
//! plan-level waits between sibling plans, their validation, when a wait
//! holds and is released, and the aggregated progress of a parent.
//!
//! Gating starts no stage of a waiting plan and creates no attempt for it;
//! `reconcile_runnable_stage` asks [`plan_wait_reason`] after its pause and
//! start-policy checks.

use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::HashSet;

/// How far a plan's own approved stages got.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnState {
    /// No approved stage and no active attempt: a plan still being drafted.
    Empty,
    Finished,
    Unfinished,
}

/// Steps of a plan, or of a parent and its subplans that are not archived.
/// Proposed stages count toward `proposed` only, as in the UI's plan status.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct PlanProgress {
    pub done: usize,
    pub total: usize,
    pub proposed: usize,
    /// Subplans counted (not archived ones).
    pub children: usize,
}

impl PlanProgress {
    pub fn percent(&self) -> usize {
        (self.done * 100 + self.total / 2)
            .checked_div(self.total)
            .unwrap_or(0)
    }
}

pub(crate) fn find_run<'a>(runs: &'a [Run], run_id: &RunId) -> Option<&'a Run> {
    runs.iter().find(|run| run.id == *run_id)
}

fn workspace_of(run: &Run) -> String {
    workspace_key(&run.root, &run.id)
}

fn describe(run: &Run) -> String {
    format!("\"{}\" ({})", run.title, run.id.0)
}

/// Subplans of `run_id`, archived ones included, in snapshot order.
pub(crate) fn children_of<'a>(runs: &'a [Run], run_id: &RunId) -> Vec<&'a Run> {
    runs.iter()
        .filter(|run| run.parent.as_ref() == Some(run_id))
        .collect()
}

/// Archived itself, or hidden with its archived parent.
pub(crate) fn effectively_archived(runs: &[Run], run: &Run) -> bool {
    run.archived
        || run
            .parent
            .as_ref()
            .and_then(|parent| find_run(runs, parent))
            .is_some_and(|parent| parent.archived)
}

/// Same workspace and same parent: the only plans one may wait for.
fn siblings(a: &Run, b: &Run) -> bool {
    workspace_of(a) == workspace_of(b) && a.parent == b.parent
}

fn own_stages<'a>(snapshot: &'a Snapshot, run: &Run) -> Vec<&'a Stage> {
    run.pipeline
        .stages
        .iter()
        .filter_map(|id| snapshot.stages.iter().find(|stage| stage.id == *id))
        .collect()
}

fn own_state(snapshot: &Snapshot, run: &Run) -> OwnState {
    let active = snapshot.attempts.iter().any(|attempt| {
        attempt.run_id == run.id
            && matches!(
                attempt.status,
                AttemptStatus::Created | AttemptStatus::Running
            )
    });
    let approved: Vec<&Stage> = own_stages(snapshot, run)
        .into_iter()
        .filter(|stage| stage.accepted)
        .collect();
    if active {
        OwnState::Unfinished
    } else if approved.is_empty() {
        OwnState::Empty
    } else if approved
        .iter()
        .all(|stage| matches!(stage.status, StageStatus::Done | StageStatus::Skipped))
    {
        OwnState::Finished
    } else {
        OwnState::Unfinished
    }
}

/// A plan is finished when it has approved stages, all done or skipped, and
/// no active attempt; an empty plan is not. A parent is finished when its
/// own stages are finished (or it has none) and every subplan that is not
/// archived is finished.
pub(crate) fn plan_finished(snapshot: &Snapshot, run_id: &RunId) -> bool {
    let Some(run) = find_run(&snapshot.runs, run_id) else {
        return false;
    };
    let own = own_state(snapshot, run);
    let children: Vec<&Run> = children_of(&snapshot.runs, run_id)
        .into_iter()
        .filter(|child| !child.archived)
        .collect();
    if children.is_empty() {
        return own == OwnState::Finished;
    }
    own != OwnState::Unfinished
        && children
            .iter()
            .all(|child| own_state(snapshot, child) == OwnState::Finished)
}

fn millis(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

/// Every plan branch has landed, with no attempt finished after its latest
/// landing. A plan without plan branches has nothing to land.
fn own_landed(snapshot: &Snapshot, run: &Run) -> bool {
    let mut latest = 0;
    for branch in &run.branches {
        let Some(landed) = &branch.landed else {
            return false;
        };
        latest = latest.max(millis(&landed.at).unwrap_or(0));
    }
    snapshot.attempts.iter().all(|attempt| {
        attempt.run_id != run.id
            || attempt
                .finished_at
                .as_deref()
                .and_then(millis)
                .is_none_or(|at| at <= latest || run.branches.is_empty())
    })
}

/// Finished, and landed with its subplans that are not archived.
pub(crate) fn plan_landed(snapshot: &Snapshot, run_id: &RunId) -> bool {
    let Some(run) = find_run(&snapshot.runs, run_id) else {
        return false;
    };
    plan_finished(snapshot, run_id)
        && own_landed(snapshot, run)
        && children_of(&snapshot.runs, run_id)
            .into_iter()
            .filter(|child| !child.archived)
            .all(|child| own_landed(snapshot, child))
}

/// Whether `wait`'s condition holds now (the latch aside).
pub(crate) fn wait_holds(snapshot: &Snapshot, wait: &PlanWait) -> bool {
    match wait.until {
        WaitUntil::Done => plan_finished(snapshot, &wait.run_id),
        WaitUntil::Landed => plan_landed(snapshot, &wait.run_id),
    }
}

/// Why the plan's stages can't start yet: its unreleased waits whose
/// condition doesn't hold. `None` = no wait gates it.
pub(crate) fn plan_wait_reason(snapshot: &Snapshot, run: &Run) -> Option<String> {
    let pending = pending_plan_waits(snapshot, run);
    (!pending.is_empty()).then(|| format!("waits for {}", pending.join(" and ")))
}

/// Each unreleased wait of `run` whose condition doesn't hold, as
/// `plan "title" (run-N) to finish` (or `to land`).
pub(crate) fn pending_plan_waits(snapshot: &Snapshot, run: &Run) -> Vec<String> {
    run.waits
        .iter()
        .filter(|wait| wait.released_at.is_none() && !wait_holds(snapshot, wait))
        .map(|wait| {
            let name = find_run(&snapshot.runs, &wait.run_id)
                .map(describe)
                .unwrap_or_else(|| wait.run_id.0.clone());
            let until = match wait.until {
                WaitUntil::Done => "finish",
                WaitUntil::Landed => "land",
            };
            format!("plan {name} to {until}")
        })
        .collect()
}

/// Steps of `run_id` and its subplans that are not archived.
pub(crate) fn plan_progress(snapshot: &Snapshot, run_id: &RunId) -> PlanProgress {
    let mut progress = PlanProgress::default();
    let Some(run) = find_run(&snapshot.runs, run_id) else {
        return progress;
    };
    let children: Vec<&Run> = children_of(&snapshot.runs, run_id)
        .into_iter()
        .filter(|child| !child.archived)
        .collect();
    progress.children = children.len();
    for member in std::iter::once(run).chain(children) {
        for stage in own_stages(snapshot, member) {
            if !stage.accepted {
                progress.proposed += 1;
                continue;
            }
            progress.total += 1;
            if matches!(stage.status, StageStatus::Done | StageStatus::Skipped) {
                progress.done += 1;
            }
        }
    }
    progress
}

/// The new waits of a plan: entries kept from `current` (same plan, same
/// condition) keep their release, new ones start unreleased.
pub(crate) fn merge_waits(current: &[PlanWait], specs: Vec<PlanWaitSpec>) -> Vec<PlanWait> {
    specs
        .into_iter()
        .map(|spec| PlanWait {
            released_at: current
                .iter()
                .find(|wait| wait.run_id == spec.run_id && wait.until == spec.until)
                .and_then(|wait| wait.released_at.clone()),
            run_id: spec.run_id,
            until: spec.until,
        })
        .collect()
}

/// Check the final state `candidate` of a created or edited plan against
/// the other plans: nesting depth, parent and sibling rules, and wait
/// cycles. `previous` is the plan before the edit (`None` on create).
pub(crate) fn validate_plan_family(
    snapshot: &Snapshot,
    candidate: &Run,
    previous: Option<&Run>,
) -> Result<(), String> {
    let mut all: Vec<Run> = snapshot
        .runs
        .iter()
        .filter(|run| run.id != candidate.id)
        .cloned()
        .collect();
    all.push(candidate.clone());
    let runs = &all[..];

    if let Some(parent_id) = &candidate.parent {
        if *parent_id == candidate.id {
            return Err("a plan cannot be its own parent".into());
        }
        let parent = find_run(runs, parent_id)
            .ok_or_else(|| format!("unknown parent plan {}", parent_id.0))?;
        if workspace_of(parent) != workspace_of(candidate) {
            return Err(format!(
                "parent plan {} belongs to another workspace; a subplan must share its parent's workspace",
                describe(parent)
            ));
        }
        if parent.parent.is_some() {
            return Err(format!(
                "plan {} is itself a subplan; subplans can't have subplans (max depth {MAX_PLAN_DEPTH})",
                describe(parent)
            ));
        }
        let children = children_of(runs, &candidate.id);
        if !children.is_empty() {
            let names: Vec<String> = children.iter().map(|child| describe(child)).collect();
            return Err(format!(
                "plan {} has subplans ({}); a parent can't become a subplan (max depth {MAX_PLAN_DEPTH})",
                describe(candidate),
                names.join(", ")
            ));
        }
        if parent.archived {
            return Err(format!(
                "parent plan {} is archived; restore it first",
                describe(parent)
            ));
        }
    }
    // Walk the parent chain with a visited set, so even a corrupt journal
    // can't loop.
    let mut seen = HashSet::new();
    let mut next = Some(candidate.id.clone());
    while let Some(id) = next {
        if !seen.insert(id.clone()) {
            return Err(format!("plan {} would be its own ancestor", id.0));
        }
        if seen.len() > MAX_PLAN_DEPTH {
            return Err(format!(
                "plans nest at most {MAX_PLAN_DEPTH} deep: a top-level plan and its subplans"
            ));
        }
        next = find_run(runs, &id).and_then(|run| run.parent.clone());
    }

    if candidate.waits.len() > MAX_PLAN_WAITS {
        return Err(format!(
            "a plan waits for at most {MAX_PLAN_WAITS} plans ({} given)",
            candidate.waits.len()
        ));
    }
    let mut targets = HashSet::new();
    for wait in &candidate.waits {
        if !targets.insert(&wait.run_id) {
            return Err(format!(
                "plan {} is listed twice in the waits",
                wait.run_id.0
            ));
        }
        if wait.run_id == candidate.id {
            return Err("a plan cannot wait for itself".into());
        }
        let target = find_run(runs, &wait.run_id)
            .ok_or_else(|| format!("unknown plan {} to wait for", wait.run_id.0))?;
        if candidate.parent.as_ref() == Some(&target.id) {
            return Err(format!(
                "a subplan cannot wait for its parent plan {}: the parent's progress includes it",
                describe(target)
            ));
        }
        if target.parent.as_ref() == Some(&candidate.id) {
            return Err(format!(
                "a plan cannot wait for its own subplan {}: its progress includes it",
                describe(target)
            ));
        }
        if !siblings(candidate, target) {
            return Err(format!(
                "plan {} is not a sibling (same workspace and parent); a plan waits only for its siblings",
                describe(target)
            ));
        }
        let is_new = previous.is_none_or(|previous| {
            !previous
                .waits
                .iter()
                .any(|old| old.run_id == wait.run_id && old.until == wait.until)
        });
        if is_new && effectively_archived(runs, target) && !wait_holds(snapshot, wait) {
            return Err(format!(
                "plan {} is archived and not {}; restore it first",
                describe(target),
                match wait.until {
                    WaitUntil::Done => "finished",
                    WaitUntil::Landed => "landed",
                }
            ));
        }
    }
    // Moving a plan must not strand waits on it.
    let stranded: Vec<String> = runs
        .iter()
        .filter(|other| {
            other.id != candidate.id
                && other.waits.iter().any(|wait| wait.run_id == candidate.id)
                && !siblings(other, candidate)
        })
        .map(describe)
        .collect();
    if !stranded.is_empty() {
        return Err(format!(
            "{} wait(s) for plan {}, which would no longer be a sibling; clear those waits first",
            stranded.join(", "),
            describe(candidate)
        ));
    }
    // No cycles over wait edges, released ones included.
    for wait in &candidate.waits {
        let mut path = vec![candidate.id.clone()];
        let mut visited = HashSet::new();
        if wait_path(runs, &wait.run_id, &candidate.id, &mut visited, &mut path) {
            let names: Vec<String> = path
                .iter()
                .map(|id| {
                    find_run(runs, id)
                        .map(describe)
                        .unwrap_or_else(|| id.0.clone())
                })
                .collect();
            return Err(format!(
                "waits would form a cycle: {}",
                names.join(" waits for ")
            ));
        }
    }
    Ok(())
}

/// Depth-first search from `from` along wait edges to `goal`, recording the
/// path (ending with `goal`) when found.
fn wait_path(
    runs: &[Run],
    from: &RunId,
    goal: &RunId,
    visited: &mut HashSet<RunId>,
    path: &mut Vec<RunId>,
) -> bool {
    path.push(from.clone());
    if from == goal {
        return true;
    }
    if visited.insert(from.clone()) {
        if let Some(run) = find_run(runs, from) {
            for wait in &run.waits {
                if wait_path(runs, &wait.run_id, goal, visited, path) {
                    return true;
                }
            }
        }
    }
    path.pop();
    false
}

/// Plans listed per family section of an orchestrator's context.
const FAMILY_LIST_CAP: usize = 12;

/// A plan's own steps, for the status shown in an orchestrator's context.
/// Mirrors `plan list` (`PlanSteps` in the CLI) and the UI's `planStatus`.
#[derive(Debug, Clone, Copy, Default)]
struct Steps {
    done: usize,
    total: usize,
    running: usize,
    failed: usize,
    blocked: usize,
    proposed: usize,
    paused: bool,
    waiting: bool,
}

impl Steps {
    fn of(snapshot: &Snapshot, run: &Run) -> Self {
        let mut steps = Steps {
            paused: run.paused,
            waiting: run.waits.iter().any(|wait| wait.released_at.is_none()),
            ..Default::default()
        };
        for stage in own_stages(snapshot, run) {
            if !stage.accepted {
                steps.proposed += 1;
                continue;
            }
            steps.total += 1;
            match stage.status {
                StageStatus::Done | StageStatus::Skipped => steps.done += 1,
                StageStatus::Running => steps.running += 1,
                StageStatus::Failed => steps.failed += 1,
                StageStatus::Blocked => steps.blocked += 1,
                StageStatus::Queued => {}
            }
        }
        steps
    }

    fn finished(&self) -> bool {
        self.total > 0 && self.done == self.total && self.running == 0
    }
}

/// Status precedence: failed, blocked, needs approval, paused (every
/// unfinished member), running, waiting, done, ready. One member is a plan.
fn group_status(members: &[Steps]) -> &'static str {
    let any = |test: fn(&Steps) -> bool| members.iter().any(test);
    let unfinished: Vec<&Steps> = members.iter().filter(|m| !m.finished()).collect();
    if any(|m| m.failed > 0) {
        "failed"
    } else if any(|m| m.blocked > 0) {
        "blocked"
    } else if any(|m| m.proposed > 0) {
        "needs approval"
    } else if !unfinished.is_empty() && unfinished.iter().all(|m| m.paused) {
        "paused"
    } else if any(|m| m.running > 0) {
        "running"
    } else if unfinished.iter().any(|m| m.waiting) {
        "waiting"
    } else if members.iter().any(|m| m.total > 0)
        && members.iter().all(|m| m.total == 0 || m.finished())
    {
        "done"
    } else {
        "ready"
    }
}

/// `running, 2/3 steps`, or for a parent its group:
/// `running, 4/11 steps across 3 subplans`.
fn summary(snapshot: &Snapshot, run: &Run) -> String {
    let children: Vec<&Run> = children_of(&snapshot.runs, &run.id)
        .into_iter()
        .filter(|child| !child.archived)
        .collect();
    let members: Vec<Steps> = std::iter::once(run)
        .chain(children.iter().copied())
        .map(|member| Steps::of(snapshot, member))
        .collect();
    let (done, total) = members
        .iter()
        .fold((0, 0), |(done, total), m| (done + m.done, total + m.total));
    let mut text = format!("{}, {done}/{total} steps", group_status(&members));
    if !children.is_empty() {
        text.push_str(&format!(
            " across {} subplan{}",
            children.len(),
            if children.len() == 1 { "" } else { "s" }
        ));
    }
    let proposed: usize = members.iter().map(|m| m.proposed).sum();
    if proposed > 0 {
        text.push_str(&format!(", {proposed} proposed"));
    }
    text
}

fn wait_text(runs: &[Run], wait: &PlanWait) -> String {
    let name = find_run(runs, &wait.run_id)
        .map(|target| format!("{} \"{}\"", target.id.0, target.title))
        .unwrap_or_else(|| wait.run_id.0.clone());
    let until = match wait.until {
        WaitUntil::Done => "done",
        WaitUntil::Landed => "landed",
    };
    format!("{name} until {until}")
}

/// `- run-11 "A" — running, 2/3 steps; waits for run-10 "B" until done`.
fn family_line(snapshot: &Snapshot, run: &Run) -> String {
    let mut line = format!(
        "- {} \"{}\" — {}",
        run.id.0,
        run.title,
        summary(snapshot, run)
    );
    if !run.waits.is_empty() {
        let waits: Vec<String> = run
            .waits
            .iter()
            .map(|wait| {
                let released = if wait.released_at.is_some() {
                    " (released)"
                } else {
                    ""
                };
                format!("{}{released}", wait_text(&snapshot.runs, wait))
            })
            .collect();
        line.push_str(&format!("; waits for {}", waits.join(", ")));
    }
    line
}

fn family_section(out: &mut Vec<String>, heading: &str, snapshot: &Snapshot, runs: &[&Run]) {
    if runs.is_empty() {
        out.push(format!("{heading}: none."));
        return;
    }
    out.push(format!("{heading}:"));
    for run in runs.iter().take(FAMILY_LIST_CAP) {
        out.push(family_line(snapshot, run));
    }
    if runs.len() > FAMILY_LIST_CAP {
        out.push(format!("…and {} more", runs.len() - FAMILY_LIST_CAP));
    }
}

/// The family block of an orchestrator's context: its parent, its siblings
/// (for a top-level plan, the workspace's other top-level plans), its
/// subplans and its waits, each with title, run ID and status. Plans that
/// are archived, or hidden with their archived parent, are left out.
pub(crate) fn plan_family_context(snapshot: &Snapshot, run: &Run) -> String {
    let runs = &snapshot.runs[..];
    let visible = |other: &&Run| other.id != run.id && !effectively_archived(runs, other);
    let mut out = Vec::new();
    let parent = run
        .parent
        .as_ref()
        .and_then(|parent| find_run(runs, parent));
    match (&run.parent, parent) {
        (Some(_), Some(parent)) => out.push(format!(
            "Parent plan: \"{}\" ({}) — {}.",
            parent.title,
            parent.id.0,
            summary(snapshot, parent)
        )),
        (Some(id), None) => out.push(format!("Parent plan: {} (not found).", id.0)),
        (None, _) => out.push("Parent plan: none (this is a top-level plan).".into()),
    }
    let siblings: Vec<&Run> = runs
        .iter()
        .filter(visible)
        .filter(|other| siblings(run, other))
        .collect();
    let heading = if run.parent.is_some() {
        "Sibling plans (same parent)"
    } else {
        "Other top-level plans in this workspace"
    };
    family_section(&mut out, heading, snapshot, &siblings);
    if run.parent.is_none() {
        let children: Vec<&Run> = children_of(runs, &run.id)
            .into_iter()
            .filter(|child| !child.archived)
            .collect();
        family_section(&mut out, "Child plans (subplans)", snapshot, &children);
        if !children.is_empty() {
            out.push(format!("This plan's group: {}.", summary(snapshot, run)));
        }
    }
    if !run.waits.is_empty() {
        let waits: Vec<String> = run
            .waits
            .iter()
            .map(|wait| {
                let state = if wait.released_at.is_some() {
                    "released"
                } else {
                    "not released"
                };
                format!("{} — {state}", wait_text(runs, wait))
            })
            .collect();
        let gate = if run.waits.iter().any(|wait| wait.released_at.is_none()) {
            "; its stages will not start before that"
        } else {
            ""
        };
        out.push(format!("This plan waits for: {}{gate}.", waits.join("; ")));
    }
    let dependents: Vec<String> = runs
        .iter()
        .filter(visible)
        .filter(|other| other.waits.iter().any(|wait| wait.run_id == run.id))
        .map(|other| format!("{} \"{}\"", other.id.0, other.title))
        .collect();
    if !dependents.is_empty() {
        out.push(format!(
            "Plans waiting for this plan: {}.",
            dependents.join(", ")
        ));
    }
    let list = if run.root.trim().is_empty() {
        "sambl plan list".to_string()
    } else {
        format!("sambl plan list --root '{}'", run.root)
    };
    out.push(format!("Plans and statuses change: refresh with `{list}`."));
    out.join("\n")
}

impl Daemon {
    /// Journal a daemon notice to a plan's orchestrator and deliver it to the
    /// live session, if any.
    pub(crate) fn daemon_notice(
        &mut self,
        run_id: &RunId,
        message_type: &str,
        subject: String,
        body: String,
    ) -> Result<u64, DaemonError> {
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: run_id.clone(),
            from: "daemon".into(),
            to: "orchestrator".into(),
            message_type: message_type.into(),
            subject,
            body,
            stage_id: None,
            attempt_id: None,
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        let seq = self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?;
        self.deliver_message(&message);
        Ok(seq)
    }

    /// The plans and attention, with the stages and attempts that decide
    /// the unreleased waits of `waiting` (every plan when `None`): those of
    /// the plans waited for and their subplans. Every plan's (the whole
    /// `plans_snapshot`) held the lock for half a second or more on a
    /// long-used journal, at each archive, restore and dispatch.
    pub(crate) fn waits_snapshot(&self, waiting: Option<&RunId>) -> Result<Snapshot, DaemonError> {
        let runs = self.journal.runs()?;
        let mut decide: Vec<RunId> = Vec::new();
        let waits = runs
            .iter()
            .filter(|run| waiting.is_none_or(|id| run.id == *id))
            .flat_map(|run| &run.waits);
        for wait in waits.filter(|wait| wait.released_at.is_none()) {
            let family = std::iter::once(&wait.run_id).chain(
                children_of(&runs, &wait.run_id)
                    .into_iter()
                    .map(|child| &child.id),
            );
            for run_id in family {
                if !decide.contains(run_id) {
                    decide.push(run_id.clone());
                }
            }
        }
        Ok(self.journal.plans_snapshot_of(&decide)?)
    }

    /// Latch every unreleased wait whose condition now holds
    /// (`RunWaitReleased`, plus a notice to the waiting plan's orchestrator),
    /// whatever the plan's start policy or pause. Also keeps one `plan-wait`
    /// attention item per plan waiting for an archived, unfinished plan.
    pub(crate) fn release_plan_waits(&mut self) -> Result<Vec<u64>, DaemonError> {
        // Most of the time no plan waits and no plan-wait item is open:
        // then the runs and the small attention table are all it reads.
        let waiting = self
            .journal
            .runs()?
            .iter()
            .any(|run| run.waits.iter().any(|wait| wait.released_at.is_none()));
        if !waiting
            && !self
                .journal
                .attention()?
                .iter()
                .any(|item| item.kind.as_deref() == Some(ATTENTION_PLAN_WAIT))
        {
            return Ok(Vec::new());
        }
        let snapshot = self.waits_snapshot(None)?;
        let mut seqs = Vec::new();
        for run in &snapshot.runs {
            let mut archived_targets = Vec::new();
            for wait in run.waits.iter().filter(|wait| wait.released_at.is_none()) {
                let target = find_run(&snapshot.runs, &wait.run_id);
                if wait_holds(&snapshot, wait) {
                    seqs.push(self.journal.append(&Event::RunWaitReleased {
                        run_id: run.id.clone(),
                        wait_for: wait.run_id.clone(),
                        at: Self::now_millis().to_string(),
                    })?);
                    let (subject, body) = release_notice(&snapshot, run, target, wait);
                    seqs.push(self.daemon_notice(&run.id, "plan_wait_released", subject, body)?);
                } else if let Some(target) =
                    target.filter(|target| effectively_archived(&snapshot.runs, target))
                {
                    archived_targets.push(target);
                }
            }
            let id = plan_wait_attention_id(&run.id);
            let open = snapshot.attention.iter().find(|item| item.id == id);
            if archived_targets.is_empty() {
                if open.is_some() {
                    seqs.push(self.journal.append(&Event::AttentionCleared { id })?);
                }
                continue;
            }
            let names: Vec<String> = archived_targets
                .iter()
                .map(|target| format!("\"{}\"", target.title))
                .collect();
            let label = format!(
                "\"{}\" waits for archived plan {}; restore {} or clear the wait",
                run.title,
                names.join(" and "),
                if names.len() == 1 { "it" } else { "them" }
            );
            if open.is_none_or(|item| item.label != label) {
                seqs.push(self.journal.append(&Event::AttentionUpserted {
                    item: AttentionItem {
                        id,
                        label,
                        run_id: Some(run.id.clone()),
                        kind: Some(ATTENTION_PLAN_WAIT.into()),
                        ..Default::default()
                    },
                })?);
            }
        }
        Ok(seqs)
    }

    /// After `run_id` may have finished (or landed, or was archived or
    /// restored): release waits, then reconcile the plans waiting for it or
    /// for its parent, whose progress includes it.
    pub(crate) fn reconcile_dependents(&mut self, run_id: &RunId) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = self.release_plan_waits()?;
        let runs = self.journal.runs()?;
        let mut targets = vec![run_id.clone()];
        if let Some(parent) = find_run(&runs, run_id).and_then(|run| run.parent.clone()) {
            targets.push(parent);
        }
        for run in &runs {
            if run.waits.iter().any(|wait| targets.contains(&wait.run_id)) {
                seqs.extend(self.dispatch_runnable_stages(&run.id)?);
            }
        }
        Ok(seqs)
    }

    /// `RunEdit`: validate the plan's final title, parent and waits as a
    /// whole, journal only what changed, then reconcile the plan and the
    /// plans whose waits its move can affect.
    pub(crate) fn edit_run(
        &mut self,
        run_id: &RunId,
        title: Option<String>,
        parent: Option<String>,
        waits: Option<Vec<PlanWaitSpec>>,
        by: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let snapshot = self.journal.lean_snapshot()?;
        let current = find_run(&snapshot.runs, run_id)
            .cloned()
            .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", run_id.0)))?;
        // A role orders only plans it owns (ADR-008 section 5).
        let role = self.role_issuer(by.as_deref());
        if let Some(role) = &role {
            if parent.is_some() || waits.is_some() {
                self.check_plan_owner(role, &current)?;
            }
        }
        let author = self.change_author(by.as_deref());
        let mut next = current.clone();
        if let Some(title) = title {
            let title = title.trim();
            if title.is_empty() {
                return Err(DaemonError::Rejected("plan title must not be empty".into()));
            }
            next.title = title.to_string();
        }
        if let Some(parent) = parent {
            let parent = parent.trim();
            next.parent = (!parent.is_empty()).then(|| RunId(parent.to_string()));
        }
        if let Some(waits) = waits {
            next.waits = merge_waits(&current.waits, waits);
        }
        validate_plan_family(&snapshot, &next, Some(&current)).map_err(DaemonError::Rejected)?;
        let mut seqs = Vec::new();
        if next.title != current.title {
            seqs.push(self.journal.append(&Event::RunRetitled {
                run_id: run_id.clone(),
                title: next.title.clone(),
            })?);
        }
        if next.parent != current.parent {
            seqs.push(self.journal.append(&Event::RunParentSet {
                run_id: run_id.clone(),
                parent: next.parent.clone(),
            })?);
        }
        if next.waits != current.waits {
            seqs.push(self.journal.append(&Event::RunWaitsSet {
                run_id: run_id.clone(),
                by: Some(author),
                waits: next.waits.clone(),
            })?);
        }
        if seqs.is_empty() {
            return Ok(seqs);
        }
        if let Some(role) = &role {
            let mut changes = Vec::new();
            if next.title != current.title {
                changes.push(format!("renamed this plan to \"{}\"", next.title));
            }
            if next.waits != current.waits {
                changes.push(if next.waits.is_empty() {
                    "cleared this plan's waits".to_string()
                } else {
                    let waits: Vec<String> = next
                        .waits
                        .iter()
                        .map(|wait| format!("{} ({})", wait.run_id.0, wait.until.as_str()))
                        .collect();
                    format!("made this plan wait for {}", waits.join(", "))
                });
            }
            if next.parent != current.parent {
                changes.push(match &next.parent {
                    Some(parent) => format!("moved this plan under plan {}", parent.0),
                    None => "made this plan top-level".to_string(),
                });
            }
            if !changes.is_empty() {
                seqs.push(self.tell_plan_changed(run_id, &role.id, &changes.join(" and "))?);
            }
        }
        seqs.extend(self.reconcile_dependents(run_id)?);
        seqs.extend(self.dispatch_runnable_stages(run_id)?);
        // A move changes what the old and the new parent are finished by.
        for parent in [current.parent, next.parent].into_iter().flatten() {
            seqs.extend(self.reconcile_dependents(&parent)?);
        }
        Ok(seqs)
    }

    /// `WorkerDone` of a subplan that is now finished: tell the parent's
    /// orchestrator, with the group's progress.
    pub(crate) fn child_plan_finished_notice(
        &mut self,
        run_id: &RunId,
    ) -> Result<Vec<u64>, DaemonError> {
        let snapshot = self.journal.plans_snapshot()?;
        let Some(run) = find_run(&snapshot.runs, run_id) else {
            return Ok(Vec::new());
        };
        let Some(parent) = run.parent.as_ref() else {
            return Ok(Vec::new());
        };
        if !plan_finished(&snapshot, run_id) {
            return Ok(Vec::new());
        }
        let own = plan_progress(&snapshot, run_id);
        let group = plan_progress(&snapshot, parent);
        let subject = format!("Subplan \"{}\" finished", run.title);
        let body = format!(
            "Subplan {} finished: {}/{} steps. Group: {}/{} steps ({}%) across {} subplans.",
            describe(run),
            own.done,
            own.total,
            group.done,
            group.total,
            group.percent(),
            group.children
        );
        Ok(vec![self.daemon_notice(
            parent,
            "child_plan_finished",
            subject,
            body,
        )?])
    }
}

fn release_notice(
    snapshot: &Snapshot,
    run: &Run,
    target: Option<&Run>,
    wait: &PlanWait,
) -> (String, String) {
    let name = target
        .map(describe)
        .unwrap_or_else(|| wait.run_id.0.clone());
    let title = target.map_or(wait.run_id.0.as_str(), |target| target.title.as_str());
    let (subject, mut body) = match wait.until {
        WaitUntil::Done => (
            format!("Plan \"{title}\" finished"),
            format!("Plan {name} finished; this plan's wait for it is released."),
        ),
        WaitUntil::Landed => (
            format!("Plan \"{title}\" landed"),
            format!("Plan {name} finished and landed; this plan's wait for it is released."),
        ),
    };
    let unlanded = target
        .filter(|_| wait.until == WaitUntil::Done)
        .and_then(|target| {
            target
                .branches
                .iter()
                .find(|branch| branch.landed.is_none())
        });
    if let Some(branch) = unlanded {
        body.push_str(&format!(
            " {name} has not landed; this plan's base does not include its commits unless it is based on its plan branch (sambl plan base --run {} --branch {}).",
            run.id.0, branch.plan_branch
        ));
    }
    let still = run
        .waits
        .iter()
        .filter(|other| {
            other.run_id != wait.run_id
                && other.released_at.is_none()
                && !wait_holds(snapshot, other)
        })
        .count();
    body.push(' ');
    body.push_str(if still > 0 {
        "Other waits still hold."
    } else if run.paused {
        "The plan is paused; nothing starts until it is resumed."
    } else if run.settings.start_policy == StartPolicy::Manual {
        "Start policy is manual: start its stages when ready."
    } else {
        "Its approved stages start now."
    });
    (subject, body)
}
