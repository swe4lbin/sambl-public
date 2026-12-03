//! `sambl brief` against a live daemon over HTTP: an agent asks and waits,
//! the user answers, the waiting CLI prints the answer.
use sambl_daemon::{http, Daemon};
use sambl_wire::Command;
use std::net::TcpListener;
use std::process::{Child, Output, Stdio};
use std::time::{Duration, Instant};

fn sambl(url: &str, agent: Option<&str>, args: &[&str]) -> Child {
    let mut cmd = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
    cmd.args(args)
        .env("SAMBL_DAEMON_URL", url)
        .env("SAMBL_RUN_ID", "run-1")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(agent) = agent {
        cmd.env("SAMBL_AGENT_ID", agent);
    }
    cmd.spawn().expect("invoke sambl")
}

fn output(url: &str, agent: Option<&str>, args: &[&str]) -> Output {
    sambl(url, agent, args).wait_with_output().unwrap()
}

fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

#[test]
fn ask_wait_answer_and_the_wait_cap() {
    let root = sambl_natives::scratch::TempGuard::new("brief-cli");
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "briefs".into(),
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

    let asking = sambl(
        &url,
        Some("agent-9"),
        &[
            "brief",
            "ask",
            "--title",
            "Which cache?",
            "--choice",
            "Redis",
            "--choice",
            "None",
            "--recommend",
            "None",
            "--wait",
            "--wait-max",
            "60s",
        ],
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let id = loop {
        let list = output(&url, None, &["brief", "list", "--json"]);
        let briefs: serde_json::Value = serde_json::from_slice(&list.stdout).unwrap();
        if let Some(id) = briefs[0]["id"].as_str() {
            break id.to_string();
        }
        assert!(Instant::now() < deadline, "the brief never showed");
        std::thread::sleep(Duration::from_millis(200));
    };
    let answered = output(&url, None, &["brief", "answer", &id, "--choice", "none"]);
    assert!(answered.status.success(), "{answered:?}");
    let waited = asking.wait_with_output().unwrap();
    assert!(waited.status.success(), "{waited:?}");
    assert_eq!(stdout(&waited).trim(), "None");

    // A second answer is refused and names the first.
    let late = output(&url, None, &["brief", "answer", &id, "--choice", "Redis"]);
    assert!(!late.status.success());
    let error = String::from_utf8_lossy(&late.stderr);
    assert!(error.contains("already answered by user"), "{error}");

    // Past --wait-max the CLI says where the answer will go and exits 0.
    let capped = output(
        &url,
        Some("agent-9"),
        &[
            "brief",
            "ask",
            "--title",
            "Later?",
            "--wait",
            "--wait-max",
            "1s",
        ],
    );
    assert!(capped.status.success(), "{capped:?}");
    assert_eq!(
        stdout(&capped).trim(),
        "still waiting; answer will be delivered to your session"
    );
}
