//! Pane memory limits (`memory`): a worker pane's process tree runs in a
//! commit-capped job. The helper is the fake agent's `--alloc-mb` mode
//! (`sambl-test-fakes`), started by a `cmd` pane that then idles, like an
//! agent CLI whose test command blew up. Never a real agent.

use crate::*;
use sambl_natives::scratch::TempGuard;
use std::io::{Read, Write};
use std::time::{Duration, Instant};

struct Fixture {
    root: TempGuard,
    daemon: Arc<Mutex<Daemon>>,
    addr: std::net::SocketAddr,
    run_id: RunId,
}

impl Fixture {
    /// A plan with one running stage and a created attempt `attempt-mem`,
    /// panes capped at `limit_mb` by the plan (`None` = the daemon default),
    /// served over HTTP.
    fn new(tag: &str, limit_mb: Option<u64>) -> Self {
        Self::on(tag, limit_mb, Daemon::in_memory().unwrap())
    }

    /// As [`Self::new`], on `daemon`.
    fn on(tag: &str, limit_mb: Option<u64>, mut daemon: Daemon) -> Self {
        let root = TempGuard::unique(&format!("memory-{tag}"));
        daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "memory".into(),
                root: root.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let run = daemon.journal.runs().unwrap().remove(0);
        daemon
            .journal
            .append(&Event::RunSettingsChanged {
                run_id: run.id.clone(),
                settings: PlanSettings {
                    memory_limit_mb: limit_mb,
                    ..run.settings
                },
            })
            .unwrap();
        daemon
            .journal
            .append(&Event::StageAdded {
                run_id: run.id.clone(),
                stage: Stage {
                    auto_accepted: false,
                    id: StageId("mem".into()),
                    kind: StageKind::Implementor,
                    title: "memory".into(),
                    spec: String::new(),
                    status: StageStatus::Running,
                    progress: 0.0,
                    done_items: 0,
                    total_items: 1,
                    owner: None,
                    gate: false,
                    proposed_by: ProposedBy::Human,
                    accepted: true,
                    parallel_group: None,
                    repos: Vec::new(),
                    test_level: None,
                    test_level_reason: String::new(),
                    test_level_set_by: None,
                    risk_accepted: None,
                    auto_added: false,
                    runs_on: None,
                    cloud_primary: None,
                    local_reason: None,
                },
                after: None,
            })
            .unwrap();
        daemon
            .journal
            .append(&Event::AttemptCreated {
                attempt: StageAttempt {
                    briefed_knowledge: Vec::new(),
                    start_commits: Vec::new(),
                    cloud: None,
                    handover: None,
                    brief_sections: None,
                    id: "attempt-mem".into(),
                    run_id: run.id.clone(),
                    stage_id: StageId("mem".into()),
                    number: 1,
                    status: AttemptStatus::Created,
                    agent_id: None,
                    started_at: None,
                    finished_at: None,
                    heartbeat_at: None,
                    stalled_since: None,
                    exit_reason: None,
                    worktree: None,
                    setup: Vec::new(),
                    test_level: None,
                },
            })
            .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}");
        let daemon = Arc::new(Mutex::new(daemon));
        std::thread::spawn({
            let daemon = Arc::clone(&daemon);
            move || http::serve_on_shared(listener, daemon)
        });
        let fixture = Self {
            root,
            daemon,
            addr,
            run_id: run.id,
        };
        let ready = Instant::now();
        while fixture.lock().daemon_url != url {
            assert!(ready.elapsed() < Duration::from_secs(5));
            std::thread::yield_now();
        }
        fixture
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Daemon> {
        self.daemon
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Launch the attempt's worker: `cmd` running `pane_script`.
    fn spawn_worker(&self, pane_script: &str) -> AgentId {
        let args = ["/c", pane_script];
        self.lock()
            .spawn_session(
                self.run_id.clone(),
                PaneId("pane-mem".into()),
                "memory worker".into(),
                AgentProfile {
                    skip_permissions: None,
                    permission_mode: None,
                    allowed_tools: Vec::new(),
                    name: "probe".into(),
                    binary: "cmd".into(),
                    args: args.iter().map(ToString::to_string).collect(),
                    profile: String::new(),
                    native_session: None,
                    claude_account: None,
                    claude_fork_from: None,
                },
                "cmd".into(),
                args.iter().map(ToString::to_string).collect(),
                self.root.to_string_lossy().into_owned(),
                120,
                30,
                false,
                Some("attempt-mem".into()),
            )
            .unwrap();
        self.lock()
            .snapshot()
            .unwrap()
            .attempts
            .into_iter()
            .find(|attempt| attempt.id == "attempt-mem")
            .and_then(|attempt| attempt.agent_id)
            .expect("the attempt is bound to its worker")
    }

    fn output(&self, agent: &AgentId) -> String {
        String::from_utf8_lossy(&self.lock().output(agent)).into_owned()
    }

    /// Poll like the maintenance thread until the pane printed `marker`.
    fn wait_for_output(&self, agent: &AgentId, marker: &str) -> String {
        let deadline = Instant::now() + Duration::from_secs(60);
        loop {
            self.lock().poll_exits().unwrap();
            let output = self.output(agent);
            if output.contains(marker) {
                return output;
            }
            assert!(Instant::now() < deadline, "no {marker:?} in {output:?}");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// `GET /snapshot` over HTTP, as the UI reads it.
    fn http_snapshot(&self) -> serde_json::Value {
        let mut stream = std::net::TcpStream::connect(self.addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let request = format!(
            "GET /snapshot HTTP/1.1\r\nHost: {}\r\nConnection: close\r\n\r\n",
            self.addr
        );
        stream.write_all(request.as_bytes()).unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let response = String::from_utf8_lossy(&response);
        let (head, body) = response.split_once("\r\n\r\n").expect("http response");
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        serde_json::from_str(body).expect("snapshot json")
    }

    fn memory_items(&self) -> Vec<AttentionItem> {
        self.lock()
            .attention()
            .unwrap()
            .into_iter()
            .filter(|item| item.kind.as_deref() == Some(ATTENTION_MEMORY_LIMIT))
            .collect()
    }

    fn attempt(&self) -> StageAttempt {
        self.lock()
            .journal
            .attempts()
            .unwrap()
            .into_iter()
            .find(|attempt| attempt.id == "attempt-mem")
            .unwrap()
    }

    fn finish(self, agent: AgentId) {
        let _ = self.lock().execute(Command::AgentKill { agent_id: agent });
    }
}

impl Drop for Fixture {
    /// A failed test never reaches `finish`: its pane must not keep the
    /// temp folder (its working directory) in use.
    fn drop(&mut self) {
        let mut daemon = self.lock();
        let agents: Vec<String> = daemon.ptys.keys().cloned().collect();
        for agent in agents {
            let _ = daemon.execute(Command::AgentKill {
                agent_id: AgentId(agent),
            });
        }
    }
}

/// `cmd /c` script: run the allocating helper, then idle like an agent
/// waiting for its next instruction.
fn pane_script(alloc_mb: u64) -> String {
    format!(
        "{} --alloc-mb {alloc_mb} & echo HELPER-DONE & ping -n 120 127.0.0.1 >nul",
        sambl_test_fakes::fake_agent("omp").display()
    )
}

#[test]
fn a_helper_past_the_pane_limit_fails_and_the_attempt_gets_attention() {
    let f = Fixture::new("capped", Some(256));
    let agent = f.spawn_worker(&pane_script(512));
    let job = f
        .lock()
        .memory
        .job_of(&agent)
        .map(|job| job.memory().unwrap());
    assert_eq!(job.map(|job| job.limit), Some(256 << 20), "the plan's cap");

    let output = f.wait_for_output(&agent, "HELPER-DONE");
    assert!(
        output.contains("sambl fake alloc: refused after"),
        "the helper's allocation must fail: {output:?}"
    );
    // The daemon keeps serving while and after the tree hits its cap.
    let deadline = Instant::now() + Duration::from_secs(30);
    let item = loop {
        f.lock().poll_exits().unwrap();
        let snapshot = f.http_snapshot();
        let served = snapshot["attention"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|item| item["kind"] == ATTENTION_MEMORY_LIMIT);
        if served {
            break f.memory_items().remove(0);
        }
        assert!(Instant::now() < deadline, "no memory-limit attention item");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(item.id, memory_limit_attention_id("attempt-mem"));
    assert_eq!(item.attempt_id.as_deref(), Some("attempt-mem"));
    assert_eq!(item.stage_id, Some(StageId("mem".into())));
    assert_eq!(item.agent_id.as_ref(), Some(&agent));
    assert_eq!(item.run_id.as_ref(), Some(&f.run_id));
    assert!(item.label.contains("`omp.exe`"), "{}", item.label);
    assert!(item.label.contains("256 MiB"), "{}", item.label);
    assert!(item.label.contains("peak commit"), "{}", item.label);

    let messages = f.lock().snapshot().unwrap().messages;
    let told = messages
        .iter()
        .find(|message| message.message_type == "memory_limit")
        .expect("the worker is told");
    assert_eq!(told.from, "daemon");
    assert_eq!(told.to, agent.0);
    assert_eq!(told.attempt_id.as_deref(), Some("attempt-mem"));
    assert!(told.body.contains("narrower command"), "{}", told.body);

    // One hit, one report; and the daemon does not fail the attempt itself.
    for _ in 0..5 {
        f.lock().poll_exits().unwrap();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(f.memory_items().len(), 1);
    assert_eq!(f.attempt().status, AttemptStatus::Running);
    assert!(
        f.lock().ptys.contains_key(&agent.0),
        "the worker still runs"
    );
    // The user dismisses it.
    f.lock()
        .execute(Command::AttentionDismiss { id: item.id })
        .unwrap();
    assert!(f.memory_items().is_empty());
    f.finish(agent);
}

#[test]
fn a_tree_past_the_shared_budget_is_refused_and_its_attempt_told() {
    // No cap of its own; the daemon-wide budget alone stops it.
    let f = Fixture::new("budget", Some(0));
    let settings = GlobalSettings {
        memory_budget_mb: Some(256),
        ..GlobalSettings::default()
    };
    f.lock().execute(Command::SettingsSet { settings }).unwrap();
    let agent = f.spawn_worker(&pane_script(512));
    let output = f.wait_for_output(&agent, "HELPER-DONE");
    assert!(
        output.contains("sambl fake alloc: refused after"),
        "the helper's allocation must fail: {output:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let item = loop {
        f.lock().poll_exits().unwrap();
        if let Some(item) = f.memory_items().pop() {
            break item;
        }
        assert!(Instant::now() < deadline, "no memory-limit attention item");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(item.attempt_id.as_deref(), Some("attempt-mem"));
    assert_eq!(item.agent_id.as_ref(), Some(&agent));
    assert!(
        item.label
            .contains("the 256 MiB memory budget shared by every pane"),
        "{}",
        item.label
    );
    let messages = f.lock().snapshot().unwrap().messages;
    let told = messages
        .iter()
        .find(|message| message.message_type == "memory_limit")
        .expect("the worker is told");
    assert!(
        told.body.contains("memory budget all Sambl panes share"),
        "{}",
        told.body
    );
    assert_eq!(f.attempt().status, AttemptStatus::Running);
    f.finish(agent);
}

#[test]
fn a_zero_limit_leaves_the_pane_uncapped() {
    let f = Fixture::new("uncapped", Some(0));
    let agent = f.spawn_worker(&pane_script(512));
    let job = f
        .lock()
        .memory
        .job_of(&agent)
        .map(|job| job.memory().unwrap());
    assert_eq!(job.map(|job| job.limit), Some(0), "no cap");
    let output = f.wait_for_output(&agent, "HELPER-DONE");
    assert!(
        output.contains("sambl fake alloc: 512 MB ok"),
        "the helper must get its memory: {output:?}"
    );
    f.lock().poll_exits().unwrap();
    assert!(f.memory_items().is_empty());
    assert_eq!(f.attempt().status, AttemptStatus::Running);
    f.finish(agent);
}

#[test]
fn a_normal_pane_starts_under_the_default_limit_and_follows_setting_changes() {
    let f = Fixture::new("default", None);
    let agent = f.spawn_worker("echo PANE-UP & ping -n 120 127.0.0.1 >nul");
    f.wait_for_output(&agent, "PANE-UP");
    let machine = sambl_natives::memory::memory_status().expect("the machine's memory is known");
    // A worker gets the lower worker default.
    let default = machine.default_worker_limit();
    assert!(default > 0 && default < machine.default_tree_limit());
    let limit = || {
        f.lock()
            .memory
            .job_of(&agent)
            .map(|job| job.memory().unwrap().limit)
    };
    assert_eq!(limit(), Some(default));

    // The daemon-wide setting applies to live panes...
    let settings = GlobalSettings {
        memory_limit_mb: Some(4096),
        ..GlobalSettings::default()
    };
    f.lock().execute(Command::SettingsSet { settings }).unwrap();
    assert_eq!(
        limit(),
        Some(4096 << 20),
        "the pane cap bounds a worker's default"
    );
    // The pane is inside the daemon-wide budget, which follows its setting
    // too, as does the worker cap.
    let budget = || {
        f.lock()
            .memory
            .budget_job()
            .map(|job| job.memory().unwrap())
    };
    let before = budget().expect("a budget job");
    assert_eq!(before.limit, machine.default_budget());
    assert!(before.peak_job > 0, "the pane's processes count against it");
    let settings = GlobalSettings {
        memory_limit_mb: Some(4096),
        worker_memory_limit_mb: Some(2048),
        memory_budget_mb: Some(8192),
        ..GlobalSettings::default()
    };
    f.lock().execute(Command::SettingsSet { settings }).unwrap();
    assert_eq!(limit(), Some(2048 << 20));
    assert_eq!(budget().map(|job| job.limit), Some(8192 << 20));
    let limits = f
        .lock()
        .snapshot()
        .unwrap()
        .memory
        .expect("caps in the snapshot");
    assert_eq!(
        (limits.pane_limit, limits.worker_limit, limits.budget),
        (4096 << 20, 2048 << 20, 8192 << 20)
    );
    assert_eq!(limits.default_budget, machine.default_budget());
    // ...and a plan override wins over it; 0 lifts the cap.
    let run = f.lock().journal.run(&f.run_id).unwrap().unwrap();
    f.lock()
        .execute(Command::RunSetSettings {
            run_id: f.run_id.clone(),
            settings: PlanSettings {
                memory_limit_mb: Some(0),
                start_policy: StartPolicy::Manual,
                ..run.settings
            },
        })
        .unwrap();
    assert_eq!(limit(), Some(0));
    assert!(f
        .lock()
        .memory_summary()
        .unwrap()
        .contains("pane_limit=4.0 GiB worker_limit=2.0 GiB budget=8.0 GiB"));
    f.finish(agent);
}

/// The crash pairs of 2026-11-24..29: a daemon died with trees running in
/// its budget job (no kill-on-close), and its successor made a new job and
/// never saw them. Now the job is named after the journal instance.
#[test]
fn a_restarted_daemon_reopens_its_budget_job_and_counts_the_trees_left_in_it() {
    let dir = TempGuard::unique("memory-reopen");
    let path = dir.join("journal.db");
    let ping = || {
        std::process::Command::new("ping")
            .args(["-n", "300", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap()
    };
    // A first daemon starts a tree in its budget and goes away without
    // cleaning up, as a crash does.
    let mut first = Daemon::open(&path).unwrap();
    first.open_memory_budget().unwrap();
    assert!(
        first.memory_summary().unwrap().ends_with(" budget_job=new"),
        "{}",
        first.memory_summary().unwrap()
    );
    let mut left = ping();
    let budget = first.memory_budget().unwrap().expect("a budget job");
    budget.adopt(left.id()).unwrap();
    // The watch gives the tree a handle that keeps the job's name.
    assert!(budget.settle(Duration::from_secs(10)));
    drop(budget);
    drop(first);

    // The next daemon of that journal opens the same job and counts it.
    let mut second = Daemon::open(&path).unwrap();
    second.open_memory_budget().unwrap();
    let summary = second.memory_summary().unwrap();
    assert!(
        summary.contains(" budget_job=reopened (1 processes, "),
        "{summary}"
    );
    let outer = |daemon: &Daemon| {
        let budget = daemon.memory.budget_job().expect("a budget job");
        assert!(!budget.contains(left.id()), "not in this daemon's own job");
        assert!(budget.outer().expect("nested").contains(left.id()));
        budget.outer().unwrap().commit().unwrap()
    };
    let left_commit = outer(&second);
    assert!(left_commit > 0);
    // Live processes: the leftover can commit another page or two between
    // two reads (check-394463 saw 397312 vs 393216).
    let about = |left: u64, right: u64| left.abs_diff(right) <= 64 << 10;
    let used = second.memory.budget_used();
    assert!(about(used, left_commit), "{used} vs {left_commit}");
    assert!(second.memory.state().to_string().contains(&format!(
        " budget_used={} ",
        crate::memory::size(left_commit)
    )));
    // It comes off the cap of this daemon's own trees; the whole job keeps
    // the cap.
    second
        .execute(Command::SettingsSet {
            settings: GlobalSettings {
                memory_budget_mb: Some(2048),
                ..GlobalSettings::default()
            },
        })
        .unwrap();
    let mib = 1u64 << 20;
    let own = second.memory.budget_job().unwrap().memory().unwrap().limit;
    let whole = second
        .memory
        .budget_job()
        .unwrap()
        .outer()
        .unwrap()
        .memory()
        .unwrap()
        .limit;
    assert!(
        own < 2048 * mib && own + left_commit + 2 * mib >= 2048 * mib,
        "{own}"
    );
    assert!(whole.abs_diff(2048 * mib) <= mib, "{whole}");

    // A resumed pane starts a new tree: it joins the reopened job, inside
    // this daemon's budget, counted once.
    let f = Fixture::on("reopen", None, second);
    let agent = f.spawn_worker("echo PANE-UP & ping -n 120 127.0.0.1 >nul");
    f.wait_for_output(&agent, "PANE-UP");
    {
        let daemon = f.lock();
        let budget = daemon.memory.budget_job().unwrap();
        let reopened = budget.outer().unwrap();
        let pane = budget.processes().unwrap();
        assert!(pane >= 1, "the pane's tree is in the budget");
        assert_eq!(reopened.processes().unwrap(), pane + 1);
        assert!(reopened.contains(left.id()));
        let (used, both) = (daemon.memory.budget_used(), reopened.commit().unwrap());
        assert!(
            about(used, both),
            "budget_used counts both, once: {used} vs {both}"
        );
        assert!(daemon.memory.budget_used() > budget.commit().unwrap());
    }

    // A daemon of another journal has a job of its own.
    let mut other = Daemon::in_memory().unwrap();
    other.open_memory_budget().unwrap();
    assert!(other.memory_summary().unwrap().ends_with(" budget_job=new"));
    let budget = other.memory.budget_job().unwrap();
    assert!(!budget.outer().unwrap().contains(left.id()));
    assert_eq!(other.memory.budget_used(), 0);

    f.finish(agent);
    let _ = left.kill();
    let _ = left.wait();
}

/// The commit floor (run-392877): a heavy process of a pane (a copy of the
/// fake named `heavy.exe`, as a build would be) is moved into the pane's
/// heavy job and refused at the heavy floor, while the agent tier (the
/// fake as `omp.exe`, started by the same shell) still allocates down to
/// the daemon floor. The machine's memory is a fake reading: free commit
/// exactly at the heavy floor.
#[test]
fn a_heavy_child_is_refused_at_the_heavy_floor_while_the_agent_still_allocates() {
    let mib = 1u64 << 20;
    let f = Fixture::new("heavy", Some(0));
    let settings = GlobalSettings {
        commit_floor_mb: Some(1024),
        agent_commit_reserve_mb: Some(2048),
        ..GlobalSettings::default()
    };
    f.lock().execute(Command::SettingsSet { settings }).unwrap();
    f.lock().set_memory_status_probe(move || {
        Some(sambl_natives::memory::MemoryStatus {
            total_ram: 14 << 30,
            commit_limit: 40 << 30,
            commit_free: 3072 * mib,
            ram_free: 8 << 30,
        })
    });
    let heavy = f.root.join("heavy.exe");
    std::fs::copy(sambl_test_fakes::fake_agent("omp"), &heavy).unwrap();
    let script = format!(
        "{} --alloc-mb 512 --after-ms 1500 & echo HEAVY-DONE & {} --alloc-mb 512 & echo AGENT-DONE & ping -n 120 127.0.0.1 >nul",
        heavy.display(),
        sambl_test_fakes::fake_agent("omp").display()
    );
    let agent = f.spawn_worker(&script);
    {
        let daemon = f.lock();
        let job = daemon.memory.heavy_job_of(&agent).expect("a heavy job");
        // Nothing above the heavy floor: the smallest heavy limit.
        assert_eq!(job.memory().unwrap().limit, 64 * mib);
        // The budget leaves only the daemon floor: 2 GiB more for the tree.
        let budget = daemon.memory.budget_job().unwrap().memory().unwrap();
        assert!(budget.limit >= 2048 * mib, "{}", budget.limit);
    }
    let output = f.wait_for_output(&agent, "AGENT-DONE");
    let (heavy_part, agent_part) = output.split_once("HEAVY-DONE").unwrap();
    assert!(
        heavy_part.contains("sambl fake alloc: refused after"),
        "the heavy allocation must fail: {output:?}"
    );
    assert!(
        agent_part.contains("sambl fake alloc: 512 MB ok"),
        "the agent tier still gets its memory: {output:?}"
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    let item = loop {
        f.lock().poll_exits().unwrap();
        if let Some(item) = f.memory_items().pop() {
            break item;
        }
        assert!(Instant::now() < deadline, "no memory-limit attention item");
        std::thread::sleep(Duration::from_millis(50));
    };
    assert_eq!(item.attempt_id.as_deref(), Some("attempt-mem"));
    assert!(item.label.contains("`heavy.exe`"), "{}", item.label);
    assert!(item.label.contains("commit floor"), "{}", item.label);
    let messages = f.lock().snapshot().unwrap().messages;
    let told = messages
        .iter()
        .find(|message| message.message_type == "memory_limit")
        .expect("the worker is told");
    assert!(told.body.contains("sambl check run"), "{}", told.body);
    assert_eq!(f.attempt().status, AttemptStatus::Running);
    let limits = f.lock().snapshot().unwrap().memory.unwrap();
    assert_eq!(
        (limits.commit_floor, limits.agent_commit_reserve),
        (1024 * mib, 2048 * mib)
    );
    f.finish(agent);
}
