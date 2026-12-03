//! The release train (ADR-008, "Release duty") against a temp repo with a
//! local bare `origin`: status, the release brief, refusal when tips moved,
//! push only on the user's Push answer, `ReleasePushed` replay, and the
//! Coordinator hearing of what happened (role pane fixture, test fakes).

use crate::release;
use crate::role_panes::*;
use crate::role_panes_tests::Fixture;
use crate::*;
use std::path::{Path, PathBuf};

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

fn commit(dir: &Path, file: &str, text: &str, message: &str) -> String {
    let path = dir.join(file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

const DEPLOY: &str = "name: Deploy\non:\n  push:\n    branches: [main]\njobs:\n  deploy:\n    environment: production\n    runs-on: ubuntu-latest\n    steps:\n      - run: npx prisma migrate deploy\n";

struct Release {
    f: Fixture,
    repo: PathBuf,
    origin: PathBuf,
    /// The tip `origin/main` started at.
    pushed: String,
    /// The plan's landing on main.
    landed: String,
}

impl Release {
    /// The fixture's workspace as a Git repo with a bare `origin` at its
    /// first commit, then the plan landed (a deploy workflow and a Prisma
    /// migration) on top of it, not pushed.
    fn new(tag: &str) -> Self {
        let f = Fixture::new(&format!("release-{tag}"));
        let repo = PathBuf::from(f.daemon.run_by_id(&f.plan).unwrap().root);
        let origin = repo.parent().unwrap().join("origin.git");
        git(
            repo.parent().unwrap(),
            &["init", "-q", "--bare", "-b", "main", "origin.git"],
        );
        git(&repo, &["init", "-q", "-b", "main"]);
        git(&repo, &["config", "user.email", "t@example.com"]);
        git(&repo, &["config", "user.name", "T"]);
        git(&repo, &["config", "core.autocrlf", "false"]);
        git(
            &repo,
            &["remote", "add", "origin", &origin.to_string_lossy()],
        );
        let pushed = commit(&repo, "README.md", "hi\n", "start");
        git(&repo, &["push", "-q", "origin", "main"]);
        commit(
            &repo,
            ".github/workflows/deploy.yml",
            DEPLOY,
            "deploy workflow",
        );
        let landed = commit(
            &repo,
            "prisma/migrations/20261105_init/migration.sql",
            "CREATE TABLE t (id int);\n",
            "add a table",
        );
        let mut release = Release {
            f,
            repo,
            origin,
            pushed,
            landed: landed.clone(),
        };
        release.land(&landed);
        release
    }

    fn land(&mut self, to: &str) {
        let plan = self.f.plan.clone();
        let since = self.f.daemon.journal.latest_seq().unwrap();
        self.f
            .daemon
            .journal
            .append(&Event::RunLanded {
                run_id: plan.clone(),
                repo: String::new(),
                base_branch: "main".into(),
                from: self.pushed.clone(),
                to: to.into(),
                at: self.f.daemon.now().to_string(),
            })
            .unwrap();
        self.f.daemon.notify_plan_landed(&plan, since).unwrap();
    }

    fn status(&mut self) -> RepoRelease {
        let workspace = self.f.workspace.clone();
        let mut states =
            release::status(&mut self.f.daemon, &workspace, None, false, None).unwrap();
        assert_eq!(states.len(), 1);
        states.remove(0)
    }

    fn propose(&mut self, by: Option<&str>) -> Result<Vec<String>, String> {
        let workspace = self.f.workspace.clone();
        release::propose(&mut self.f.daemon, &workspace, None, by)
            .map(|(briefs, _)| briefs)
            .map_err(|error| error.to_string())
    }

    fn brief(&self, id: &str) -> Brief {
        self.f.daemon.journal.brief(id).unwrap().unwrap()
    }

    fn answer(&mut self, id: &str, action: &str, by_id: Option<&str>) -> Result<Vec<u64>, String> {
        self.f
            .daemon
            .execute(Command::BriefAnswer {
                brief_id: id.into(),
                answer: BriefAnswer {
                    action: Some(action.into()),
                    ..Default::default()
                },
                by: None,
                by_id: by_id.map(str::to_string),
            })
            .map_err(|error| error.to_string())
    }

    fn origin_main(&self) -> String {
        git(&self.origin, &["rev-parse", "main"])
    }

    fn coordinator_messages(&self, message_type: &str) -> Vec<OrchestrationMessage> {
        // Release notices go in the role's own run, plan events in the plan's.
        [
            role_run_id(&self.f.workspace, COORDINATOR_ROLE),
            self.f.plan.clone(),
        ]
        .iter()
        .flat_map(|run| self.f.daemon.journal.messages_of_run(run).unwrap())
        .filter(|message| message.to == COORDINATOR_ROLE && message.message_type == message_type)
        .collect()
    }

    /// A failed after-landing check of the plan's landing.
    fn failed_check(&mut self) -> Check {
        let check: Check = serde_json::from_value(serde_json::json!({
            "id": "check-41",
            "run_id": self.f.plan.0,
            "purpose": "after-landing",
            "commands": [],
            "timeout_secs": 60,
            "log_path": "x.log",
            "started_at": "1",
            "started_by": "daemon",
            "status": "fail",
            "commit": self.landed,
            "failing_command": "npm test",
        }))
        .unwrap();
        self.f
            .daemon
            .journal
            .append(&Event::CheckStarted {
                check: check.clone(),
            })
            .unwrap();
        check
    }
}

#[test]
fn status_lists_landed_work_what_a_push_runs_and_checks() {
    let mut r = Release::new("status");
    r.failed_check();
    let state = r.status();
    assert_eq!(state.base_branch, "main");
    assert_eq!(state.local_sha.as_deref(), Some(r.landed.as_str()));
    assert_eq!(state.origin_sha.as_deref(), Some(r.pushed.as_str()));
    assert!(state.has_origin);
    assert_eq!((state.ahead, state.behind), (2, 0));
    assert_eq!(state.commits[0].subject, "add a table");
    assert_eq!(state.plans.len(), 1);
    assert_eq!(state.plans[0].run_id, r.f.plan);
    assert_eq!(state.plans[0].landed_to, r.landed);
    assert_eq!(state.push_triggers.len(), 1);
    assert_eq!(state.push_triggers[0].class, TriggerClass::Deploy);
    assert_eq!(state.pending_migrations.len(), 1);
    assert!(
        state.pending_migrations[0]
            .applied_by
            .as_deref()
            .is_some_and(|by| by.contains("prisma migrate deploy")),
        "{:?}",
        state.pending_migrations
    );
    assert_eq!(state.checks.len(), 1);
    assert_eq!(state.checks[0].status, CheckState::Fail);
    assert!(state.warnings.iter().any(|w| w.contains("check-41")));
    assert!(state.warnings.iter().any(|w| w.contains("deploy.yml")));
    assert!(state.pushable());

    // Cached for the snapshot; read again only once something moved.
    r.f.daemon.refresh_releases();
    let snapshot = r.f.daemon.snapshot().unwrap();
    assert_eq!(snapshot.releases.len(), 1);
    assert_eq!(snapshot.releases[0].ahead, 2);
    assert!(r.f.daemon.take_release_jobs().is_empty(), "throttled");
    r.f.daemon.refresh_releases();
    commit(&r.repo, "late.txt", "late\n", "a commit nobody landed");
    r.f.daemon.refresh_releases();
    let snapshot = r.f.daemon.snapshot().unwrap();
    assert_eq!(snapshot.releases[0].ahead, 3, "the base moved");
    assert_eq!(snapshot.releases[0].plans.len(), 1);

    // An unknown repo is refused, and no fetch from an agent.
    let workspace = r.f.workspace.clone();
    let unknown = release::status(&mut r.f.daemon, &workspace, Some("nope"), false, None);
    assert!(unknown.is_err());
    let fetch = release::status(&mut r.f.daemon, &workspace, None, true, Some("agent-9"));
    assert!(fetch
        .unwrap_err()
        .to_string()
        .contains("only the user or a role fetches"));
}

#[test]
fn the_release_brief_lists_the_work_and_pushes_only_on_the_users_push() {
    let mut r = Release::new("push");
    let ids = r.propose(None).unwrap();
    assert_eq!(ids.len(), 1);
    let brief = r.brief(&ids[0]);
    assert_eq!(brief.kind.as_deref(), Some(BRIEF_KIND_RELEASE));
    assert_eq!(brief.to, BriefTarget::User);
    assert_eq!(
        brief.title,
        format!(
            "Release the repo: push main {}..{}",
            &r.pushed[..7],
            &r.landed[..7]
        )
    );
    let BriefBlock::Markdown { text } = &brief.blocks[0] else {
        panic!("markdown body");
    };
    for want in [
        "\"plan\"",
        "add a table",
        "deploy workflow",
        "deploy: Deploy",
        "migration.sql",
        "Proposed by the user",
    ] {
        assert!(text.contains(want), "{want} in {text}");
    }
    let actions: Vec<&str> = brief.actions.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(actions, ["push", "not-yet"]);
    assert_eq!(
        r.propose(None).unwrap(),
        ids,
        "the same tips are asked once"
    );

    // Nothing pushes but the user's answer: not the command on its own,
    // not an agent's answer, not time passing.
    let Some(push) = brief.actions[0].command.clone() else {
        panic!("push command");
    };
    let rpc = r.f.daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 1,
        method: "cmd".into(),
        params: push,
        trace_id: None,
        request_id: None,
    });
    assert!(rpc.error.is_some(), "{rpc:?}");
    let by_agent = r.answer(&ids[0], "push", Some("agent-77")).unwrap_err();
    assert!(by_agent.contains("only the user answers it"), "{by_agent}");
    let header = r.f.daemon.check_role_caller(
        Some("agent-77"),
        &Command::BriefAnswer {
            brief_id: ids[0].clone(),
            answer: Default::default(),
            by: None,
            by_id: None,
        },
    );
    assert!(header.is_err());
    r.f.advance(60 * 60 * 1000);
    r.f.pump();
    assert_eq!(r.origin_main(), r.pushed, "nothing pushed yet");
    assert!(r.brief(&ids[0]).is_open());

    // The user's Push.
    r.answer(&ids[0], "push", None).unwrap();
    assert_eq!(r.origin_main(), r.landed);
    assert_eq!(r.brief(&ids[0]).status, BriefStatus::Answered);
    let pushes = r.f.daemon.journal.release_pushes().unwrap();
    assert_eq!(pushes.len(), 1);
    assert_eq!(
        (pushes[0].from.as_str(), pushes[0].to.as_str()),
        (r.pushed.as_str(), r.landed.as_str())
    );
    assert_eq!(pushes[0].plans, vec![r.f.plan.clone()]);
    assert_eq!(pushes[0].by, "user");
    assert_eq!(r.coordinator_messages("release_pushed").len(), 1);

    // Replayed from the journal file: a fresh connection reads it, and the
    // state shows it as the last push with nothing left to push.
    let file = r.f.daemon.journal_file().unwrap();
    let reopened = sambl_journal::Journal::open(&file).unwrap();
    assert_eq!(reopened.release_pushes().unwrap(), pushes);
    let state = r.status();
    assert_eq!(state.ahead, 0);
    assert_eq!(state.last_push.as_ref(), Some(&pushes[0]));
    let nothing = r.propose(None).unwrap_err();
    assert!(nothing.contains("nothing to release"), "{nothing}");

    // A failing after-landing check of pushed work reaches the
    // Coordinator, whatever it subscribed to.
    r.f.daemon
        .execute(Command::RoleEdit {
            workspace_id: r.f.workspace.clone(),
            role_id: COORDINATOR_ROLE.into(),
            name: None,
            charter: None,
            subscriptions: Some(Vec::new()),
            batch_minutes: None,
            model: None,
            budget_wakes: None,
            budget_tokens: None,
            stale_after_days: None,
            idle_minutes: None,
            keep_awake: None,
            memory_dir: None,
            refresh_at: None,
            refresh_turns: None,
            refresh_tokens: None,
            by: None,
        })
        .unwrap();
    let check = r.failed_check();
    r.f.daemon.notify_check_failed(&check).unwrap();
    let failed = r.coordinator_messages("check_failed");
    assert_eq!(failed.len(), 1);
    assert!(
        failed[0].body.contains("pushed to origin already"),
        "{}",
        failed[0].body
    );
}

#[test]
fn a_push_is_refused_when_a_tip_moved_and_not_yet_holds_the_tips() {
    let mut r = Release::new("moved");
    let ids = r.propose(None).unwrap();
    let later = commit(&r.repo, "late.txt", "late\n", "landed after the brief");
    let refused = r.answer(&ids[0], "push", None).unwrap_err();
    assert!(refused.contains("the tips moved"), "{refused}");
    assert_eq!(r.origin_main(), r.pushed, "nothing pushed");
    let brief = r.brief(&ids[0]);
    assert_eq!(brief.status, BriefStatus::Withdrawn);
    assert!(
        brief
            .reason
            .as_deref()
            .is_some_and(|why| why.contains("tips moved")),
        "{:?}",
        brief.reason
    );
    assert_eq!(r.coordinator_messages("release_push_failed").len(), 1);
    assert!(r.f.daemon.journal.release_pushes().unwrap().is_empty());

    // The Coordinator proposes the new tips; the user says Not yet.
    if r.f.agent().is_none() {
        r.f.send("user", "coordinator", "wake up", true).unwrap();
        r.f.pump();
    }
    let coordinator = r.f.agent().expect("the Coordinator woke").0;
    let ids = r.propose(Some(&coordinator)).unwrap();
    let brief = r.brief(&ids[0]);
    assert!(brief.title.ends_with(&later[..7]), "{}", brief.title);
    r.answer(&ids[0], "not-yet", None).unwrap();
    assert_eq!(r.origin_main(), r.pushed);
    assert_eq!(r.coordinator_messages("release_declined").len(), 1);
    let again = r.propose(Some(&coordinator)).unwrap_err();
    assert!(again.contains("Not yet"), "{again}");
    // The user may ask again.
    assert_eq!(r.propose(None).unwrap().len(), 1);

    // A worker is no proposer.
    let worker = r.propose(Some("agent-404")).unwrap_err();
    assert!(worker.contains("Coordinator or the user"), "{worker}");
}

#[test]
fn roles_may_read_fetch_and_propose_releases_but_never_push() {
    let r = Release::new("roles");
    let coordinator =
        r.f.daemon
            .journal
            .role(&r.f.workspace, COORDINATOR_ROLE)
            .unwrap()
            .unwrap();
    let refusal = |command: Command| role_command_refusal(&coordinator, &command);
    let workspace_id = r.f.workspace.clone();
    assert!(refusal(Command::ReleaseStatus {
        workspace_id: workspace_id.clone(),
        repo: None,
        fetch: false,
        by: None,
    })
    .is_none());
    assert!(refusal(Command::ReleasePropose {
        workspace_id: workspace_id.clone(),
        repo: None,
        by: None,
    })
    .is_none());
    assert!(refusal(Command::ReleaseStatus {
        workspace_id: workspace_id.clone(),
        repo: None,
        fetch: true,
        by: None,
    })
    .is_none());
    assert!(refusal(Command::ReleasePush {
        workspace_id,
        repo: String::new(),
        base_branch: "main".into(),
        from: String::new(),
        to: String::new(),
    })
    .is_some());
}
