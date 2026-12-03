//! `sambl plan notes` against a live in-memory daemon over HTTP: print,
//! set from text and from a file, clear, a subplan's parent part, and the
//! refusals.
use sambl_daemon::{http, Daemon};
use sambl_wire::{Command, PlanSettings, RunId, StartPolicy};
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
        .env_remove("SAMBL_ATTEMPT_ID");
    if let Some(agent) = agent {
        command.env("SAMBL_AGENT_ID", agent);
    }
    command.output().expect("invoke sambl")
}

fn sambl(url: &str, cwd: &Path, args: &[&str]) -> String {
    let out = run_as(url, cwd, None, args);
    assert!(
        out.status.success(),
        "sambl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn json(url: &str, cwd: &Path, args: &[&str]) -> serde_json::Value {
    serde_json::from_str(&sambl(url, cwd, args)).expect("json output")
}

fn manual_plan(daemon: &mut Daemon, root: &Path, name: &str, parent: Option<&str>) {
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: name.into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: parent.map(|parent| RunId(parent.into())),
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run_id = daemon.snapshot().unwrap().runs.last().unwrap().id.clone();
    daemon
        .execute(Command::RunSetSettings {
            run_id,
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                ..Default::default()
            },
        })
        .unwrap();
}

#[test]
fn plan_notes_print_set_file_clear_and_inherit() {
    let root = sambl_natives::scratch::TempGuard::new("notes-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    manual_plan(&mut daemon, &root, "parent", None);
    manual_plan(&mut daemon, &root, "child", Some("run-1"));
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

    // Read-only without a flag.
    assert_eq!(
        sambl(&url, &root, &["plan", "notes", "--run", "run-1"]),
        "run-1 has no plan notes.\n"
    );
    let info = json(&url, &root, &["plan", "notes", "--run", "run-1", "--json"]);
    assert_eq!(info["notes"], "");
    assert!(info["parent"].is_null());

    // --set replaces them and prints the result.
    let out = sambl(
        &url,
        &root,
        &[
            "plan",
            "notes",
            "--run",
            "run-1",
            "--set",
            "Do not edit term-bind.ts.",
        ],
    );
    assert_eq!(out, "Plan notes of run-1:\nDo not edit term-bind.ts.\n");

    // --file reads markdown from a file.
    let file = root.join("notes.md");
    std::fs::write(&file, "- Isolated daemons only.\n- Never touch :4499.\n").unwrap();
    let info = json(
        &url,
        &root,
        &[
            "plan",
            "notes",
            "--run",
            "run-2",
            "--file",
            &file.to_string_lossy(),
            "--json",
        ],
    );
    assert_eq!(
        info["notes"],
        "- Isolated daemons only.\n- Never touch :4499."
    );
    // A subplan shows its parent's notes as their own part.
    assert_eq!(
        info["parent"],
        serde_json::json!({"run_id": "run-1", "title": "parent", "notes": "Do not edit term-bind.ts."})
    );
    assert_eq!(
        sambl(&url, &root, &["plan", "notes", "--run", "run-2"]),
        "Plan notes of run-2:\n- Isolated daemons only.\n- Never touch :4499.\nFrom parent plan 'parent' (run-1):\nDo not edit term-bind.ts.\n"
    );
    // The snapshot carries them on the run.
    let snapshot = json(&url, &root, &["snapshot", "--json"]);
    let child = snapshot["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["id"] == "run-2")
        .unwrap()
        .clone();
    assert_eq!(
        child["notes"],
        "- Isolated daemons only.\n- Never touch :4499."
    );

    // --clear removes them.
    assert_eq!(
        sambl(&url, &root, &["plan", "notes", "--run", "run-1", "--clear"]),
        "run-1 has no plan notes.\n"
    );

    // Conflicting flags and workers are refused.
    let out = run_as(
        &url,
        &root,
        None,
        &["plan", "notes", "--run", "run-1", "--set", "a", "--clear"],
    );
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("one of --set, --file or --clear"));
    let out = run_as(
        &url,
        &root,
        Some("agent-orchestrator"),
        &[
            "plan",
            "notes",
            "--run",
            "run-1",
            "--set",
            "From the orchestrator.",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        json(&url, &root, &["plan", "notes", "--run", "run-1", "--json"])["notes"],
        "From the orchestrator."
    );
    let out = run_as(
        &url,
        &root,
        None,
        &["plan", "notes", "--run", "run-404", "--set", "x"],
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown run run-404"));
}
