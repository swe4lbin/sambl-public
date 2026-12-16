//! `sambl session promote` against a live daemon over HTTP. Its own test
//! binary: it puts a fake `omp` first on PATH so a session gets an agent
//! pane, which no other test may see.
use sambl_daemon::{http, Daemon};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Output};
use std::time::{Duration, Instant};

fn run(url: &str, cwd: &Path, args: &[&str], session: Option<&str>) -> Output {
    let mut command = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
    command
        .args(args)
        .current_dir(cwd)
        .env("SAMBL_DAEMON_URL", url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .env_remove("SAMBL_SESSION_ID");
    if let Some(session) = session {
        command.env("SAMBL_SESSION_ID", session);
    }
    command.output().expect("invoke sambl")
}

fn sambl(url: &str, cwd: &Path, args: &[&str]) -> String {
    let out = run(url, cwd, args, None);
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

fn git(dir: &Path, args: &[&str]) -> String {
    let out = ProcessCommand::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
        ])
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
fn session_promote_turns_a_session_into_a_plan() {
    let tmp = sambl_natives::scratch::TempGuard::new("promote-cli");
    let repo = tmp.join("app");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    // The daemon commits here too: never with the machine's global identity.
    git(&repo, &["config", "user.email", "t@t"]);
    git(&repo, &["config", "user.name", "t"]);
    std::fs::write(repo.join("README.md"), "x\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let root = repo.to_string_lossy().into_owned();
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(tmp.join("worktrees"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !run(&url, &tmp, &["session", "list", "--json"], None)
        .status
        .success()
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }

    let created = json(
        &url,
        &repo,
        &[
            "session", "new", "--agent", "omp", "--title", "spike", "--json",
        ],
    );
    let id = created["id"].as_str().unwrap().to_string();
    assert_eq!(created["live_panes"], 1, "{created}");
    let cwd = PathBuf::from(created["cwd"].as_str().unwrap());
    let branch = format!("sambl/{id}");
    std::fs::write(cwd.join("wip.txt"), "uncommitted\n").unwrap();

    let promoted = json(
        &url,
        &tmp,
        &[
            "session",
            "promote",
            "--session",
            &id,
            "--title",
            "Checkout",
            "--json",
        ],
    );
    assert_eq!(promoted["run_id"], id.as_str());
    assert_eq!(promoted["kind"], "plan");
    assert_eq!(promoted["title"], "Checkout");
    assert_eq!(promoted["plan_branch"], branch.as_str());
    assert_eq!(promoted["base_branch"], "main");
    assert_eq!(promoted["orchestrator_pane"], format!("pane-{id}").as_str());
    assert!(promoted["seqs"].is_array());
    // The uncommitted work is on the session branch now; main is untouched.
    assert_eq!(git(&cwd, &["status", "--porcelain"]), "");
    assert!(git(&repo, &["ls-tree", "--name-only", &branch]).contains("wip.txt"));
    assert!(!repo.join("wip.txt").exists());

    // It is a plan now: gone from the sessions, listed with the plans.
    assert_eq!(sambl(&url, &tmp, &["session", "list"]), "(no sessions)\n");
    let plans = json(&url, &tmp, &["plan", "list", "--json"]);
    let plan = plans
        .as_array()
        .unwrap()
        .iter()
        .find(|plan| plan["id"] == id.as_str())
        .unwrap_or_else(|| panic!("{id} not in {plans}"));
    assert_eq!(plan["title"], "Checkout");
    // Its agent keeps running in the pane, which is the orchestrator now.
    let snapshot = json(&url, &tmp, &["snapshot", "--json"]);
    let pane_id = format!("pane-{id}");
    let pane = snapshot["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pane| pane["id"] == pane_id.as_str())
        .unwrap();
    assert_eq!(pane["title"], "orchestrator · omp");
    assert!(snapshot["agents"]
        .as_array()
        .unwrap()
        .iter()
        .any(|agent| agent["pane_id"] == pane_id.as_str()));
    let again = run(&url, &tmp, &["session", "promote", "--session", &id], None);
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("already promoted"));

    // From inside a session, $SAMBL_SESSION_ID names it; human output.
    let inner = sambl(
        &url,
        &repo,
        &["session", "new", "--root", &root, "--mode", "main"],
    )
    .trim()
    .to_string();
    let out = run(&url, &tmp, &["session", "promote"], Some(&inner));
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&out.stdout).trim(),
        format!("{inner} promoted to plan \"terminal session\"")
    );
    let missing = run(&url, &tmp, &["session", "promote"], None);
    assert!(String::from_utf8_lossy(&missing.stderr).contains("SAMBL_SESSION_ID"));

    let help = sambl(&url, &tmp, &[]);
    assert!(
        help.contains("sambl session promote [--session <id>] [--title <t>]"),
        "{help}"
    );
    // Stop the panes; the plans stay behind with the test folder.
    let snapshot = json(&url, &tmp, &["snapshot", "--json"]);
    for pane in snapshot["panes"].as_array().unwrap() {
        let close = serde_json::json!({"kind": "pane-close", "pane_id": pane["id"]});
        let _ = run(&url, &tmp, &["cmd", &close.to_string()], None);
    }
}
