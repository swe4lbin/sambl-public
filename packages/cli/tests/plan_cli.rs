//! `sambl plan list|create` against a live daemon over HTTP.
use sambl_daemon::{http, Daemon};
use sambl_wire::Command;
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

struct Env<'a> {
    url: &'a str,
    run: Option<&'a str>,
    cwd: &'a Path,
}

fn sambl(env: &Env, args: &[&str]) -> String {
    let mut cmd = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
    cmd.args(args)
        .current_dir(env.cwd)
        .env("SAMBL_DAEMON_URL", env.url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID");
    if let Some(run) = env.run {
        cmd.env("SAMBL_RUN_ID", run);
    }
    let out = cmd.output().expect("invoke sambl");
    assert!(
        out.status.success(),
        "sambl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn json(env: &Env, args: &[&str]) -> serde_json::Value {
    serde_json::from_str(&sambl(env, args)).expect("json output")
}

/// One test at a time, like knowledge_cli.rs: each serves its daemon in
/// this process, and on Windows a `sambl` spawned by one test can inherit
/// the other's accepted socket; its exit then resets a response still in
/// flight (os error 10054). Also turns on daemon test mode: the in-process
/// daemon launches fakes.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn root_str(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

#[test]
fn plan_create_and_list_span_plans() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("plan-cli");
    let (own_root, other_root, cwd_root) = (base.join("own"), base.join("other"), base.join("cwd"));
    for dir in [&own_root, &other_root, &cwd_root] {
        std::fs::create_dir_all(dir).unwrap();
    }
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "own".into(),
            root: root_str(&own_root),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    daemon
        .execute(Command::PlanAddStage {
            run_id: sambl_wire::RunId("run-1".into()),
            stage_kind: sambl_wire::StageKind::Implementor,
            title: "proposed step".into(),
            spec: String::new(),
            after: None,
            as_proposed: true,
            parallel_group: None,
            repos: Vec::new(),
            by: None,
            test_level: None,
            test_level_reason: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let orchestrator = Env {
        url: &url,
        run: Some("run-1"),
        cwd: &cwd_root,
    };
    let started = Instant::now();
    while sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["plan", "list", "--json"])
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .map_or(true, |out| !out.status.success())
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Default root: the $SAMBL_RUN_ID plan's root, not the current directory.
    let created = json(
        &orchestrator,
        &["plan", "create", "--title", "sibling", "--json"],
    );
    let sibling = created["run_id"].as_str().unwrap().to_string();
    assert!(sibling.starts_with("run-"), "{created}");
    assert_eq!(created["title"], "sibling");
    assert_eq!(created["root"], root_str(&own_root));
    assert!(created["seqs"].is_array());

    // Plain output is just the new run ID; an explicit --root wins.
    let explicit = sambl(
        &orchestrator,
        &[
            "plan",
            "create",
            "--title",
            "elsewhere",
            "--root",
            &root_str(&other_root),
        ],
    );
    let elsewhere = explicit.trim().to_string();
    assert!(
        elsewhere.starts_with("run-") && elsewhere != sibling,
        "{explicit}"
    );

    // Outside a plan session the default is the current directory.
    let plain = Env {
        url: &url,
        run: None,
        cwd: &cwd_root,
    };
    let from_cwd = json(&plain, &["plan", "create", "--title", "from cwd", "--json"]);
    let cwd_run = from_cwd["run_id"].as_str().unwrap().to_string();
    assert_eq!(from_cwd["root"], root_str(&cwd_root));

    let all = json(&plain, &["plan", "list", "--json"]);
    let ids: Vec<&str> = all
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, ["run-1", &sibling, &elsewhere, &cwd_run]);
    let own = &all[0];
    assert_eq!(own["title"], "own");
    assert_eq!(own["root"], root_str(&own_root));
    assert_eq!(own["status"], "running");
    assert_eq!(own["archived"], false);
    assert_eq!(own["stage_count"], 1);
    assert_eq!(own["stage_statuses"], serde_json::json!({"queued": 1}));
    assert_eq!(own["proposed"], 1);
    assert_eq!(own["stages"][0]["title"], "proposed step");

    // --root filters to one workspace, including a relative path.
    let scoped = json(
        &plain,
        &["plan", "list", "--root", &root_str(&own_root), "--json"],
    );
    let scoped_ids: Vec<&str> = scoped
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_str().unwrap())
        .collect();
    assert_eq!(scoped_ids, ["run-1", &sibling]);
    let relative = json(
        &Env {
            url: &url,
            run: None,
            cwd: &base,
        },
        &["plan", "list", "--root", "other", "--json"],
    );
    assert_eq!(relative[0]["id"], elsewhere.as_str());
    assert_eq!(relative.as_array().unwrap().len(), 1);

    let text = sambl(&plain, &["plan", "list", "--root", &root_str(&own_root)]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 2, "{text}");
    assert!(
        lines[0].starts_with("run-1  needs-approval  \"own\"  root "),
        "{text}"
    );
    assert!(
        lines[0].ends_with("1 stages (1 queued), 1 proposed  · never"),
        "{text}"
    );
    // Plans created now record the user's contact: none yet is "never".
    assert!(lines[1].ends_with("0 stages  · never"), "{text}");
}

fn stage_titles(snapshot: &serde_json::Value) -> Vec<(String, bool)> {
    snapshot["stages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| {
            (
                s["title"].as_str().unwrap().to_string(),
                s["accepted"].as_bool().unwrap(),
            )
        })
        .collect()
}

#[test]
fn plan_stage_verbs_and_snapshot_use_daemon_url() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("plan-verbs");
    let run_id = sambl_wire::RunId("run-1".into());
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "verbs".into(),
            root: root_str(&base),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    // Manual start: accepting a stage must not dispatch a real worker.
    daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: sambl_wire::PlanSettings {
                start_policy: sambl_wire::StartPolicy::Manual,
                ..Default::default()
            },
        })
        .unwrap();
    for title in ["keep", "drop"] {
        daemon
            .execute(Command::PlanAddStage {
                run_id: run_id.clone(),
                stage_kind: sambl_wire::StageKind::Implementor,
                title: title.into(),
                spec: String::new(),
                after: None,
                as_proposed: true,
                parallel_group: None,
                repos: Vec::new(),
                by: None,
                test_level: None,
                test_level_reason: None,
                runs_on: None,
                cloud_primary: None,
                local_reason: None,
            })
            .unwrap();
    }
    let ids: Vec<String> = daemon
        .snapshot()
        .unwrap()
        .stages
        .iter()
        .map(|s| s.id.0.clone())
        .collect();
    let (keep, drop) = (ids[0].as_str(), ids[1].as_str());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let env = Env {
        url: &url,
        run: None,
        cwd: &base,
    };

    // `snapshot` reads the daemon named by SAMBL_DAEMON_URL, not a journal
    // under the current directory (which has none of these stages).
    let started = Instant::now();
    let snapshot = loop {
        let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
            .args(["snapshot", "--json"])
            .current_dir(&base)
            .env("SAMBL_DAEMON_URL", &url)
            .env("SAMBL_DATA_DIR", base.join("data"))
            .output()
            .unwrap();
        if out.status.success() {
            break serde_json::from_slice::<serde_json::Value>(&out.stdout).unwrap();
        }
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(
        stage_titles(&snapshot),
        [("keep".into(), false), ("drop".into(), false)]
    );
    let text = sambl(&env, &["snapshot"]);
    assert!(text.contains("run-1") && text.contains("verbs"), "{text}");

    sambl(
        &env,
        &[
            "plan", "edit", "--run", "run-1", "--stage", keep, "--title", "kept",
        ],
    );
    sambl(&env, &["plan", "accept", "--run", "run-1", "--stage", keep]);
    sambl(&env, &["plan", "remove", "--run", "run-1", "--stage", drop]);
    let after = json(&env, &["snapshot", "--json"]);
    assert_eq!(stage_titles(&after), [("kept".into(), true)]);
}

#[test]
fn plan_pause_and_resume_verbs_toggle_the_durable_pause() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("plan-pause");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "pausable".into(),
            root: root_str(&base),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    daemon
        .execute(Command::RunSetSettings {
            run_id: sambl_wire::RunId("run-1".into()),
            settings: sambl_wire::PlanSettings {
                start_policy: sambl_wire::StartPolicy::Manual,
                ..Default::default()
            },
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let env = Env {
        url: &url,
        run: None,
        cwd: &base,
    };
    let started = Instant::now();
    let run = |env: &Env| loop {
        let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
            .args(["snapshot", "--json"])
            .env("SAMBL_DAEMON_URL", env.url)
            .output()
            .unwrap();
        if out.status.success() {
            let snapshot: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
            break snapshot["runs"][0].clone();
        }
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(run(&env)["paused"], false);

    sambl(&env, &["plan", "pause", "--run", "run-1"]);
    let paused = run(&env);
    assert_eq!(paused["paused"], true);
    assert_eq!(paused["paused_by"], "user");
    assert!(paused["paused_at"].is_string());
    assert_eq!(paused["settings"]["start_policy"], "manual");
    assert_eq!(json(&env, &["plan", "list", "--json"])[0]["paused"], true);
    let listed = sambl(&env, &["plan", "list"]);
    assert!(
        listed.starts_with("run-1  paused  \"pausable\""),
        "{listed}"
    );
    // Escalating an existing pause to stop workers is accepted.
    sambl(&env, &["plan", "pause", "--run", "run-1", "--stop-workers"]);
    assert_eq!(run(&env)["paused"], true);

    let refused = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["plan", "resume", "--run", "run-1", "--stop-workers"])
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .unwrap();
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("unknown flag '--stop-workers'"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    sambl(&env, &["plan", "resume", "--run", "run-1"]);
    let resumed = run(&env);
    assert_eq!(resumed["paused"], false);
    assert!(resumed.get("paused_at").is_none() && resumed.get("paused_by").is_none());
    assert_eq!(resumed["settings"]["start_policy"], "manual");
    let snapshot = json(&env, &["snapshot", "--json"]);
    let notices: Vec<&str> = snapshot["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|message| message["to"] == "orchestrator")
        .map(|message| message["message_type"].as_str().unwrap())
        .collect();
    assert_eq!(notices, ["plan_paused", "plan_resumed"]);

    let help = sambl(&env, &[]);
    assert!(
        help.contains("sambl plan pause --run <id> [--stop-workers]"),
        "{help}"
    );
    assert!(help.contains("sambl plan resume --run <id>"), "{help}");

    // `plan preview` and `plan land` reach the daemon, which refuses a plan
    // without a plan branch and says why. Landing needs the preview's SHAs.
    assert!(
        help.contains("sambl plan land --run <id> --base-sha <sha> --plan-sha <sha>"),
        "{help}"
    );
    assert!(help.contains("sambl plan preview --run <id>"), "{help}");
    for args in [
        &["plan", "preview", "--run", "run-1"][..],
        &[
            "plan",
            "land",
            "--run",
            "run-1",
            "--base-sha",
            "b",
            "--plan-sha",
            "p",
        ][..],
    ] {
        let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
            .args(args)
            .env("SAMBL_DAEMON_URL", &url)
            .output()
            .unwrap();
        assert!(!out.status.success());
        let error = String::from_utf8_lossy(&out.stderr);
        assert!(error.contains("no plan branch yet"), "{args:?}: {error}");
    }
    let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["plan", "land", "--run", "run-1"])
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("--base-sha"), "{error}");

    // `plan resolve` reaches the daemon, which needs an open landing conflict.
    assert!(
        help.contains("sambl plan resolve --run <id> [--repo <rel>]"),
        "{help}"
    );
    let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["plan", "resolve", "--run", "run-1"])
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .unwrap();
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("no open landing conflict"), "{error}");
}

/// Stderr of a `sambl` call that must fail.
fn sambl_fails(env: &Env, args: &[&str]) -> String {
    let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(args)
        .current_dir(env.cwd)
        .env("SAMBL_DAEMON_URL", env.url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .output()
        .expect("invoke sambl");
    assert!(!out.status.success(), "sambl {args:?} succeeded");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[test]
fn subplans_via_create_parent_edit_waits_and_a_tree_list() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("plan-family");
    let (root, cwd) = (base.join("acme"), base.join("elsewhere"));
    for dir in [&root, &cwd] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "Acme Admin".into(),
            root: root_str(&root),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let env = Env {
        url: &url,
        run: None,
        cwd: &cwd,
    };
    let started = Instant::now();
    while sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["plan", "list", "--json"])
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .map_or(true, |out| !out.status.success())
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }

    // --parent: the subplan takes the parent's root, not the current dir.
    let a = json(
        &env,
        &[
            "plan", "create", "--title", "A", "--parent", "run-1", "--json",
        ],
    );
    assert_eq!(a["root"], root_str(&root));
    assert_eq!(a["parent"], "run-1");
    let a = a["run_id"].as_str().unwrap().to_string();
    let b = json(
        &env,
        &[
            "plan",
            "create",
            "--title",
            "B",
            "--parent",
            "run-1",
            "--wait-for",
            &a,
            "--json",
        ],
    );
    assert_eq!(
        b["waits"],
        serde_json::json!([{"run_id": a, "until": "done"}])
    );
    let b = b["run_id"].as_str().unwrap().to_string();

    // Depth and cycles are refused.
    let deep = sambl_fails(&env, &["plan", "create", "--title", "deep", "--parent", &a]);
    assert!(deep.contains("subplans can't have subplans"), "{deep}");
    let cycle = sambl_fails(&env, &["plan", "edit", "--run", &a, "--wait-for", &b]);
    assert!(cycle.contains("waits would form a cycle"), "{cycle}");
    let parent_wait = sambl_fails(&env, &["plan", "edit", "--run", &a, "--wait-for", "run-1"]);
    assert!(
        parent_wait.contains("cannot wait for its parent"),
        "{parent_wait}"
    );
    let nothing = sambl_fails(&env, &["plan", "edit", "--run", &a]);
    assert!(
        nothing.contains("--title, --parent or --wait-for"),
        "{nothing}"
    );
    let until = sambl_fails(
        &env,
        &[
            "plan",
            "edit",
            "--run",
            &b,
            "--wait-for",
            &a,
            "--wait-until",
            "soon",
        ],
    );
    assert!(until.contains("use done or landed"), "{until}");

    // plan edit without --stage edits the plan: waits, parent, title.
    sambl(
        &env,
        &[
            "plan",
            "edit",
            "--run",
            &b,
            "--wait-for",
            &a,
            "--wait-until",
            "landed",
        ],
    );
    let detach = sambl_fails(&env, &["plan", "edit", "--run", &b, "--parent", ""]);
    assert!(detach.contains("not a sibling"), "{detach}");
    sambl(
        &env,
        &[
            "plan",
            "edit",
            "--run",
            &b,
            "--parent",
            "",
            "--wait-for",
            "",
        ],
    );
    let rows = json(&env, &["plan", "list", "--json"]);
    assert_eq!(rows[2]["parent"], serde_json::Value::Null);
    assert_eq!(rows[2]["waits"], serde_json::json!([]));
    assert_eq!(rows[0]["children"], serde_json::json!([a]));
    sambl(
        &env,
        &[
            "plan",
            "edit",
            "--run",
            &b,
            "--parent",
            "run-1",
            "--wait-for",
            &a,
            "--title",
            "B2",
        ],
    );
    let rows = json(&env, &["plan", "list", "--json"]);
    assert_eq!(rows[0]["children"], serde_json::json!([a, b]));
    assert_eq!(rows[0]["aggregate"]["children"], 2);
    assert_eq!(rows[2]["title"], "B2");
    assert_eq!(rows[2]["waiting"], true);
    assert_eq!(
        rows[2]["waits"],
        serde_json::json!([{"run_id": a, "until": "done", "released": false}])
    );

    // The default list is a tree; --flat keeps one line per plan.
    let text = sambl(&env, &["plan", "list"]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines.len(), 3, "{text}");
    assert!(
        lines[0].starts_with("run-1  ready  \"Acme Admin\"  root "),
        "{text}"
    );
    assert!(lines[0].contains("2 subplans · 0/0 steps"), "{text}");
    assert!(
        lines[1].starts_with(&format!("  {a}  ready  \"A\"  0 stages")),
        "{text}"
    );
    assert!(
        lines[2].starts_with(&format!("  {b}  waiting  \"B2\"  waits for {a} (done)")),
        "{text}"
    );
    let flat = sambl(&env, &["plan", "list", "--flat"]);
    assert!(flat.lines().all(|line| line.starts_with("run-")), "{flat}");
}

#[test]
fn workspace_rename_labels_plans_and_moves_nothing() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("ws-rename-cli");
    let (booking, other, cwd) = (base.join("booking"), base.join("other"), base.join("cwd"));
    for dir in [&booking, &other, &cwd] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mut daemon = Daemon::in_memory().unwrap();
    for (name, root) in [("Booking UI", &booking), ("Other plan", &other)] {
        daemon
            .execute(Command::RunCreate {
                by: None,
                name: name.into(),
                root: root_str(root),
                base_branches: Vec::new(),
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
            })
            .unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["plan", "list", "--json"])
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .map_or(true, |out| !out.status.success())
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let plain = Env {
        url: &url,
        run: None,
        cwd: &cwd,
    };
    let in_plan = Env {
        url: &url,
        run: Some("run-1"),
        cwd: &cwd,
    };
    let before = json(&plain, &["plan", "list", "--json"]);
    assert_eq!(
        before[0]["workspace_name"], "booking",
        "folder name until renamed"
    );
    assert!(before[0]["workspace_display_name"].is_null());
    let shown = json(
        &plain,
        &["workspace", "show", "--root", &root_str(&booking), "--json"],
    );
    assert_eq!(shown["name"], "booking");
    assert!(shown["display_name"].is_null());
    assert_eq!(shown["plans"][0]["id"], "run-1");
    let workspace_id = shown["id"].as_str().unwrap().to_string();

    // Default: the $SAMBL_RUN_ID plan's workspace, not the current dir.
    let out = sambl(&in_plan, &["workspace", "rename", "--name", "  Booking  "]);
    assert_eq!(
        out.trim(),
        format!("{workspace_id}: renamed to \"Booking\"")
    );
    let after = json(&plain, &["plan", "list", "--json"]);
    assert_eq!(after[0]["workspace_name"], "Booking");
    assert_eq!(after[0]["workspace_display_name"], "Booking");
    assert_eq!(after[1]["workspace_name"], "other");
    // Only the label: roots and ids are unchanged.
    for (row, old) in after
        .as_array()
        .unwrap()
        .iter()
        .zip(before.as_array().unwrap())
    {
        assert_eq!((&row["id"], &row["root"]), (&old["id"], &old["root"]));
    }
    let text = sambl(&plain, &["plan", "list"]);
    assert!(
        text.lines().next().unwrap().contains(&format!(
            "root {} (workspace \"Booking\")",
            root_str(&booking)
        )),
        "{text}"
    );
    let show = sambl(&plain, &["workspace", "show", "--workspace", &workspace_id]);
    assert!(show.starts_with("Workspace \"Booking\"\n"), "{show}");
    assert!(
        show.contains("  setup   NONE: new worker checkouts start without installed dependencies"),
        "a missing setup command is obvious: {show}"
    );
    assert_eq!(shown["repos_without_setup"], serde_json::json!([""]));
    assert!(
        show.contains(&format!("  folder  {}", root_str(&booking))),
        "{show}"
    );

    // Duplicate names are allowed; too long and unknown are refused.
    sambl(
        &plain,
        &[
            "workspace",
            "rename",
            "--root",
            &root_str(&other),
            "--name",
            "Booking",
        ],
    );
    let rows = json(&plain, &["plan", "list", "--json"]);
    assert_eq!(rows[1]["workspace_name"], "Booking");
    let long = "x".repeat(81);
    let refused = sambl_fails(
        &in_plan,
        &[
            "workspace",
            "rename",
            "--workspace",
            &workspace_id,
            "--name",
            &long,
        ],
    );
    assert!(refused.contains("longer than 80"), "{refused}");
    let unknown = sambl_fails(
        &plain,
        &["workspace", "rename", "--name", "cwd has no plans"],
    );
    assert!(unknown.contains("unknown workspace"), "{unknown}");

    // --name "" restores the folder name.
    let out = sambl(
        &in_plan,
        &[
            "workspace",
            "rename",
            "--workspace",
            &workspace_id,
            "--name",
            "",
        ],
    );
    assert!(out.contains("display name cleared"), "{out}");
    let reset = json(&plain, &["plan", "list", "--json"]);
    assert_eq!(reset[0]["workspace_name"], "booking");
    assert!(reset[0]["workspace_display_name"].is_null());

    // Setup commands per repo: set, shown, removed.
    let out = sambl(
        &in_plan,
        &[
            "workspace",
            "setup",
            "--repo",
            "acme-booking",
            "--command",
            "npm ci --prefer-offline",
            "--timeout",
            "600",
        ],
    );
    assert!(out.contains("run `npm ci --prefer-offline`"), "{out}");
    let shown = json(
        &plain,
        &["workspace", "show", "--workspace", &workspace_id, "--json"],
    );
    assert_eq!(
        shown["setup_commands"],
        serde_json::json!([{"repo": "acme-booking", "command": "npm ci --prefer-offline", "timeout_secs": 600}])
    );
    let show = sambl(&plain, &["workspace", "show", "--workspace", &workspace_id]);
    assert!(
        show.contains("  setup   acme-booking: npm ci --prefer-offline"),
        "{show}"
    );
    assert!(!show.contains("NONE"), "{show}");
    let out = sambl(
        &in_plan,
        &[
            "workspace",
            "setup",
            "--repo",
            "acme-booking",
            "--command",
            "",
        ],
    );
    assert!(out.contains("setup command removed"), "{out}");
    let shown = json(
        &plain,
        &["workspace", "show", "--workspace", &workspace_id, "--json"],
    );
    assert_eq!(shown["setup_commands"], serde_json::json!([]));
}

#[test]
fn up_name_names_a_new_workspace_only() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("up-name-cli");
    let (booking, plain_root, cwd) = (base.join("booking"), base.join("plain"), base.join("cwd"));
    for dir in [&booking, &plain_root, &cwd] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, Daemon::in_memory().unwrap()));
    let started = Instant::now();
    while sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["plan", "list", "--json"])
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .map_or(true, |out| !out.status.success())
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let env = Env {
        url: &url,
        run: None,
        cwd: &cwd,
    };
    // `up` spawns an agent; the CLI binary itself stands in for omp (it
    // prints its usage and exits), so no real agent starts.
    let up = |root: &Path, name: Option<&str>| {
        let mut args = vec![
            "up".to_string(),
            "--root".into(),
            root_str(root),
            "--json".into(),
        ];
        if let Some(name) = name {
            args.extend(["--name".into(), name.into()]);
        }
        let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
            .args(&args)
            .current_dir(&cwd)
            .env("SAMBL_DAEMON_URL", &url)
            .env("SAMBL_OMP_BIN", env!("CARGO_BIN_EXE_sambl"))
            .env_remove("SAMBL_RUN_ID")
            .output()
            .expect("invoke sambl up");
        assert!(
            out.status.success(),
            "sambl up: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let created: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        created["run_id"].as_str().unwrap().to_string()
    };
    let show = |root: &Path| {
        json(
            &env,
            &["workspace", "show", "--root", &root_str(root), "--json"],
        )
    };

    // A new workspace: --name titles the plan and names the workspace.
    let first = up(&booking, Some("Booking UI"));
    let shown = show(&booking);
    assert_eq!(shown["name"], "Booking UI");
    assert_eq!(shown["display_name"], "Booking UI");
    assert_eq!(shown["root"], root_str(&booking));
    assert_eq!(shown["plans"][0]["id"], first.as_str());
    assert_eq!(shown["plans"][0]["title"], "Booking UI");
    let text = sambl(&env, &["workspace", "show", "--root", &root_str(&booking)]);
    assert!(text.starts_with("Workspace \"Booking UI\"\n"), "{text}");

    // An existing workspace keeps its name; --name only titles the plan.
    let second = up(&booking, Some("Hotfix"));
    let shown = show(&booking);
    assert_eq!(shown["display_name"], "Booking UI");
    assert_eq!(shown["plans"][1]["id"], second.as_str());
    assert_eq!(shown["plans"][1]["title"], "Hotfix");

    // Without --name a new workspace keeps the folder name.
    up(&plain_root, None);
    let shown = show(&plain_root);
    assert_eq!(shown["name"], "plain");
    assert!(shown["display_name"].is_null());
}

/// Stage ids, specs and groups of the first plan in `plan list --json`.
fn listed_stages(env: &Env) -> Vec<serde_json::Value> {
    json(env, &["plan", "list", "--json"])[0]["stages"]
        .as_array()
        .unwrap()
        .clone()
}

#[test]
fn plan_list_carries_specs_edit_refuses_empty_spec_and_move_reorders() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("plan-move");
    let run_id = sambl_wire::RunId("run-1".into());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "move".into(),
            root: root_str(&base),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    // Manual start and proposed stages: nothing dispatches a real worker.
    daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: sambl_wire::PlanSettings {
                start_policy: sambl_wire::StartPolicy::Manual,
                ..Default::default()
            },
        })
        .unwrap();
    for title in ["a", "b", "c"] {
        daemon
            .execute(Command::PlanAddStage {
                run_id: run_id.clone(),
                stage_kind: sambl_wire::StageKind::Implementor,
                title: title.into(),
                spec: format!("spec {title}"),
                after: None,
                as_proposed: true,
                parallel_group: Some("first".into()),
                repos: Vec::new(),
                by: None,
                test_level: None,
                test_level_reason: None,
                runs_on: None,
                cloud_primary: None,
                local_reason: None,
            })
            .unwrap();
    }
    let ids: Vec<String> = daemon
        .snapshot()
        .unwrap()
        .stages
        .iter()
        .map(|s| s.id.0.clone())
        .collect();
    let (a, b, c) = (ids[0].as_str(), ids[1].as_str(), ids[2].as_str());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let env = Env {
        url: &url,
        run: None,
        cwd: &base,
    };
    let order = |env: &Env| -> Vec<String> {
        listed_stages(env)
            .iter()
            .map(|stage| stage["title"].as_str().unwrap().to_string())
            .collect()
    };

    // A spec edit, then a group-only edit: the list shows the edited spec.
    let edit_a = ["plan", "edit", "--run", "run-1", "--stage", a];
    sambl(&env, &[&edit_a[..], &["--spec", "edited spec a"]].concat());
    sambl(
        &env,
        &[&edit_a[..], &["--parallel-group", "second"]].concat(),
    );
    let stage = &listed_stages(&env)[0];
    assert_eq!(stage["id"], a);
    assert_eq!(stage["kind"], "implementor");
    assert_eq!(stage["spec"], "edited spec a");
    assert_eq!(stage["parallel_group"], "second");
    assert_eq!(stage["repos"], serde_json::json!([]));
    assert_eq!(listed_stages(&env)[1]["spec"], "spec b");

    // An empty or blank --spec is refused unless explicitly allowed.
    for spec in ["", "  "] {
        let error = sambl_fails(&env, &[&edit_a[..], &["--spec", spec]].concat());
        assert!(error.contains("--allow-empty-spec"), "{error}");
    }
    let error = sambl_fails(&env, &[&edit_a[..], &["--spec"]].concat());
    assert!(error.contains("--spec <value>"), "{error}");
    assert_eq!(listed_stages(&env)[0]["spec"], "edited spec a");
    sambl(
        &env,
        &[&edit_a[..], &["--spec", "", "--allow-empty-spec"]].concat(),
    );
    assert_eq!(listed_stages(&env)[0]["spec"], "");

    // Back in one group with the others, so the moves keep it adjacent.
    sambl(
        &env,
        &[&edit_a[..], &["--parallel-group", "first"]].concat(),
    );

    // `plan move` reorders by --after, --before or --to and keeps IDs.
    let mv = ["plan", "move", "--run", "run-1"];
    sambl(&env, &[&mv[..], &["--stage", c, "--after", a]].concat());
    assert_eq!(order(&env), ["a", "c", "b"]);
    sambl(&env, &[&mv[..], &["--stage", b, "--before", a]].concat());
    assert_eq!(order(&env), ["b", "a", "c"]);
    sambl(&env, &[&mv[..], &["--stage", b, "--to", "2"]].concat());
    assert_eq!(order(&env), ["a", "c", "b"]);
    let listed: Vec<String> = listed_stages(&env)
        .iter()
        .map(|stage| stage["id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(listed, [a, c, b]);
    for extra in [
        vec!["--stage", b],
        vec!["--stage", b, "--after", a, "--before", c],
    ] {
        let error = sambl_fails(&env, &[&mv[..], &extra].concat());
        assert!(error.contains("exactly one of"), "{error}");
    }
    let error = sambl_fails(&env, &[&mv[..], &["--stage", b, "--after", b]].concat());
    assert!(error.contains("itself"), "{error}");
    assert_eq!(order(&env), ["a", "c", "b"]);
    // A move that leaves a parallel group's stages apart is refused.
    sambl(
        &env,
        &[&edit_a[..], &["--parallel-group", "second"]].concat(),
    );
    let error = sambl_fails(&env, &[&mv[..], &["--stage", a, "--after", c]].concat());
    assert!(error.contains("adjacent"), "{error}");
    assert_eq!(order(&env), ["a", "c", "b"]);
}

/// Cloud workers (docs/adr/009-cloud-workers.md): `plan add|edit
/// --runs-on` round-trips through the daemon, and the cloud worker setting
/// is set machine-wide and overridden per workspace. A manual plan: no
/// stage is dispatched.
#[test]
fn runs_on_and_cloud_worker_settings_round_trip() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("plan-runs-on");
    let run_id = sambl_wire::RunId("run-1".into());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "cloud".into(),
            root: root_str(&base),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    daemon
        .execute(Command::RunSetSettings {
            run_id,
            settings: sambl_wire::PlanSettings {
                start_policy: sambl_wire::StartPolicy::Manual,
                ..Default::default()
            },
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let env = Env {
        url: &url,
        run: None,
        cwd: &base,
    };

    let added = json(
        &env,
        &[
            "plan",
            "add",
            "--run",
            "run-1",
            "--kind",
            "implementor",
            "--title",
            "cloudy",
            "--runs-on",
            "cloud",
            "--json",
        ],
    );
    let stage = added["result"]["stage_id"].as_str().unwrap().to_string();
    sambl(
        &env,
        &[
            "plan",
            "add",
            "--run",
            "run-1",
            "--kind",
            "implementor",
            "--title",
            "here",
        ],
    );
    let runs_on = |env: &Env| -> Vec<serde_json::Value> {
        listed_stages(env)
            .iter()
            .map(|stage| stage["runs_on"].clone())
            .collect()
    };
    assert_eq!(
        runs_on(&env),
        [serde_json::json!("cloud"), serde_json::Value::Null]
    );
    let edit = ["plan", "edit", "--run", "run-1", "--stage", stage.as_str()];
    sambl(&env, &[&edit[..], &["--runs-on", "local"]].concat());
    assert_eq!(runs_on(&env)[0], "local");
    // Other edits leave it.
    sambl(&env, &[&edit[..], &["--title", "renamed"]].concat());
    assert_eq!(runs_on(&env)[0], "local");
    let error = sambl_fails(&env, &[&edit[..], &["--runs-on", "remote"]].concat());
    assert!(
        error.contains("bad --runs-on 'remote'; use local or cloud"),
        "{error}"
    );
    // A cloud primary needs a multi-repo workspace; the flag reaches the
    // daemon, and only with --stage.
    let error = sambl_fails(&env, &[&edit[..], &["--cloud-primary", "web"]].concat());
    assert!(error.contains("is not a multi-repo workspace"), "{error}");
    assert_eq!(
        listed_stages(&env)[0]["cloud_primary"],
        serde_json::Value::Null
    );
    let error = sambl_fails(
        &env,
        &["plan", "edit", "--run", "run-1", "--cloud-primary", "web"],
    );
    assert!(
        error.contains("--cloud-primary edits a stage and needs --stage"),
        "{error}"
    );

    // Off by default, on machine-wide, off again for this workspace.
    let global = json(&env, &["settings", "--json"]);
    assert_eq!(global["effective"]["cloud_workers.enabled"], false);
    assert_eq!(global["effective"]["cloud_workers.max_parallel"], 2);
    let global = json(
        &env,
        &[
            "settings",
            "--cloud-workers",
            "on",
            "--cloud-max-parallel",
            "1",
            "--json",
        ],
    );
    assert_eq!(global["cloud_workers"]["enabled"], true);
    assert_eq!(global["cloud_workers"]["max_parallel"], 1);
    let root = root_str(&base);
    let workspace = |extra: &[&str]| {
        json(
            &env,
            &[
                &["workspace", "settings", "--root", root.as_str()][..],
                extra,
                &["--json"],
            ]
            .concat(),
        )
    };
    let shown = workspace(&[]);
    assert_eq!(shown["effective"]["cloud_workers.enabled"], true);
    assert_eq!(shown["sources"]["cloud_workers.enabled"], "global");
    let shown = workspace(&["--cloud-workers", "off"]);
    assert_eq!(shown["settings"]["cloud_workers"]["enabled"], false);
    assert_eq!(shown["effective"]["cloud_workers.enabled"], false);
    assert_eq!(shown["sources"]["cloud_workers.enabled"], "workspace");
    let shown = workspace(&["--cloud-workers", "inherit"]);
    assert!(shown["settings"]["cloud_workers"].is_null(), "{shown}");
    assert_eq!(shown["effective"]["cloud_workers.enabled"], true);
    let text = sambl(&env, &["workspace", "settings", "--root", root.as_str()]);
    assert!(
        text.contains("cloud_workers.enabled: on (global)\n"),
        "{text}"
    );
}

#[test]
fn plan_archive_takes_several_runs_and_reports_each() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("plan-archive-many");
    let mut daemon = Daemon::in_memory().unwrap();
    for name in ["first", "second", "third"] {
        daemon
            .execute(Command::RunCreate {
                by: None,
                name: name.into(),
                root: root_str(&base),
                base_branches: Vec::new(),
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
            })
            .unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let env = Env {
        url: &url,
        run: None,
        cwd: &base,
    };
    let started = Instant::now();
    let archived = |env: &Env| -> Vec<(String, bool)> {
        loop {
            let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
                .args(["snapshot", "--json"])
                .env("SAMBL_DAEMON_URL", env.url)
                .output()
                .unwrap();
            if out.status.success() {
                let snapshot: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
                break snapshot["runs"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|run| {
                        (
                            run["id"].as_str().unwrap().to_string(),
                            run["archived"] == true,
                        )
                    })
                    .collect();
            }
            assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
            std::thread::sleep(Duration::from_millis(20));
        }
    };
    let flags = |env: &Env| -> Vec<bool> { archived(env).into_iter().map(|(_, a)| a).collect() };
    assert_eq!(flags(&env), [false, false, false]);

    // An unknown plan in the list refuses only itself: the others are
    // archived, each is reported, and the exit says not all were.
    let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["plan", "archive", "--run", "run-1,run-404, run-3"])
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "run-1 archived\nrun-404 refused: unknown run run-404\nrun-3 archived\n"
    );
    assert_eq!(flags(&env), [true, false, true]);

    // --json keeps the daemon's answer.
    let answer = json(&env, &["plan", "archive", "--run", "run-2,run-3", "--json"]);
    assert_eq!(
        answer["result"]["plans"],
        serde_json::json!([{"run_id": "run-2"}, {"run_id": "run-3"}])
    );
    assert_eq!(flags(&env), [true, true, true]);

    // Restore the same way; a single run still takes the old request.
    assert_eq!(
        sambl(&env, &["plan", "restore", "--run", "run-1,run-2"]),
        "run-1 restored\nrun-2 restored\n"
    );
    sambl(&env, &["plan", "restore", "--run", "run-3"]);
    assert_eq!(flags(&env), [false, false, false]);
    let refused = sambl_fails(&env, &["plan", "archive", "--run", "run-404"]);
    assert!(refused.contains("unknown run run-404"), "{refused}");

    let help = sambl(&env, &[]);
    assert!(
        help.contains("sambl plan archive|restore --run <id>[,<id>...]"),
        "{help}"
    );
}

/// `plan keep` pins and `--off` unpins; `plan list` marks kept plans and
/// filters with `--kept`/`--not-kept`; `plan status` says so;
/// `plan archive-suggestions` lists done, landed plans without recent
/// contact (never kept ones), honors `--days` and the workspace setting,
/// and prints the batch archive command.
#[test]
fn plan_keep_and_archive_suggestions() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("plan-keep");
    let root = root_str(&base);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let day = 86_400_000;
    let mut journal = sambl_journal::Journal::open_in_memory().unwrap();
    // run-1 still runs; run-2 and run-3 are done and landed 30 days ago,
    // the user's last contact 20 and 10 days ago.
    for (id, done, contact_days) in [
        ("run-1", false, 1),
        ("run-2", true, 20),
        ("run-3", true, 10),
    ] {
        let mut branch = serde_json::json!({
            "repo": "", "base_branch": "main", "plan_branch": format!("sambl/plan/{id}"),
            "worktree": "", "forked_from": "0000000",
        });
        if done {
            branch["landed"] = serde_json::json!({
                "from": "1111111", "to": "2222222", "at": (now - 30 * day).to_string(),
            });
        }
        let run = serde_json::json!({
            "id": id, "title": format!("Plan {id}"), "status": "running", "root": root,
            "pipeline": {"stages": []}, "contact_recorded": true, "branches": [branch],
            "last_user_contact": {"at": (now - contact_days * day).to_string(), "kind": "chat"},
        });
        journal
            .append(&sambl_wire::Event::RunCreated {
                run: serde_json::from_value(run).unwrap(),
            })
            .unwrap();
        let stage = serde_json::json!({
            "id": format!("{id}-work"), "kind": "implementor", "title": "Work",
            "status": if done { "done" } else { "running" }, "progress": 0.0,
            "done_items": 0, "total_items": 0, "owner": null, "gate": false,
            "proposed_by": "human", "accepted": true,
        });
        journal
            .append(&sambl_wire::Event::StageAdded {
                run_id: sambl_wire::RunId(id.into()),
                stage: serde_json::from_value(stage).unwrap(),
                after: None,
            })
            .unwrap();
    }
    let daemon = Daemon::over_journal(journal).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let env = Env {
        url: &url,
        run: None,
        cwd: &base,
    };
    let started = Instant::now();
    while sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["snapshot", "--json"])
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .map_or(true, |out| !out.status.success())
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let listed = |flags: &[&str]| -> Vec<String> {
        let mut args = vec!["plan", "list", "--json"];
        args.extend_from_slice(flags);
        json(&env, &args)
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_string())
            .collect()
    };

    // Pin run-2; pinning again changes nothing.
    assert_eq!(
        sambl(&env, &["plan", "keep", "--run", "run-2"]),
        "run-2 kept: archive suggestions and the daemon's own cleanup skip it\n"
    );
    assert_eq!(
        sambl(&env, &["plan", "keep", "--run", "run-2"]),
        "run-2 was kept already\n"
    );
    let text = sambl(&env, &["plan", "list", "--flat"]);
    let line = |id: &str| -> String {
        text.lines()
            .find(|line| line.starts_with(&format!("{id} ")))
            .unwrap()
            .to_string()
    };
    assert!(
        line("run-2").starts_with("run-2  done  kept  \"Plan run-2\""),
        "{text}"
    );
    assert!(!line("run-3").contains("kept"), "{text}");
    assert_eq!(listed(&["--kept"]), ["run-2"]);
    assert_eq!(listed(&["--not-kept"]), ["run-1", "run-3"]);
    assert_eq!(listed(&[]).len(), 3);
    let both = sambl_fails(&env, &["plan", "list", "--kept", "--not-kept"]);
    assert!(both.contains("not both"), "{both}");
    let status = sambl(&env, &["plan", "status", "--run", "run-2"]);
    assert!(
        status.starts_with("Plan \"Plan run-2\" (run-2) · kept\n"),
        "{status}"
    );
    assert_eq!(
        json(&env, &["plan", "status", "--run", "run-2", "--json"])["kept"],
        true
    );

    // Kept run-2 is never suggested; run-3's contact is 10 days old.
    assert_eq!(
        sambl(&env, &["plan", "archive-suggestions"]),
        "No plans to suggest archiving (no user contact for the workspace's archive_suggest_after_days).\n"
    );
    let found = sambl(&env, &["plan", "archive-suggestions", "--days", "7"]);
    assert!(
        found.starts_with("1 plan to consider archiving (done, landed, released where there is a release train, not kept, no user contact for 7 days):\n"),
        "{found}"
    );
    assert!(
        found.contains("  run-3  \"Plan run-3\"  last contact: talked 10d ago (chat); landed 30d ago; released: n/a (no release train); after 7 days\n"),
        "{found}"
    );
    assert!(
        found.ends_with("Archive them with:\n  sambl plan archive --run run-3\n"),
        "{found}"
    );

    // The pin off: run-2 is suggested again, oldest contact first.
    assert_eq!(
        sambl(&env, &["plan", "keep", "--run", "run-2", "--off"]),
        "run-2 no longer kept\n"
    );
    assert_eq!(listed(&["--kept"]), Vec::<String>::new());
    let found = sambl(
        &env,
        &[
            "plan",
            "archive-suggestions",
            "--root",
            &root,
            "--days",
            "7",
        ],
    );
    assert!(
        found.ends_with("  sambl plan archive --run run-2,run-3\n"),
        "{found}"
    );
    let answer = json(&env, &["plan", "archive-suggestions", "--json"]);
    let suggestions = answer["result"]["suggestions"].as_array().unwrap();
    assert_eq!(suggestions.len(), 1, "{answer}");
    assert_eq!(suggestions[0]["run_id"], "run-2");
    assert_eq!(suggestions[0]["after_days"], 14);
    assert_eq!(suggestions[0]["released"]["state"], "not_applicable");
    // The workspace's own day count.
    sambl(
        &env,
        &[
            "workspace",
            "settings",
            "--root",
            &root,
            "--archive-suggest-after-days",
            "7",
        ],
    );
    let found = sambl(&env, &["plan", "archive-suggestions"]);
    assert!(found.starts_with("2 plans"), "{found}");
    // Another workspace has none; a bad day count is refused.
    let other = sambl_natives::scratch::TempGuard::new("plan-keep-other");
    let none = sambl(
        &env,
        &[
            "plan",
            "archive-suggestions",
            "--root",
            &root_str(&other),
            "--days",
            "1",
        ],
    );
    assert!(none.starts_with("No plans"), "{none}");
    let bad = sambl_fails(&env, &["plan", "archive-suggestions", "--days", "soon"]);
    assert!(bad.contains("--days"), "{bad}");

    let help = sambl(&env, &[]);
    assert!(
        help.contains("sambl plan keep --run <id> [--off]"),
        "{help}"
    );
    assert!(
        help.contains("sambl plan archive-suggestions [--root <dir>] [--days <n>]"),
        "{help}"
    );
}
