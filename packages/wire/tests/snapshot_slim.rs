//! `Snapshot::slim_recent`: what a recent snapshot leaves out on top of
//! the archived plans' rows (oom-2026-12-04.md, stage 5 point 4).
use sambl_wire::{Snapshot, RECENT_CHECK_DETAILS_PER_RUN, RECENT_CLOSED_BRIEF_MS};
use serde_json::{json, Value};

const NOW: u64 = 1_800_000_000_000;

fn run(id: &str, archived: bool) -> Value {
    json!({
        "id": id, "title": id, "status": "running", "root": "C:/ws", "archived": archived,
        "pipeline": { "stages": [] },
    })
}

fn pane(id: &str, run: &str) -> Value {
    json!({
        "id": id, "run_id": run, "title": "worker",
        "sleeping": { "reason": "archived", "at": "1", "screen": "PS C:\\ws> cargo test\nok" },
    })
}

fn check(id: &str, run: &str, status: &str) -> Value {
    json!({
        "id": id, "run_id": run, "purpose": "attempt", "commands": [{ "command": "cargo test", "dir": "C:/ws" }],
        "timeout_secs": 60, "log_path": format!("C:/logs/{id}.log"), "started_at": "1",
        "started_by": "agent-w", "status": status, "last_lines": "test result: ok",
        "results": [{ "index": 0, "status": "pass", "duration_ms": 5 }],
    })
}

fn review(id: &str, run: &str, closed: bool) -> Value {
    let mut review = json!({
        "id": id, "run_id": run, "workspace_id": "ws", "plan_title": run, "opened_at": "1",
        "commits": [], "items": [],
    });
    if closed {
        review["closed_at"] = json!("2");
    }
    review
}

fn brief(id: &str, status: &str, updated_at: u64) -> Value {
    json!({
        "id": id, "run_id": "run-live", "from": "agent-w", "to": "user", "urgency": "soon",
        "title": id, "answer_spec": "text", "status": status,
        "created_at": "1", "updated_at": updated_at.to_string(),
    })
}

#[test]
fn recent_snapshots_slim_archived_panes_reviews_old_check_details_and_old_closed_briefs() {
    let mut checks = vec![check("check-running", "run-live", "running")];
    for n in 0..5 {
        checks.push(check(&format!("check-{n}"), "run-live", "pass"));
    }
    let old = NOW - RECENT_CLOSED_BRIEF_MS - 1;
    let full: Snapshot = serde_json::from_value(json!({
        "cursor": 1,
        "runs": [run("run-live", false), run("run-old", true)],
        "workspaces": [], "stages": [], "agents": [], "attention": [], "artifacts": [],
        "attempts": [], "messages": [],
        "panes": [pane("pane-live", "run-live"), pane("pane-old", "run-old")],
        "knowledge_reviews": [
            review("kr-live", "run-live", true),
            review("kr-old", "run-old", true),
            review("kr-old-open", "run-old", false),
        ],
        "checks": checks,
        "briefs": [
            brief("b-open-old", "open", old),
            brief("b-answered-old", "answered", old),
            brief("b-answered-new", "answered", NOW - 1000),
            brief("b-odd-time", "dismissed", 0).as_object().cloned().map(|mut b| {
                b.insert("updated_at".into(), json!("yesterday"));
                Value::Object(b)
            }).unwrap(),
        ],
    }))
    .unwrap();
    let mut recent = full.clone().recent(100);
    // `recent` slimmed with the real clock; again with a fixed one.
    recent.slim_recent(NOW);

    // Rows stay (a missing pane reads as closed); only the old screen goes.
    let screens: Vec<(&str, &str)> = recent
        .panes
        .iter()
        .map(|p| {
            (
                p.id.0.as_str(),
                p.sleeping.as_ref().unwrap().screen.as_str(),
            )
        })
        .collect();
    assert_eq!(
        screens,
        [("pane-live", "PS C:\\ws> cargo test\nok"), ("pane-old", "")]
    );

    let reviews: Vec<&str> = recent
        .knowledge_reviews
        .iter()
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(reviews, ["kr-live", "kr-old-open"]);

    // The running check and the newest finished ones keep their details.
    let detailed: Vec<&str> = recent
        .checks
        .iter()
        .filter(|c| c.last_lines.is_some() && !c.results.is_empty())
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(detailed.len(), 1 + RECENT_CHECK_DETAILS_PER_RUN);
    assert_eq!(detailed, ["check-running", "check-2", "check-3", "check-4"]);
    assert_eq!(recent.checks.len(), 6, "rows stay, details go");

    let briefs: Vec<&str> = recent.briefs.iter().map(|b| b.id.as_str()).collect();
    assert_eq!(briefs, ["b-open-old", "b-answered-new", "b-odd-time"]);

    // The full snapshot keeps everything.
    assert_eq!(full.briefs.len(), 4);
    assert!(full.checks.iter().all(|c| c.last_lines.is_some()));
}
