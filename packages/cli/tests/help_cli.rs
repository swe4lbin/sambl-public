//! `--help` never acts, unknown flags are refused, `plan land --preview`
//! never lands: against a fake daemon that records every request it gets.
//! `--spec-file` and `--body-file` against a live daemon.
use sambl_daemon::{http, Daemon};
use sambl_wire::Command;
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Output, Stdio};
use std::sync::{Arc, Mutex};

/// A daemon stand-in on a local port: records each request's method, path
/// and body, answers every one with `reply`.
struct Recorder {
    url: String,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Recorder {
    fn start(reply: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let (seen, reply) = (requests.clone(), reply.to_string());
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { continue };
                let request = read_request(&mut stream);
                seen.lock().unwrap().push(request);
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{reply}",
                    reply.len()
                );
            }
        });
        Recorder { url, requests }
    }

    fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

/// `METHOD PATH BODY` of one HTTP request.
fn read_request(stream: &mut std::net::TcpStream) -> String {
    let _ = stream.set_read_timeout(Some(std::time::Duration::from_secs(5)));
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let head_end = loop {
        if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => return String::from_utf8_lossy(&buf).into_owned(),
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let length = head
        .lines()
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < head_end + length {
        match stream.read(&mut chunk) {
            Ok(0) | Err(_) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
    let request_line = head.lines().next().unwrap_or_default().to_string();
    format!(
        "{request_line} {}",
        String::from_utf8_lossy(&buf[head_end.min(buf.len())..])
    )
}

/// `sambl <args>` against `url`, as a worker pane would run it (so commands
/// that read the pane's IDs get past them); a one-shot daemon cannot start.
fn run(url: &str, cwd: &Path, args: &[&str]) -> Output {
    let mut cmd = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
    cmd.args(args)
        .current_dir(cwd)
        .env("SAMBL_DAEMON_URL", url)
        .env("SAMBLD_BIN", cwd.join("no-such-sambld.exe"))
        .env("SAMBL_RUN_ID", "run-1")
        .env("SAMBL_AGENT_ID", "agent-1")
        .env("SAMBL_ATTEMPT_ID", "attempt-1")
        .env_remove("SAMBL_ROLE_ID")
        .env_remove("SAMBL_WORKSPACE_ID")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd.output().expect("invoke sambl")
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// The command words of a usage line: `  sambl plan land --run ...` ->
/// `["plan", "land"]`.
fn usage_words(line: &str) -> Vec<String> {
    line.trim_start()
        .strip_prefix("sambl ")
        .unwrap_or_default()
        .split(' ')
        .take_while(|word| {
            word.chars().next().is_some_and(|c| c.is_ascii_lowercase()) && !word.contains('|')
        })
        .map(str::to_string)
        .collect()
}

#[test]
fn help_on_every_command_prints_usage_and_contacts_no_daemon() {
    let dir = sambl_natives::scratch::TempGuard::new("help-cli");
    let daemon = Recorder::start("{}");
    let top = run(&daemon.url, &dir, &["--help"]);
    assert!(top.status.success(), "{top:?}");
    let usage = text(&top.stdout);
    assert!(
        usage.contains("usage:") && usage.contains("[common] = "),
        "{usage}"
    );
    let mut commands: Vec<Vec<String>> = Vec::new();
    for line in usage.lines().filter(|line| line.starts_with("  sambl ")) {
        let words = usage_words(line);
        if !words.is_empty() && !commands.contains(&words) {
            commands.push(words);
        }
    }
    for must in [
        "release propose",
        "check run",
        "plan land",
        "brief ask",
        "message send",
        "workspace knowledge propose",
        "daemon start",
        "daemon restart",
        "worker done",
    ] {
        assert!(
            commands.iter().any(|words| words.join(" ") == must),
            "{must} not in the usage: {commands:?}"
        );
    }
    assert!(commands.len() > 100, "{commands:?}");
    for (i, words) in commands.iter().enumerate() {
        // -h on every fourth: each spawn costs a few hundred ms.
        for help in ["--help", "-h"]
            .into_iter()
            .take(1 + usize::from(i % 4 == 0))
        {
            let mut args: Vec<&str> = words.iter().map(String::as_str).collect();
            args.push(help);
            let out = run(&daemon.url, &dir, &args);
            let stdout = text(&out.stdout);
            assert!(out.status.success(), "sambl {args:?}: {out:?}");
            assert!(
                stdout.starts_with("usage:\n")
                    && stdout.contains(&format!("sambl {}", words.join(" "))),
                "sambl {args:?}: {stdout}"
            );
        }
    }
    // Help also wins over flags that would act, wherever it stands, and as
    // a flag's value.
    for args in [
        &["release", "propose", "--repo", "web", "--help"][..],
        &["check", "run", "--commands", "cargo test", "-h"],
        &[
            "plan",
            "land",
            "--run",
            "run-1",
            "--base-sha",
            "a",
            "--plan-sha",
            "b",
            "--help",
        ],
        &[
            "brief", "ask", "--help", "--title", "Ship it?", "--kind", "deploy",
        ],
        &["message", "send", "--to", "user", "--body", "--help"],
        &["daemon", "start", "--help"],
        &["plan", "--help"],
        &["no-such-command", "--help"],
    ] {
        let out = run(&daemon.url, &dir, args);
        assert!(out.status.success(), "sambl {args:?}: {out:?}");
        assert!(
            text(&out.stdout).starts_with("usage:\n") || text(&out.stdout).starts_with("sambl cli"),
            "{args:?}"
        );
    }
    let plan = text(&run(&daemon.url, &dir, &["plan", "-h"]).stdout);
    assert!(
        plan.contains("sambl plan add")
            && plan.contains("sambl plan land")
            && !plan.contains("sambl brief"),
        "{plan}"
    );
    let land = text(&run(&daemon.url, &dir, &["plan", "land", "--help"]).stdout);
    assert!(
        land.contains("--preview") && !land.contains("sambl plan add"),
        "{land}"
    );
    assert_eq!(
        daemon.requests(),
        Vec::<String>::new(),
        "help reached the daemon"
    );
}

#[test]
fn unknown_flags_are_refused_before_the_daemon() {
    let dir = sambl_natives::scratch::TempGuard::new("help-cli-unknown");
    let daemon = Recorder::start("{}");
    for (args, flag) in [
        (
            &[
                "workspace",
                "knowledge",
                "propose",
                "--section",
                "test",
                "--title",
                "t",
                "--body",
                "b",
                "--reason",
                "r",
                "--dry-run",
            ][..],
            "--dry-run",
        ),
        (
            &[
                "plan",
                "add",
                "--run",
                "run-1",
                "--kind",
                "implementor",
                "--title",
                "t",
                "--bogus",
            ],
            "--bogus",
        ),
        (&["release", "propose", "--bogus"], "--bogus"),
        (
            &["check", "run", "--level", "affected", "--bogus", "x"],
            "--bogus",
        ),
        (
            &[
                "message",
                "send",
                "--to",
                "user",
                "--body",
                "hi",
                "--subjekt",
                "x",
            ],
            "--subjekt",
        ),
        (
            &["plan", "resume", "--run", "run-1", "--stop-workers"],
            "--stop-workers",
        ),
        (
            &["plan", "preview", "--run", "run-1", "--base-sha", "a"],
            "--base-sha",
        ),
        (&["snapshot", "--trace", "t"], "--trace"),
    ] {
        let out = run(&daemon.url, &dir, args);
        let stderr = text(&out.stderr);
        assert!(!out.status.success(), "sambl {args:?} was not refused");
        assert!(
            stderr.contains(&format!("unknown flag '{flag}'")),
            "sambl {args:?}: {stderr}"
        );
        assert!(stderr.contains("usage:"), "sambl {args:?}: {stderr}");
    }
    let equals = run(&daemon.url, &dir, &["plan", "status", "--run=run-1"]);
    assert!(!equals.status.success());
    assert!(
        text(&equals.stderr).contains("write '--run run-1'"),
        "{equals:?}"
    );
    // A flag's value may start with `-` or look like a flag.
    let edit = run(
        &daemon.url,
        &dir,
        &["plan", "edit", "--run", "run-1", "--kind", "x"],
    );
    assert!(text(&edit.stderr).contains("needs --stage"), "{edit:?}");
    assert_eq!(
        daemon.requests(),
        Vec::<String>::new(),
        "a refused command reached the daemon"
    );
}

/// A landing preview of one repo whose base is at `aaaa1111...` and plan
/// tip at `bbbb2222...`.
const PREVIEW: &str = r#"{"id":1,"result":{"run_id":"run-1","repos":[{"repo":"","base_branch":"main","plan_branch":"sambl/plan/run-1","base_sha":"aaaa1111aaaa1111","plan_sha":"bbbb2222bbbb2222","commits":[],"files":[],"blocking":[],"push_triggers":[],"pending_migrations":[],"warnings":[]}],"confirmation":"Landing is local."}}"#;

#[test]
fn plan_land_preview_never_lands() {
    let dir = sambl_natives::scratch::TempGuard::new("help-cli-land");
    let daemon = Recorder::start(PREVIEW);
    let matching = run(
        &daemon.url,
        &dir,
        &[
            "plan",
            "land",
            "--run",
            "run-1",
            "--preview",
            "--base-sha",
            "aaaa1111",
            "--plan-sha",
            "bbbb2222",
        ],
    );
    assert!(matching.status.success(), "{matching:?}");
    let out = text(&matching.stdout);
    assert!(
        out.contains("match the preview") && out.contains("nothing landed"),
        "{out}"
    );

    let stale = run(
        &daemon.url,
        &dir,
        &[
            "plan",
            "land",
            "--run",
            "run-1",
            "--preview",
            "--base-sha",
            "cccc3333",
            "--plan-sha",
            "bbbb2222",
            "--repo",
            "",
        ],
    );
    assert!(!stale.status.success(), "{stale:?}");
    assert!(
        text(&stale.stdout).contains("does not match the preview"),
        "{stale:?}"
    );

    let bare = run(
        &daemon.url,
        &dir,
        &["plan", "land", "--run", "run-1", "--preview"],
    );
    assert!(bare.status.success(), "{bare:?}");

    let requests: Vec<String> = daemon
        .requests()
        .into_iter()
        .filter(|request| request.starts_with("POST /cmd"))
        .collect();
    assert_eq!(requests.len(), 3, "{requests:?}");
    for request in &requests {
        assert!(request.contains("run-land-preview"), "{request}");
        assert!(!request.contains("\"run-land\""), "landed: {request}");
    }
}

/// One test at a time with a live daemon in this process (see plan_cli.rs).
fn serial() -> std::sync::MutexGuard<'static, ()> {
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn spec_file_and_body_file_reach_the_daemon() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("help-cli-files");
    let root = base.join("ws");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "files".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    // Manual start: nothing dispatches a worker for the added stage.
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
    let user = |args: &[&str]| {
        let mut cmd = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
        cmd.args(args)
            .current_dir(&root)
            .env("SAMBL_DAEMON_URL", &url)
            .env_remove("SAMBL_RUN_ID")
            .env_remove("SAMBL_AGENT_ID")
            .env_remove("SAMBL_ATTEMPT_ID")
            .env_remove("SAMBL_ROLE_ID")
            .env_remove("SAMBL_WORKSPACE_ID")
            .stdin(Stdio::null());
        cmd.output().expect("invoke sambl")
    };

    let spec = "Spec from a file: --not-a-flag, \"quotes\", Rätt\nsecond line\n";
    let spec_path = base.join("spec.md");
    // With a BOM, as Windows editors write it: the BOM is not part of the spec.
    std::fs::write(&spec_path, format!("\u{feff}{spec}")).unwrap();
    let spec_path = spec_path.to_string_lossy().into_owned();
    let added = user(&[
        "plan",
        "add",
        "--run",
        "run-1",
        "--kind",
        "implementor",
        "--title",
        "From file",
        "--spec-file",
        &spec_path,
        "--proposed",
    ]);
    assert!(added.status.success(), "{added:?}");
    let both = user(&[
        "plan",
        "add",
        "--run",
        "run-1",
        "--kind",
        "implementor",
        "--title",
        "Both",
        "--spec",
        "x",
        "--spec-file",
        &spec_path,
    ]);
    assert!(!both.status.success());
    assert!(text(&both.stderr).contains("not both"), "{both:?}");
    let listed: serde_json::Value =
        serde_json::from_slice(&user(&["plan", "list", "--json"]).stdout).unwrap();
    let stages: Vec<&serde_json::Value> = listed
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|plan| plan["stages"].as_array().unwrap())
        .collect();
    assert_eq!(stages.len(), 1, "{listed}");
    assert_eq!(stages[0]["spec"], spec, "{listed}");
    let stage_id = stages[0]["id"].as_str().unwrap().to_string();

    let edited_spec = base.join("edited.md");
    std::fs::write(&edited_spec, "Edited from a file\n").unwrap();
    let edited = user(&[
        "plan",
        "edit",
        "--run",
        "run-1",
        "--stage",
        &stage_id,
        "--spec-file",
        &edited_spec.to_string_lossy(),
    ]);
    assert!(edited.status.success(), "{edited:?}");
    let listed: serde_json::Value =
        serde_json::from_slice(&user(&["plan", "list", "--json"]).stdout).unwrap();
    assert_eq!(
        listed[0]["stages"][0]["spec"], "Edited from a file\n",
        "{listed}"
    );

    let body = "Run `pnpm dev` first.\n- then --open the page\n";
    let body_path = base.join("body.md");
    std::fs::write(&body_path, body).unwrap();
    let body_path = body_path.to_string_lossy().into_owned();
    let proposed = user(&[
        "workspace",
        "knowledge",
        "propose",
        "--run",
        "run-1",
        "--section",
        "run",
        "--title",
        "Dev server",
        "--body-file",
        &body_path,
        "--path",
        "package.json",
        "--reason",
        "found it",
    ]);
    assert!(proposed.status.success(), "{proposed:?}");
    let both = user(&[
        "workspace",
        "knowledge",
        "propose",
        "--run",
        "run-1",
        "--section",
        "run",
        "--title",
        "Twice",
        "--body",
        "x",
        "--body-file",
        &body_path,
        "--path",
        "package.json",
        "--reason",
        "r",
    ]);
    assert!(!both.status.success());
    assert!(text(&both.stderr).contains("not both"), "{both:?}");
    let pending: serde_json::Value = serde_json::from_slice(
        &user(&["workspace", "knowledge", "show", "--pending", "--json"]).stdout,
    )
    .unwrap();
    let pending = pending.as_array().unwrap();
    assert_eq!(pending.len(), 1, "{pending:?}");
    // The daemon trims a body's ends.
    assert_eq!(pending[0]["body"], body.trim_end(), "{pending:?}");
}
