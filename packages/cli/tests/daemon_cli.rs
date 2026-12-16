//! `sambl daemon start|status|log|stop` against a scratch data dir and a
//! port of its own, never the live daemon on :4499. The start tests run the
//! `sambld` that `sambl_test_fakes::sambld` builds into this test's target
//! dir (they used to skip silently when it was not built).
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

/// A scratch data dir, project folder and port, removed on drop.
struct Scratch {
    root: sambl_natives::scratch::TempGuard,
    port: u16,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let root = sambl_natives::scratch::TempGuard::new(&format!("daemon-cli-{name}"));
        std::fs::create_dir_all(root.join("project")).unwrap();
        let port = sambl_test_fakes::free_port();
        Self { root, port }
    }
    fn project(&self) -> String {
        self.root.join("project").to_string_lossy().into_owned()
    }
    fn log(&self) -> PathBuf {
        self.root.join("data").join("logs").join(format!(
            "sambld-{}.log",
            sambl_natives::project_key(&self.project())
        ))
    }
    fn run(&self, args: &[&str], env: &[(&str, &str)]) -> Output {
        self.command(args, env).output().expect("invoke sambl")
    }
    fn command(&self, args: &[&str], env: &[(&str, &str)]) -> Command {
        let mut cmd = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
        cmd.args(args);
        // stop and ui-url find the daemon by its URL alone: no --project.
        if !matches!(args, ["daemon", "stop" | "ui-url"]) {
            cmd.args(["--project", &self.project()]);
        }
        cmd.env("SAMBL_DATA_DIR", self.root.join("data"))
            .env(
                "SAMBL_DAEMON_URL",
                format!("http://127.0.0.1:{}", self.port),
            )
            .env_remove("SAMBL_RUN_ID")
            .env_remove("SAMBL_AGENT_ID")
            .env_remove("SAMBL_ATTEMPT_ID")
            .env_remove("SAMBL_SESSION_ID")
            .env_remove("SAMBLD_DEBUG_PANIC");
        cmd.env("SAMBLD_BIN", sambl_test_fakes::sambld());
        for (key, value) in env {
            cmd.env(key, value);
        }
        cmd
    }
    fn ok(&self, args: &[&str]) -> String {
        let out = self.run(args, &[]);
        assert!(
            out.status.success(),
            "sambl {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // A test that failed midway may have left its daemon running.
        let _ = self.run(&["daemon", "stop"], &[]);
        // The root guard removes the folder after this.
    }
}

fn read(path: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned()
}

#[test]
fn log_and_status_read_the_log_under_the_data_dir() {
    let scratch = Scratch::new("read");
    let missing = scratch.run(&["daemon", "log"], &[]);
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("no daemon log at"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );

    let log = scratch.log();
    std::fs::create_dir_all(log.parent().unwrap()).unwrap();
    std::fs::write(
        &log,
        "t0 sambld: start pid=1 port=1\nt1 sambld: shutdown pid=1 reason=x\nt2 sambld: start pid=2 port=2\nt3 serving\n",
    )
    .unwrap();
    assert_eq!(
        scratch.ok(&["daemon", "log", "--lines", "2"]),
        "t2 sambld: start pid=2 port=2\nt3 serving\n"
    );
    assert_eq!(scratch.ok(&["daemon", "log"]).lines().count(), 4);

    let status = scratch.ok(&["daemon", "status"]);
    assert!(status.contains(&log.display().to_string()), "{status}");
    assert!(status.contains(" down"), "{status}");
    assert!(status.contains("pid=2"), "{status}");
    assert!(status.contains("ended abruptly"), "{status}");

    let json: serde_json::Value =
        serde_json::from_str(&scratch.ok(&["daemon", "status", "--json"])).unwrap();
    assert_eq!(json["up"], false);
    assert_eq!(json["log"], log.display().to_string());
    assert_eq!(json["ended_abruptly"], true);
    assert!(json["last_end"].is_null());
}

#[test]
fn start_logs_in_the_background_and_stop_ends_it_cleanly() {
    let scratch = Scratch::new("start");
    let started = scratch.ok(&["daemon", "start"]);
    assert!(
        started.contains(&format!("127.0.0.1:{} up", scratch.port)),
        "{started}"
    );
    assert!(
        started.contains(&scratch.log().display().to_string()),
        "{started}"
    );
    assert!(started.contains("(still running)"), "{started}");
    let log = read(&scratch.log());
    assert!(log.contains("sambld: start "), "{log}");
    assert!(log.contains(&format!("port={}", scratch.port)), "{log}");
    // Started under a supervisor, which shares the log.
    assert!(log.contains("sambld: supervisor start pid="), "{log}");

    let stopped = scratch.ok(&["daemon", "stop"]);
    assert!(stopped.contains("stopped"), "{stopped}");
    let status = scratch.ok(&["daemon", "status"]);
    assert!(status.contains(" down"), "{status}");
    assert!(status.contains("sambld: shutdown "), "{status}");
    assert!(scratch
        .ok(&["daemon", "log"])
        .contains("requested over http"));
    // The supervisor ends with the daemon instead of restarting it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !read(&scratch.log()).contains("stopped cleanly") {
        assert!(
            std::time::Instant::now() < deadline,
            "{}",
            read(&scratch.log())
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    let status = scratch.ok(&["daemon", "status"]);
    assert!(status.contains("supervisor  "), "{status}");
    assert!(status.contains("not restarting"), "{status}");
}

/// The daemon creates its API token in the data dir before it serves; the
/// CLI sends it from there (or `SAMBL_DAEMON_TOKEN`), and a wrong one gets a
/// clear refusal instead of a second daemon or a bare parse error.
#[test]
fn the_api_token_in_the_data_dir_guards_the_daemon() {
    let scratch = Scratch::new("token");
    scratch.ok(&["daemon", "start"]);
    let token = sambl_natives::token::read(&scratch.root.join("data"))
        .unwrap()
        .expect("the daemon created its token");
    let status = scratch.ok(&["daemon", "status"]);
    assert!(
        status.contains(&format!(
            "protocol    {0} (this CLI {0})",
            sambl_wire::PROTOCOL_VERSION
        )),
        "{status}"
    );
    // The CLI reads the token from the data dir...
    let snap = scratch.ok(&["snapshot", "--json"]);
    assert!(snap.contains("\"cursor\""), "{snap}");
    // ...or takes it from the environment, as panes do.
    let out = scratch.run(&["snapshot", "--json"], &[("SAMBL_DAEMON_TOKEN", &token)]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    for args in [&["snapshot", "--json"][..], &["daemon", "stop"][..]] {
        let out = scratch.run(args, &[("SAMBL_DAEMON_TOKEN", "wrong")]);
        assert!(!out.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("refused this CLI: wrong API token"),
            "{args:?}: {stderr}"
        );
    }
    // `start` with a wrong token finds the daemon up instead of starting
    // a second one.
    let out = scratch.run(&["daemon", "start"], &[("SAMBL_DAEMON_TOKEN", "wrong")]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let url = scratch.ok(&["daemon", "ui-url"]);
    assert_eq!(
        url.trim(),
        format!(
            "http://localhost:5199/?daemon=http://127.0.0.1:{}&token={token}",
            scratch.port
        )
    );
    assert!(scratch.ok(&["daemon", "stop"]).contains("stopped"));
}

/// A worker's report survives a daemon restart: `sambl worker` keeps
/// retrying a refused connection instead of failing at once.
#[test]
fn worker_commands_retry_while_the_daemon_is_down() {
    use std::io::{BufRead, Read, Write};
    let scratch = Scratch::new("retry");
    let port = scratch.port;
    // Nothing listens yet; the "daemon" comes back once the CLI says it
    // retries (no fixed delay a loaded machine could outlast).
    let (retrying, retried) = std::sync::mpsc::channel::<()>();
    let server = std::thread::spawn(move || {
        retried
            .recv_timeout(std::time::Duration::from_secs(60))
            .expect("the CLI never said it retries");
        let listener = TcpListener::bind(("127.0.0.1", port)).unwrap();
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        let mut chunk = [0u8; 4096];
        while !String::from_utf8_lossy(&request).contains("worker-heartbeat") {
            let n = conn.read(&mut chunk).unwrap();
            assert!(n > 0, "request ended early");
            request.extend_from_slice(&chunk[..n]);
        }
        let body = r#"{"jsonrpc":"2.0","id":1,"result":{"seqs":[7]}}"#;
        write!(
            conn,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .unwrap();
        String::from_utf8_lossy(&request).into_owned()
    });
    let ids = [
        ("SAMBL_RUN_ID", "run-1"),
        ("SAMBL_ATTEMPT_ID", "attempt-1"),
        ("SAMBL_AGENT_ID", "agent-1"),
    ];
    let mut child = scratch
        .command(&["worker", "heartbeat"], &ids)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("invoke sambl");
    let stderr = std::io::BufReader::new(child.stderr.take().unwrap());
    let reader = std::thread::spawn(move || {
        let mut err = String::new();
        for line in stderr.lines().map_while(Result::ok) {
            if line.contains("retrying for up to 90 s") {
                let _ = retrying.send(());
            }
            err.push_str(&line);
            err.push('\n');
        }
        err
    });
    let out = child.wait_with_output().expect("wait for sambl");
    let err = reader.join().unwrap();
    assert!(out.status.success(), "{err}");
    assert!(err.contains("retrying for up to 90 s"), "{err}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("7"));
    assert!(server.join().unwrap().contains("attempt-1"));

    // Outside a pane a refused connection still fails at once.
    let started = std::time::Instant::now();
    let out = scratch.run(
        &[
            "worker",
            "heartbeat",
            "--run",
            "r",
            "--attempt",
            "a",
            "--agent",
            "g",
        ],
        &[],
    );
    assert!(!out.status.success());
    assert!(started.elapsed() < std::time::Duration::from_secs(5));
}

#[test]
fn a_daemon_that_panics_on_start_leaves_the_panic_in_the_log() {
    let scratch = Scratch::new("panic");
    // Inherited by the daemon `start` spawns; debug builds only. The short
    // backoff lets the supervisor give up soon after `start` stops waiting.
    let out = scratch.run(
        &["daemon", "start"],
        &[
            ("SAMBLD_DEBUG_PANIC", "cli crash"),
            ("SAMBLD_SUPERVISE_BACKOFF_MS", "10"),
        ],
    );
    assert!(!out.status.success());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(err.contains("did not come up"), "{err}");
    assert!(
        err.contains("SAMBLD_DEBUG_PANIC: cli crash"),
        "the tail is shown: {err}"
    );
    // `start` fails at the first crash; the supervisor goes on until it
    // gives up.
    wait_for_give_up(&scratch);

    let log = scratch.ok(&["daemon", "log", "--lines", "400"]);
    assert!(log.contains("sambld: panic "), "{log}");
    assert!(log.contains("thread 'main'"), "{log}");
    assert!(log.contains("backtrace:"), "{log}");
    let status = scratch.ok(&["daemon", "status"]);
    assert!(status.contains("last end    "), "{status}");
    assert!(status.contains("sambld: panic "), "{status}");
}

/// Wait until the supervisor gave up, so no restart outlives the test.
fn wait_for_give_up(scratch: &Scratch) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while !read(&scratch.log()).contains("Giving up: 5 crashes") {
        assert!(
            std::time::Instant::now() < deadline,
            "the supervisor never gave up: {}",
            read(&scratch.log())
        );
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// A daemon that crashes after its bind takes connections it never
/// answers until it exits. `start` must not take that for a busy daemon
/// that is up: it fails as soon as the supervisor reports the crash, with
/// the panic from the log, instead of claiming success or waiting out the
/// restarts. The panic keeps its listener bound, as a release build does.
#[test]
fn a_daemon_that_crashes_after_binding_fails_start_promptly() {
    let scratch = Scratch::new("bound-crash");
    let out = scratch.run(
        &["daemon", "start"],
        &[
            ("SAMBLD_DEBUG_PANIC", "bound crash"),
            ("SAMBLD_DEBUG_PANIC_HOLD_MS", "1500"),
            ("SAMBLD_SUPERVISE_BACKOFF_MS", "10"),
        ],
    );
    let log_at_exit = read(&scratch.log());
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "start claimed success: {}{err}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(err.contains("did not come up"), "{err}");
    assert!(err.contains("exited while starting"), "{err}");
    assert!(
        err.contains("SAMBLD_DEBUG_PANIC: bound crash"),
        "the panic is shown: {err}"
    );
    // After the first crash, not once the supervisor gave up.
    assert!(!log_at_exit.contains("Giving up"), "{log_at_exit}");
    wait_for_give_up(&scratch);
}

/// A port that takes connections but does not answer `/health` is a busy
/// daemon, and up, while the daemon process (the journal lock's owner)
/// runs: `start` starts no second one and `status` says so. With no such
/// process it is not a daemon: `start` starts one, which cannot bind, and
/// fails with that reason.
#[test]
fn a_silent_port_is_a_busy_daemon_only_while_the_daemon_process_runs() {
    let scratch = Scratch::new("busy");
    // Never accepted: the backlog takes the connections, nobody answers.
    let listener = TcpListener::bind(("127.0.0.1", scratch.port)).unwrap();
    let journals = scratch.root.join("data").join("journals");
    let lock = sambl_natives::lock::LockFile::acquire(&journals).unwrap();
    let started = scratch.ok(&["daemon", "start"]);
    assert!(
        started.contains(&format!("127.0.0.1:{} up, busy", scratch.port)),
        "{started}"
    );
    assert!(
        started.contains(&format!("daemon pid {} runs", std::process::id())),
        "{started}"
    );
    let log = std::fs::read_to_string(scratch.log()).unwrap_or_default();
    assert!(!log.contains("supervisor start"), "no second daemon: {log}");
    let json: serde_json::Value =
        serde_json::from_str(&scratch.ok(&["daemon", "status", "--json"])).unwrap();
    assert_eq!(json["up"], true, "{json}");
    assert_eq!(json["busy"], true, "{json}");

    drop(lock);
    let out = scratch.run(
        &["daemon", "start"],
        &[("SAMBLD_SUPERVISE_BACKOFF_MS", "10")],
    );
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        !out.status.success(),
        "start took the silent port for a daemon: {}{err}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(err.contains("exited while starting"), "{err}");
    assert!(err.contains("http bind"), "{err}");
    wait_for_give_up(&scratch);
    drop(listener);
}

#[test]
fn stop_refuses_inside_a_pane() {
    let scratch = Scratch::new("pane");
    let out = scratch.run(&["daemon", "stop"], &[("SAMBL_AGENT_ID", "agent-1")]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("inside a Sambl pane"));
}

/// `sambl daemon autostart` writes, shows and removes its sign-in entry,
/// here under a scratch key (`sambl_test_fakes::isolate` never lets a test
/// reach the real `Run` key either). Private build only (build.rs).
#[cfg(all(windows, sambl_autostart))]
#[test]
fn autostart_on_status_off_round_trip() {
    let scratch = Scratch::new("autostart");
    let key = format!(r"Software\SamblTest\cli-autostart-{}", std::process::id());
    let run = |verb: &str| {
        let out = scratch.run(
            &["daemon", "autostart", verb],
            &[("SAMBL_AUTOSTART_KEY", key.as_str())],
        );
        assert!(
            out.status.success(),
            "autostart {verb}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    };
    assert!(run("status").starts_with("autostart off"));
    let on = run("on");
    assert!(
        on.starts_with("autostart on: at sign-in Windows runs "),
        "{on}"
    );
    assert!(on.contains(" daemon start --project "), "{on}");
    let name = sambl_natives::autostart::value_name(&scratch.project());
    let stored = sambl_natives::autostart::get(&key, &name)
        .unwrap()
        .expect("entry written");
    assert!(stored.contains("sambl"), "{stored}");
    assert!(
        stored.ends_with(&format!(" daemon start --project {}", scratch.project()))
            || stored.contains(" daemon start --project \""),
        "{stored}"
    );
    assert!(run("status").starts_with(&format!("autostart on: at sign-in Windows runs {stored}")));
    assert!(run("off").starts_with("autostart off"));
    assert_eq!(sambl_natives::autostart::get(&key, &name).unwrap(), None);
    assert!(run("off").contains("it was not on"));
    sambl_natives::autostart::remove_key(&key).unwrap();
}
