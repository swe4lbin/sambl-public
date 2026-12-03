//! A background `sambld serve-http`, started the way `sambl` starts it
//! (`daemon_log::spawn_detached`), against its own data dir and port: its
//! start, panic and shutdown lines land in the daemon log.
use sambl_natives::daemon_log::{
    last_lifecycle, previous_path, spawn_detached, LOG_CAP, PANIC_MARKER, SHUTDOWN_MARKER,
    START_MARKER,
};
use sambl_natives::scratch::TempGuard;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus};
use std::time::{Duration, Instant};

/// The API token every scratch data dir holds.
const TOKEN: &str = "scratch-token";

/// A scratch data dir and project folder, removed on drop.
struct Scratch {
    root: TempGuard,
}

impl Scratch {
    fn new(name: &str) -> Self {
        let root = TempGuard::unique(&format!("daemon-log-test-{name}"));
        std::fs::create_dir_all(root.join("project")).unwrap();
        // The daemon takes the API token it finds in its data dir;
        // `request` sends it.
        std::fs::create_dir_all(root.join("data")).unwrap();
        std::fs::write(sambl_natives::token::token_path(&root.join("data")), TOKEN).unwrap();
        Self { root }
    }
    fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    fn project(&self) -> String {
        self.root.join("project").to_string_lossy().into_owned()
    }
    /// `daemon_log::log_path` under this data dir, without setting
    /// `SAMBL_DATA_DIR` in the (shared) test process.
    fn log(&self) -> PathBuf {
        self.data().join("logs").join(format!(
            "sambld-{}.log",
            sambl_natives::project_key(&self.project())
        ))
    }
}

/// Kills the test daemon if the test fails before it ends on its own, and
/// fails the test if anything it started outlives it.
struct Daemon(Child, #[allow(dead_code)] sambl_test_fakes::TestProcesses);

impl Drop for Daemon {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

impl Daemon {
    fn wait(&mut self, within: Duration) -> ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(Instant::now() < deadline, "sambld did not exit");
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// An ephemeral port, never the live daemon's.
fn free_port() -> u16 {
    let port = TcpListener::bind("127.0.0.1:0")
        .unwrap()
        .local_addr()
        .unwrap()
        .port();
    assert_ne!(port, 4499, "never the live daemon's port");
    port
}

fn start(scratch: &Scratch, port: u16, extra_env: &[(&str, &str)]) -> Daemon {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sambld"));
    cmd.args(["serve-http", "--project", &scratch.project(), "--port"])
        .arg(port.to_string())
        .env("SAMBL_DATA_DIR", scratch.data())
        .env_remove("SAMBL_DAEMON_URL")
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .env_remove("SAMBL_SESSION_ID")
        .env_remove("SAMBLD_DEBUG_PANIC")
        // The backtrace must not depend on it.
        .env_remove("RUST_BACKTRACE")
        .env_remove("RUST_LOG");
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    sambl_test_fakes::isolate(&mut cmd);
    let processes = sambl_test_fakes::TestProcesses::new();
    let child = spawn_detached(&mut cmd, &scratch.log()).expect("spawn sambld");
    processes.adopt(&child);
    Daemon(child, processes)
}

fn request(port: u16, head: &str) -> Option<String> {
    let mut s = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().unwrap(),
        Duration::from_millis(300),
    )
    .ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    s.write_all(
        format!(
            "{head} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {TOKEN}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )
    .ok()?;
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    Some(out)
}

fn read(path: &Path) -> String {
    String::from_utf8_lossy(&std::fs::read(path).unwrap()).into_owned()
}

#[test]
fn a_panic_reaches_the_background_log_with_thread_and_backtrace() {
    let scratch = Scratch::new("panic");
    let port = free_port();
    let mut daemon = start(&scratch, port, &[("SAMBLD_DEBUG_PANIC", "test-only crash")]);
    let status = daemon.wait(Duration::from_secs(60));
    assert!(!status.success(), "the debug panic ends the process");

    let log = read(&scratch.log());
    let start = log
        .find(START_MARKER)
        .unwrap_or_else(|| panic!("start line: {log}"));
    assert!(log.contains(&format!("port={port}")), "{log}");
    assert!(log.contains("commit="), "{log}");
    let panic_at = log
        .find(PANIC_MARKER)
        .unwrap_or_else(|| panic!("panic line: {log}"));
    assert!(start < panic_at, "{log}");
    let entry = &log[panic_at..];
    assert!(
        entry.contains("SAMBLD_DEBUG_PANIC: test-only crash"),
        "{log}"
    );
    assert!(entry.contains("thread 'main'"), "{log}");
    assert!(entry.contains("backtrace:"), "{log}");
    assert!(
        entry.contains("debug_panic"),
        "a captured backtrace names the panicking frame without RUST_BACKTRACE: {log}"
    );
    assert!(!log.contains(SHUTDOWN_MARKER), "{log}");
    let (_, end) = last_lifecycle(&scratch.log()).unwrap();
    assert!(end.unwrap().contains(PANIC_MARKER));
}

#[test]
fn a_clean_stop_is_logged_after_an_oversized_log_is_rotated() {
    let scratch = Scratch::new("stop");
    let log_path = scratch.log();
    std::fs::create_dir_all(log_path.parent().unwrap()).unwrap();
    std::fs::write(&log_path, vec![b'x'; (LOG_CAP + 1) as usize]).unwrap();

    let port = free_port();
    let mut daemon = start(&scratch, port, &[]);
    let deadline = Instant::now() + Duration::from_secs(60);
    while !request(port, "GET /snapshot").is_some_and(|out| out.contains("\"cursor\"")) {
        assert!(
            Instant::now() < deadline,
            "daemon never served: {}",
            read(&log_path)
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    // The oversized log moved aside when the daemon was started.
    assert_eq!(
        std::fs::metadata(previous_path(&log_path)).unwrap().len(),
        LOG_CAP + 1
    );
    let (_, end) = last_lifecycle(&log_path).unwrap();
    assert_eq!(end, None, "running: a start line without an end");

    let out = request(port, "POST /shutdown").unwrap_or_default();
    assert!(out.contains("200 OK"), "{out}");
    assert!(daemon.wait(Duration::from_secs(30)).success());

    let log = read(&log_path);
    assert!(!log.starts_with('x'), "fresh file after rotation: {log}");
    assert!(log.contains(&format!("port={port}")), "{log}");
    let (start, end) = last_lifecycle(&log_path).unwrap();
    assert!(start.contains(&format!("pid={}", daemon.0.id())), "{start}");
    let end = end.unwrap_or_else(|| panic!("shutdown line: {log}"));
    assert!(end.contains(SHUTDOWN_MARKER), "{end}");
    assert!(end.contains("requested over http"), "{end}");
    assert!(!log.contains(PANIC_MARKER), "{log}");
}
