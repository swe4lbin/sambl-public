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
                overrides: Vec::new(),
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
    // The last release: the pushed commit and its tree, from the brief.
    let records = r.f.daemon.journal.release_records().unwrap();
    assert_eq!(records.len(), 1);
    let record = &records[0];
    assert_eq!((record.repo.as_str(), record.branch.as_str()), ("", "main"));
    assert_eq!(record.commit, r.landed);
    assert_eq!(record.from, r.pushed);
    assert_eq!(
        record.tree,
        git(&r.repo, &["rev-parse", &format!("{}^{{tree}}", r.landed)])
    );
    assert_eq!(record.brief_id.as_deref(), Some(ids[0].as_str()));
    assert_eq!(record.check_id, None, "no check read that tree");
    let workspace = r.f.workspace.clone();
    assert_eq!(r.f.daemon.last_releases(&workspace, None).unwrap(), records);

    // Replayed from the journal file: a fresh connection reads it, and the
    // state shows it as the last push with nothing left to push.
    let file = r.f.daemon.journal_file().unwrap();
    let reopened = sambl_journal::Journal::open(&file).unwrap();
    assert_eq!(reopened.release_pushes().unwrap(), pushes);
    assert_eq!(reopened.release_records().unwrap(), records);
    let state = r.status();
    assert_eq!(state.ahead, 0);
    assert_eq!(state.last_push.as_ref(), Some(&pushes[0]));
    assert_eq!(state.last_release.as_ref(), Some(&records[0]));
    assert!(state.unchanged_since_release);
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

/// A push Git refuses (origin is gone) records nothing; a base whose tip
/// has the tree of the last release has nothing to release, even with
/// commits ahead; a real change makes it pushable again.
#[test]
fn a_failed_push_records_nothing_and_an_unchanged_base_has_nothing_to_release() {
    let mut r = Release::new("unchanged");
    let ids = r.propose(None).unwrap();
    let away = r.origin.with_extension("away");
    std::fs::rename(&r.origin, &away).unwrap();
    let failed = r.answer(&ids[0], "push", None).unwrap_err();
    assert!(failed.contains("git push origin main failed"), "{failed}");
    assert!(r.f.daemon.journal.release_pushes().unwrap().is_empty());
    assert!(r.f.daemon.journal.release_records().unwrap().is_empty());
    assert!(r.status().last_release.is_none());
    std::fs::rename(&away, &r.origin).unwrap();

    let ids = r.propose(None).unwrap();
    r.answer(&ids[0], "push", None).unwrap();
    assert_eq!(r.f.daemon.journal.release_records().unwrap().len(), 1);

    // A commit that changes no file: ahead of origin, same tree.
    git(&r.repo, &["commit", "-q", "--allow-empty", "-m", "empty"]);
    let state = r.status();
    assert_eq!(state.ahead, 1);
    assert!(state.unchanged_since_release);
    assert!(!state.pushable());
    assert!(
        state.warnings[0].starts_with(&format!(
            "unchanged since release {} ({} to main): nothing to release",
            ids[0],
            &r.landed[..7]
        )),
        "{:?}",
        state.warnings
    );
    let nothing = r.propose(None).unwrap_err();
    assert!(
        nothing.contains(&format!("the repo: unchanged since release {}", ids[0])),
        "{nothing}"
    );

    // A real change: something to release again.
    commit(&r.repo, "new.txt", "new\n", "a change");
    let state = r.status();
    assert!(!state.unchanged_since_release);
    assert!(state.pushable());
    assert!(r.propose(None).is_ok());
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
    assert!(r.f.daemon.journal.release_records().unwrap().is_empty());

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

impl Release {
    /// `branch` from `from` with one commit `origin` lacks; the root
    /// checkout goes back to main.
    fn branch_with_work(&self, branch: &str, from: &str) -> String {
        git(&self.repo, &["checkout", "-q", "-b", branch, from]);
        let file = format!("{}.txt", branch.replace('/', "-"));
        let tip = commit(&self.repo, &file, "work\n", &format!("work on {branch}"));
        git(&self.repo, &["checkout", "-q", "main"]);
        tip
    }

    /// The plan, based on `base`, landed `to` into it.
    fn landed_into(&mut self, base: &str, to: &str) {
        let plan = self.f.plan.clone();
        let event = Event::RunLanded {
            run_id: plan,
            repo: String::new(),
            base_branch: base.into(),
            from: self.pushed.clone(),
            to: to.into(),
            at: self.f.daemon.now().to_string(),
            overrides: Vec::new(),
        };
        self.f.daemon.journal.append(&event).unwrap();
    }

    fn open_release_briefs(&self) -> Vec<Brief> {
        self.f
            .daemon
            .journal
            .briefs()
            .unwrap()
            .into_iter()
            .filter(|brief| brief.is_open() && brief.kind.as_deref() == Some(BRIEF_KIND_RELEASE))
            .collect()
    }
}

#[test]
fn only_the_release_branch_of_a_repo_is_proposed_never_plan_session_or_other_bases() {
    let mut r = Release::new("branches");
    // A plan based on another plan's branch, landings into that branch, a
    // session branch and a feature branch: all with work origin lacks.
    let parent = "sambl/plan/1/run-7";
    let parent_tip = r.branch_with_work(parent, "main");
    let session_tip = r.branch_with_work("sambl/session/1/session-9", "main");
    let feature_tip = r.branch_with_work("feature/admin-ui", "main");
    let plan = r.f.plan.clone();
    r.f.daemon
        .journal
        .append(&Event::PlanBranchCreated {
            run_id: plan,
            branch: PlanRepoBranch {
                repo: String::new(),
                base_branch: parent.into(),
                plan_branch: "sambl/plan/1/run-8".into(),
                worktree: r
                    .repo
                    .parent()
                    .unwrap()
                    .join("plan-wt")
                    .to_string_lossy()
                    .into_owned(),
                forked_from: parent_tip.clone(),
                landed: None,
                unchanged: false,
            },
        })
        .unwrap();
    r.landed_into(parent, &parent_tip);
    r.landed_into("sambl/session/1/session-9", &session_tip);
    r.landed_into("feature/admin-ui", &feature_tip);

    // No workspace base: the branch checked out in the root (main).
    let ids = r.propose(None).unwrap();
    assert_eq!(ids.len(), 1, "{ids:?}");
    assert!(r.brief(&ids[0]).title.contains("push main "));
    let state = r.status();
    assert_eq!(state.base_branch, "main");
    r.f.daemon.refresh_releases();
    let bases: Vec<String> = (r.f.daemon.snapshot().unwrap().releases)
        .into_iter()
        .map(|state| state.base_branch)
        .collect();
    assert_eq!(bases, ["main"]);

    // A root checkout on a Sambl branch has no release branch.
    git(&r.repo, &["checkout", "-q", parent]);
    let none = r.propose(None).unwrap_err();
    assert!(none.contains("never released"), "{none}");
    git(&r.repo, &["checkout", "-q", "main"]);

    // The workspace base (develop) is the release branch: its brief only,
    // and main's older brief is withdrawn.
    git(&r.repo, &["branch", "develop", &r.pushed]);
    git(&r.repo, &["push", "-q", "origin", "develop"]);
    git(&r.repo, &["checkout", "-q", "develop"]);
    let develop_tip = commit(&r.repo, "develop.txt", "work\n", "work on develop");
    git(&r.repo, &["checkout", "-q", "main"]);
    r.f.daemon
        .execute(Command::WorkspaceSetBaseBranch {
            workspace_id: r.f.workspace.clone(),
            repo: String::new(),
            base_branch: "develop".into(),
            create_local: false,
        })
        .unwrap();
    let ids = r.propose(None).unwrap();
    assert_eq!(ids.len(), 1, "{ids:?}");
    let brief = r.brief(&ids[0]);
    assert_eq!(
        brief.title,
        format!(
            "Release the repo: push develop {}..{}",
            &r.pushed[..7],
            &develop_tip[..7]
        )
    );
    let open = r.open_release_briefs();
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0].id, ids[0]);
    assert_eq!(r.status().base_branch, "develop");
    let workspace = r.f.workspace.clone();
    let asked = release::propose(&mut r.f.daemon, &workspace, Some(""), None).unwrap();
    assert_eq!(asked.0, ids, "the same brief for --repo");

    // The user's Push pushes develop and nothing else.
    r.answer(&ids[0], "push", None).unwrap();
    assert_eq!(git(&r.origin, &["rev-parse", "develop"]), develop_tip);
    assert_eq!(r.origin_main(), r.pushed);
    for branch in [parent, "sambl/session/1/session-9", "feature/admin-ui"] {
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&r.origin)
            .args(["rev-parse", "--verify", "-q", branch])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{branch} pushed");
    }

    // develop has nothing left to push: nothing is raised, whatever the
    // other branches hold. Its tip is the tree the Push just released, so
    // the reason names that release.
    let nothing = r.propose(None).unwrap_err();
    assert!(
        nothing.contains(&format!("the repo: unchanged since release {}", ids[0])),
        "{nothing}"
    );
    let nothing = release::propose(&mut r.f.daemon, &workspace, Some(""), None)
        .unwrap_err()
        .to_string();
    assert!(nothing.contains("nothing to release"), "{nothing}");
    assert!(r.open_release_briefs().is_empty());
}
