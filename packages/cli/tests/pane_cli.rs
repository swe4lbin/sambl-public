//! `sambl pane sleep|wake|move-account` and pane states in `sambl snapshot`, against a
//! live daemon over HTTP. The pane is a plain terminal: it sleeps and wakes
//! like an agent pane, without any agent.
use sambl_daemon::{http, Daemon};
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

fn pane_line(url: &str, cwd: &Path) -> String {
    sambl(url, cwd, &["snapshot"])
        .lines()
        .find(|line| line.starts_with("pane pane-shell"))
        .unwrap_or_default()
        .to_owned()
}

#[test]
fn pane_sleep_and_wake_show_in_snapshot() {
    let tmp = sambl_natives::scratch::TempGuard::new("pane-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let daemon = Daemon::open(&tmp.join("journal.db")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !run(&url, &tmp, &["snapshot"]).status.success() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "daemon never came up"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let root = tmp.to_string_lossy().into_owned();
    sambl(
        &url,
        &tmp,
        &[
            "cmd",
            &serde_json::json!({"kind": "run-create", "name": "panes", "root": root}).to_string(),
        ],
    );
    sambl(
        &url,
        &tmp,
        &[
            "cmd",
            &serde_json::json!({
                "kind": "agent-spawn",
                "run_id": "run-1",
                "pane_id": "pane-shell",
                "profile": {"name": "terminal", "binary": "", "args": [], "profile": ""},
            })
            .to_string(),
        ],
    );
    let live = pane_line(&url, &tmp);
    assert!(live.contains("run-1  live (agent-"), "{live}");

    sambl(&url, &tmp, &["pane", "sleep", "--pane", "pane-shell"]);
    let asleep = pane_line(&url, &tmp);
    assert!(asleep.contains("sleeping (requested at "), "{asleep}");
    assert!(asleep.ends_with("terminal"), "{asleep}");
    let snapshot: serde_json::Value =
        serde_json::from_str(&sambl(&url, &tmp, &["snapshot", "--json"])).unwrap();
    assert_eq!(snapshot["panes"][0]["sleeping"]["reason"], "requested");
    assert!(snapshot["agents"].as_array().unwrap().is_empty());

    let refused = run(&url, &tmp, &["pane", "sleep", "--pane", "pane-missing"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("unknown pane"));

    sambl(&url, &tmp, &["pane", "wake", "--pane", "pane-shell"]);
    let woken = pane_line(&url, &tmp);
    assert!(woken.contains("live (agent-"), "{woken}");

    // Only a Claude Code pane's conversation moves to another account.
    let not_claude = run(
        &url,
        &tmp,
        &["pane", "move-account", "pane-shell", "--to", "main"],
    );
    assert!(!not_claude.status.success());
    let stderr = String::from_utf8_lossy(&not_claude.stderr);
    assert!(
        stderr.contains("pane pane-shell is not a Claude Code pane"),
        "{stderr}"
    );
    let no_account = run(&url, &tmp, &["pane", "move-account", "pane-shell"]);
    assert!(!no_account.status.success());
    assert!(String::from_utf8_lossy(&no_account.stderr).contains("needs '--to <value>'"));

    let snapshot: serde_json::Value =
        serde_json::from_str(&sambl(&url, &tmp, &["snapshot", "--json"])).unwrap();
    for agent in snapshot["agents"].as_array().unwrap() {
        sambl(
            &url,
            &tmp,
            &[
                "cmd",
                &serde_json::json!({"kind": "agent-kill", "agent_id": agent["id"]}).to_string(),
            ],
        );
    }
}

/// `sambl panes wake --previous` and the `--after-restart` flags of
/// `sambl settings` and `sambl plan settings`. The daemon stops with a fake
/// agent's pane awake, so its next start records it.
#[test]
fn panes_wake_previous_and_after_restart_flags() {
    let tmp = sambl_natives::scratch::TempGuard::new("pane-cli-previous");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    std::fs::create_dir_all(tmp.join("bin")).unwrap();
    let omp = sambl_test_fakes::copy_fake_agent("omp", &tmp.join("bin"));
    let root = tmp.to_string_lossy().into_owned();
    {
        let mut daemon = Daemon::open(&tmp.join("journal.db")).unwrap();
        daemon
            .execute(
                serde_json::from_value(
                    serde_json::json!({"kind": "run-create", "name": "panes", "root": root}),
                )
                .unwrap(),
            )
            .unwrap();
        daemon
            .execute(
                serde_json::from_value(serde_json::json!({
                    "kind": "agent-spawn",
                    "run_id": "run-1",
                    "pane_id": "pane-orch",
                    "profile": {"name": "orchestrator", "binary": omp.to_string_lossy(), "args": [], "profile": ""},
                }))
                .unwrap(),
            )
            .unwrap();
        // Dropped like a crash: its agent ends, nothing is journaled.
    }
    let daemon = Daemon::open(&tmp.join("journal.db")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !run(&url, &tmp, &["snapshot"]).status.success() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "daemon never came up"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    let json = |args: &[&str]| -> serde_json::Value {
        serde_json::from_str(&sambl(&url, &tmp, args)).unwrap()
    };

    let settings = json(&["settings", "--after-restart", "previous", "--json"]);
    assert_eq!(settings["after_restart"], "previous", "{settings}");
    let plan = json(&[
        "plan",
        "settings",
        "--run",
        "run-1",
        "--after-restart",
        "none",
        "--json",
    ]);
    assert_eq!(plan["settings"]["after_restart"], "none", "{plan}");
    assert_eq!(plan["sources"]["after_restart"], "plan", "{plan}");
    let text = sambl(
        &url,
        &tmp,
        &[
            "plan",
            "settings",
            "--run",
            "run-1",
            "--after-restart",
            "inherit",
        ],
    );
    assert!(
        text.contains("\nafter_restart: previous (global)\n"),
        "{text}"
    );
    let bad = run(&url, &tmp, &["settings", "--after-restart", "all"]);
    assert!(!bad.status.success());
    let error = String::from_utf8_lossy(&bad.stderr);
    assert!(error.contains("workers, previous or none"), "{error}");

    let snapshot = json(&["snapshot", "--json"]);
    let previous = &snapshot["previous_panes"];
    assert_eq!(
        previous["awake"],
        serde_json::json!(["pane-orch"]),
        "{previous}"
    );
    assert!(previous.get("woken_at").is_none(), "{previous}");

    sambl(&url, &tmp, &["panes", "wake", "--previous"]);
    let snapshot = json(&["snapshot", "--json"]);
    assert!(
        snapshot["previous_panes"]["woken_at"].is_string(),
        "{snapshot}"
    );
    let again = run(&url, &tmp, &["pane", "wake", "--previous"]);
    assert!(!again.status.success(), "once only");
    let error = String::from_utf8_lossy(&again.stderr);
    assert!(error.contains("already woken"), "{error}");
    let mixed = run(
        &url,
        &tmp,
        &["pane", "wake", "--previous", "--pane", "pane-orch"],
    );
    assert!(!mixed.status.success());

    let snapshot = json(&["snapshot", "--json"]);
    for agent in snapshot["agents"].as_array().unwrap() {
        sambl(
            &url,
            &tmp,
            &[
                "cmd",
                &serde_json::json!({"kind": "agent-kill", "agent_id": agent["id"]}).to_string(),
            ],
        );
    }
}
