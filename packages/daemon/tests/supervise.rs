//! `sambld supervise`, started the way `sambl` starts it
//! (`daemon_log::spawn_detached`), against its own data dir and an
//! ephemeral port, never the live daemon on :4499: a killed daemon comes
//! back with its journal, a clean stop stays stopped, a crash loop gives up,
//! and a second supervisor for the same project and port steps aside.
use sambl_natives::daemon_log::{spawn_detached, PANIC_MARKER, SUPERVISOR_MARKER};
use sambl_natives::scratch::TempGuard;
use std::io::{Read, Write};
use std::net::TcpStream;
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
        let root = TempGuard::unique(&format!("daemon-supervise-{name}"));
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
    fn log(&self) -> PathBuf {
        self.data().join("logs").join(format!(
            "sambld-{}.log",
            sambl_natives::project_key(&self.project())
        ))
    }
    /// The serving daemon's pid, from its single-instance lock.
    fn daemon_pid(&self) -> Option<u32> {
        std::fs::read_to_string(self.data().join("journals").join("daemon.lock"))
            .ok()?
            .trim()
            .parse()
            .ok()
    }
}

/// The supervisor; dropping it kills it and its daemon if the test failed
/// first, and fails the test if anything it started outlives it.
struct Supervisor(Child, #[allow(dead_code)] sambl_test_fakes::TestProcesses);

impl Drop for Supervisor {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

impl Supervisor {
    fn wait(&mut self, within: Duration, log: &Path) -> ExitStatus {
        let deadline = Instant::now() + within;
        loop {
            if let Some(status) = self.0.try_wait().unwrap() {
                return status;
            }
            assert!(
                Instant::now() < deadline,
                "supervisor did not exit: {}",
                read(log)
            );
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// A port of its own, never the live daemon's.
fn free_port() -> u16 {
    sambl_test_fakes::free_port()
}

fn command(scratch: &Scratch, port: u16, extra_env: &[(&str, &str)]) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sambld"));
    cmd.args(["supervise", "--project", &scratch.project(), "--port"])
        .arg(port.to_string())
        .env("SAMBL_DATA_DIR", scratch.data())
        .env_remove("SAMBL_DAEMON_URL")
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .env_remove("SAMBL_SESSION_ID")
        .env_remove("SAMBLD_DEBUG_PANIC")
        .env_remove("SAMBLD_RESTART_INFO")
        .env_remove("SAMBLD_SUPERVISE_BACKOFF_MS")
        .env_remove("SAMBLD_SUPERVISE_PROBE_MS")
        .env_remove("SAMBLD_DEBUG_HANG")
        .env_remove("RUST_LOG");
    for (key, value) in extra_env {
        cmd.env(key, value);
    }
    sambl_test_fakes::isolate(&mut cmd);
    cmd
}

fn start(scratch: &Scratch, port: u16, extra_env: &[(&str, &str)]) -> Supervisor {
    let mut cmd = command(scratch, port, extra_env);
    // The daemon children join the job too: they start after the adoption.
    let processes = sambl_test_fakes::TestProcesses::new();
    let child = spawn_detached(&mut cmd, &scratch.log()).expect("spawn sambld supervise");
    processes.adopt(&child);
    Supervisor(child, processes)
}

fn request(port: u16, head: &str, body: &str) -> Option<String> {
    let mut s = TcpStream::connect_timeout(
        &format!("127.0.0.1:{port}").parse().unwrap(),
        Duration::from_millis(300),
    )
    .ok()?;
    s.set_read_timeout(Some(Duration::from_secs(5))).ok();
    s.write_all(
        format!(
            "{head} HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        )
        .as_bytes(),
    )
    .ok()?;
    let mut out = String::new();
    let _ = s.read_to_string(&mut out);
    Some(out)
}

fn snapshot(port: u16) -> Option<serde_json::Value> {
    let out = request(port, "GET /snapshot", "")?;
    let body = out.split_once("\r\n\r\n")?.1;
    serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .filter(|snap| snap.get("cursor").is_some())
}

fn wait_serving(port: u16, within: Duration, log: &Path) -> serde_json::Value {
    let deadline = Instant::now() + within;
    loop {
        if let Some(snap) = snapshot(port) {
            return snap;
        }
        assert!(
            Instant::now() < deadline,
            "daemon never served: {}",
            read(log)
        );
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn read(path: &Path) -> String {
    std::fs::read(path)
        .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
        .unwrap_or_default()
}

fn supervisor_lines(log: &str) -> Vec<&str> {
    log.lines()
        .filter(|line| line.contains(SUPERVISOR_MARKER))
        .collect()
}

/// Kill the daemon the way a crash ends it: no shutdown path runs.
fn kill_hard(pid: u32) {
    #[cfg(windows)]
    sambl_natives::kill::kill_tree(pid).expect("terminate the daemon");
    #[cfg(unix)]
    assert!(Command::new("kill")
        .args(["-9", &pid.to_string()])
        .status()
        .unwrap()
        .success());
}

#[test]
fn a_killed_daemon_comes_back_with_its_journal_and_an_attention_item() {
    let scratch = Scratch::new("restart");
    let port = free_port();
    let log = scratch.log();
    let mut supervisor = start(&scratch, port, &[]);
    wait_serving(port, Duration::from_secs(60), &log);

    let frame = serde_json::json!({
        "jsonrpc": "2.0", "id": 1, "method": "cmd", "trace_id": "t-supervise",
        "params": {"kind": "run-create", "name": "survives", "root": scratch.project()},
    })
    .to_string();
    let out = request(port, "POST /cmd", &frame).unwrap_or_default();
    assert!(out.contains(r#""seqs":["#), "run-create: {out}");
    let before = snapshot(port).unwrap();
    let run_id = before["runs"][0]["id"].as_str().unwrap().to_string();

    let pid = scratch.daemon_pid().expect("daemon lock pid");
    kill_hard(pid);
    let killed = Instant::now();
    let deadline = killed + Duration::from_secs(30);
    let after = loop {
        if scratch.daemon_pid().is_some_and(|now| now != pid) {
            if let Some(snap) = snapshot(port) {
                break snap;
            }
        }
        assert!(Instant::now() < deadline, "no restart: {}", read(&log));
        std::thread::sleep(Duration::from_millis(100));
    };
    // 1 s backoff plus a debug daemon's start.
    assert!(
        killed.elapsed() < Duration::from_secs(15),
        "restart took {:?}",
        killed.elapsed()
    );
    assert!(
        supervisor.0.try_wait().unwrap().is_none(),
        "supervisor stays"
    );

    // The journal came through: same run, nothing lost.
    let runs = after["runs"].as_array().unwrap();
    assert!(
        runs.iter().any(|run| run["id"] == run_id.as_str()),
        "{after}"
    );
    assert!(after["cursor"].as_u64() >= before["cursor"].as_u64());
    let item = after["attention"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "daemon-restarted")
        .unwrap_or_else(|| panic!("daemon-restarted item: {after}"));
    #[cfg(windows)]
    assert_eq!(item["exit_code"], 1, "TerminateProcess exit code: {item}");
    assert_eq!(
        item["log_path"].as_str(),
        Some(log.display().to_string().as_str())
    );
    assert!(
        item["label"].as_str().unwrap().contains("restarted"),
        "{item}"
    );

    let text = read(&log);
    let lines = supervisor_lines(&text);
    assert!(
        lines
            .iter()
            .any(|line| line.contains(&format!("daemon pid={pid} crashed"))
                && line.contains("restarting in 1s")),
        "{text}"
    );

    // Dismissing the item clears it.
    let id = item["id"].as_str().unwrap();
    let frame = serde_json::json!({
        "jsonrpc": "2.0", "id": 2, "method": "cmd", "trace_id": "t-dismiss",
        "params": {"kind": "attention-dismiss", "id": id},
    })
    .to_string();
    let out = request(port, "POST /cmd", &frame).unwrap_or_default();
    assert!(out.contains(r#""seqs":["#), "attention-dismiss: {out}");
    let cleared = snapshot(port).unwrap();
    assert!(
        !cleared["attention"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["kind"] == "daemon-restarted"),
        "{cleared}"
    );

    let out = request(port, "POST /shutdown", "").unwrap_or_default();
    assert!(out.contains("200 OK"), "{out}");
    assert!(supervisor.wait(Duration::from_secs(30), &log).success());
}

#[test]
fn a_clean_stop_ends_the_supervisor_without_a_restart() {
    let scratch = Scratch::new("stop");
    let port = free_port();
    let log = scratch.log();
    let mut supervisor = start(&scratch, port, &[]);
    wait_serving(port, Duration::from_secs(60), &log);

    let out = request(port, "POST /shutdown", "").unwrap_or_default();
    assert!(out.contains("200 OK"), "{out}");
    let status = supervisor.wait(Duration::from_secs(30), &log);
    assert!(status.success(), "{status:?}: {}", read(&log));
    // The supervisor exited, so nothing can bring the daemon back; its
    // log below says it never tried.
    assert!(
        snapshot(port).is_none(),
        "a daemon answers after a clean stop"
    );

    let text = read(&log);
    let lines = supervisor_lines(&text);
    let started = lines.iter().filter(|l| l.ends_with(" started")).count();
    assert_eq!(started, 1, "{text}");
    assert!(lines.last().unwrap().contains("stopped cleanly"), "{text}");
    assert!(!text.contains("crashed"), "{text}");
}

#[test]
fn a_crash_loop_gives_up_after_five_crashes() {
    let scratch = Scratch::new("give-up");
    let port = free_port();
    let log = scratch.log();
    let mut supervisor = start(
        &scratch,
        port,
        &[
            ("SAMBLD_DEBUG_PANIC", "crash loop"),
            ("SAMBLD_SUPERVISE_BACKOFF_MS", "50"),
        ],
    );
    let status = supervisor.wait(Duration::from_secs(120), &log);
    let text = read(&log);
    assert_eq!(status.code(), Some(4), "gave-up exit code: {text}");
    assert_eq!(text.matches(PANIC_MARKER).count(), 5, "{text}");
    let lines = supervisor_lines(&text);
    assert_eq!(
        lines.iter().filter(|l| l.ends_with(" started")).count(),
        5,
        "{text}"
    );
    let last = lines.last().unwrap();
    assert!(
        last.contains("left a daemon-restarted attention item"),
        "{text}"
    );
    let gave_up = lines[lines.len() - 2];
    assert!(
        gave_up.contains("Giving up: 5 crashes within 10m"),
        "{text}"
    );
    assert!(gave_up.contains("sambl daemon start"), "{gave_up}");
    assert!(snapshot(port).is_none());

    // The next daemon tells the user why it was down.
    let mut again = start(&scratch, port, &[]);
    let snap = wait_serving(port, Duration::from_secs(60), &log);
    let item = snap["attention"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "daemon-restarted")
        .unwrap_or_else(|| panic!("give-up item: {snap}"));
    let label = item["label"].as_str().unwrap();
    assert!(label.contains("supervisor gave up"), "{label}");
    assert!(label.contains("after 5 crashes"), "{label}");
    assert_eq!(
        item["log_path"].as_str(),
        Some(log.display().to_string().as_str())
    );
    let out = request(port, "POST /shutdown", "").unwrap_or_default();
    assert!(out.contains("200 OK"), "{out}");
    assert!(again.wait(Duration::from_secs(30), &log).success());
}

/// A daemon that runs but never answers (stuck on its lock) is killed and
/// started again, and the new one says so.
#[test]
fn a_hung_daemon_is_killed_and_restarted() {
    let scratch = Scratch::new("hung");
    let port = free_port();
    let log = scratch.log();
    let marker = scratch.root.join("hang-once");
    std::fs::write(&marker, "").unwrap();
    let marker_env = marker.to_string_lossy().into_owned();
    let mut supervisor = start(
        &scratch,
        port,
        &[
            ("SAMBLD_DEBUG_HANG", marker_env.as_str()),
            // Probe every 200 ms, 500 ms each, 3 misses; 10 s to come up.
            ("SAMBLD_SUPERVISE_PROBE_MS", "200,500,3,10000"),
            ("SAMBLD_SUPERVISE_BACKOFF_MS", "50"),
        ],
    );
    let snap = wait_serving(port, Duration::from_secs(90), &log);
    assert!(!marker.exists(), "the first daemon hung");
    let text = read(&log);
    assert!(text.contains("SAMBLD_DEBUG_HANG: hanging"), "{text}");
    let lines = supervisor_lines(&text);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("gave no answer to 3 health checks in a row")),
        "{text}"
    );
    assert!(
        lines
            .iter()
            .any(|line| line.contains(" hung (no answer to health checks")
                && line.contains("restarting in")),
        "{text}"
    );
    let item = snap["attention"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["kind"] == "daemon-restarted")
        .unwrap_or_else(|| panic!("daemon-restarted item: {snap}"));
    let label = item["label"].as_str().unwrap();
    assert!(label.starts_with("The daemon stopped answering"), "{label}");
    assert!(
        supervisor.0.try_wait().unwrap().is_none(),
        "supervisor stays"
    );

    let out = request(port, "POST /shutdown", "").unwrap_or_default();
    assert!(out.contains("200 OK"), "{out}");
    assert!(supervisor.wait(Duration::from_secs(30), &log).success());
}

/// A daemon whose lock one holder never gives back still answers `/health`
/// (busy, so no kill while it is only slow), then names `daemon-lock`
/// stalled once the holder passed the limit, and the supervisor kills and
/// restarts it: a real deadlock is still caught.
#[test]
fn a_daemon_lock_held_past_its_limit_is_killed_and_restarted() {
    let scratch = Scratch::new("lock-held");
    let port = free_port();
    let log = scratch.log();
    let marker = scratch.root.join("hold-once");
    std::fs::write(&marker, "").unwrap();
    let marker_env = marker.to_string_lossy().into_owned();
    let mut supervisor = start(
        &scratch,
        port,
        &[
            ("SAMBLD_DEBUG_HOLD_LOCK", marker_env.as_str()),
            ("SAMBLD_DEBUG_LOCK_STALE_MS", "4000"),
            // Probe every 200 ms, 4 s each (a busy lock is answered after
            // 2 s), 3 misses; 10 s to come up.
            ("SAMBLD_SUPERVISE_PROBE_MS", "200,4000,3,10000"),
            ("SAMBLD_SUPERVISE_BACKOFF_MS", "50"),
        ],
    );
    let snap = wait_serving(port, Duration::from_secs(90), &log);
    assert!(!marker.exists(), "the first daemon held its lock");
    let text = read(&log);
    assert!(
        text.contains("SAMBLD_DEBUG_HOLD_LOCK: holding the daemon lock"),
        "{text}"
    );
    let lines = supervisor_lines(&text);
    assert!(
        lines
            .iter()
            .any(|line| line.contains("answers, but its daemon lock is stuck with one holder")),
        "{text}"
    );
    let killed = lines
        .iter()
        .find(|line| line.contains(" hung (its daemon lock is stuck with one holder"))
        .unwrap_or_else(|| panic!("killed for the lock: {text}"));
    assert!(killed.contains("restarting in"), "{killed}");
    // Not killed while the holder was within its limit: answered busy.
    let up = killed
        .split(" after ")
        .nth(1)
        .and_then(|rest| rest.split(" up;").next())
        .unwrap_or_default();
    assert!(
        !up.starts_with("0s")
            && !up.starts_with("1s")
            && !up.starts_with("2s")
            && !up.starts_with("3s"),
        "{killed}"
    );
    assert!(snap["attention"]
        .as_array()
        .unwrap()
        .iter()
        .any(|item| item["kind"] == "daemon-restarted"));

    let out = request(port, "POST /shutdown", "").unwrap_or_default();
    assert!(out.contains("200 OK"), "{out}");
    assert!(supervisor.wait(Duration::from_secs(30), &log).success());
}

/// `GET /health` names the daemon and its pid: what the probe and the
/// desktop shell look for.
#[test]
fn health_names_the_daemon() {
    let scratch = Scratch::new("health");
    let port = free_port();
    let log = scratch.log();
    let mut supervisor = start(&scratch, port, &[]);
    wait_serving(port, Duration::from_secs(60), &log);
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    let probe = sambl_natives::health::probe(addr, Duration::from_secs(5));
    assert_eq!(
        probe,
        sambl_natives::health::Probe::Sambld {
            pid: scratch.daemon_pid().unwrap()
        }
    );
    let out = request(port, "POST /shutdown", "").unwrap_or_default();
    assert!(out.contains("200 OK"), "{out}");
    assert!(supervisor.wait(Duration::from_secs(30), &log).success());
}

#[test]
fn a_second_supervisor_for_the_same_project_and_port_steps_aside() {
    let scratch = Scratch::new("single");
    let port = free_port();
    let log = scratch.log();
    let mut first = start(&scratch, port, &[]);
    wait_serving(port, Duration::from_secs(60), &log);

    let mut second = start(&scratch, port, &[]);
    let status = second.wait(Duration::from_secs(30), &log);
    assert_eq!(status.code(), Some(3), "{}", read(&log));
    assert!(read(&log).contains("another supervisor runs for this project"));
    assert!(first.0.try_wait().unwrap().is_none());
    assert!(snapshot(port).is_some());

    let out = request(port, "POST /shutdown", "").unwrap_or_default();
    assert!(out.contains("200 OK"), "{out}");
    assert!(first.wait(Duration::from_secs(30), &log).success());
}
