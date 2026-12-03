//! `sambl session new|list|land|discard` against a live daemon over HTTP.
use sambl_daemon::{http, Daemon};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command as ProcessCommand, Output};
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

fn session<'a>(rows: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    rows.as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == id)
        .unwrap_or_else(|| panic!("no session {id} in {rows}"))
}

#[test]
fn session_new_list_land_and_discard() {
    let tmp = sambl_natives::scratch::TempGuard::new("session-cli");
    let repo = tmp.join("app");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README.md"), "x\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let root = repo.to_string_lossy().into_owned();

    // Session worktrees go under the test folder, not the user's data dir.
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(tmp.join("worktrees"));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !run(&url, &tmp, &["session", "list", "--json"])
        .status
        .success()
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(sambl(&url, &tmp, &["session", "list"]), "(no sessions)\n");
    // A host name works as the daemon address too.
    let port = url.rsplit(':').next().unwrap();
    assert_eq!(
        sambl(&format!("localhost:{port}"), &tmp, &["session", "list"]),
        "(no sessions)\n"
    );

    // Worktree mode (the default), rooted at the current directory.
    let created = json(&url, &repo, &["session", "new", "--title", "wt", "--json"]);
    let wt = created["id"].as_str().unwrap().to_string();
    assert!(wt.starts_with("session-"), "{created}");
    assert_eq!(created["title"], "wt");
    assert_eq!(created["root"], root.as_str());
    assert_eq!(created["mode"], "worktree");
    assert_eq!(created["state"], "open");
    assert_eq!(created["agent_cli"], serde_json::Value::Null);
    let branch = format!("sambl/{wt}");
    assert_eq!(created["branch"], branch.as_str());
    assert_eq!(created["base_branch"], "main");
    assert_eq!(created["live_panes"], 1, "{created}");
    assert_eq!(created["panes"][0]["live"], true);
    assert_eq!(created["dirty"], false);
    assert_eq!(created["ahead"], 0);
    assert!(created["seqs"].is_array());
    let cwd = PathBuf::from(created["cwd"].as_str().unwrap());
    assert!(cwd.starts_with(tmp.join("worktrees")), "{created}");
    assert_eq!(git(&cwd, &["branch", "--show-current"]), branch);

    // Committed work counts ahead; uncommitted work is dirty.
    std::fs::write(cwd.join("session.txt"), "session\n").unwrap();
    git(&cwd, &["add", "."]);
    git(&cwd, &["commit", "-q", "-m", "session work"]);
    let tip = git(&cwd, &["rev-parse", "HEAD"]);
    std::fs::write(cwd.join("scratch.txt"), "wip\n").unwrap();
    let rows = json(&url, &tmp, &["session", "list", "--root", &root, "--json"]);
    let row = session(&rows, &wt);
    assert_eq!(
        (&row["ahead"], &row["dirty"]),
        (&1.into(), &true.into()),
        "{row}"
    );
    let text = sambl(&url, &tmp, &["session", "list"]);
    assert!(
        text.starts_with(&format!(
            "{wt}  open  \"wt\"  worktree, {branch} <- main, 1 live pane(s), dirty, 1 ahead  cwd "
        )),
        "{text}"
    );
    std::fs::remove_file(cwd.join("scratch.txt")).unwrap();

    // Land: main moves to the session tip, the worktree goes away.
    let landed = json(&url, &tmp, &["session", "land", "--session", &wt, "--json"]);
    assert_eq!(landed["session_id"], wt.as_str());
    assert!(landed["seqs"].is_array());
    assert_eq!(git(&repo, &["rev-parse", "main"]), tip);
    assert!(!cwd.exists(), "the session worktree is removed");
    let rows = json(&url, &tmp, &["session", "list", "--json"]);
    let row = session(&rows, &wt);
    assert_eq!(row["state"], "landed");
    assert_eq!(row["archived"], true);
    assert_eq!(row["live_panes"], 0);
    assert!(row["dirty"].is_null() && row["ahead"].is_null(), "{row}");
    assert!(refused(&url, &tmp, &["session", "land", "--session", &wt]).contains("already landed"));

    // Main mode works in the root checkout; plain output is the ID.
    let main = sambl(
        &url,
        &tmp,
        &[
            "session", "new", "--root", &root, "--mode", "main", "--title", "m",
        ],
    )
    .trim()
    .to_string();
    assert!(main.starts_with("session-") && main != wt, "{main}");
    std::fs::write(repo.join("wip.txt"), "main work\n").unwrap();
    let rows = json(&url, &tmp, &["session", "list", "--root", &root, "--json"]);
    let row = session(&rows, &main);
    assert_eq!(row["mode"], "main");
    assert_eq!(row["cwd"], root.as_str());
    assert!(row["branch"].is_null() && row["ahead"].is_null(), "{row}");
    assert_eq!(row["dirty"], true);
    assert_eq!(row["live_panes"], 1);
    assert!(
        refused(&url, &tmp, &["session", "land", "--session", &main]).contains("nothing to land")
    );
    assert_eq!(
        sambl(&url, &tmp, &["session", "discard", "--session", &main]).trim(),
        format!("{main} discarded")
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("wip.txt")).unwrap(),
        "main work\n",
        "a main-mode checkout is left as it is"
    );
    std::fs::remove_file(repo.join("wip.txt")).unwrap();

    // Discarding a worktree session removes its worktree and branch.
    let gone = json(
        &url,
        &tmp,
        &[
            "session", "new", "--root", &root, "--mode", "worktree", "--json",
        ],
    );
    let gone_id = gone["id"].as_str().unwrap().to_string();
    let gone_cwd = PathBuf::from(gone["cwd"].as_str().unwrap());
    std::fs::write(gone_cwd.join("lost.txt"), "lost\n").unwrap();
    let discarded = json(
        &url,
        &tmp,
        &["session", "discard", "--session", &gone_id, "--json"],
    );
    assert_eq!(discarded["session_id"], gone_id.as_str());
    assert!(!gone_cwd.exists());
    assert_eq!(
        git(&repo, &["branch", "--list", &format!("sambl/{gone_id}")]),
        ""
    );
    let rows = json(&url, &tmp, &["session", "list", "--json"]);
    assert_eq!(session(&rows, &main)["state"], "discarded");
    assert_eq!(session(&rows, &gone_id)["state"], "discarded");
    assert_eq!(rows.as_array().unwrap().len(), 3);

    // --root scopes the list; bad arguments are refused before any call.
    let other = tmp.join("other");
    std::fs::create_dir_all(&other).unwrap();
    assert_eq!(
        sambl(&url, &tmp, &["session", "list", "--root", "other"]),
        format!("(no sessions under {})\n", other.display())
    );
    assert!(refused(&url, &tmp, &["session", "new", "--mode", "bogus"]).contains("--mode"));
    assert!(refused(&url, &tmp, &["session", "new", "--agent", "vim"]).contains("--agent"));
    assert!(refused(&url, &tmp, &["session", "land"]).contains("--session"));

    let help = sambl(&url, &tmp, &[]);
    for usage in [
        "sambl session new [--root <dir>] [--title <t>] [--agent omp|claude|terminal] [--mode worktree|main]",
        "sambl session list [--root <dir>]",
        "sambl session land --session <id>",
        "sambl session discard --session <id>",
        "sambl session send --agent <id> --text <t> [--raw]",
        "sambl session tail --agent <id> [--bytes <n>]",
    ] {
        assert!(help.contains(usage), "{usage:?} in\n{help}");
    }
}
