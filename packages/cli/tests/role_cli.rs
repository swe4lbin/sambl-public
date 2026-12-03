//! `sambl role` against a live in-memory daemon over HTTP (ADR-008): the
//! workspace's Coordinator, create, show (--state, --log), save from the
//! state file and from --file, the append-only refusal, history with
//! diffs, revert, edit, and an agent's refusal. JSON output for each.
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

fn refused(url: &str, cwd: &Path, agent: Option<&str>, args: &[&str]) -> String {
    let out = run_as(url, cwd, agent, args);
    assert!(!out.status.success(), "sambl {args:?} should fail");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

const V1: &str = "# Check host: state

## Facts
- The host is an AWS m7i.2xlarge.
  verified: 2026-11-01
  verify: sambl check-host status

## Decisions
- 2026-11-01 14:27 · Power off after 30 idle minutes.

## Open items
- Watch the disk on the host.
";

#[test]
fn role_cli_round_trips() {
    let root = sambl_natives::scratch::TempGuard::new("role-cli");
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
    let ws: &str = &workspace;

    // The workspace's Coordinator, found from the current folder.
    let roles = json(&url, &root, &["role", "list", "--json"]);
    assert_eq!(roles[0]["id"], "role:coordinator");
    assert_eq!(roles[0]["builtin"], true);
    let shown = sambl(&url, &root, &["role", "show", "--role", "coordinator"]);
    assert!(
        shown.starts_with(&format!("Coordinator (role:coordinator) in {ws}\n")),
        "{shown}"
    );
    assert!(shown.contains("State: none saved yet"));

    // Create from a charter file.
    let charter = root.join("charter.md");
    std::fs::write(&charter, "Owns the remote check host.\n").unwrap();
    let charter = charter.to_string_lossy().into_owned();
    let create = [
        "role",
        "create",
        "--workspace",
        ws,
        "--role",
        "check-host",
        "--name",
        "Check host",
        "--charter-file",
        &charter,
        "--subscribe",
        "check-host-down,daily:08:00",
        "--budget-wakes",
        "10",
    ];
    let why = refused(&url, &root, Some("agent-5"), &create);
    assert!(why.contains("created by the user"), "{why}");
    let created = json(&url, &root, &[&create[..], &["--json"]].concat());
    assert_eq!(created["role_id"], "role:check-host");

    let info = json(
        &url,
        &root,
        &[
            "role",
            "show",
            "--workspace",
            ws,
            "--role",
            "check-host",
            "--json",
        ],
    );
    assert_eq!(info["role"]["subscriptions"][1], "daily:08:00");
    assert_eq!(info["role"]["budget_wakes"], 10);
    assert_eq!(
        info["state_body"],
        "# Check host: state\n\n## Rules and promises\n\n## Facts\n\n## Decisions\n\n## Open items\n"
    );
    let state_file = info["state_file"].as_str().unwrap().to_string();

    // Save reads the state file back; --file saves given text.
    std::fs::create_dir_all(Path::new(&state_file).parent().unwrap()).unwrap();
    std::fs::write(&state_file, V1).unwrap();
    let role = ["--workspace", ws, "--role", "role:check-host"];
    assert_eq!(
        sambl(&url, &root, &[&["role", "save"][..], &role].concat()),
        "role:check-host: state version 1 saved\n"
    );
    let v2 = root.join("v2.md");
    std::fs::write(
        &v2,
        V1.replace(
            "idle minutes.\n",
            "idle minutes.\n- 2026-11-02 · Keep the 08-23h schedule.\n",
        ),
    )
    .unwrap();
    let v2 = v2.to_string_lossy().into_owned();
    let saved = json(
        &url,
        &root,
        &[&["role", "save", "--file", &v2, "--json"][..], &role].concat(),
    );
    assert_eq!(
        (saved["version"].as_u64(), saved["saved"].as_bool()),
        (Some(2), Some(true))
    );
    let unchanged = sambl(
        &url,
        &root,
        &[&["role", "save", "--file", &v2][..], &role].concat(),
    );
    assert_eq!(unchanged, "role:check-host: state unchanged (version 2)\n");

    // Rewriting an older decision is refused, for an agent too.
    let rewritten = root.join("rewritten.md");
    std::fs::write(&rewritten, V1.replace("30 idle", "60 idle")).unwrap();
    let rewritten = rewritten.to_string_lossy().into_owned();
    let why = refused(
        &url,
        &root,
        Some("agent-5"),
        &[&["role", "save", "--file", &rewritten][..], &role].concat(),
    );
    assert!(why.contains("Decisions are append-only"), "{why}");

    // History, newest first, with diffs.
    let history = json(
        &url,
        &root,
        &[&["role", "state", "--history", "--json"][..], &role].concat(),
    );
    assert_eq!(history["versions"][0]["version"], 2);
    assert_eq!(history["versions"][0]["diff"][0]["text"], "## Decisions");
    assert_eq!(history["versions"][0]["diff"][1]["kind"], "added");
    let text = sambl(
        &url,
        &root,
        &[&["role", "state", "--history"][..], &role].concat(),
    );
    assert!(
        text.contains("  + - 2026-11-02 · Keep the 08-23h schedule.\n"),
        "{text}"
    );
    // Every decision, oldest first (none archived yet).
    let decisions = sambl(
        &url,
        &root,
        &[&["role", "state", "--decisions"][..], &role].concat(),
    );
    assert!(
        decisions.starts_with("Decisions of role:check-host: 0 archived, 2 in the state file\n- ")
            && decisions.ends_with("- 2026-11-02 · Keep the 08-23h schedule.\n"),
        "{decisions}"
    );

    // Revert to version 1 (the user's only).
    let why = refused(
        &url,
        &root,
        Some("agent-5"),
        &[&["role", "revert", "--version", "1"][..], &role].concat(),
    );
    assert!(why.contains("only the user"), "{why}");
    let reverted = json(
        &url,
        &root,
        &[&["role", "revert", "--version", "1", "--json"][..], &role].concat(),
    );
    assert_eq!(reverted["version"], 3);
    assert_eq!(
        sambl(
            &url,
            &root,
            &[&["role", "show", "--state"][..], &role].concat()
        ),
        V1
    );
    let state = json(
        &url,
        &root,
        &[&["role", "state", "--json"][..], &role].concat(),
    );
    assert_eq!(
        (state["version"].as_u64(), state["body"].as_str()),
        (Some(3), Some(V1))
    );
    let log = json(
        &url,
        &root,
        &[&["role", "show", "--log", "--json"][..], &role].concat(),
    );
    let whats: Vec<&str> = log
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["what"].as_str().unwrap())
        .collect();
    assert_eq!(
        whats,
        ["created", "state-saved", "state-saved", "state-saved"]
    );

    // Edit: flags given replace their value.
    let edited = json(
        &url,
        &root,
        &[
            &[
                "role",
                "edit",
                "--name",
                "Host",
                "--batch-minutes",
                "15",
                "--json",
            ][..],
            &role,
        ]
        .concat(),
    );
    assert_eq!(edited["seqs"].as_array().unwrap().len(), 1);
    let roles = json(&url, &root, &["role", "list", "--workspace", ws, "--json"]);
    assert_eq!(roles[1]["name"], "Host");
    assert_eq!(roles[1]["batch_minutes"], 15);
    assert_eq!(roles[1]["state"]["version"], 3);
    let listed = sambl(&url, &root, &["role", "list", "--workspace", ws]);
    assert!(
        listed.contains("  role:check-host  Host  (state v3 by user on "),
        "{listed}"
    );
    // The test daemon's state files: <roles root>/<instance>/<workspace>/.
    if let Some(instance) = Path::new(&state_file).parent().and_then(Path::parent) {
        std::fs::remove_dir_all(instance).ok();
    }
}

/// `sambl` run from the Coordinator's own pane: its agent ID (the CLI's
/// agent header) and `SAMBL_ROLE_ID`.
fn run_in_role_pane(url: &str, cwd: &Path, agent: &str, args: &[&str]) -> Output {
    let mut command = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
    command
        .args(args)
        .current_dir(cwd)
        .env("SAMBL_DAEMON_URL", url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .env_remove("SAMBL_WORKSPACE_ID")
        .env_remove("SAMBL_WORKSPACE_ROOT")
        .env("SAMBL_AGENT_ID", agent)
        .env("SAMBL_ROLE_ID", "role:coordinator");
    command.output().expect("invoke sambl")
}

/// A role pane runs commands its old allowlist refused (ADR-008 section 5,
/// amended 2026-11-21): it creates and starts a stage-less plan, whose
/// orchestrator launches, and adds and skips a stage of the user's plan.
/// A push is refused by the CLI and, bypassing it, by the daemon.
#[test]
fn a_role_pane_runs_formerly_refused_commands_but_never_pushes() {
    let root = sambl_natives::scratch::TempGuard::new("role-cli-all");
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
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                ..Default::default()
            },
        })
        .unwrap();
    // The user's message wakes the Coordinator's pane (a fake agent).
    daemon
        .execute(Command::MessageSend {
            run_id: run.id.clone(),
            from: "user".into(),
            to: "coordinator".into(),
            message_type: "message".into(),
            subject: "hello".into(),
            body: "hello".into(),
            stage_id: None,
            attempt_id: None,
            urgent: true,
            forward_of: None,
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let snapshot = |url: &str| {
        let out = run_as(
            url,
            &root,
            None,
            &["cmd", r#"{"kind":"snapshot"}"#, "--json"],
        );
        serde_json::from_slice::<serde_json::Value>(&out.stdout)
            .map(|line| line["result"].clone())
            .unwrap_or_default()
    };
    let started = Instant::now();
    let agent = loop {
        let found = snapshot(&url)["agents"].as_array().and_then(|agents| {
            agents
                .iter()
                .find(|agent| {
                    agent["run_id"]
                        .as_str()
                        .is_some_and(|run| run.starts_with("role-"))
                })
                .map(|agent| agent["id"].as_str().unwrap().to_string())
        });
        if let Some(agent) = found {
            break agent;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the Coordinator did not wake"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    let role = |args: &[&str]| {
        let out = run_in_role_pane(&url, &root, &agent, args);
        assert!(
            out.status.success(),
            "sambl {args:?} from the role pane: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    let root_text = root.to_string_lossy().into_owned();

    // A stage-less plan it creates starts: its orchestrator launches.
    let created: serde_json::Value = serde_json::from_str(&role(&[
        "plan",
        "create",
        "--title",
        "follow-up",
        "--root",
        &root_text,
        "--json",
    ]))
    .unwrap();
    let plan = created["run_id"].as_str().unwrap().to_string();
    role(&[
        "plan",
        "start",
        "--run",
        &plan,
        "--request",
        "Plan the follow-up",
    ]);
    let state = snapshot(&url);
    let orchestrator = state["panes"].as_array().unwrap().iter().any(|pane| {
        pane["run_id"] == plan.as_str()
            && pane["title"]
                .as_str()
                .is_some_and(|title| title.contains("orchestrator"))
    });
    assert!(orchestrator, "no orchestrator pane for {plan}");

    // Stages of the user's plan: add, then skip (both refused before).
    let added = role(&[
        "plan",
        "add",
        "--run",
        &run.id.0,
        "--kind",
        "implementor",
        "--title",
        "from the Coordinator",
    ]);
    let stage = added.split_whitespace().next().unwrap().to_string();
    role(&[
        "plan", "update", "--run", &run.id.0, "--stage", &stage, "--status", "skipped",
    ]);
    let state = snapshot(&url);
    let skipped = state["stages"]
        .as_array()
        .unwrap()
        .iter()
        .find(|candidate| candidate["id"] == stage.as_str())
        .expect("the stage exists");
    assert_eq!(skipped["status"], "skipped");
    assert_eq!(skipped["proposed_by"], "agent");

    // Push: the CLI refuses it early, the daemon when the CLI is bypassed.
    let out = run_in_role_pane(&url, &root, &agent, &["release", "push"]);
    assert!(!out.status.success());
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(why.contains("only the user's Push answer"), "{why}");
    let push = serde_json::json!({
        "kind": "release-push",
        "workspace_id": workspace,
        "repo": "",
        "base_branch": "main",
        "from": "",
        "to": "",
    })
    .to_string();
    let out = run_as(&url, &root, Some(&agent), &["cmd", &push]);
    assert!(!out.status.success());
    let why = String::from_utf8_lossy(&out.stderr);
    assert!(why.contains("production deploys and migrations"), "{why}");
}

/// `sambl` run from a role pane as Sambl starts one: `SAMBL_RUN_ID` is the
/// role's run ID (no plan), `SAMBL_WORKSPACE_ID` its workspace.
fn run_in_real_role_pane(
    url: &str,
    cwd: &Path,
    agent: &str,
    role_run: &str,
    workspace: &str,
    args: &[&str],
) -> Output {
    let mut command = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
    command
        .args(args)
        .current_dir(cwd)
        .env("SAMBL_DAEMON_URL", url)
        .env("SAMBL_RUN_ID", role_run)
        .env("SAMBL_WORKSPACE_ID", workspace)
        .env_remove("SAMBL_ATTEMPT_ID")
        .env_remove("SAMBL_WORKSPACE_ROOT")
        .env("SAMBL_AGENT_ID", agent)
        .env("SAMBL_ROLE_ID", "role:coordinator");
    command.output().expect("invoke sambl")
}

/// Knowledge from a role pane without --run (ADR-008 amendment of
/// 2026-11-21): propose, show kp-, verify and closing the workspace's open
/// review work and are attributed to role:coordinator.
#[test]
fn a_role_pane_works_knowledge_without_run_as_the_role() {
    let root = sambl_natives::scratch::TempGuard::new("role-cli-knowledge");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let journal = root.join("journal.db");
    let mut daemon = Daemon::open(&journal).unwrap();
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
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                ..Default::default()
            },
        })
        .unwrap();
    drop(daemon);
    // A landing review the Coordinator must close (as after a landing).
    let mut events = sambl_journal::Journal::open(&journal).unwrap();
    events
        .append(&sambl_wire::Event::KnowledgeReviewOpened {
            review: sambl_wire::KnowledgeReview {
                id: "kr-1".into(),
                run_id: run.id.clone(),
                workspace_id: workspace.clone(),
                plan_title: "plan".into(),
                trigger: Default::default(),
                opened_at: "1".into(),
                commits: Vec::new(),
                changed_files: Vec::new(),
                changed_files_total: 0,
                changed_symbols: Vec::new(),
                items: Vec::new(),
                skipped: 0,
                closed_at: None,
                closed_by: None,
                obsolete_workarounds: Vec::new(),
            },
        })
        .unwrap();
    drop(events);
    let mut daemon = Daemon::open(&journal).unwrap();
    daemon
        .execute(Command::MessageSend {
            run_id: run.id.clone(),
            from: "user".into(),
            to: "coordinator".into(),
            message_type: "message".into(),
            subject: "hello".into(),
            body: "hello".into(),
            stage_id: None,
            attempt_id: None,
            urgent: true,
            forward_of: None,
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    let (agent, role_run) = loop {
        let out = run_as(
            &url,
            &root,
            None,
            &["cmd", r#"{"kind":"snapshot"}"#, "--json"],
        );
        let found = serde_json::from_slice::<serde_json::Value>(&out.stdout)
            .ok()
            .and_then(|line| {
                line["result"]["agents"].as_array().and_then(|agents| {
                    agents
                        .iter()
                        .find(|agent| {
                            agent["run_id"]
                                .as_str()
                                .is_some_and(|run| run.starts_with("role-"))
                        })
                        .map(|agent| {
                            (
                                agent["id"].as_str().unwrap().to_string(),
                                agent["run_id"].as_str().unwrap().to_string(),
                            )
                        })
                })
            });
        if let Some(found) = found {
            break found;
        }
        assert!(
            started.elapsed() < Duration::from_secs(30),
            "the Coordinator did not wake"
        );
        std::thread::sleep(Duration::from_millis(100));
    };
    let role = |args: &[&str]| {
        let out = run_in_real_role_pane(&url, &root, &agent, &role_run, &workspace, args);
        assert!(
            out.status.success(),
            "sambl {args:?} from the role pane: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };

    // Propose without --run: the role's, workspace-wide.
    let proposed: serde_json::Value = serde_json::from_str(&role(&[
        "workspace",
        "knowledge",
        "propose",
        "--section",
        "other",
        "--title",
        "Coordinator fact",
        "--body",
        "How the workspace does it.",
        "--reason",
        "seen in three plans",
        "--json",
    ]))
    .unwrap();
    let kp = proposed["proposal_id"].as_str().unwrap().to_string();
    // show kp- resolves the proposal.
    let shown = role(&["workspace", "knowledge", "show", &kp]);
    assert!(
        shown.contains("\"Coordinator fact\" by role:coordinator"),
        "{shown}"
    );

    // Verify the user's entry: verified by the role.
    let added = sambl(
        &url,
        &root,
        &[
            "workspace",
            "knowledge",
            "add",
            "--workspace",
            &workspace,
            "--section",
            "other",
            "--title",
            "User fact",
            "--body",
            "Written by the user.",
        ],
    );
    let kn = added.trim().trim_start_matches("added ").to_string();
    role(&["workspace", "knowledge", "verify", &kn]);
    let shown = role(&["workspace", "knowledge", "show", &kn]);
    assert!(shown.contains("by role:coordinator; v1 by user"), "{shown}");
    let listed = role(&["workspace", "knowledge", "show"]);
    assert!(listed.contains("User fact"), "{listed}");

    // Close the workspace's open review without --run.
    let closed = role(&["workspace", "knowledge", "review", "--done"]);
    assert!(closed.starts_with("kr-1 closed"), "{closed}");
    assert!(closed.contains("by role:coordinator."), "{closed}");
    assert!(!closed.contains("an agent"), "{closed}");
}
