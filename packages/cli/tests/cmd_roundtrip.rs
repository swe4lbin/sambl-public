//! CLI → spawned `sambld serve` round trip over stdio frames.
//! `sambl_test_fakes::sambld` builds the daemon into this test's target dir
//! (these tests used to skip silently when it was missing); the daemon
//! package's own tests cover the protocol itself.

#[test]
fn cmd_round_trips_through_spawned_daemon() {
    let daemon = sambl_test_fakes::sambld();
    let dir_guard = sambl_natives::scratch::TempGuard::new("cli-it");
    let dir = dir_guard.to_path_buf();
    let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .arg("cmd")
        .arg("--project")
        .arg("it-proj")
        .arg("--json")
        .arg(r#"{"kind":"snapshot"}"#)
        .env("SAMBL_DATA_DIR", &dir)
        .env("SAMBLD_BIN", &daemon)
        .env_remove("SAMBL_DAEMON_URL")
        .output()
        .expect("run sambl cmd");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json response");
    assert_eq!(v["id"], 1);
    assert_eq!(v["result"]["cursor"], 0);
}

fn sambl(
    args: &[&str],
    data_dir: &std::path::Path,
    daemon: &std::path::Path,
) -> std::process::Output {
    sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(args)
        .env("SAMBL_DATA_DIR", data_dir)
        .env("SAMBLD_BIN", daemon)
        .env_remove("SAMBL_DAEMON_URL")
        .output()
        .expect("run sambl")
}

fn create_run(project: &str, data_dir: &std::path::Path, daemon: &std::path::Path) -> String {
    let root = data_dir.join("workspace");
    std::fs::create_dir_all(&root).unwrap();
    let payload = serde_json::json!({
        "kind": "run-create",
        "name": "integration-run",
        "root": root.to_string_lossy(),
    })
    .to_string();
    let out = sambl(
        &["cmd", "--project", project, "--json", &payload],
        data_dir,
        daemon,
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let response: serde_json::Value = serde_json::from_slice(&out.stdout).expect("run response");
    assert!(response["error"].is_null(), "run-create failed: {response}");
    assert!(
        response["result"]["seqs"][0].is_number(),
        "run-create response: {response}"
    );

    let out = sambl(
        &["snapshot", "--project", project, "--json"],
        data_dir,
        daemon,
    );
    let snapshot: serde_json::Value = serde_json::from_slice(&out.stdout).expect("run snapshot");
    snapshot["runs"]
        .as_array()
        .and_then(|runs| runs.iter().find(|run| run["title"] == "integration-run"))
        .and_then(|run| run["id"].as_str())
        .unwrap_or_else(|| {
            panic!(
                "created run missing from snapshot: {}",
                String::from_utf8_lossy(&out.stdout)
            )
        })
        .to_string()
}

/// A Git repository in a marked `test-repo` folder, removed when the
/// returned guard drops.
fn temp_git_repo(tag: &str) -> sambl_natives::scratch::TempGuard {
    let dir = sambl_natives::scratch::TempGuard::repo(&format!("cli-{tag}"));
    let git = |a: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(dir.as_os_str())
            .args(a)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {a:?}");
    };
    git(&["init", "-b", "main"]);
    std::fs::write(
        dir.join(".git/info/exclude"),
        ".sambl-scratch
",
    )
    .unwrap();
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("f.txt"), "x").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    dir
}

#[test]
fn worktree_create_then_list_round_trip() {
    let daemon = sambl_test_fakes::sambld();
    let dir_guard = sambl_natives::scratch::TempGuard::new("cli-wt");
    let dir = dir_guard.to_path_buf();
    let repo = temp_git_repo("wt");
    let wt = repo.join("wt-1");
    let out = sambl(
        &[
            "worktree",
            "create",
            "--repo",
            &repo.to_string_lossy(),
            "--path",
            &wt.to_string_lossy(),
            "--branch",
            "sambl-it",
            "--project",
            "it-wt",
            "--json",
        ],
        &dir,
        &daemon,
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = sambl(
        &[
            "worktree",
            "list",
            "--repo",
            &repo.to_string_lossy(),
            "--project",
            "it-wt",
            "--json",
        ],
        &dir,
        &daemon,
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json response");
    let trees = v["result"].as_array().expect("worktree list array");
    assert!(
        trees.iter().any(|t| t["branch"] == "sambl-it"),
        "created branch listed: {trees:?}"
    );
}

#[test]
fn plan_add_returns_durable_seq() {
    let daemon = sambl_test_fakes::sambld();
    let dir_guard = sambl_natives::scratch::TempGuard::new("cli-plan");
    let dir = dir_guard.to_path_buf();
    let run_id = create_run("it-plan", &dir, &daemon);
    let out = sambl(
        &[
            "plan",
            "add",
            "--run",
            &run_id,
            "--kind",
            "implementor",
            "--title",
            "it-stage",
            "--project",
            "it-plan",
            "--trace",
            "t-it-plan",
            "--json",
        ],
        &dir,
        &daemon,
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json response");
    let seqs = v["result"]["seqs"]
        .as_array()
        .expect("durable sequence list");
    // After the plan (1) and its new workspace's Coordinator (2).
    assert_eq!(seqs.first(), Some(&serde_json::json!(3)));
    assert!(
        seqs.len() >= 2,
        "accepted stage should create an execution attempt: {v}"
    );
    assert!(
        v["result"]["stage_id"]
            .as_str()
            .is_some_and(|id| id.starts_with("stage-")),
        "{v}"
    );
    assert_eq!(v["result"]["accepted"], true, "{v}");
}

#[test]
fn plan_archive_restore_survives_daemon_restart_and_preserves_history() {
    let daemon = sambl_test_fakes::sambld();
    let dir_guard = sambl_natives::scratch::TempGuard::new("cli-archive");
    let dir = dir_guard.to_path_buf();
    let project = format!("it-archive-{}", std::process::id());
    let run_id = create_run(&project, &dir, &daemon);
    let stage = sambl(
        &[
            "cmd",
            "--project",
            &project,
            "--json",
            &serde_json::json!({
                "kind": "plan-add-stage",
                "run_id": run_id,
                "stage_kind": "implementor",
                "title": "retained archive history",
                "after": null,
            })
            .to_string(),
        ],
        &dir,
        &daemon,
    );
    assert!(
        stage.status.success(),
        "stage creation stderr: {}",
        String::from_utf8_lossy(&stage.stderr)
    );

    for (subcommand, expected_archived) in [("archive", true), ("restore", false)] {
        let out = sambl(
            &[
                "plan",
                subcommand,
                "--run",
                &run_id,
                "--project",
                &project,
                "--json",
            ],
            &dir,
            &daemon,
        );
        assert!(
            out.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let response: serde_json::Value =
            serde_json::from_slice(&out.stdout).expect("archive response");
        assert!(
            response["error"].is_null(),
            "archive command failed: {response}"
        );

        // Each CLI call starts a fresh daemon process, so this snapshot checks
        // the durable journal projection across a real daemon restart.
        let out = sambl(
            &["snapshot", "--project", &project, "--json"],
            &dir,
            &daemon,
        );
        let snapshot: serde_json::Value =
            serde_json::from_slice(&out.stdout).expect("archive snapshot");
        let run = snapshot["runs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|run| run["id"] == run_id)
            .unwrap();
        assert!(snapshot["stages"]
            .as_array()
            .unwrap()
            .iter()
            .any(|stage| stage["title"] == "retained archive history"));
        assert_eq!(run["archived"], expected_archived);
        let visible_active = snapshot["runs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|run| run["archived"] != true)
            .any(|run| run["id"] == run_id);
        let visible_archived = snapshot["runs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|run| run["archived"] == true)
            .any(|run| run["id"] == run_id);
        assert_eq!(visible_active, !expected_archived);
        assert_eq!(visible_archived, expected_archived);
    }
}

#[test]
fn message_send_to_orchestrator_needs_only_session_env() {
    let daemon = sambl_test_fakes::sambld();
    let dir_guard = sambl_natives::scratch::TempGuard::new("cli-msg");
    let dir = dir_guard.to_path_buf();
    let run_id = create_run("it-msg", &dir, &daemon);
    // What an ad-hoc agent pane has: no --run/--from, only the pane env,
    // which exports an empty SAMBL_ATTEMPT_ID.
    let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["message", "send", "--to", "orchestrator", "--body", "x"])
        .args(["--project", "it-msg", "--json"])
        .env("SAMBL_DATA_DIR", &dir)
        .env("SAMBLD_BIN", &daemon)
        .env_remove("SAMBL_DAEMON_URL")
        .env("SAMBL_ATTEMPT_ID", "")
        .env("SAMBL_RUN_ID", &run_id)
        .env("SAMBL_AGENT_ID", "agent-adhoc")
        .output()
        .expect("run sambl");
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let response: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json response");
    assert!(
        response["error"].is_null(),
        "message send failed: {response}"
    );

    let out = sambl(
        &["snapshot", "--project", "it-msg", "--json"],
        &dir,
        &daemon,
    );
    let snapshot: serde_json::Value = serde_json::from_slice(&out.stdout).expect("snapshot");
    let message = &snapshot["messages"][0];
    assert_eq!(message["run_id"], run_id.as_str());
    assert_eq!(message["from"], "agent-adhoc");
    assert_eq!(message["to"], "orchestrator");
    assert_eq!(message["body"], "x");
    assert!(
        message["attempt_id"].is_null(),
        "empty env is no attempt: {message}"
    );
}

#[test]
fn session_send_without_agent_fails_fast() {
    let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["session", "send", "--text", "hi"])
        .output()
        .expect("run sambl");
    assert!(!out.status.success(), "missing --agent must fail");
}

#[test]
fn session_tail_unknown_agent_reports_error() {
    let daemon = sambl_test_fakes::sambld();
    let dir_guard = sambl_natives::scratch::TempGuard::new("cli-tail");
    let dir = dir_guard.to_path_buf();
    let out = sambl(
        &[
            "session",
            "tail",
            "--agent",
            "ghost",
            "--project",
            "it-tail",
            "--json",
        ],
        &dir,
        &daemon,
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json response");
    assert!(
        v["error"]["message"]
            .as_str()
            .unwrap()
            .contains("no scrollback"),
        "unknown agent errors: {v}"
    );
}

#[test]
fn plan_update_reports_progress_end_to_end() {
    let daemon = sambl_test_fakes::sambld();
    let dir_guard = sambl_natives::scratch::TempGuard::new("cli-upd");
    let dir = dir_guard.to_path_buf();
    let run_id = create_run("it-upd", &dir, &daemon);
    let out = sambl(
        &[
            "plan",
            "add",
            "--run",
            &run_id,
            "--kind",
            "implementor",
            "--title",
            "upd-stage",
            "--project",
            "it-upd",
            "--json",
        ],
        &dir,
        &daemon,
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = sambl(
        &["snapshot", "--project", "it-upd", "--json"],
        &dir,
        &daemon,
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json snapshot");
    let stage_id = v["stages"][0]["id"].as_str().expect("stage id").to_string();
    let out = sambl(
        &[
            "plan",
            "update",
            "--run",
            &run_id,
            "--stage",
            &stage_id,
            "--status",
            "running",
            "--done",
            "3",
            "--total",
            "8",
            "--project",
            "it-upd",
            "--json",
        ],
        &dir,
        &daemon,
    );
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = sambl(
        &["snapshot", "--project", "it-upd", "--json"],
        &dir,
        &daemon,
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json snapshot");
    let rec = &v["stages"][0];
    assert_eq!(rec["status"], "running");
    assert_eq!(rec["done_items"], 3);
    // Bad statuses fail in the CLI before touching the daemon.
    let out = sambl(
        &[
            "plan",
            "update",
            "--run",
            "run-9",
            "--stage",
            &stage_id,
            "--status",
            "flying",
            "--project",
            "it-upd",
            "--json",
        ],
        &dir,
        &daemon,
    );
    assert!(!out.status.success(), "unknown status must fail");
}

#[test]
fn message_show_and_list_read_messages_back_in_full() {
    let daemon = sambl_test_fakes::sambld();
    let dir_guard = sambl_natives::scratch::TempGuard::new("cli-msg-read");
    let dir = dir_guard.to_path_buf();
    let run_id = create_run("it-msg-read", &dir, &daemon);
    let long = format!("{}\nthe end", "word ".repeat(600));
    let send = |to: &str, body: &str| {
        sambl(
            &[
                "message",
                "send",
                "--project",
                "it-msg-read",
                "--run",
                &run_id,
                "--from",
                "agent-x",
                "--to",
                to,
                "--subject",
                "Long report",
                "--body",
                body,
            ],
            &dir,
            &daemon,
        )
    };
    // Nobody runs the orchestrator: journaled, and the CLI says so.
    let out = send("orchestrator", &long);
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        stdout.starts_with("queued: recipient not running (message-"),
        "{stdout}"
    );
    let id = stdout
        .trim()
        .trim_end_matches(')')
        .rsplit('(')
        .next()
        .unwrap()
        .to_string();

    let out = send("nobody", "hi");
    assert!(!out.status.success(), "an unknown recipient fails");
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown recipient 'nobody'"), "{stderr}");
    // An agent that exists nowhere: the Coordinator gets it (ADR-008).
    let out = send("agent-nobody", "hi");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.starts_with("routed to Coordinator: message-")
            && stdout.contains("no agent agent-nobody exists"),
        "{stdout}"
    );

    let out = sambl(
        &["message", "show", &id, "--project", "it-msg-read"],
        &dir,
        &daemon,
    );
    let shown = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(shown.starts_with(&format!("{id}  message  ")), "{shown}");
    assert!(
        shown.contains("\nfrom: agent-x\nto: orchestrator\n"),
        "{shown}"
    );
    assert!(shown.contains("\nstate: not delivered\n"), "{shown}");
    assert!(shown.contains("\nsubject: Long report\n"), "{shown}");
    assert!(
        shown.ends_with(&format!("{}\n", long.trim_end())),
        "the whole body"
    );

    let out = sambl(
        &["message", "show", &id, "--project", "it-msg-read", "--json"],
        &dir,
        &daemon,
    );
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json");
    assert_eq!(json["body"], long.as_str());

    let out = sambl(
        &[
            "message",
            "list",
            "--run",
            &run_id,
            "--to",
            "orchestrator",
            "--limit",
            "5",
            "--project",
            "it-msg-read",
        ],
        &dir,
        &daemon,
    );
    let listed = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let lines: Vec<&str> = listed.lines().collect();
    assert_eq!(lines.len(), 1, "{listed}");
    assert!(lines[0].starts_with(&format!("{id}  ")), "{listed}");
    assert!(
        lines[0].ends_with("  agent-x -> orchestrator  message  Long report"),
        "{listed}"
    );

    let out = sambl(
        &[
            "message",
            "list",
            "--run",
            &run_id,
            "--since",
            &id,
            "--project",
            "it-msg-read",
        ],
        &dir,
        &daemon,
    );
    // Only the one routed to the Coordinator came after it.
    let after = String::from_utf8_lossy(&out.stdout);
    assert_eq!(after.lines().count(), 1, "{after}");
    assert!(after.contains("  agent-x -> role:coordinator  "), "{after}");
}
