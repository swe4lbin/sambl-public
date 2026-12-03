//! Launch an orchestrator through the daemon and invoke its documented CLI.
use sambl_daemon::{http, Daemon};
use sambl_wire::Command;
use std::net::TcpListener;
use std::time::{Duration, Instant};

fn rpc(url: &str, params: serde_json::Value) -> serde_json::Value {
    let frame = params.to_string();
    let out = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["cmd", "--json", &frame])
        .env("SAMBL_DAEMON_URL", url)
        .output()
        .expect("invoke sambl");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let response: serde_json::Value = serde_json::from_slice(&out.stdout).expect("RPC response");
    assert!(response["error"].is_null(), "{response}");
    response["result"].clone()
}

#[test]
fn orchestrator_shell_finds_cli_and_keeps_commands_on_its_run() {
    let root = sambl_natives::scratch::TempGuard::new("orchestrator-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "target".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "other".into(),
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

    // The script stays alive after its commands: the daemon awaits launch
    // readiness outside its lock, so a script that exits at once can be
    // reaped before the snapshot below names its agent. The test daemon's
    // job ends it with the test.
    #[cfg(not(windows))]
    let (binary, args) = (
        "/bin/sh".to_string(),
        vec!["-c".to_string(), "set -e; sambl plan add --run \"$SAMBL_RUN_ID\" --kind implementor --title from-orchestrator --proposed --json; sambl message send --run \"$SAMBL_RUN_ID\" --to orchestrator --body from-orchestrator --json; echo CLI-OK; sleep 60".to_string()],
    );
    #[cfg(windows)]
    let (binary, args) = {
        let script = root.join("orchestrator.ps1");
        std::fs::write(&script, "sambl plan add --run $env:SAMBL_RUN_ID --kind implementor --title from-orchestrator --proposed --json\nif ($LASTEXITCODE -ne 0) { exit 1 }\nsambl message send --run $env:SAMBL_RUN_ID --to orchestrator --body from-orchestrator --json\nif ($LASTEXITCODE -ne 0) { exit 1 }\nWrite-Output CLI-OK\nStart-Sleep -Seconds 60\n").unwrap();
        (
            "powershell.exe".to_string(),
            vec![
                "-NoLogo".into(),
                "-NoProfile".into(),
                "-File".into(),
                script.to_string_lossy().into_owned(),
            ],
        )
    };
    let profile = serde_json::json!({
        "name":"orchestrator", "binary":binary, "args":args, "profile":"", "native_session":null
    });
    let started = Instant::now();
    loop {
        // The listener is bound before the server thread assigns its daemon URL.
        let snapshot = rpc(&url, serde_json::json!({"kind":"snapshot"}));
        if snapshot["runs"]
            .as_array()
            .is_some_and(|runs| runs.len() == 2)
        {
            break;
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        std::thread::sleep(Duration::from_millis(10));
    }
    rpc(
        &url,
        serde_json::json!({"kind":"agent-spawn", "run_id":"run-1", "pane_id":"orchestrator-pane", "profile":profile}),
    );
    let started = Instant::now();
    loop {
        let snapshot = rpc(&url, serde_json::json!({"kind":"snapshot"}));
        let stages = snapshot["stages"].as_array().unwrap();
        let messages = snapshot["messages"].as_array().unwrap();
        if !stages.is_empty() && !messages.is_empty() {
            assert_eq!(stages.len(), 1, "{snapshot}");
            assert_eq!(stages[0]["accepted"], false);
            assert_eq!(messages.len(), 1, "{snapshot}");
            assert_eq!(messages[0]["run_id"], "run-1");
            assert_eq!(messages[0]["to"], "orchestrator");
            assert_eq!(messages[0]["from"], snapshot["agents"][0]["id"]);
            break;
        }
        assert!(
            started.elapsed() < Duration::from_secs(8),
            "orchestrator CLI did not complete: {snapshot}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
}
