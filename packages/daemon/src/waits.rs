//! Why a queued stage has not started: the one place the daemon words it,
//! served on every snapshot as `stage_waits` so the UI, `sambl plan status`
//! and the orchestrator all say the same thing.
//!
//! Reasons are read from the snapshot alone. Waits only dispatch can see (a
//! base branch, a held checkout, disk space) are the reason the daemon
//! recorded on the stage's waiting attempt; the rest (acceptance, pause,
//! plan waits, pipeline order, the start policy, the plan's worker cap) follow
//! the rules of `dispatch_runnable_stages` and `next_runnable_stage`.
//!
//! A running stage waits too while its worker's check waits for a heavy-job
//! or remote slot (`Check::waiting_for`, see `checks`).

use crate::family;
use crate::memory::MEMORY_WAIT;
use crate::multirepo::WAITING_FOR_BASE;
use sambl_wire::*;
use std::collections::HashMap;

/// A daemon message telling the orchestrator a stage waits for a person.
pub(crate) const STAGE_WAITING_MESSAGE_TYPE: &str = "stage_waiting";

/// Stages by ID and active attempts by stage, read once per snapshot:
/// every `GET /snapshot` computes the waits of every plan.
struct Index<'a> {
    stages: HashMap<&'a str, &'a Stage>,
    /// The newest active attempt of each (run, stage).
    active: HashMap<(&'a str, &'a str), &'a StageAttempt>,
    /// Active attempts per run that take a local worker slot (cloud
    /// attempts count against `cloud_workers.max_parallel` instead).
    active_count: HashMap<&'a str, usize>,
}

impl<'a> Index<'a> {
    fn new(snapshot: &'a Snapshot) -> Self {
        let mut active = HashMap::new();
        let mut active_count: HashMap<&str, usize> = HashMap::new();
        let stages: HashMap<&str, &Stage> = snapshot
            .stages
            .iter()
            .map(|stage| (stage.id.0.as_str(), stage))
            .collect();
        for attempt in snapshot
            .attempts
            .iter()
            .filter(|attempt| is_active(attempt))
        {
            active.insert(
                (attempt.run_id.0.as_str(), attempt.stage_id.0.as_str()),
                attempt,
            );
            let cloud = attempt.cloud.is_some()
                || (attempt.agent_id.is_none()
                    && stages
                        .get(attempt.stage_id.0.as_str())
                        .is_some_and(|stage| crate::cloud::is_cloud(stage)));
            if !cloud {
                *active_count.entry(attempt.run_id.0.as_str()).or_default() += 1;
            }
        }
        Index {
            stages,
            active,
            active_count,
        }
    }

    /// The plan's stages in pipeline order.
    fn pipeline(&self, run: &Run) -> Vec<&'a Stage> {
        run.pipeline
            .stages
            .iter()
            .filter_map(|id| self.stages.get(id.0.as_str()).copied())
            .collect()
    }

    fn active_attempt(&self, run: &Run, stage: &Stage) -> Option<&'a StageAttempt> {
        self.active
            .get(&(run.id.0.as_str(), stage.id.0.as_str()))
            .copied()
    }
}

/// What every stage of one plan shares: its pipeline and the stage already
/// waiting behind a created attempt, if any.
struct PlanView<'a> {
    stages: Vec<&'a Stage>,
    waiting: Option<&'a Stage>,
}

impl<'a> PlanView<'a> {
    fn new(index: &Index<'a>, run: &Run) -> Self {
        let stages = index.pipeline(run);
        let waiting = stages.iter().copied().find(|stage| {
            index
                .active_attempt(run, stage)
                .is_some_and(|attempt| attempt.agent_id.is_none())
        });
        PlanView { stages, waiting }
    }
}

/// Every waiting stage of every plan in `snapshot`, in plan and pipeline
/// order.
pub(crate) fn stage_waits(snapshot: &Snapshot) -> Vec<StageWait> {
    let index = Index::new(snapshot);
    let mut waits = Vec::new();
    for run in snapshot.runs.iter().filter(|run| !run.is_session()) {
        let plan = PlanView::new(&index, run);
        for position in 0..plan.stages.len() {
            if let Some(wait_reason) = reason_at(snapshot, &index, run, &plan, position) {
                waits.push(StageWait {
                    run_id: run.id.clone(),
                    stage_id: plan.stages[position].id.clone(),
                    wait_reason,
                });
            }
        }
    }
    for check in &snapshot.checks {
        let (Some(stage_id), Some(holder)) = (&check.stage_id, &check.waiting_for) else {
            continue;
        };
        if check.status != CheckState::Running
            || waits
                .iter()
                .any(|wait| wait.run_id == check.run_id && wait.stage_id == *stage_id)
        {
            continue;
        }
        waits.push(StageWait {
            run_id: check.run_id.clone(),
            stage_id: stage_id.clone(),
            wait_reason: heavy_wait(check, holder),
        });
    }
    waits
}

/// A check that waits for a slot or its check host, for people: "check
/// check-14 is queued: all 3 remote slots of sambl@1.2.3.4 are in use
/// (check-11, check-12, check-13); it starts by itself".
pub(crate) fn heavy_wait(check: &Check, holder: &str) -> String {
    if check.host_wait.is_some() {
        return format!("check {} waits for {holder}; it starts by itself", check.id);
    }
    format!(
        "check {} is queued: {holder}; it starts by itself",
        check.id
    )
}

/// Why `stage_id` of `run` is queued and not starting, with the command
/// that resolves it when there is one. `None` for a stage that runs, is
/// finished, failed or blocked, or starts at the next dispatch.
pub(crate) fn stage_wait_reason(
    snapshot: &Snapshot,
    run: &Run,
    stage_id: &StageId,
) -> Option<String> {
    let index = Index::new(snapshot);
    let plan = PlanView::new(&index, run);
    let position = plan.stages.iter().position(|stage| stage.id == *stage_id)?;
    reason_at(snapshot, &index, run, &plan, position)
}

/// [`stage_wait_reason`] of the stage at `position` in `plan`.
fn reason_at(
    snapshot: &Snapshot,
    index: &Index,
    run: &Run,
    plan: &PlanView,
    position: usize,
) -> Option<String> {
    let stage = plan.stages[position];
    if run.is_session() || stage.status != StageStatus::Queued {
        return None;
    }
    let run_id = &run.id.0;
    if let Some(attempt) = index.active_attempt(run, stage) {
        // Launched: starting, not waiting.
        if attempt.agent_id.is_some() {
            return None;
        }
        if let Some(reason) = attempt.exit_reason.as_deref() {
            return Some(recorded_reason(snapshot, run, attempt, reason));
        }
        if let Some(setup) = attempt
            .setup
            .iter()
            .find(|setup| setup.status == SetupStatus::Running)
        {
            return Some(format!("checkout setup running (`{}`)", setup.command));
        }
        return None;
    }
    if family::effectively_archived(&snapshot.runs, run) {
        return Some(format!(
            "plan archived (restore with sambl plan restore --run {run_id})"
        ));
    }
    if !stage.accepted {
        return Some(format!(
            "stage not accepted (accept with sambl plan accept --run {run_id} --stage {})",
            stage.id.0
        ));
    }
    if run.paused {
        return Some(format!(
            "plan paused (resume with sambl plan resume --run {run_id})"
        ));
    }
    let pending = family::pending_plan_waits(snapshot, run);
    if !pending.is_empty() {
        return Some(format!("{} (wait-for)", pending.join(" and ")));
    }
    if let Some(reason) = order_wait(&plan.stages, position) {
        return Some(reason);
    }
    if run.settings.start_policy == StartPolicy::Manual {
        return Some(format!(
            "manual start (start with sambl plan update --run {run_id} --stage {} --status running)",
            stage.id.0
        ));
    }
    // A stage already waiting holds its plan's other stages.
    if let Some(other) = plan.waiting.filter(|other| other.id != stage.id) {
        return Some(format!("stage {} waits first", describe(other)));
    }
    let active = index
        .active_count
        .get(run_id.as_str())
        .copied()
        .unwrap_or(0);
    let cap = crate::worker_cap(&run.settings);
    if active >= cap && !crate::cloud::is_cloud(stage) {
        return Some(format!(
            "{active} stages already active (at most {cap} at once)"
        ));
    }
    None
}

/// Whether a wait is one only a person can resolve (a base branch, disk
/// space, a held cloud stage), so the orchestrator is told about it.
pub(crate) fn needs_person(reason: &str) -> bool {
    reason.starts_with("no base branch")
        || reason.starts_with("disk space")
        || reason.starts_with("cloud: ")
        || reason.starts_with("Claude account ")
}

/// What a wait is about, without details that change while it lasts (free
/// bytes, the suggested command): the same key means the same wait.
pub(crate) fn wait_key(reason: &str) -> &str {
    if reason.starts_with("disk space") {
        return "disk space";
    }
    if reason.starts_with("memory, ") {
        return "memory";
    }
    reason.split(" (").next().unwrap_or(reason)
}

fn is_active(attempt: &StageAttempt) -> bool {
    matches!(
        attempt.status,
        AttemptStatus::Created | AttemptStatus::Running
    )
}

fn describe(stage: &Stage) -> String {
    format!("'{}' ({})", stage.title, stage.id.0)
}

/// What holds the stage at `index` back in pipeline order, mirroring
/// `next_runnable_stage` with every earlier startable stage taken as
/// started: an earlier stage that is not done, or an unfinished parallel
/// group before it.
fn order_wait(stages: &[&Stage], index: usize) -> Option<String> {
    let stage = stages[index];
    let mut group: Option<&str> = None;
    let mut open: Option<&Stage> = None;
    for earlier in &stages[..index] {
        if let Some(active) = group {
            if earlier.parallel_group.as_deref() == Some(active) {
                if !finished(earlier) {
                    open = open.or(Some(earlier));
                }
                continue;
            }
            if open.is_some() {
                return Some(format!("parallel group {active} not finished"));
            }
        }
        if finished(earlier) {
            group = earlier.parallel_group.as_deref();
            continue;
        }
        if earlier.status == StageStatus::Queued && !earlier.accepted {
            return Some(format!("stage {} not accepted yet", describe(earlier)));
        }
        match earlier.parallel_group.as_deref() {
            Some(name) => {
                group = Some(name);
                open = Some(earlier);
            }
            None => {
                let state = match earlier.status {
                    StageStatus::Failed => "failed",
                    StageStatus::Blocked => "blocked",
                    _ => "not finished",
                };
                return Some(format!("stage {} {state}", describe(earlier)));
            }
        }
    }
    match group {
        Some(active) if stage.parallel_group.as_deref() != Some(active) && open.is_some() => {
            Some(format!("parallel group {active} not finished"))
        }
        _ => None,
    }
}

fn finished(stage: &Stage) -> bool {
    matches!(stage.status, StageStatus::Done | StageStatus::Skipped)
}

/// The reason dispatch recorded on a waiting attempt, reworded: a base
/// branch wait names the `sambl plan base` command that resolves it.
fn recorded_reason(snapshot: &Snapshot, run: &Run, attempt: &StageAttempt, reason: &str) -> String {
    if let Some(rest) = reason.strip_prefix(&format!("{WAITING_FOR_BASE} for ")) {
        let what = rest.split(". Choose one").next().unwrap_or(rest);
        let item = snapshot.attention.iter().find(|item| {
            item.kind.as_deref() == Some(ATTENTION_BASE_BRANCH)
                && item.run_id.as_ref() == Some(&run.id)
                && (item.label == reason || item.stage_id.as_ref() == Some(&attempt.stage_id))
        });
        return format!(
            "no base branch for {what} (choose with {})",
            base_command(&run.id, item)
        );
    }
    if let Some(rest) = reason.strip_prefix("Waiting for disk space: ") {
        return format!(
            "disk space: {rest} (free space or remove worktrees listed under Needs you; the stage starts by itself once there is room)"
        );
    }
    if let Some(rest) = reason.strip_prefix(&format!("{MEMORY_WAIT}, ")) {
        let rest = rest.strip_suffix(')').unwrap_or(rest);
        return format!(
            "memory, {rest}; starts by itself once a worker fits, or lower the reserve with sambl plan settings --run {} --dispatch-memory-reserve-mb <MiB>)",
            run.id.0
        );
    }
    match reason.strip_prefix("Waiting for ") {
        Some(rest) => rest.to_string(),
        None => reason.to_string(),
    }
}

/// `sambl plan base` for a `base-branch` item: its repo and the branch it
/// recommends (else its first candidate, else a placeholder).
pub(crate) fn base_command(run_id: &RunId, item: Option<&AttentionItem>) -> String {
    let mut command = format!("sambl plan base --run {}", run_id.0);
    if let Some(repo) = item
        .and_then(|item| item.repo.as_deref())
        .filter(|repo| !repo.is_empty())
    {
        command.push_str(&format!(" --repo {repo}"));
    }
    let candidates = item
        .map(|item| item.base_candidates.as_slice())
        .unwrap_or(&[]);
    match candidates
        .iter()
        .find(|candidate| candidate.recommended)
        .or(candidates.first())
    {
        Some(candidate) => {
            command.push_str(&format!(" --branch {}", candidate.branch));
            if candidate.remote_only {
                command.push_str(" --create-local");
            }
        }
        None => command.push_str(" --branch <branch>"),
    }
    command
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    /// A stage row: `(id, status, accepted, parallel group)`.
    type Row<'a> = (&'a str, &'a str, bool, Option<&'a str>);

    /// Plan `run-1` ("Plan", start policy `start`) with `rows` in pipeline
    /// order, plus `extra` merged over the run and the snapshot.
    fn snapshot(rows: &[Row], run: Value, extra: Value) -> Snapshot {
        let stages: Vec<Value> = rows
            .iter()
            .map(|(id, status, accepted, group)| {
                json!({
                    "id": id, "kind": "implementor", "title": format!("title {id}"),
                    "status": status, "progress": 0.0, "done_items": 0, "total_items": 0,
                    "owner": null, "gate": false, "proposed_by": "agent", "accepted": accepted,
                    "parallel_group": group,
                })
            })
            .collect();
        let mut plan = json!({
            "id": "run-1", "title": "Plan", "status": "running", "root": "C:/work",
            "pipeline": {"stages": rows.iter().map(|row| row.0).collect::<Vec<_>>()},
            "settings": settings("auto"),
        });
        merge(&mut plan, run);
        let mut value = json!({
            "cursor": 0, "runs": [plan], "workspaces": [], "stages": stages, "agents": [],
            "panes": [], "attention": [], "artifacts": [], "attempts": [], "messages": [],
        });
        merge(&mut value, extra);
        serde_json::from_value(value).unwrap()
    }

    fn settings(start_policy: &str) -> Value {
        let mut settings = serde_json::to_value(PlanSettings::default()).unwrap();
        settings["start_policy"] = start_policy.into();
        settings
    }

    fn merge(into: &mut Value, from: Value) {
        if let (Some(into), Value::Object(from)) = (into.as_object_mut(), from) {
            into.extend(from);
        }
    }

    /// A created attempt of `stage` in `run-1`, with `agent` and `reason`.
    fn attempt(stage: &str, agent: Option<&str>, reason: Option<&str>) -> Value {
        json!({
            "id": format!("attempt-{stage}"), "run_id": "run-1", "stage_id": stage,
            "number": 1, "status": "created", "agent_id": agent, "started_at": null,
            "finished_at": null, "heartbeat_at": null, "exit_reason": reason,
        })
    }

    fn reason(snapshot: &Snapshot, stage: &str) -> Option<String> {
        stage_wait_reason(snapshot, &snapshot.runs[0], &StageId(stage.into()))
    }

    #[test]
    fn running_finished_and_startable_stages_do_not_wait() {
        let snap = snapshot(
            &[
                ("a", "done", true, None),
                ("b", "running", true, None),
                ("c", "failed", true, None),
            ],
            json!({}),
            json!({}),
        );
        for stage in ["a", "b", "c"] {
            assert_eq!(reason(&snap, stage), None, "{stage}");
        }
        let snap = snapshot(&[("a", "queued", true, None)], json!({}), json!({}));
        assert_eq!(reason(&snap, "a"), None);
        assert!(stage_waits(&snap).is_empty());
        // A launched attempt is starting, not waiting.
        let snap = snapshot(
            &[("a", "queued", true, None)],
            json!({}),
            json!({"attempts": [attempt("a", Some("agent-1"), None)]}),
        );
        assert_eq!(reason(&snap, "a"), None);
    }

    #[test]
    fn base_branch_wait_names_the_command_that_resolves_it() {
        let label = "Waiting for a base branch for directus-do: HEAD is detached. Choose one (`sambl plan base` or `sambl workspace base`)";
        let snap = snapshot(
            &[("a", "queued", true, None)],
            json!({}),
            json!({
                "attempts": [attempt("a", None, Some(label))],
                "attention": [{
                    "id": "base-branch:run-1:directus-do", "label": label,
                    "cost_estimate": null, "run_id": "run-1", "kind": "base-branch",
                    "stage_id": "a", "repo": "directus-do",
                    "base_candidates": [
                        {"branch": "main", "recommended": false, "remote_only": false, "note": ""},
                        {"branch": "develop", "recommended": true, "remote_only": true, "note": ""},
                    ],
                }],
            }),
        );
        let text = reason(&snap, "a").unwrap();
        assert_eq!(
            text,
            "no base branch for directus-do: HEAD is detached (choose with sambl plan base --run run-1 --repo directus-do --branch develop --create-local)"
        );
        assert!(needs_person(&text));
        assert_eq!(
            wait_key(&text),
            "no base branch for directus-do: HEAD is detached"
        );
        assert_eq!(
            stage_waits(&snap),
            vec![StageWait {
                run_id: RunId("run-1".into()),
                stage_id: StageId("a".into()),
                wait_reason: text,
            }]
        );
    }

    #[test]
    fn base_branch_wait_without_its_item_still_names_the_command() {
        let label = "Waiting for a base branch for repo: HEAD is detached. Choose one (`sambl plan base` or `sambl workspace base`)";
        let snap = snapshot(
            &[("a", "queued", true, None)],
            json!({}),
            json!({"attempts": [attempt("a", None, Some(label))]}),
        );
        assert_eq!(
            reason(&snap, "a").unwrap(),
            "no base branch for repo: HEAD is detached (choose with sambl plan base --run run-1 --branch <branch>)"
        );
    }

    #[test]
    fn checkout_disk_and_setup_waits_come_from_the_waiting_attempt() {
        let held = "Waiting for checkout held by Other · build (agent-7)";
        let disk = "Waiting for disk space: 1.0 GiB free on D:\\w, 9.0 GiB needed";
        let snap = snapshot(
            &[
                ("a", "queued", true, Some("g")),
                ("b", "queued", true, Some("g")),
                ("c", "queued", true, Some("g")),
            ],
            json!({}),
            json!({"attempts": [
                attempt("a", None, Some(held)),
                attempt("b", None, Some(disk)),
                {
                    "id": "attempt-c", "run_id": "run-1", "stage_id": "c", "number": 1,
                    "status": "created", "agent_id": null, "started_at": null,
                    "finished_at": null, "heartbeat_at": null, "exit_reason": null,
                    "setup": [{"repo": "", "command": "npm ci", "path": "C:/w", "status": "running", "started_at": "1"}],
                },
            ]}),
        );
        assert_eq!(
            reason(&snap, "a").unwrap(),
            "checkout held by Other · build (agent-7)"
        );
        let text = reason(&snap, "b").unwrap();
        assert!(
            text.starts_with("disk space: 1.0 GiB free on D:\\w, 9.0 GiB needed (free space"),
            "{text}"
        );
        assert!(needs_person(&text));
        assert_eq!(wait_key(&text), "disk space");
        assert!(!needs_person(&reason(&snap, "a").unwrap()));
        assert_eq!(
            reason(&snap, "c").unwrap(),
            "checkout setup running (`npm ci`)"
        );
    }

    #[test]
    fn plan_level_waits() {
        let rows = [("a", "queued", true, None)];
        let paused = snapshot(&rows, json!({"paused": true}), json!({}));
        assert_eq!(
            reason(&paused, "a").unwrap(),
            "plan paused (resume with sambl plan resume --run run-1)"
        );
        let archived = snapshot(&rows, json!({"archived": true}), json!({}));
        assert!(reason(&archived, "a").unwrap().starts_with("plan archived"));
        let manual = snapshot(&rows, json!({"settings": settings("manual")}), json!({}));
        assert_eq!(
            reason(&manual, "a").unwrap(),
            "manual start (start with sambl plan update --run run-1 --stage a --status running)"
        );
        // Waits for a sibling plan that has not finished.
        let mut waiting = snapshot(
            &rows,
            json!({"waits": [{"run_id": "run-2", "until": "done", "released_at": null}]}),
            json!({}),
        );
        let mut sibling = waiting.runs[0].clone();
        sibling.id = RunId("run-2".into());
        sibling.title = "Sibling".into();
        sibling.waits.clear();
        sibling.pipeline.stages = vec![StageId("s".into())];
        let mut open = waiting.stages[0].clone();
        open.id = StageId("s".into());
        waiting.runs.push(sibling);
        waiting.stages.push(open);
        assert_eq!(
            reason(&waiting, "a").unwrap(),
            "plan \"Sibling\" (run-2) to finish (wait-for)"
        );
    }

    #[test]
    fn acceptance_and_pipeline_order_waits() {
        let snap = snapshot(
            &[
                ("a", "running", true, None),
                ("b", "queued", false, None),
                ("c", "queued", true, None),
            ],
            json!({}),
            json!({}),
        );
        assert_eq!(
            reason(&snap, "b").unwrap(),
            "stage not accepted (accept with sambl plan accept --run run-1 --stage b)"
        );
        assert_eq!(
            reason(&snap, "c").unwrap(),
            "stage 'title a' (a) not finished"
        );

        let snap = snapshot(
            &[("a", "failed", true, None), ("b", "queued", true, None)],
            json!({}),
            json!({}),
        );
        assert_eq!(reason(&snap, "b").unwrap(), "stage 'title a' (a) failed");

        // Members of a group start together; later work waits for all.
        let snap = snapshot(
            &[
                ("a", "running", true, Some("g")),
                ("b", "queued", true, Some("g")),
                ("c", "queued", true, None),
            ],
            json!({}),
            json!({}),
        );
        assert_eq!(reason(&snap, "b"), None);
        assert_eq!(reason(&snap, "c").unwrap(), "parallel group g not finished");

        // A stage already waiting holds its startable peers.
        let snap = snapshot(
            &[
                ("a", "queued", true, Some("g")),
                ("b", "queued", true, Some("g")),
            ],
            json!({}),
            json!({"attempts": [attempt("a", None, Some("Waiting for disk space: 1 free on D:, 2 needed"))]}),
        );
        assert_eq!(
            reason(&snap, "b").unwrap(),
            "stage 'title a' (a) waits first"
        );
    }

    #[test]
    fn the_plan_worker_cap_holds_group_peers() {
        let rows = [
            ("a", "running", true, Some("g")),
            ("b", "queued", true, Some("g")),
        ];
        let running = json!({
            "id": "attempt-a", "run_id": "run-1", "stage_id": "a", "number": 1,
            "status": "running", "agent_id": "agent-1", "started_at": "1",
            "finished_at": null, "heartbeat_at": null, "exit_reason": null,
        });
        let mut capped = settings("auto");
        capped["max_workers"] = 1.into();
        let snap = snapshot(
            &rows,
            json!({"settings": capped}),
            json!({"attempts": [running.clone()]}),
        );
        assert_eq!(
            reason(&snap, "b").unwrap(),
            "1 stages already active (at most 1 at once)"
        );
        // Without the slider the plan takes up to MAX_PARALLEL_STAGES.
        let snap = snapshot(&rows, json!({}), json!({"attempts": [running.clone()]}));
        assert_eq!(reason(&snap, "b"), None);
        // An attempt dispatch held back for a slot says so.
        let slot = "Waiting for a free worker slot (max workers 1)";
        let snap = snapshot(
            &rows,
            json!({"settings": capped}),
            json!({"attempts": [running, attempt("b", None, Some(slot))]}),
        );
        assert_eq!(
            reason(&snap, "b").unwrap(),
            "a free worker slot (max workers 1)"
        );
        assert!(!needs_person(&reason(&snap, "b").unwrap()));
    }

    #[test]
    fn a_queued_check_names_its_pool_and_never_one_job_at_a_time() {
        let mut check: Check = serde_json::from_value(json!({
            "id": "check-14", "run_id": "run-1", "purpose": "attempt", "stage_id": "b",
            "commands": [], "timeout_secs": 60, "log_path": "x.log", "started_at": "0",
            "started_by": "agent-1", "status": "running",
        }))
        .unwrap();
        let full = "all 3 remote slots of sambl@1.2.3.4 are in use (check-11, check-12, check-13)";
        assert_eq!(
            heavy_wait(&check, full),
            format!("check check-14 is queued: {full}; it starts by itself")
        );
        check.host_wait = Some(CheckHostWait {
            host: "sambl@1.2.3.4".into(),
            reason: "sambl@1.2.3.4 cannot be reached".into(),
            down_since: "0".into(),
            probe_every_secs: 120,
        });
        let host = "the check host sambl@1.2.3.4 (sambl@1.2.3.4 cannot be reached)";
        assert_eq!(
            heavy_wait(&check, host),
            format!("check check-14 waits for {host}; it starts by itself")
        );
    }
}
