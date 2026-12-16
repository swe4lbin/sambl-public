//! `sambl release propose` without `--repo` against a test daemon over
//! HTTP: plans based on a Sambl plan branch, with landings into it, never
//! make it a release target; only the workspace base branch is proposed.
use sambl_daemon::{http, Daemon};
use sambl_wire::{Command, Event, PlanRepoBranch};
use std::net::TcpListener;
use std::path::Path;
use std::process::Output;
use std::time::{Duration, Instant};

fn run(url: &str, cwd: &Path, args: &[&str]) -> Output {
    sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(args)
        .current_dir(cwd)
        .env("SAMBL_DAEMON_URL", url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .env_remove("SAMBL_ROLE_ID")
        .env_remove("SAMBL_WORKSPACE_ID")
        .output()
        .expect("invoke sambl")
}

fn json(url: &str, cwd: &Path, args: &[&str]) -> serde_json::Value {
    let out = run(url, cwd, args);
    assert!(
        out.status.success(),
        "sambl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).expect("json output")
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn commit(dir: &Path, file: &str, message: &str) -> String {
    std::fs::write(dir.join(file), format!("{message}\n")).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

#[test]
fn release_propose_raises_no_brief_for_a_plan_branch() {
    let scratch = sambl_natives::scratch::TempGuard::new("release-cli");
    let root = scratch.join("ws");
    std::fs::create_dir_all(&root).unwrap();
    git(
        &scratch,
        &["init", "-q", "--bare", "-b", "master", "origin.git"],
    );
    git(&root, &["init", "-q", "-b", "master"]);
    git(&root, &["config", "user.email", "t@example.com"]);
    git(&root, &["config", "user.name", "T"]);
    git(&root, &["config", "core.autocrlf", "false"]);
    git(
        &root,
        &[
            "remote",
            "add",
            "origin",
            &scratch.join("origin.git").to_string_lossy(),
        ],
    );
    let pushed = commit(&root, "a.txt", "start");
    git(&root, &["branch", "develop"]);
    git(&root, &["push", "-q", "origin", "master", "develop"]);
    // develop (the workspace base) and a plan branch both hold work origin
    // lacks; the root checkout stays on master.
    git(&root, &["checkout", "-q", "develop"]);
    let develop = commit(&root, "b.txt", "feature b");
    let plan_branch = "sambl/plan/1/run-7";
    git(&root, &["checkout", "-q", "-b", plan_branch, "master"]);
    let plan_tip = commit(&root, "c.txt", "plan work");
    git(&root, &["checkout", "-q", "master"]);

    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    let path = scratch.join("journal.db");
    let mut daemon = Daemon::open(&path).unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "plan".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let plan = daemon.snapshot().unwrap().runs.last().unwrap().clone();
    let workspace = sambl_wire::workspace_key(&plan.root, &plan.id);
    daemon
        .execute(Command::WorkspaceSetBaseBranch {
            workspace_id: workspace,
            repo: String::new(),
            base_branch: "develop".into(),
            create_local: false,
        })
        .unwrap();
    // The plan is based on another plan's branch and landed into it.
    let mut journal = sambl_journal::Journal::open(&path).unwrap();
    journal
        .append(&Event::PlanBranchCreated {
            run_id: plan.id.clone(),
            branch: PlanRepoBranch {
                repo: String::new(),
                base_branch: plan_branch.into(),
                plan_branch: "sambl/plan/1/run-8".into(),
                worktree: scratch.join("plan-wt").to_string_lossy().into_owned(),
                forked_from: pushed.clone(),
                landed: None,
                unchanged: false,
            },
        })
        .unwrap();
    journal
        .append(&Event::RunLanded {
            run_id: plan.id.clone(),
            repo: String::new(),
            base_branch: plan_branch.into(),
            from: pushed.clone(),
            to: plan_tip,
            at: "1".into(),
            overrides: Vec::new(),
        })
        .unwrap();
    drop(journal);
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = Instant::now();
    while !run(&url, &root, &["settings", "--json"]).status.success() {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }

    let raised = json(&url, &root, &["release", "propose", "--json"]);
    let ids = raised["briefs"].as_array().unwrap();
    assert_eq!(ids.len(), 1, "{raised}");
    let briefs = json(&url, &root, &["brief", "list", "--all", "--json"]);
    let releases: Vec<serde_json::Value> = briefs
        .as_array()
        .or_else(|| briefs["briefs"].as_array())
        .unwrap()
        .iter()
        .filter(|brief| brief["kind"] == "release")
        .cloned()
        .collect();
    assert_eq!(releases.len(), 1, "{releases:?}");
    assert_eq!(releases[0]["id"], ids[0]);
    let title = releases[0]["title"].as_str().unwrap();
    assert_eq!(
        title,
        format!(
            "Release the repo: push develop {}..{}",
            &pushed[..7],
            &develop[..7]
        )
    );
    assert!(!title.contains("sambl/"), "{title}");
    let states = json(&url, &root, &["release", "status", "--json"]);
    let bases: Vec<&str> = states
        .as_array()
        .unwrap()
        .iter()
        .map(|state| state["base_branch"].as_str().unwrap())
        .collect();
    assert_eq!(bases, ["develop"]);
    // Nothing was pushed: only the user's Push answer pushes.
    assert_eq!(
        git(&scratch.join("origin.git"), &["rev-parse", "develop"]),
        pushed
    );
}
