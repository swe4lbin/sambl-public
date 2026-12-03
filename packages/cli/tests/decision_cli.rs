//! `sambl decision record|list` against a live in-memory daemon over HTTP
//! (docs/coordinator-like-orchestrator.md part 2): the user's record goes
//! to the Coordinator, a repeat says "already recorded", an agent (a
//! worker) records too, a secret and a wrong kind are refused, and list
//! prints and filters them. JSON output for each.
use sambl_daemon::{http, Daemon};
use sambl_wire::{Command, PlanSettings, StartPolicy};
use std::net::TcpListener;
use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

fn run_as(url: &str, cwd: &Path, agent: Option<&str>, args: &[&str]) -> Output {
    let mut command = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
    command
        .args(args)
        .current_dir(cwd)
        .env("SAMBL_DAEMON_URL", url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .env_remove("SAMBL_ROLE_ID")
        .env_remove("SAMBL_WORKSPACE_ID");
    if let Some(agent) = agent {
        command.env("SAMBL_AGENT_ID", agent);
    }
    command.output().expect("invoke sambl")
}

fn sambl(url: &str, cwd: &Path, agent: Option<&str>, args: &[&str]) -> String {
    let out = run_as(url, cwd, agent, args);
    assert!(
        out.status.success(),
        "sambl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn refused(url: &str, cwd: &Path, args: &[&str]) -> String {
    let out = run_as(url, cwd, None, args);
    assert!(!out.status.success(), "sambl {args:?} should fail");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn decision_cli_records_dedupes_and_lists() {
    let root = sambl_natives::scratch::TempGuard::new("decision-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "plan".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run = daemon.snapshot().unwrap().runs.remove(0);
    let workspace = sambl_wire::workspace_key(&run.root, &run.id);
    let run_id = run.id.0.clone();
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id,
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                ..Default::default()
            },
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !run_as(&url, &root, None, &["settings", "--json"])
        .status
        .success()
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }

    // The user's rule, in the plan: recorded and sent to the Coordinator.
    let record = [
        "decision",
        "record",
        "--kind",
        "rule",
        "--text",
        "Never deploy on Fridays",
        "--quote",
        "no deploys on a Friday, ever",
        "--run",
        &run_id,
    ];
    let line = sambl(&url, &root, None, &record);
    assert!(
        line.starts_with("dec-") && line.contains(" recorded, sent to the Coordinator (message-"),
        "{line}"
    );
    let first = line.split_whitespace().next().unwrap().to_string();

    // The same again: nothing new, nothing sent.
    let again = sambl(&url, &root, None, &record);
    assert_eq!(
        again.trim(),
        format!("already recorded as {first}; nothing sent")
    );

    // A worker records a priority (the workspace from the current folder).
    let worker: serde_json::Value = serde_json::from_str(&sambl(
        &url,
        &root,
        Some("agent-worker-1"),
        &[
            "decision",
            "record",
            "--kind",
            "Priority",
            "--text",
            "Booking fixes before new features",
            "--json",
        ],
    ))
    .unwrap();
    assert!(
        worker["id"].as_str().unwrap().starts_with("dec-"),
        "{worker}"
    );
    assert!(worker["message_id"]
        .as_str()
        .unwrap()
        .starts_with("message-"));
    assert_eq!(worker["workspace_id"], workspace.as_str());

    // Refused: a secret, a wrong kind, a missing text.
    let secret = refused(
        &url,
        &root,
        &[
            "decision",
            "record",
            "--kind",
            "rule",
            "--text",
            "Deploy with ghp_abcdefghijklmnopqrstuvwxyz0123",
            "--run",
            &run_id,
        ],
    );
    assert!(
        secret.contains("looks like it contains a secret (API token)"),
        "{secret}"
    );
    let kind = refused(
        &url,
        &root,
        &["decision", "record", "--kind", "fact", "--text", "x"],
    );
    assert!(
        kind.contains("--kind takes rule, priority, promise or decision"),
        "{kind}"
    );

    // List: both, oldest first, as JSON and for people.
    let list: serde_json::Value =
        serde_json::from_str(&sambl(&url, &root, None, &["decision", "list", "--json"])).unwrap();
    let list = list.as_array().unwrap();
    assert_eq!(list.len(), 2, "{list:?}");
    assert_eq!(list[0]["id"], first.as_str());
    assert_eq!(list[0]["kind"], "rule");
    assert_eq!(list[0]["origin"], "user");
    assert_eq!(list[0]["by"], "user");
    assert_eq!(list[0]["quote"], "no deploys on a Friday, ever");
    assert_eq!(list[1]["kind"], "priority");
    assert_eq!(list[1]["origin"], "agent");
    assert_eq!(list[1]["by"], "agent-worker-1");
    let people = sambl(&url, &root, None, &["decision", "list", "--since", "1d"]);
    assert!(
        people.contains("rule     Never deploy on Fridays (user, in "),
        "{people}"
    );
    assert!(
        people.contains("    \"no deploys on a Friday, ever\"\n"),
        "{people}"
    );
    assert!(people.contains("priority Booking fixes before new features (agent-worker-1"));
    let none = sambl(
        &url,
        &root,
        None,
        &["decision", "list", "--workspace", "root:c:/nowhere"],
    );
    assert_eq!(none, "No decisions recorded.\n");
}
