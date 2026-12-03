//! `Snapshot::recent`: the default `GET /snapshot` view.
use sambl_wire::{OmittedMessages, RunId, Snapshot};
use serde_json::{json, Value};

fn run(id: &str, root: &str, archived: bool, stages: &[&str]) -> Value {
    json!({
        "id": id, "title": id, "status": "running", "root": root, "archived": archived,
        "pipeline": { "stages": stages },
    })
}

fn stage(id: &str) -> Value {
    json!({
        "id": id, "kind": "implementor", "title": id, "status": "done", "progress": 1.0,
        "done_items": 0, "total_items": 0, "owner": null, "gate": false,
        "proposed_by": "human", "accepted": true,
    })
}

fn attempt(id: &str, run: &str, stage: &str, status: &str) -> Value {
    json!({
        "id": id, "run_id": run, "stage_id": stage, "number": 1, "status": status,
        "agent_id": null, "started_at": null, "finished_at": null, "heartbeat_at": null,
        "deadline_at": null, "exit_reason": null,
    })
}

fn message(id: &str, run: &str, kind: &str, attempt: Option<&str>) -> Value {
    json!({
        "id": id, "run_id": run, "from": "worker", "to": "orchestrator", "message_type": kind,
        "subject": id, "body": "", "stage_id": null, "attempt_id": attempt,
        "created_at": "2026-09-28T00:00:00Z",
    })
}

fn snapshot(value: Value) -> Snapshot {
    serde_json::from_value(value).unwrap()
}

fn ids(values: impl IntoIterator<Item = String>) -> Vec<String> {
    values.into_iter().collect()
}

#[test]
fn archived_runs_keep_their_rows_but_lose_their_details() {
    let full = snapshot(json!({
        "cursor": 9,
        "runs": [
            run("run-live", "C:/live", false, &["st-live"]),
            run("run-old", "C:/live", true, &["st-old"]),
            run("run-ws", "C:/gone", false, &["st-ws"]),
        ],
        "workspaces": [{ "id": "root:c:/gone", "archived": true }],
        "stages": [stage("st-live"), stage("st-old"), stage("st-ws"), stage("st-old-retry")],
        "agents": [], "panes": [], "attention": [],
        "artifacts": [
            { "id": "a1", "run_id": "run-live", "label": "l", "uri": "file://l", "kind": "log" },
            { "id": "a2", "run_id": "run-old", "label": "o", "uri": "file://o", "kind": "log" },
        ],
        "attempts": [
            attempt("att-live", "run-live", "st-live", "succeeded"),
            attempt("att-old", "run-old", "st-old", "failed"),
            // Not in the pipeline any more, still the archived run's.
            attempt("att-old-2", "run-old", "st-old-retry", "succeeded"),
            // Still running: its pane and worker callbacks depend on it.
            attempt("att-ws", "run-ws", "st-ws", "running"),
        ],
        "messages": [
            message("m-live", "run-live", "message", None),
            message("m-old", "run-old", "message", None),
            message("m-ws", "run-ws", "message", None),
        ],
    }));
    let recent = full.clone().recent(100);
    assert_eq!(recent.runs.len(), 3, "run rows stay for archive lists");
    assert_eq!(
        ids(recent.stages.iter().map(|s| s.id.0.clone())),
        ["st-live"]
    );
    assert_eq!(
        ids(recent.attempts.iter().map(|a| a.id.clone())),
        ["att-live", "att-ws"]
    );
    assert_eq!(
        ids(recent.messages.iter().map(|m| m.id.clone())),
        ["m-live"]
    );
    assert_eq!(ids(recent.artifacts.iter().map(|a| a.id.0.clone())), ["a1"]);
    let omitted = recent
        .omitted
        .expect("recent snapshots say what they left out");
    assert_eq!(
        omitted.archived_runs,
        [RunId("run-old".into()), RunId("run-ws".into())]
    );
    assert!(omitted.messages.is_empty());
    assert!(full.omitted.is_none(), "a full snapshot is untouched");
}

#[test]
fn messages_are_capped_per_run_newest_first_keeping_open_questions() {
    let mut messages = vec![message("q-open", "run-a", "question", Some("att-a"))];
    messages.push(message("q-done", "run-a", "question", Some("att-done")));
    for n in 0..5 {
        messages.push(message(&format!("a-{n}"), "run-a", "message", None));
    }
    messages.push(message("b-0", "run-b", "message", None));
    let mut queued = message("queued", "run-a", "message", None);
    queued["queued_for"] = json!("pane-1");
    messages.insert(1, queued);
    let full = snapshot(json!({
        "cursor": 1,
        "runs": [run("run-a", "C:/a", false, &[]), run("run-b", "C:/a", false, &[])],
        "workspaces": [], "stages": [], "agents": [], "panes": [], "attention": [], "artifacts": [],
        "attempts": [
            attempt("att-a", "run-a", "st", "running"),
            attempt("att-done", "run-a", "st", "succeeded"),
        ],
        "messages": messages,
    }));
    let recent = full.recent(2);
    // Order is preserved; the two newest of run-a, its open question and its
    // undelivered queued message, and run-b's only one.
    assert_eq!(
        ids(recent.messages.iter().map(|m| m.id.clone())),
        ["q-open", "queued", "a-3", "a-4", "b-0"]
    );
    assert_eq!(
        recent.omitted.unwrap().messages,
        [OmittedMessages {
            run_id: RunId("run-a".into()),
            count: 4
        }]
    );
}

#[test]
fn agent_replies_have_a_cap_of_their_own() {
    // Replies come after the messages, so a shared cap would keep replies only.
    let mut messages = Vec::new();
    for n in 0..3 {
        messages.push(message(&format!("m-{n}"), "run-a", "message", None));
    }
    for n in 0..3 {
        messages.push(message(
            &format!("r-{n}"),
            "run-a",
            sambl_wire::AGENT_REPLY_MESSAGE,
            None,
        ));
    }
    let full = snapshot(json!({
        "cursor": 1,
        "runs": [run("run-a", "C:/a", false, &[])],
        "workspaces": [], "stages": [], "agents": [], "panes": [], "attention": [],
        "artifacts": [], "attempts": [], "messages": messages,
    }));
    let recent = full.recent(2);
    assert_eq!(
        ids(recent.messages.iter().map(|m| m.id.clone())),
        ["m-1", "m-2", "r-1", "r-2"]
    );
    assert_eq!(
        recent.omitted.unwrap().messages,
        [OmittedMessages {
            run_id: RunId("run-a".into()),
            count: 2
        }]
    );
}

fn check(id: &str, run: &str, status: &str) -> Value {
    json!({
        "id": id, "run_id": run, "purpose": "attempt", "commands": [], "timeout_secs": 60,
        "log_path": format!("C:/logs/{id}.log"), "started_at": "1", "started_by": "agent-w",
        "status": status,
    })
}

#[test]
fn checks_keep_the_newest_per_live_plan_and_every_running_one() {
    let mut checks = vec![check("check-run", "run-live", "running")];
    for n in 0..25 {
        checks.push(check(&format!("check-{n}"), "run-live", "pass"));
    }
    checks.push(check("check-old", "run-old", "fail"));
    checks.push(check("check-old-running", "run-old", "running"));
    let full = snapshot(json!({
        "cursor": 1,
        "runs": [run("run-live", "C:/live", false, &[]), run("run-old", "C:/live", true, &[])],
        "workspaces": [], "stages": [], "agents": [], "panes": [], "attention": [],
        "artifacts": [], "attempts": [], "messages": [], "checks": checks,
    }));
    let recent = full.recent(100);
    let kept: Vec<String> = recent.checks.iter().map(|check| check.id.clone()).collect();
    // The running one stays although 20 newer ones fill the cap.
    assert_eq!(kept.len(), 22, "{kept:?}");
    assert_eq!(kept[0], "check-run");
    assert_eq!(kept[1], "check-5");
    assert_eq!(kept[20], "check-24");
    assert_eq!(kept[21], "check-old-running");
}
