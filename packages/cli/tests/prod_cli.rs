//! `sambl workspace prod`, `sambl prod` and `sambl release propose --sha`
//! against a live in-memory daemon over HTTP: the config is the user's
//! only, a named read check runs for the user and never for a worker, the
//! log lists runs, and a release by SHA raises the user's brief.
use sambl_daemon::{http, Daemon};
use sambl_wire::Command;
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

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

#[test]
fn prod_cli_round_trips() {
    let scratch = sambl_natives::scratch::TempGuard::new("prod-cli");
    let root = scratch.join("ws");
    std::fs::create_dir_all(&root).unwrap();
    git(
        &scratch,
        &["init", "-q", "--bare", "-b", "master", "origin.git"],
    );
    git(&root, &["init", "-q", "-b", "master"]);
    git(&root, &["config", "user.email", "t@example.com"]);
    git(&root, &["config", "user.name", "T"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            &scratch.join("origin.git").to_string_lossy(),
        ],
    );
    std::fs::write(root.join("rows.txt"), "rows 12\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "start"]);
    git(&root, &["push", "-q", "origin", "master"]);
    git(&root, &["checkout", "-q", "-b", "develop"]);
    std::fs::write(root.join("b.txt"), "b\n").unwrap();
    git(&root, &["add", "-A"]);
    git(&root, &["commit", "-q", "-m", "feature b"]);
    let develop = git(&root, &["rev-parse", "HEAD"]);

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

    // The config: the user's only.
    let set = ["workspace", "prod", "set", "--release-branch", "master"];
    let why = refused(&url, &root, Some("agent-5"), &set);
    assert!(
        why.contains("only the user changes the production config"),
        "{why}"
    );
    let out = sambl(&url, &root, &set);
    assert_eq!(out, "the repo: releases push to origin/master\n");
    let print = if cfg!(windows) {
        "type rows.txt"
    } else {
        "cat rows.txt"
    };
    let add = [
        "workspace",
        "prod",
        "check",
        "add",
        "--name",
        "rows",
        "--command",
        print,
        "--when",
        "read",
        "--timeout",
        "30s",
    ];
    let why = refused(&url, &root, Some("agent-5"), &add);
    assert!(why.contains("only the user"), "{why}");
    assert_eq!(sambl(&url, &root, &add), "rows: added as a read command\n");
    let purge = [
        "workspace",
        "prod",
        "check",
        "add",
        "--name",
        "purge",
        "--command",
        "psql -c 'DELETE FROM sessions'",
        "--when",
        "deploy",
    ];
    let why = refused(&url, &root, None, &purge);
    assert!(why.contains("--confirm-write"), "{why}");
    sambl(&url, &root, &[&purge[..], &["--confirm-write"]].concat());
    let bad_when = refused(
        &url,
        &root,
        None,
        &[
            "workspace",
            "prod",
            "check",
            "add",
            "--name",
            "x",
            "--command",
            "echo",
            "--when",
            "later",
        ],
    );
    assert!(
        bad_when.contains("read, pre-push, deploy or post-push"),
        "{bad_when}"
    );
    let show = json(&url, &root, &["workspace", "prod", "show", "--json"]);
    assert_eq!(show["config"]["repos"][0]["release_branch"], "master");
    assert_eq!(show["config"]["checks"][0]["timeout_secs"], 30);
    assert_eq!(show["config"]["checks"][1]["write_confirmed"], true);
    let shown = sambl(&url, &root, &["workspace", "prod", "show"]);
    assert!(shown.contains("1. the repo -> origin/master"), "{shown}");
    assert!(shown.contains("rows [read] in workspace root"), "{shown}");
    sambl(
        &url,
        &root,
        &["workspace", "prod", "check", "remove", "--name", "purge"],
    );

    // A named read check: the user yes, a worker never, no ad-hoc names.
    let ran = sambl(&url, &root, &["prod", "check", "run", "rows"]);
    assert!(ran.starts_with("rows ("), "{ran}");
    assert!(ran.contains(": passed in "), "{ran}");
    assert!(ran.contains("rows 12"), "{ran}");
    let why = refused(
        &url,
        &root,
        Some("agent-404"),
        &["prod", "check", "run", "rows"],
    );
    assert!(why.contains("may not do production work"), "{why}");
    let why = refused(&url, &root, None, &["prod", "check", "run", "rm -rf /"]);
    assert!(why.contains("never an ad-hoc one"), "{why}");
    let ran = json(&url, &root, &["prod", "check", "run", "rows", "--json"]);
    assert_eq!(ran["run"]["by"], "user");
    let log = json(&url, &root, &["prod", "log", "--json"]);
    assert_eq!(log["runs"].as_array().unwrap().len(), 2);
    let listed = sambl(&url, &root, &["prod", "log"]);
    assert!(listed.contains(" rows [read] by user: passed"), "{listed}");

    // A release by SHA: a brief for the user; never from a worker.
    let short = &develop[..9];
    let why = refused(
        &url,
        &root,
        Some("agent-404"),
        &["release", "propose", "--sha", short],
    );
    assert!(why.contains("release plan's orchestrator"), "{why}");
    let raised = json(
        &url,
        &root,
        &["release", "propose", "--sha", short, "--json"],
    );
    let brief = raised["briefs"][0].as_str().unwrap().to_string();
    assert!(brief.starts_with("brief-"), "{raised}");
    let briefs = json(&url, &root, &["brief", "list", "--all", "--json"]);
    let found = briefs
        .as_array()
        .or_else(|| briefs["briefs"].as_array())
        .unwrap()
        .iter()
        .find(|b| b["id"] == brief.as_str())
        .cloned()
        .unwrap();
    assert_eq!(found["kind"], "release");
    assert!(
        found["title"]
            .as_str()
            .unwrap()
            .starts_with("Release: push master "),
        "{found}"
    );
    assert_eq!(
        found["actions"][0]["command"]["steps"][0]["sha"],
        develop.as_str()
    );
    // Nothing was pushed: only the user's Push answer pushes.
    assert_ne!(
        git(&scratch.join("origin.git"), &["rev-parse", "master"]),
        develop
    );
}
