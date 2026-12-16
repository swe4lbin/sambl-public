//! `sambl check` against a live in-memory daemon over HTTP, as a worker
//! calls it: `check run` blocks with progress lines until the daemon's job
//! ends, then prints the result and the log; status, log and cancel. The
//! worker is the fake `omp` of test mode, started by the plan's Start.
use sambl_daemon::{http, Daemon};
use sambl_wire::{Command, PlanSettings, StageKind, StageStatus, StartPolicy, WorktreePolicy};
use std::net::TcpListener;
use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

#[cfg(windows)]
const FAIL: &str = "echo about-to-fail& exit /b 5";
#[cfg(not(windows))]
const FAIL: &str = "echo about-to-fail; exit 5";
#[cfg(windows)]
const TWO_SECONDS: &str = "ping -n 3 127.0.0.1 >nul";
#[cfg(not(windows))]
const TWO_SECONDS: &str = "sleep 2";
#[cfg(windows)]
const SLOW: &str = "ping -n 60 127.0.0.1 >nul";
#[cfg(not(windows))]
const SLOW: &str = "sleep 60";

struct Worker {
    url: String,
    run: String,
    attempt: String,
    agent: String,
}

impl Worker {
    fn sambl(&self, cwd: &Path, args: &[&str]) -> Output {
        sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
            .args(args)
            .current_dir(cwd)
            .env("SAMBL_DAEMON_URL", &self.url)
            .env("SAMBL_RUN_ID", &self.run)
            .env("SAMBL_ATTEMPT_ID", &self.attempt)
            .env("SAMBL_AGENT_ID", &self.agent)
            .output()
            .expect("invoke sambl")
    }
}

fn text(out: &Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

/// A manual plan in `root` whose one stage was started: the fake worker
/// runs, bound to its attempt.
fn started_worker(root: &Path) -> (Daemon, String, String, String) {
    let mut daemon = Daemon::in_memory().unwrap();
    let (run, attempt, agent) = start_plan(&mut daemon, root);
    (daemon, run, attempt, agent)
}

/// [`started_worker`] in `daemon`: the plan's run, attempt and agent.
fn start_plan(daemon: &mut Daemon, root: &Path) -> (String, String, String) {
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "checks".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run_id = daemon.snapshot().unwrap().runs.last().unwrap().id.clone();
    daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                worktree_policy: WorktreePolicy::Main,
                ..Default::default()
            },
        })
        .unwrap();
    daemon
        .execute(Command::PlanAddStage {
            run_id: run_id.clone(),
            stage_kind: StageKind::Implementor,
            title: "work".into(),
            spec: "work".into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: None,
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })
        .unwrap();
    let stage_id = daemon
        .snapshot()
        .unwrap()
        .stages
        .iter()
        .rev()
        .find(|stage| stage.status == StageStatus::Queued)
        .unwrap()
        .id
        .clone();
    daemon
        .execute(Command::PlanUpdateStage {
            run_id: run_id.clone(),
            stage_id,
            status: StageStatus::Running,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        })
        .unwrap();
    let attempt = daemon.snapshot().unwrap().attempts.pop().unwrap();
    let agent = attempt.agent_id.expect("the fake worker started").0;
    (run_id.0, attempt.id, agent)
}

/// Serve `daemon` and wait until it answers.
fn serve(daemon: Daemon, probe: &Path) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(["settings", "--json"])
        .current_dir(probe)
        .env("SAMBL_DAEMON_URL", &url)
        .output()
        .expect("invoke sambl")
        .status
        .success()
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }
    url
}

#[test]
fn check_run_blocks_with_progress_and_reports_the_result() {
    let root = sambl_natives::scratch::TempGuard::new("check-cli");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let (daemon, run, attempt, agent) = started_worker(&root);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let worker = Worker {
        url,
        run,
        attempt,
        agent,
    };
    let started = Instant::now();
    while !worker
        .sambl(&root, &["settings", "--json"])
        .status
        .success()
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Blocks until the daemon's job ends, printing the step it runs.
    let began = Instant::now();
    let out = worker.sambl(
        &root,
        &[
            "check",
            "run",
            "--commands",
            TWO_SECONDS,
            "--commands",
            "echo omega",
        ],
    );
    let printed = text(&out);
    assert!(out.status.success(), "{printed}");
    assert!(began.elapsed() >= Duration::from_millis(1500), "{printed}");
    assert!(printed.contains("Started check check-"), "{printed}");
    assert!(printed.contains("2 commands"), "{printed}");
    assert!(
        printed.contains(&format!("1/2] {TWO_SECONDS}")),
        "{printed}"
    );
    assert!(printed.contains(" pass after "), "{printed}");
    assert!(printed.contains("  echo omega: pass in"), "{printed}");
    assert!(
        printed.contains("Log: ") && printed.contains("check-logs"),
        "{printed}"
    );

    // A failure exits 1 with the failing command, its output and the log.
    let out = worker.sambl(&root, &["check", "run", "--commands", FAIL]);
    let printed = text(&out);
    assert_eq!(out.status.code(), Some(1), "{printed}");
    assert!(printed.contains(" fail after "), "{printed}");
    assert!(printed.contains("exited with code 5"), "{printed}");
    assert!(printed.contains("about-to-fail"), "{printed}");

    // Status and log of the attempt's newest check.
    let out = worker.sambl(&root, &["check", "status", "--json"]);
    let status: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(status["check"]["status"], "fail");
    let id = status["check"]["id"].as_str().unwrap().to_string();
    let out = worker.sambl(&root, &["check", "log", "--check", &id]);
    assert!(text(&out).contains("about-to-fail"), "{}", text(&out));

    // Own limits of the --commands: the flags, a command's annotation on
    // top; the check record and its log carry them, the bare command runs.
    let out = worker.sambl(
        &root,
        &[
            "check",
            "run",
            "--commands",
            "echo omega",
            "--commands",
            "[sambl command-limit=5] echo psi",
            "--no-output-minutes",
            "30",
            "--command-limit-minutes",
            "0",
        ],
    );
    let printed = text(&out);
    assert!(out.status.success(), "{printed}");
    assert!(printed.contains("  echo psi: pass in"), "{printed}");
    let out = worker.sambl(&root, &["check", "status", "--json"]);
    let status: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let commands = &status["check"]["commands"];
    assert_eq!(commands[1]["command"], "echo psi");
    assert_eq!(
        commands[0]["limits"],
        serde_json::json!({"no_output_minutes": 30, "command_limit_minutes": 0})
    );
    assert_eq!(
        commands[1]["limits"],
        serde_json::json!({"no_output_minutes": 30, "command_limit_minutes": 5})
    );
    let id = status["check"]["id"].as_str().unwrap().to_string();
    let out = worker.sambl(&root, &["check", "log", "--check", &id]);
    let log = text(&out);
    assert!(
        log.contains("# step limits: no output 20 min (built-in), command limit off (built-in)"),
        "{log}"
    );
    assert!(
        log.contains("# command 2 `echo psi` has its own: no output 30 min, command limit 5 min"),
        "{log}"
    );
    // Refused before anything runs: flags without --commands, a bad
    // annotation, a bad number.
    for (args, why) in [
        (
            &["check", "run", "--no-output-minutes", "5"][..],
            "apply to --commands",
        ),
        (
            &["check", "run", "--commands", "[sambl quiet=5] echo x"][..],
            "unknown limit 'quiet'",
        ),
        (
            &[
                "check",
                "run",
                "--commands",
                "echo x",
                "--command-limit-minutes",
                "1h",
            ][..],
            "bad --command-limit-minutes '1h'",
        ),
    ] {
        let out = worker.sambl(&root, args);
        assert!(!out.status.success(), "{args:?}");
        assert!(text(&out).contains(why), "{args:?}: {}", text(&out));
    }

    // No test commands for the level yet: refused with what to do.
    let out = worker.sambl(&root, &["check", "run", "--level", "affected"]);
    assert!(!out.status.success());
    assert!(
        text(&out).contains("no test commands at level affected"),
        "{}",
        text(&out)
    );

    // Started without waiting, then cancelled; waiting on it ends.
    let out = worker.sambl(
        &root,
        &["check", "run", "--commands", SLOW, "--no-wait", "--json"],
    );
    assert!(out.status.success(), "{}", text(&out));
    let slow: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).lines().last().unwrap()).unwrap();
    let slow_id = slow["id"].as_str().unwrap().to_string();
    assert_eq!(slow["status"], "running");
    let out = worker.sambl(&root, &["check", "cancel", "--check", &slow_id]);
    assert!(out.status.success(), "{}", text(&out));
    let began = Instant::now();
    let out = worker.sambl(&root, &["check", "status", "--check", &slow_id, "--wait"]);
    assert!(began.elapsed() < Duration::from_secs(30));
    let printed = text(&out);
    assert_eq!(out.status.code(), Some(1), "{printed}");
    assert!(printed.contains(" cancelled "), "{printed}");

    let _ = worker.sambl(
        &root,
        &[
            "cmd",
            &serde_json::json!({"kind": "agent-kill", "agent_id": worker.agent}).to_string(),
        ],
    );
}

#[test]
fn a_second_heavy_check_queues_behind_the_first_and_says_who_holds_the_slot() {
    let root = sambl_natives::scratch::TempGuard::new("check-cli-queue");
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let (one, two) = (root.join("one"), root.join("two"));
    std::fs::create_dir_all(&one).unwrap();
    std::fs::create_dir_all(&two).unwrap();
    let mut daemon = Daemon::in_memory().unwrap();
    let (run_a, attempt_a, agent_a) = start_plan(&mut daemon, &one);
    let (run_b, attempt_b, agent_b) = start_plan(&mut daemon, &two);
    let url = serve(daemon, &root);
    let first = Worker {
        url: url.clone(),
        run: run_a,
        attempt: attempt_a,
        agent: agent_a,
    };
    let second = Worker {
        url,
        run: run_b,
        attempt: attempt_b,
        agent: agent_b,
    };

    // The first holds the one heavy-job slot.
    let out = first.sambl(
        &one,
        &["check", "run", "--commands", SLOW, "--no-wait", "--json"],
    );
    assert!(out.status.success(), "{}", text(&out));
    let slow: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).lines().last().unwrap()).unwrap();
    let slow_id = slow["id"].as_str().unwrap().to_string();
    assert!(slow["waiting_for"].is_null(), "{slow}");

    // The second waits, naming the holder.
    let out = second.sambl(
        &two,
        &["check", "run", "--commands", "echo queued-ran", "--no-wait"],
    );
    let printed = text(&out);
    assert!(out.status.success(), "{printed}");
    assert!(printed.contains("Started check check-"), "{printed}");
    assert!(
        printed.contains(&format!(
            "queued: the heavy-job slot of this PC (max_heavy_jobs 1) is in use ({slow_id}: stage 'work'"
        )),
        "{printed}"
    );
    let out = second.sambl(&two, &["check", "status"]);
    let printed = text(&out);
    assert!(printed.contains(" queued\n"), "{printed}");
    assert!(
        printed.contains(&format!("is in use ({slow_id}: ")),
        "{printed}"
    );
    // Plan status shows the wait on the second plan's stage.
    let out = second.sambl(&two, &["plan", "status", "--run", &second.run]);
    let printed = text(&out);
    assert!(
        printed.contains(&format!(
            "is queued: the heavy-job slot of this PC (max_heavy_jobs 1) is in use ({slow_id}: "
        )),
        "{printed}"
    );

    // Once the first ends, the second runs and passes.
    let out = first.sambl(&one, &["check", "cancel", "--check", &slow_id]);
    assert!(out.status.success(), "{}", text(&out));
    let began = Instant::now();
    let out = second.sambl(&two, &["check", "status", "--wait"]);
    assert!(began.elapsed() < Duration::from_secs(30));
    let printed = text(&out);
    assert_eq!(out.status.code(), Some(0), "{printed}");
    assert!(printed.contains("echo queued-ran: pass"), "{printed}");

    for worker in [&first, &second] {
        let _ = worker.sambl(
            &root,
            &[
                "cmd",
                &serde_json::json!({"kind": "agent-kill", "agent_id": worker.agent}).to_string(),
            ],
        );
    }
}
