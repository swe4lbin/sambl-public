//! `sambl settings`, `sambl workspace testing` and `sambl plan testing`
//! against a live daemon over HTTP: set each testing layer, then show the
//! effective values and their sources.
use sambl_daemon::{http, Daemon};
use sambl_wire::Command;
use std::net::TcpListener;
use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

fn run(url: &str, cwd: &Path, args: &[&str]) -> Output {
    sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(args)
        .current_dir(cwd)
        .env("SAMBL_DAEMON_URL", url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .output()
        .expect("invoke sambl")
}

fn sambl(url: &str, cwd: &Path, args: &[&str]) -> String {
    let out = run(url, cwd, args);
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

fn refused(url: &str, cwd: &Path, args: &[&str]) -> String {
    let out = run(url, cwd, args);
    assert!(!out.status.success(), "sambl {args:?} succeeded");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn sourced(value: &str, source: &str) -> serde_json::Value {
    serde_json::json!({"value": value, "source": source})
}

#[test]
fn testing_layers_set_and_show_round_trip() {
    let root = sambl_natives::scratch::TempGuard::new("testing-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "levels".into(),
            root: root.to_string_lossy().into_owned(),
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
    let started = Instant::now();
    while !run(&url, &root, &["settings", "--json"]).status.success() {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let plan = |url: &str| json(url, &root, &["plan", "testing", "--run", "run-1", "--json"]);

    // Nothing set: every value is built in.
    let info = plan(&url);
    assert_eq!(info["testing"], serde_json::json!({}));
    assert_eq!(
        info["effective"]["test_level"],
        sourced("change-only", "built-in")
    );
    assert_eq!(
        info["effective"]["budgets"]["final_verification"]["value"],
        120
    );
    let text = sambl(&url, &root, &["plan", "testing", "--run", "run-1"]);
    assert!(text.starts_with("run-1 (workspace root:"), "{text}");
    assert!(
        text.contains("\ntest_level: change-only (built-in)\n"),
        "{text}"
    );
    assert!(
        text.contains("\nbudget_final: 120 min (built-in)\n"),
        "{text}"
    );

    // Global layer, next to the other settings.
    let settings = json(
        &url,
        &root,
        &[
            "settings",
            "--auto-accept-stages",
            "on",
            "--real-agent-checks",
            "never",
            "--budget-full",
            "45",
            "--json",
        ],
    );
    assert_eq!(settings["auto_accept_stages"], true);
    assert_eq!(
        settings["testing"],
        serde_json::json!({"real_agent_checks": "never", "budgets": {"full": 45}})
    );
    let text = sambl(&url, &root, &["settings"]);
    assert!(
        text.contains("\nreal_agent_checks: never (settings)\n"),
        "{text}"
    );

    // Workspace layer.
    let workspace = json(
        &url,
        &root,
        &["workspace", "testing", "--test-level", "affected", "--json"],
    );
    assert_eq!(
        workspace["testing"],
        serde_json::json!({"test_level": "affected"})
    );
    assert_eq!(
        workspace["effective"]["test_level"],
        sourced("affected", "workspace")
    );
    assert_eq!(
        workspace["effective"]["real_agent_checks"],
        sourced("never", "settings")
    );

    // Plan layer: the most specific value wins, the rest falls through.
    let info = json(
        &url,
        &root,
        &[
            "plan",
            "testing",
            "--run",
            "run-1",
            "--test-level",
            "hotfix",
            "--max-test-level",
            "hotfix",
            "--final-verification",
            "full-suites",
            "--final-verification-when",
            "after-landing",
            "--json",
        ],
    );
    let effective = &info["effective"];
    assert_eq!(effective["test_level"], sourced("hotfix", "plan"));
    assert_eq!(effective["max_test_level"], sourced("hotfix", "plan"));
    assert_eq!(effective["min_test_level"], sourced("hotfix", "built-in"));
    assert_eq!(
        effective["final_verification_mode"],
        sourced("full-suites", "plan")
    );
    assert_eq!(
        effective["final_verification_when"],
        sourced("after-landing", "plan")
    );
    assert_eq!(effective["real_agent_checks"], sourced("never", "settings"));
    assert_eq!(effective["budgets"]["full"]["value"], 45);
    assert_eq!(effective["budgets"]["full"]["source"], "settings");
    // The plan's other settings are kept.
    let snapshot = json(&url, &root, &["snapshot", "--json"]);
    assert_eq!(snapshot["runs"][0]["settings"]["granularity"], "balanced");
    assert_eq!(plan(&url), info);

    // inherit clears the plan's own value: the workspace's shows again.
    let info = json(
        &url,
        &root,
        &[
            "plan",
            "testing",
            "--run",
            "run-1",
            "--test-level",
            "inherit",
            "--max-test-level",
            "inherit",
            "--json",
        ],
    );
    assert_eq!(
        info["effective"]["test_level"],
        sourced("affected", "workspace")
    );

    // Validation: refused before anything is stored.
    let error = refused(
        &url,
        &root,
        &[
            "plan",
            "testing",
            "--run",
            "run-1",
            "--min-test-level",
            "full",
            "--max-test-level",
            "affected",
        ],
    );
    assert!(
        error.contains("min test level full is above max test level affected"),
        "{error}"
    );
    let error = refused(&url, &root, &["settings", "--budget-final", "0"]);
    assert!(error.contains("outside 1..600 minutes"), "{error}");
    let error = refused(
        &url,
        &root,
        &["workspace", "testing", "--test-level", "medium"],
    );
    assert!(error.contains("bad --test-level 'medium'"), "{error}");
    assert_eq!(
        plan(&url)["effective"]["test_level"],
        sourced("affected", "workspace")
    );
}

/// `sambl` as the agent `agent` (a Sambl pane sets `$SAMBL_AGENT_ID`).
fn run_as(url: &str, cwd: &Path, agent: &str, args: &[&str]) -> Output {
    sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(args)
        .current_dir(cwd)
        .env("SAMBL_DAEMON_URL", url)
        .env_remove("SAMBL_RUN_ID")
        .env("SAMBL_AGENT_ID", agent)
        .env_remove("SAMBL_ATTEMPT_ID")
        .output()
        .expect("invoke sambl")
}

#[test]
fn stage_test_levels_from_the_user_and_from_agents() {
    let root = sambl_natives::scratch::TempGuard::new("stage-level-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "levels".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    // Stages never start on their own; agents may pick change-only..affected.
    daemon
        .execute(Command::RunSetSettings {
            run_id: sambl_wire::RunId("run-1".into()),
            settings: sambl_wire::PlanSettings {
                start_policy: sambl_wire::StartPolicy::Manual,
                testing: sambl_wire::TestingSettings {
                    min_test_level: Some(sambl_wire::TestLevel::ChangeOnly),
                    max_test_level: Some(sambl_wire::TestLevel::Affected),
                    ..Default::default()
                },
                ..Default::default()
            },
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !run(&url, &root, &["settings", "--json"]).status.success() {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let stages = |url: &str| -> Vec<serde_json::Value> {
        let plans = json(
            url,
            &root,
            &["plan", "list", "--root", &root.to_string_lossy(), "--json"],
        );
        plans[0]["stages"].as_array().unwrap().clone()
    };

    // An agent within the range, with a reason.
    let out = run_as(
        &url,
        &root,
        "agent-orch",
        &[
            "plan",
            "add",
            "--run",
            "run-1",
            "--kind",
            "implementor",
            "--title",
            "store",
            "--spec",
            "keep me",
            "--test-level",
            "affected",
            "--test-reason",
            "journal schema",
            "--proposed",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stage = stages(&url).pop().unwrap();
    assert_eq!(stage["test_level"], "affected");
    assert_eq!(stage["test_level_reason"], "journal schema");
    assert_eq!(
        stage["test_level_set_by"],
        serde_json::json!({"role": "agent", "agent_id": "agent-orch"})
    );
    let id = stage["id"].as_str().unwrap().to_string();

    // Above the plan's max: refused for the agent, with what to do.
    let out = run_as(
        &url,
        &root,
        "agent-orch",
        &[
            "plan",
            "edit",
            "--run",
            "run-1",
            "--stage",
            &id,
            "--test-level",
            "full",
            "--test-reason",
            "more",
        ],
    );
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains("outside plan run-1's range change-only..affected")
            && error.contains("ask the user"),
        "{error}"
    );

    // An agent's title edit keeps the spec and the level.
    let out = run_as(
        &url,
        &root,
        "agent-orch",
        &[
            "plan", "edit", "--run", "run-1", "--stage", &id, "--title", "renamed",
        ],
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stage = stages(&url).pop().unwrap();
    assert_eq!(stage["title"], "renamed");
    assert_eq!(stage["spec"], "keep me");
    assert_eq!(stage["test_level"], "affected");

    // The user (no $SAMBL_AGENT_ID) may go beyond the range.
    sambl(
        &url,
        &root,
        &[
            "plan",
            "edit",
            "--run",
            "run-1",
            "--stage",
            &id,
            "--test-level",
            "full",
            "--test-reason",
            "release check",
        ],
    );
    let stage = stages(&url).pop().unwrap();
    assert_eq!(stage["test_level"], "full");
    assert_eq!(
        stage["test_level_set_by"],
        serde_json::json!({"role": "user"})
    );
    assert_eq!(stage["spec"], "keep me");

    // Back to the plan's default.
    sambl(
        &url,
        &root,
        &[
            "plan",
            "edit",
            "--run",
            "run-1",
            "--stage",
            &id,
            "--test-level",
            "default",
        ],
    );
    let stage = stages(&url).pop().unwrap();
    assert_eq!(stage["test_level"], serde_json::Value::Null);
    assert_eq!(stage["test_level_reason"], "");

    let error = refused(
        &url,
        &root,
        &[
            "plan",
            "add",
            "--run",
            "run-1",
            "--kind",
            "implementor",
            "--title",
            "x",
            "--test-level",
            "default",
        ],
    );
    assert!(error.contains("bad --test-level 'default'"), "{error}");
    let help = sambl(&url, &root, &["help"]);
    assert!(
        help.contains("--test-level <level> --test-reason"),
        "{help}"
    );
    assert!(help.contains("persistence and migrations"), "{help}");
}

#[test]
fn plan_create_preset_writes_the_plan_testing_layer() {
    let root = sambl_natives::scratch::TempGuard::new("preset-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let daemon = Daemon::in_memory().unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !run(&url, &root, &["settings", "--json"]).status.success() {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let root_arg = root.to_string_lossy().into_owned();
    let create = |title: &str, preset: Option<&str>| {
        let mut args = vec!["plan", "create", "--title", title, "--root", &root_arg];
        if let Some(preset) = preset {
            args.extend(["--preset", preset]);
        }
        args.push("--json");
        json(&url, &root, &args)
    };
    let effective = |run_id: &serde_json::Value| {
        json(
            &url,
            &root,
            &[
                "plan",
                "testing",
                "--run",
                run_id.as_str().unwrap(),
                "--json",
            ],
        )
    };

    // Normal writes nothing: the plan follows the workspace and Settings.
    let normal = create("normal", Some("normal"));
    assert_eq!(normal["preset"], "normal");
    assert_eq!(normal["testing"], serde_json::Value::Null);
    let info = effective(&normal["run_id"]);
    assert_eq!(info["testing"], serde_json::json!({}));
    assert_eq!(
        info["effective"]["test_level"],
        sourced("change-only", "built-in")
    );

    // A workspace minimum does not hold a hotfix plan up: its max wins.
    sambl(
        &url,
        &root,
        &[
            "workspace",
            "testing",
            "--root",
            &root_arg,
            "--min-test-level",
            "affected",
        ],
    );
    let hotfix = create("hotfix", Some("Hotfix"));
    let written = serde_json::json!({
        "test_level": "hotfix",
        "max_test_level": "hotfix",
        "final_verification": {"mode": "full-suites", "when": "after-landing"},
        "real_agent_checks": "never",
        "budgets": {"hotfix": 5},
    });
    assert_eq!(hotfix["preset"], "hotfix");
    assert_eq!(hotfix["testing"], written);
    let info = effective(&hotfix["run_id"]);
    assert_eq!(info["testing"], written);
    let effective_hotfix = &info["effective"];
    assert_eq!(effective_hotfix["test_level"], sourced("hotfix", "plan"));
    assert_eq!(
        effective_hotfix["min_test_level"],
        sourced("hotfix", "plan")
    );
    assert_eq!(
        effective_hotfix["max_test_level"],
        sourced("hotfix", "plan")
    );
    assert_eq!(
        effective_hotfix["final_verification_when"],
        sourced("after-landing", "plan")
    );
    assert_eq!(
        effective_hotfix["real_agent_checks"],
        sourced("never", "plan")
    );
    assert_eq!(
        effective_hotfix["budgets"]["hotfix"],
        serde_json::json!({"value": 5, "source": "plan"})
    );

    let careful = create("careful", Some("careful"));
    assert_eq!(
        careful["testing"],
        serde_json::json!({
            "test_level": "affected",
            "min_test_level": "affected",
            "final_verification": {"mode": "full-suites-e2e", "when": "before-landing"},
        })
    );
    let info = effective(&careful["run_id"]);
    assert_eq!(info["effective"]["test_level"], sourced("affected", "plan"));
    // Unset by the preset: still the chain's.
    assert_eq!(
        info["effective"]["max_test_level"],
        sourced("full", "built-in")
    );

    // Presets stay editable afterwards.
    sambl(
        &url,
        &root,
        &[
            "plan",
            "testing",
            "--run",
            careful["run_id"].as_str().unwrap(),
            "--test-level",
            "full",
        ],
    );
    assert_eq!(
        effective(&careful["run_id"])["effective"]["test_level"],
        sourced("full", "plan")
    );

    let release = create("release", Some("release"));
    assert_eq!(release["preset"], "release");
    assert_eq!(
        release["testing"],
        serde_json::json!({
            "test_level": "full",
            "min_test_level": "full",
            "max_test_level": "full",
            "final_verification": {"mode": "full-suites-e2e", "when": "before-landing"},
            "real_agent_checks": "every-stage",
        })
    );
    let info = effective(&release["run_id"]);
    assert_eq!(info["effective"]["min_test_level"], sourced("full", "plan"));
    assert_eq!(
        info["effective"]["real_agent_checks"],
        sourced("every-stage", "plan")
    );

    let error = refused(
        &url,
        &root,
        &[
            "plan", "create", "--title", "x", "--root", &root_arg, "--preset", "yolo",
        ],
    );
    assert!(
        error.contains("unknown --preset 'yolo'; use normal, hotfix, careful, release"),
        "{error}"
    );
    let help = sambl(&url, &root, &["help"]);
    assert!(
        help.contains("--preset normal|hotfix|careful|release"),
        "{help}"
    );
}

#[test]
fn max_workers_and_workspace_sliders_round_trip() {
    let root = sambl_natives::scratch::TempGuard::new("sliders-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "sliders".into(),
            root: root.to_string_lossy().into_owned(),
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
    let started = Instant::now();
    while !run(&url, &root, &["settings", "--json"]).status.success() {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let root_arg = root.to_string_lossy().into_owned();

    // Max workers: unset is no limit; set, shown, cleared.
    let text = sambl(&url, &root, &["plan", "settings", "--run", "run-1"]);
    assert!(text.contains("\nmax_workers: none (default)\n"), "{text}");
    assert!(
        text.ends_with("\n  Claude account now: Main (default account)\n"),
        "{text}"
    );
    let info = json(
        &url,
        &root,
        &[
            "plan",
            "settings",
            "--run",
            "run-1",
            "--max-workers",
            "3",
            "--json",
        ],
    );
    assert_eq!(info["settings"]["max_workers"], 3);
    let snapshot = |url: &str| json(url, &root, &["snapshot", "--json"]);
    let snap = snapshot(&url);
    assert_eq!(snap["runs"][0]["settings"]["max_workers"], 3);
    let text = sambl(&url, &root, &["plan", "settings", "--run", "run-1"]);
    assert!(text.contains("\nmax_workers: 3 (plan)\n"), "{text}");
    for bad in ["0", "9", "many"] {
        let error = refused(
            &url,
            &root,
            &["plan", "settings", "--run", "run-1", "--max-workers", bad],
        );
        assert!(error.contains("bad --max-workers"), "{error}");
    }
    let info = json(
        &url,
        &root,
        &[
            "plan",
            "settings",
            "--run",
            "run-1",
            "--max-workers",
            "none",
            "--json",
        ],
    );
    assert!(info["settings"].get("max_workers").is_none(), "{info}");

    // Claude account: an unknown one is refused by the daemon; the default
    // one and "Stay on this account" are kept, inherit clears the pick.
    let error = refused(
        &url,
        &root,
        &[
            "plan",
            "settings",
            "--run",
            "run-1",
            "--claude-account",
            "nobody",
        ],
    );
    assert!(error.contains("unknown Claude account nobody"), "{error}");
    let info = json(
        &url,
        &root,
        &[
            "plan",
            "settings",
            "--run",
            "run-1",
            "--claude-account",
            "main",
            "--stay-on-account",
            "on",
            "--json",
        ],
    );
    assert_eq!(info["settings"]["claude_account"], "main", "{info}");
    assert_eq!(info["settings"]["claude_stay_on_account"], true, "{info}");
    assert_eq!(
        info["claude_account_now"],
        serde_json::json!({"label": "Main", "source": "set on this plan"})
    );
    let info = json(
        &url,
        &root,
        &[
            "plan",
            "settings",
            "--run",
            "run-1",
            "--claude-account",
            "inherit",
            "--stay-on-account",
            "off",
            "--json",
        ],
    );
    assert!(info["settings"].get("claude_account").is_none(), "{info}");
    assert!(
        info["settings"].get("claude_stay_on_account").is_none(),
        "{info}"
    );

    // The other settings from the same tables: plan, global, workspace.
    let info = json(
        &url,
        &root,
        &[
            "plan",
            "settings",
            "--run",
            "run-1",
            "--worker-assignment",
            "reuse",
            "--worktree-policy",
            "auto-when-busy",
            "--agent-cli",
            "claude",
            "--json",
        ],
    );
    assert_eq!(info["settings"]["worker_assignment"], "reuse");
    assert_eq!(info["settings"]["worktree_policy"], "auto-when-busy");
    assert_eq!(info["sources"]["agent_cli"], "plan");
    let settings = json(
        &url,
        &root,
        &["settings", "--claude-skip-permissions", "on", "--json"],
    );
    assert_eq!(settings["claude_skip_permissions"], true);
    assert_eq!(settings["sources"]["claude_skip_permissions"], "global");
    let text = sambl(&url, &root, &["plan", "settings", "--run", "run-1"]);
    assert!(text.contains("\nagent_cli: claude (plan)\n"), "{text}");
    assert!(
        text.contains("\nclaude_skip_permissions: on (global)\n"),
        "{text}"
    );
    let error = refused(
        &url,
        &root,
        &[
            "plan",
            "settings",
            "--run",
            "run-1",
            "--start-policy",
            "later",
        ],
    );
    assert!(error.contains("use auto or manual"), "{error}");
    let workspace = json(
        &url,
        &root,
        &[
            "workspace",
            "settings",
            "--root",
            &root_arg,
            "--min-free-bytes",
            "6GiB",
            "--auto-accept-claude-trust",
            "off",
            "--json",
        ],
    );
    assert_eq!(workspace["settings"]["min_free_bytes"], 6u64 << 30);
    assert_eq!(workspace["effective"]["auto_accept_claude_trust"], false);
    let text = sambl(&url, &root, &["workspace", "settings", "--root", &root_arg]);
    assert!(
        text.contains("\nmin_free_bytes: 6 GiB (workspace)\n"),
        "{text}"
    );

    // Workspace sliders: nothing stored, then set slider by slider.
    let sliders = |args: &[&str]| {
        let mut all = vec!["workspace", "sliders", "--root", &root_arg];
        all.extend(args);
        all.push("--json");
        json(&url, &root, &all)
    };
    assert_eq!(
        sliders(&[])["plan_slider_defaults"],
        serde_json::Value::Null
    );
    let set = sliders(&["--testing", "release", "--parallel", "2"]);
    assert_eq!(
        set["plan_slider_defaults"],
        serde_json::json!({"testing": "release", "parallel": 2})
    );
    let set = sliders(&["--autonomy", "brief-me", "--size", "focused"]);
    assert_eq!(
        set["plan_slider_defaults"],
        serde_json::json!({"testing": "release", "autonomy": "brief-me", "size": "focused", "parallel": 2})
    );
    let text = sambl(&url, &root, &["workspace", "sliders", "--root", &root_arg]);
    assert!(
        text.ends_with("\ntesting: release\nautonomy: brief-me\nsize: focused\nparallel: 2\n"),
        "{text}"
    );
    // Only starting positions: the plan keeps its own settings.
    let plan = &snapshot(&url)["runs"][0]["settings"];
    assert_eq!(plan["granularity"], "balanced");
    assert!(plan.get("testing").is_none(), "{plan}");
    let error = refused(
        &url,
        &root,
        &[
            "workspace",
            "sliders",
            "--root",
            &root_arg,
            "--parallel",
            "5",
        ],
    );
    assert!(
        error.contains("unknown --parallel '5'; use 1, 2, 3, 4 or none"),
        "{error}"
    );
    let error = refused(
        &url,
        &root,
        &[
            "workspace",
            "sliders",
            "--root",
            &root_arg,
            "--autonomy",
            "yolo",
        ],
    );
    assert!(error.contains("unknown --autonomy 'yolo'"), "{error}");
    // Unsetting every slider clears them.
    let cleared = sliders(&[
        "--testing",
        "none",
        "--autonomy",
        "none",
        "--size",
        "none",
        "--parallel",
        "none",
    ]);
    assert_eq!(cleared["plan_slider_defaults"], serde_json::Value::Null);
    let help = sambl(&url, &root, &["help"]);
    assert!(help.contains("sambl workspace sliders"), "{help}");
    assert!(help.contains("[--max-workers <1-8>|none]"), "{help}");
}

#[test]
fn plan_suggest_from_the_orchestrator_applied_or_dismissed_by_the_user() {
    let root = sambl_natives::scratch::TempGuard::new("suggest-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let path = root.join("journal.db");
    let mut daemon = Daemon::open(&path).unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "suggest".into(),
            root: root.to_string_lossy().into_owned(),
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
    // The plan's orchestrator, journaled without a process after the
    // daemon opened (opening ends the agents of the last run).
    let mut journal = sambl_journal::Journal::open(&path).unwrap();
    let pane: sambl_wire::Pane = serde_json::from_value(serde_json::json!({
        "id": "pane-orch", "run_id": "run-1", "title": "orchestrator",
    }))
    .unwrap();
    journal
        .append(&sambl_wire::Event::AgentSpawned {
            agent: sambl_wire::Agent {
                id: sambl_wire::AgentId("agent-orch".into()),
                profile: "orchestrator".into(),
                run_id: sambl_wire::RunId("run-1".into()),
                pane_id: pane.id.clone(),
            },
            pane,
        })
        .unwrap();
    drop(journal);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !run(&url, &root, &["settings", "--json"]).status.success() {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    let as_orchestrator = |args: &[&str]| run_as(&url, &root, "agent-orch", args);
    let suggest_testing = [
        "plan",
        "suggest",
        "--run",
        "run-1",
        "--slider",
        "testing",
        "--to",
        "careful",
        "--reason",
        "Step 2 edits packages/daemon/src/briefs.rs (risky, min affected)",
    ];

    let text = sambl(&url, &root, &["plan", "suggest", "--run", "run-1"]);
    assert_eq!(text, "run-1 has no open slider suggestions.\n");
    let error = refused(&url, &root, &suggest_testing);
    assert!(error.contains("only the plan's orchestrator"), "{error}");
    let error = refused(
        &url,
        &root,
        &["plan", "suggest", "--run", "run-1", "--slider", "speed"],
    );
    assert!(error.contains("unknown --slider 'speed'"), "{error}");

    let out = as_orchestrator(&suggest_testing);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "Open slider suggestions of run-1:\ntesting -> careful (by agent-orch): Step 2 edits packages/daemon/src/briefs.rs (risky, min affected)\n"
    );
    // The orchestrator does not apply its own suggestion.
    let out = as_orchestrator(&["plan", "suggest", "--run", "run-1", "--apply", "testing"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("only the user"));

    // Applying writes the Careful values into the plan's testing layer.
    let info = json(
        &url,
        &root,
        &[
            "plan", "suggest", "--run", "run-1", "--apply", "testing", "--json",
        ],
    );
    assert_eq!(info["slider_suggestions"], serde_json::json!([]));
    let testing = json(
        &url,
        &root,
        &["plan", "testing", "--run", "run-1", "--json"],
    );
    assert_eq!(testing["testing"]["min_test_level"], "affected");
    assert_eq!(
        testing["effective"]["min_test_level"],
        sourced("affected", "plan")
    );

    // Dismissing writes nothing.
    let out = as_orchestrator(&[
        "plan",
        "suggest",
        "--run",
        "run-1",
        "--slider",
        "parallel",
        "--to",
        "2",
        "--reason",
        "two independent steps",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let info = json(
        &url,
        &root,
        &["plan", "suggest", "--run", "run-1", "--json"],
    );
    assert_eq!(info["slider_suggestions"][0]["to"], "2");
    let info = json(
        &url,
        &root,
        &[
            "plan",
            "suggest",
            "--run",
            "run-1",
            "--dismiss",
            "parallel",
            "--json",
        ],
    );
    assert_eq!(info["slider_suggestions"], serde_json::json!([]));
    let snap = json(&url, &root, &["snapshot", "--json"]);
    assert!(snap["runs"][0]["settings"].get("max_workers").is_none());
    let error = refused(
        &url,
        &root,
        &["plan", "suggest", "--run", "run-1", "--dismiss", "parallel"],
    );
    assert!(error.contains("no open parallel suggestion"), "{error}");
}
