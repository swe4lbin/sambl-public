//! Pipe proof: dispatch frames through a real named-pipe server thread
//! and read responses with a real client. Same codec as stdio.

use sambl_daemon::Daemon;
use sambl_natives::scratch::TempGuard;
use sambl_wire::{encode_frame, RpcRequest};
use std::sync::Mutex;

fn transact_retry(name: &str, frame: &str) -> String {
    let mut last = String::new();
    for _ in 0..50 {
        match sambl_natives::pipe::transact(name, frame) {
            Ok(line) => return line,
            Err(e) => {
                last = e.to_string();
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
        }
    }
    panic!("pipe {name} never came up: {last}");
}

#[test]
fn pipe_create_then_snapshot_round_trip() {
    // The pipe server thread keeps the journal open until the process
    // exits, so its folder is left (marked) for the janitor rather than
    // half-removed on drop.
    let dir = TempGuard::new("pipe").keep();
    let repo_dir = TempGuard::new("pipe-repo");
    let repo = repo_dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&repo)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("f.txt"), "x").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    let slash = |p: std::path::PathBuf| p.to_string_lossy().replace('\\', "/");
    let create = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"cmd\",\"params\":{{\"kind\":\"worktree-create\",\"repo\":\"{}\",\"path\":\"{}\",\"branch\":\"sambl-pipe\"}}}}",
        slash(repo.clone()),
        slash(repo.join("wt")),
    );
    let name = format!("sambl-test-{}", std::process::id());
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let daemon = Mutex::new(Daemon::open(&dir.join("j.db")).unwrap());
    std::thread::spawn(move || {
        sambl_natives::pipe::serve(&name, |frame| {
            let req: RpcRequest = serde_json::from_str(frame).ok()?;
            let mut d = daemon.lock().ok()?;
            encode_frame(&d.handle_rpc(req)).ok()
        });
    });
    let out = transact_retry(&format!("sambl-test-{}", std::process::id()), &create);
    assert!(out.contains(r#""seqs":[1]"#), "create: {out}");
    let out = transact_retry(
        &format!("sambl-test-{}", std::process::id()),
        r#"{"jsonrpc":"2.0","id":2,"method":"cmd","params":{"kind":"snapshot"}}"#,
    );
    assert!(out.contains(r#""cursor":1"#), "snapshot: {out}");
    assert!(out.contains("run-1"), "snapshot: {out}");
}

/// Kill-UI-reopen: the daemon owns the agent, so every `transact` is a
/// fresh client. Spawn, disconnect (drop the client), reconnect, and the
/// agent is alive with scrollback intact.
#[test]
fn agent_survives_client_disconnect_with_scrollback() {
    let name = format!("sambl-reattach-{}", std::process::id());
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let daemon = Mutex::new(Daemon::in_memory().unwrap());
    let serve_name = name.clone();
    std::thread::spawn(move || {
        sambl_natives::pipe::serve(&serve_name, |frame| {
            let req: RpcRequest = serde_json::from_str(frame).ok()?;
            let mut d = daemon.lock().ok()?;
            let _ = d.poll_exits();
            encode_frame(&d.handle_rpc(req)).ok()
        });
    });
    let rpc = |id: u64, params: &str| {
        transact_retry(
            &name,
            &format!("{{\"jsonrpc\":\"2.0\",\"id\":{id},\"method\":\"cmd\",\"params\":{params}}}"),
        )
    };
    #[cfg(target_os = "windows")]
    let (binary, args) = ("cmd", r#"["/k"]"#);
    #[cfg(not(target_os = "windows"))]
    let (binary, args) = ("/bin/sh", r#"[]"#);
    let out = rpc(1, &format!(
        "{{\"kind\":\"agent-spawn\",\"run_id\":\"run-1\",\"pane_id\":\"pane-1\",\
          \"profile\":{{\"name\":\"reattach\",\"binary\":\"{binary}\",\"args\":{args},\"profile\":\"t\"}}}}"
    ));
    assert!(out.contains(r#""seqs""#), "spawn: {out}");
    // First client disconnects here (each rpc() is a new connection).
    let out = rpc(
        2,
        r#"{"kind":"session-send","agent_id":"agent-1","text":"echo REATTACH-MARKER","trace_id":"t-reattach"}"#,
    );
    assert!(!out.contains("error"), "send: {out}");
    // Reconnect over and over until the scrollback shows the marker.
    let mut tail = String::new();
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs(15) {
        tail = rpc(
            3,
            r#"{"kind":"session-tail","agent_id":"agent-1","max_bytes":8192}"#,
        );
        if tail.contains("REATTACH-MARKER") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(
        tail.contains("REATTACH-MARKER"),
        "reattached scrollback missing marker: {tail}"
    );
    assert!(
        tail.contains(r#""alive":true"#),
        "agent must still be alive: {tail}"
    );
    // A fresh client sees the agent in the snapshot too.
    let out = rpc(4, r#"{"kind":"snapshot"}"#);
    assert!(out.contains("agent-1"), "snapshot lists agent: {out}");
    let out = rpc(5, r#"{"kind":"agent-kill","agent_id":"agent-1"}"#);
    assert!(!out.contains("error"), "kill: {out}");
}
