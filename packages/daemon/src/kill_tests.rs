//! Stopping a pane's processes (`Daemon::stop_tree`) and releasing its
//! pseudo console. The agent is the fake (`sambl-test-fakes`), started
//! with `--spawn-grandchild`: it starts a child of its own that idles on,
//! like an agent CLI whose shell started node or cargo. Never a real agent.

use crate::*;
use std::time::{Duration, Instant};

/// A pane running the fake agent with `args`, as `agent-1`.
fn spawn_fake(d: &mut Daemon, args: &[&str]) -> AgentId {
    d.execute(Command::AgentSpawn {
        run_id: RunId("run-1".into()),
        pane_id: PaneId("pane-1".into()),
        profile: AgentProfile {
            allowed_tools: Vec::new(),
            name: "fake".into(),
            binary: sambl_test_fakes::fake_agent("omp")
                .to_string_lossy()
                .into_owned(),
            args: args.iter().map(ToString::to_string).collect(),
            profile: String::new(),
            native_session: None,
            skip_permissions: None,
            permission_mode: None,
            claude_account: None,
            claude_fork_from: None,
        },
    })
    .unwrap();
    AgentId("agent-1".into())
}

/// The id the fake's grandchild wrote to `file`.
fn grandchild(file: &Path) -> u32 {
    let deadline = Instant::now() + Duration::from_secs(20);
    loop {
        if let Some(pid) = std::fs::read_to_string(file)
            .ok()
            .and_then(|pid| pid.trim().parse().ok())
        {
            return pid;
        }
        assert!(Instant::now() < deadline, "the fake started no grandchild");
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn gone_within(pid: u32, within: Duration) -> bool {
    let deadline = Instant::now() + within;
    while sambl_natives::kill::is_running(pid) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    true
}

fn exit_code(d: &Daemon, agent: &AgentId) -> Option<u32> {
    d.read_after(0, u64::MAX)
        .unwrap()
        .into_iter()
        .find_map(|se| match se.event {
            Event::AgentExited { agent_id, code } if &agent_id == agent => Some(code),
            _ => None,
        })
}

/// Whether only the caller still holds `pty`: the reader thread ended
/// (its console was closed) and the daemon let go of it.
fn released_within(d: &mut Daemon, pty: &Arc<SupervisedPty>, within: Duration) -> bool {
    // Launch readiness checks hold the pty too.
    drop(d.take_ready_checks());
    let deadline = Instant::now() + within;
    while Arc::strong_count(pty) > 1 {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    true
}

#[test]
fn agent_kill_takes_the_children_already_running_with_it() {
    let pid_file = sambl_test_fakes::scratch_dir().join("grandchild.pid");
    let _ = std::fs::remove_file(&pid_file);
    let mut d = Daemon::in_memory().unwrap();
    let agent = spawn_fake(&mut d, &["--spawn-grandchild", &pid_file.to_string_lossy()]);
    let grandchild = grandchild(&pid_file);
    let pty = d.ptys.get(&agent.0).cloned().unwrap();
    assert!(sambl_natives::kill::is_running(grandchild));
    d.execute(Command::AgentKill {
        agent_id: agent.clone(),
    })
    .unwrap();
    assert!(
        gone_within(grandchild, Duration::from_secs(5)),
        "the agent's child {grandchild} outlived AgentKill"
    );
    assert!(exit_code(&d, &agent).is_some());
    assert!(
        released_within(&mut d, &pty, Duration::from_secs(10)),
        "the killed agent's console and reader thread live on"
    );
}

#[test]
fn closing_a_pane_whose_agent_already_exited_records_the_exit_and_kills_leftovers() {
    let pid_file = sambl_test_fakes::scratch_dir().join("grandchild.pid");
    let _ = std::fs::remove_file(&pid_file);
    let mut d = Daemon::in_memory().unwrap();
    let agent = spawn_fake(
        &mut d,
        &[
            "--spawn-grandchild",
            &pid_file.to_string_lossy(),
            "--then-exit",
        ],
    );
    let grandchild = grandchild(&pid_file);
    // The root exits; nothing reaped it yet (no `poll_exits`).
    let pty = d.ptys.get(&agent.0).cloned().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while pty.child.lock().unwrap().try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the fake never exited");
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(sambl_natives::kill::is_running(grandchild));
    d.execute(Command::PaneClose {
        pane_id: PaneId("pane-1".into()),
    })
    .unwrap();
    assert_eq!(exit_code(&d, &agent), Some(0), "the exit was not recorded");
    assert!(
        gone_within(grandchild, Duration::from_secs(5)),
        "the exited agent's child {grandchild} outlived its pane"
    );
}

#[test]
fn killing_an_agent_that_already_exited_records_its_exit() {
    let mut d = Daemon::in_memory().unwrap();
    let agent = spawn_fake(&mut d, &["--version"]);
    let pty = d.ptys.get(&agent.0).cloned().unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while pty.child.lock().unwrap().try_wait().unwrap().is_none() {
        assert!(Instant::now() < deadline, "the fake never exited");
        std::thread::sleep(Duration::from_millis(25));
    }
    d.execute(Command::AgentKill {
        agent_id: agent.clone(),
    })
    .unwrap();
    assert_eq!(exit_code(&d, &agent), Some(0));
    assert!(d.snapshot().unwrap().agents.is_empty());
}

#[test]
fn an_agent_that_exits_releases_its_console_and_reader_thread() {
    let mut d = Daemon::in_memory().unwrap();
    let agent = spawn_fake(&mut d, &["--version"]);
    let pty = d.ptys.get(&agent.0).cloned().unwrap();
    // Readiness is not this test's concern: let `poll_exits` see the exit.
    for check in d.take_ready_checks() {
        d.launch_ready(&check);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    while exit_code(&d, &agent).is_none() {
        assert!(Instant::now() < deadline, "the fake's exit was never seen");
        d.poll_exits().unwrap();
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        released_within(&mut d, &pty, Duration::from_secs(10)),
        "the exited agent's console and reader thread live on"
    );
    // The output stays readable.
    let tail = d.tail(&agent, 8192, None).unwrap();
    assert!(
        tail["tail"].as_str().unwrap().contains("sambl-fake-omp"),
        "{tail}"
    );
}
