//! End to end through the parallel-group barrier: an auto-start plan on a
//! temp Git repo dispatches both members of a group to real (fake agent)
//! workers, each commits in its own checkout and reports `worker done`, and
//! the stage after the group starts only after the last member's merge,
//! from a plan-branch commit holding every member's work. The workers are
//! the test fake `omp` (test mode); the test plays their `worker done`.

use crate::*;
use sambl_natives::scratch::TempGuard;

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

fn add_stage(daemon: &mut Daemon, run_id: &RunId, id: &str, group: Option<&str>) {
    daemon
        .journal
        .append(&Event::StageAdded {
            run_id: run_id.clone(),
            stage: Stage {
                id: StageId(id.into()),
                kind: StageKind::Implementor,
                title: id.into(),
                spec: String::new(),
                status: StageStatus::Queued,
                progress: 0.0,
                done_items: 0,
                total_items: 1,
                owner: None,
                gate: false,
                proposed_by: ProposedBy::Human,
                accepted: true,
                auto_accepted: false,
                parallel_group: group.map(str::to_owned),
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
}

fn attempts(daemon: &Daemon, run_id: &RunId, stage: &str) -> Vec<StageAttempt> {
    daemon
        .journal
        .attempts()
        .unwrap()
        .into_iter()
        .filter(|attempt| attempt.run_id == *run_id && attempt.stage_id.0 == stage)
        .collect()
}

fn stage_status(daemon: &Daemon, run_id: &RunId, stage: &str) -> StageStatus {
    daemon
        .stage_for_run(run_id, &StageId(stage.into()))
        .unwrap()
        .status
}

/// The one live attempt of `stage`: its agent and checkout.
fn running(daemon: &Daemon, run_id: &RunId, stage: &str) -> (String, AgentId, AttemptWorktree) {
    let all = attempts(daemon, run_id, stage);
    assert_eq!(all.len(), 1, "{stage}: {all:?}");
    let attempt = &all[0];
    assert_eq!(
        attempt.status,
        AttemptStatus::Running,
        "{stage}: {attempt:?}"
    );
    (
        attempt.id.clone(),
        attempt.agent_id.clone().expect("a launched worker"),
        attempt.worktree.clone().expect("a worker checkout"),
    )
}

/// Removes the repo, this daemon's checkouts and its agents when the test
/// ends, passed or not.
struct Cleanup {
    daemon: Daemon,
    /// Dropped after the daemon (fields drop in order).
    _dir: TempGuard,
}

impl Drop for Cleanup {
    fn drop(&mut self) {
        if let Ok(snapshot) = self.daemon.snapshot() {
            for agent in snapshot.agents {
                let _ = self
                    .daemon
                    .execute(Command::AgentKill { agent_id: agent.id });
            }
        }
        for base in self.daemon.worktree_bases() {
            for kind in ["sambl-worktrees", "sambl-plans"] {
                let _ = std::fs::remove_dir_all(base.join(kind).join(&self.daemon.instance_id));
            }
        }
    }
}

#[test]
fn the_stage_after_a_group_starts_from_every_member_merge() {
    let dir = TempGuard::new("barrier");
    let repo = dir.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "barrier@example.invalid"]);
    git(&repo, &["config", "user.name", "barrier"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("base.txt"), "base\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);

    let mut fixture = Cleanup {
        daemon: Daemon::in_memory().unwrap(),
        _dir: dir,
    };
    let daemon = &mut fixture.daemon;
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "barrier".into(),
            root: repo.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run_id = daemon.snapshot().unwrap().runs[0].id.clone();
    add_stage(daemon, &run_id, "member-a", Some("group"));
    add_stage(daemon, &run_id, "member-b", Some("group"));
    add_stage(daemon, &run_id, "after", None);

    // Auto start: dispatch launches a worker for each member, not `after`.
    daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: PlanSettings {
                worktree_policy: WorktreePolicy::Isolated,
                start_policy: StartPolicy::Auto,
                ..PlanSettings::default()
            },
        })
        .unwrap();
    let (attempt_a, agent_a, checkout_a) = running(daemon, &run_id, "member-a");
    let (attempt_b, agent_b, checkout_b) = running(daemon, &run_id, "member-b");
    assert!(attempts(daemon, &run_id, "after").is_empty());
    assert_ne!(checkout_a.path, checkout_b.path, "each member works alone");
    let plan_branch = checkout_a.plan_branch.clone().expect("a plan branch");

    // Each member commits its own work in its own checkout.
    let mut member_commits = Vec::new();
    for (checkout, file) in [(&checkout_a, "a.txt"), (&checkout_b, "b.txt")] {
        let cwd = Path::new(&checkout.path);
        std::fs::write(cwd.join(file), format!("{file}\n")).unwrap();
        git(cwd, &["add", "."]);
        git(cwd, &["commit", "-q", "-m", file]);
        member_commits.push(git(cwd, &["rev-parse", "HEAD"]));
    }

    // The first member's merge leaves the barrier closed.
    daemon
        .execute(Command::WorkerDone {
            run_id: run_id.clone(),
            attempt_id: attempt_a.clone(),
            agent_id: agent_a,
            outcome: AttemptStatus::Succeeded,
            summary: "a done".into(),
            handover: None,
        })
        .unwrap();
    assert_eq!(stage_status(daemon, &run_id, "member-a"), StageStatus::Done);
    assert_eq!(
        stage_status(daemon, &run_id, "member-b"),
        StageStatus::Running
    );
    assert!(
        attempts(daemon, &run_id, "after").is_empty(),
        "the stage after the group started before every member merged"
    );

    // The last member's merge opens it: `after` starts from the plan tip.
    daemon
        .execute(Command::WorkerDone {
            run_id: run_id.clone(),
            attempt_id: attempt_b.clone(),
            agent_id: agent_b,
            outcome: AttemptStatus::Succeeded,
            summary: "b done".into(),
            handover: None,
        })
        .unwrap();
    assert_eq!(stage_status(daemon, &run_id, "member-b"), StageStatus::Done);
    let tip = git(&repo, &["rev-parse", &plan_branch]);
    for commit in &member_commits {
        git(&repo, &["merge-base", "--is-ancestor", commit, &tip]);
    }
    let (_, _, next) = running(daemon, &run_id, "after");
    assert_eq!(next.plan_branch.as_deref(), Some(plan_branch.as_str()));
    assert_eq!(next.forked_from.as_deref(), Some(tip.as_str()));
    let next_cwd = Path::new(&next.path);
    assert_eq!(git(next_cwd, &["rev-parse", "HEAD"]), tip);
    for file in ["base.txt", "a.txt", "b.txt"] {
        assert!(next_cwd.join(file).is_file(), "{file} missing from `after`");
    }
}
