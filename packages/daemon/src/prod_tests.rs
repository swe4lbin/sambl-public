//! Production work on the user's go (`prod`): the config is the user's
//! only, named read checks run for the user, roles and orchestrators but
//! never for workers or ad hoc, and a release by SHA pushes fast-forwards
//! in config order on the user's Push only, stopping at the first failure.
//! Against temp repos with local bare `origin`s and shell commands as fake
//! checks.

use crate::prod;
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
    std::fs::write(dir.join(file), text).unwrap();
    git(dir, &["add", "-A"]);
    git(dir, &["commit", "-q", "-m", message]);
    git(dir, &["rev-parse", "HEAD"])
}

/// A command that runs longer than a second.
fn slow_command() -> &'static str {
    if cfg!(windows) {
        "ping -n 6 127.0.0.1 >nul"
    } else {
        "sleep 5"
    }
}

fn root(f: &Fixture) -> PathBuf {
    PathBuf::from(f.daemon.run_by_id(&f.plan).unwrap().root)
}

/// Register an agent of `run` in a pane titled `title` (profile `profile`).
fn agent(f: &mut Fixture, run: &RunId, id: &str, profile: &str, title: &str) {
    let pane: Pane = serde_json::from_value(serde_json::json!({
        "id": format!("pane-{id}"), "run_id": run.0, "title": title,
    }))
    .unwrap();
    f.daemon
        .journal
        .append(&Event::AgentSpawned {
            agent: Agent {
                id: AgentId(id.into()),
                profile: profile.into(),
                run_id: run.clone(),
                pane_id: pane.id.clone(),
            },
            pane,
        })
        .unwrap();
}

fn coordinator_agent(f: &mut Fixture) -> String {
    if f.agent().is_none() {
        f.send("user", "coordinator", "wake up", true).unwrap();
        f.pump();
    }
    f.agent().expect("the Coordinator woke").0
}

fn add_check(
    f: &mut Fixture,
    name: &str,
    command: &str,
    when: ProdWhen,
    repo: Option<&str>,
    timeout_secs: Option<u32>,
) {
    f.daemon
        .execute(Command::WorkspaceProdCheckAdd {
            workspace_id: f.workspace.clone(),
            name: name.into(),
            command: command.into(),
            when,
            repo: repo.map(str::to_string),
            timeout_secs,
            confirm_write: false,
            by: None,
        })
        .unwrap();
}

fn set_repo(f: &mut Fixture, repo: &str, branch: &str, order: Option<u32>) {
    f.daemon
        .execute(Command::WorkspaceProdSet {
            workspace_id: f.workspace.clone(),
            repo: repo.into(),
            release_branch: branch.into(),
            order,
            by: None,
        })
        .unwrap();
}

#[test]
fn the_production_config_is_the_users_only_and_writes_need_a_confirm() {
    let mut f = Fixture::new("prod-config");
    let workspace = f.workspace.clone();
    // Any agent is refused: by the command's issuer or the CLI's header.
    let by_agent = f
        .daemon
        .execute(Command::WorkspaceProdSet {
            workspace_id: workspace.clone(),
            repo: String::new(),
            release_branch: "master".into(),
            order: None,
            by: Some("agent-7".into()),
        })
        .unwrap_err()
        .to_string();
    assert!(by_agent.contains("only the user"), "{by_agent}");
    for command in [
        Command::WorkspaceProdCheckAdd {
            workspace_id: workspace.clone(),
            name: "rows".into(),
            command: "echo 1".into(),
            when: ProdWhen::Read,
            repo: None,
            timeout_secs: None,
            confirm_write: false,
            by: None,
        },
        Command::WorkspaceProdCheckRemove {
            workspace_id: workspace.clone(),
            name: "rows".into(),
            by: None,
        },
        Command::WorkspaceProdSet {
            workspace_id: workspace.clone(),
            repo: String::new(),
            release_branch: "master".into(),
            order: None,
            by: None,
        },
    ] {
        let refused = f.daemon.check_role_caller(Some("agent-7"), &command);
        assert!(refused.is_err(), "{command:?}");
        assert!(f.daemon.check_role_caller(None, &command).is_ok());
    }
    // The Coordinator's pane too.
    let coordinator = coordinator_agent(&mut f);
    let refused = f.daemon.check_role_caller(
        Some(&coordinator),
        &Command::WorkspaceProdCheckRemove {
            workspace_id: workspace.clone(),
            name: "rows".into(),
            by: None,
        },
    );
    assert!(refused.unwrap_err().to_string().contains("only the user"));

    // The user: plain branches only.
    let plus = f.daemon.execute(Command::WorkspaceProdSet {
        workspace_id: workspace.clone(),
        repo: String::new(),
        release_branch: "+master".into(),
        order: None,
        by: None,
    });
    assert!(plus.is_err());
    set_repo(&mut f, "", "master", None);
    add_check(&mut f, "rows", "echo 1", ProdWhen::Read, None, None);

    // Writes need the user's confirm; credentials are never stored.
    let write = |confirm_write| Command::WorkspaceProdCheckAdd {
        workspace_id: workspace.clone(),
        name: "purge".into(),
        command: "psql -c 'DELETE FROM sessions'".into(),
        when: ProdWhen::Deploy,
        repo: None,
        timeout_secs: Some(60),
        confirm_write,
        by: None,
    };
    let unconfirmed = f.daemon.execute(write(false)).unwrap_err().to_string();
    assert!(
        unconfirmed.contains("looks like a write (DELETE)"),
        "{unconfirmed}"
    );
    f.daemon.execute(write(true)).unwrap();
    let secret = f
        .daemon
        .execute(Command::WorkspaceProdCheckAdd {
            workspace_id: workspace.clone(),
            name: "leak".into(),
            command: "psql postgres://app:s3cretpass@db.example.com/app -c 'select 1'".into(),
            when: ProdWhen::Read,
            repo: None,
            timeout_secs: None,
            confirm_write: false,
            by: None,
        })
        .unwrap_err()
        .to_string();
    assert!(secret.contains("never stores credentials"), "{secret}");

    let show = f.daemon.prod_show(&workspace).unwrap();
    assert_eq!(show.config.repos.len(), 1);
    assert_eq!(show.config.repos[0].release_branch, "master");
    let names: Vec<&str> = show.config.checks.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["rows", "purge"]);
    assert!(show.config.checks[1].write_confirmed);
    assert_eq!(
        show.config.checks[0].timeout_secs,
        PROD_TIMEOUT_DEFAULT_SECS
    );
    f.daemon
        .execute(Command::WorkspaceProdCheckRemove {
            workspace_id: workspace.clone(),
            name: "purge".into(),
            by: None,
        })
        .unwrap();
    assert_eq!(f.daemon.production_config(&workspace).checks.len(), 1);
}

#[test]
fn a_named_read_check_runs_for_the_user_roles_and_orchestrators_only() {
    let mut f = Fixture::new("prod-check");
    let workspace = f.workspace.clone();
    let plan = f.plan.clone();
    // What the read prints: a count and a credential.
    std::fs::write(
        root(&f).join("rows.txt"),
        "rows 12\nDB_PASSWORD=hunter2hunter2\n",
    )
    .unwrap();
    let print = if cfg!(windows) {
        "type rows.txt"
    } else {
        "cat rows.txt"
    };
    add_check(&mut f, "rows", print, ProdWhen::Read, None, Some(30));
    add_check(
        &mut f,
        "slow",
        slow_command(),
        ProdWhen::Read,
        None,
        Some(1),
    );
    add_check(&mut f, "ci", "echo ci", ProdWhen::PostPush, None, None);
    agent(&mut f, &plan, "agent-orch", "orchestrator", "orchestrator");
    agent(&mut f, &plan, "agent-worker", "worker", "worker: stage-1");
    let run = |f: &mut Fixture, name: &str, by: Option<&str>| {
        let workspace = f.workspace.clone();
        prod::run_check(&mut f.daemon, &workspace, name, by)
            .map(|(run, output, _)| (run, output))
            .map_err(|error| error.to_string())
    };

    // Workers, unknown agents, unknown names and non-read commands: no.
    let worker = run(&mut f, "rows", Some("agent-worker")).unwrap_err();
    assert!(
        worker.contains("workers never touch production"),
        "{worker}"
    );
    let unknown = run(&mut f, "rows", Some("agent-nobody")).unwrap_err();
    assert!(unknown.contains("may not do production work"), "{unknown}");
    let ad_hoc = run(&mut f, "echo hi", None).unwrap_err();
    assert!(ad_hoc.contains("never an ad-hoc one"), "{ad_hoc}");
    assert!(ad_hoc.contains("rows, slow"), "{ad_hoc}");
    let release_only = run(&mut f, "ci", None).unwrap_err();
    assert!(release_only.contains("only in a release"), "{release_only}");
    assert!(f.daemon.journal.prod_runs().unwrap().is_empty());

    // The user, the orchestrator and the Coordinator: yes.
    let (by_user, output) = run(&mut f, "rows", None).unwrap();
    assert!(by_user.passed(), "{by_user:?}");
    assert_eq!(by_user.by, "user");
    assert_eq!(by_user.exit_code, Some(0));
    assert!(output.contains("rows 12"), "{output}");
    assert!(!output.contains("hunter2"), "masked: {output}");
    assert!(
        output.contains("[line hidden: looks like a password]"),
        "{output}"
    );
    let log = std::fs::read_to_string(&by_user.log).unwrap();
    assert!(log.contains("hunter2hunter2"), "the log has it all");
    assert!(Path::new(&by_user.log).starts_with(f.daemon.prod_logs_dir()));
    let (by_orchestrator, _) = run(&mut f, "rows", Some("agent-orch")).unwrap();
    assert_eq!(by_orchestrator.by, "agent-orch");
    let coordinator = coordinator_agent(&mut f);
    let (by_role, _) = run(&mut f, "rows", Some(&coordinator)).unwrap();
    assert_eq!(by_role.by, coordinator);

    // Its time limit.
    let (slow, _) = run(&mut f, "slow", None).unwrap();
    assert!(!slow.passed());
    assert_eq!(slow.exit_code, None);
    assert!(
        slow.error
            .as_deref()
            .is_some_and(|e| e.contains("timed out")),
        "{slow:?}"
    );

    // Journaled; the output never reaches the journal or a snapshot.
    let runs = f.daemon.journal.prod_runs().unwrap();
    assert_eq!(runs.len(), 4);
    assert_eq!(runs[0], by_user);
    let events = serde_json::to_string(&f.daemon.read_after(0, u64::MAX).unwrap()).unwrap();
    assert!(!events.contains("hunter2"));
    assert!(!events.contains("rows 12"));
    let snapshot = serde_json::to_string(&f.daemon.snapshot().unwrap()).unwrap();
    assert!(!snapshot.contains("hunter2"));
    assert!(!snapshot.contains("rows 12"));
    let log = f.daemon.prod_log(Some(&workspace)).unwrap();
    assert_eq!(log.runs.len(), 4);
    assert!(f
        .daemon
        .prod_log(Some("root:elsewhere"))
        .unwrap()
        .runs
        .is_empty());
    let show = f.daemon.prod_show(&workspace).unwrap();
    assert_eq!(show.last_runs.len(), 2, "rows and slow ran");

    // Over RPC the answer carries the run and the masked output; the CLI's
    // header stamps the asking agent.
    let rpc = f.daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 1,
        method: "cmd".into(),
        params: Command::ProdCheckRun {
            workspace_id: workspace.clone(),
            name: "rows".into(),
            by: None,
        },
        trace_id: None,
        request_id: None,
    });
    let result = rpc.result.expect("answered");
    assert_eq!(result["run"]["name"], "rows");
    assert!(!result["output"].as_str().unwrap().contains("hunter2"));
    let mut stamped = Command::ProdCheckRun {
        workspace_id: workspace,
        name: "rows".into(),
        by: None,
    };
    f.daemon
        .stamp_role_caller(Some("agent-worker"), &mut stamped);
    assert!(matches!(&stamped, Command::ProdCheckRun { by: Some(by), .. } if by == "agent-worker"));
}

/// Two repos below the workspace root (`api`, `web`), each with a bare
/// `origin` whose `master` is behind the local `develop`.
struct Shas {
    f: Fixture,
    repos: Vec<(String, PathBuf, PathBuf)>,
    /// `develop` of each repo, the SHA to release.
    develop: Vec<String>,
    /// `master` of each origin before.
    master: Vec<String>,
}

impl Shas {
    fn new(tag: &str) -> Self {
        let f = Fixture::new(&format!("prod-sha-{tag}"));
        let root = root(&f);
        let mut repos = Vec::new();
        let mut develop = Vec::new();
        let mut master = Vec::new();
        for name in ["api", "web"] {
            let repo = root.join(name);
            std::fs::create_dir_all(&repo).unwrap();
            let origin = root.parent().unwrap().join(format!("origin-{name}.git"));
            git(
                root.parent().unwrap(),
                &[
                    "init",
                    "-q",
                    "--bare",
                    "-b",
                    "master",
                    &format!("origin-{name}.git"),
                ],
            );
            git(&repo, &["init", "-q", "-b", "master"]);
            git(&repo, &["config", "user.email", "t@example.com"]);
            git(&repo, &["config", "user.name", "T"]);
            git(&repo, &["config", "core.autocrlf", "false"]);
            git(
                &repo,
                &["remote", "add", "origin", &origin.to_string_lossy()],
            );
            master.push(commit(&repo, "README.md", "hi\n", "start"));
            git(&repo, &["push", "-q", "origin", "master"]);
            git(&repo, &["checkout", "-q", "-b", "develop"]);
            commit(&repo, "a.txt", "a\n", &format!("{name}: feature a"));
            develop.push(commit(&repo, "b.txt", "b\n", &format!("{name}: feature b")));
            repos.push((name.to_string(), repo, origin));
        }
        let mut shas = Shas {
            f,
            repos,
            develop,
            master,
        };
        // web is added first but pushes second.
        set_repo(&mut shas.f, "web", "master", Some(2));
        set_repo(&mut shas.f, "api", "master", Some(1));
        shas
    }

    fn pins(&self) -> Vec<ReleasePin> {
        // Given web first: config order decides.
        vec![
            ReleasePin {
                repo: "web".into(),
                sha: self.develop[1].clone(),
            },
            ReleasePin {
                repo: "api".into(),
                sha: self.develop[0][..10].to_string(),
            },
        ]
    }

    fn propose(&mut self, by: Option<&str>) -> Result<String, String> {
        let workspace = self.f.workspace.clone();
        let pins = self.pins();
        prod::propose_sha(&mut self.f.daemon, &workspace, &pins, by)
            .map(|(ids, _)| ids[0].clone())
            .map_err(|error| error.to_string())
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

    fn brief(&self, id: &str) -> Brief {
        self.f.daemon.journal.brief(id).unwrap().unwrap()
    }

    fn origin_master(&self, index: usize) -> String {
        git(&self.repos[index].2, &["rev-parse", "master"])
    }

    fn repo(&self, index: usize) -> &Path {
        &self.repos[index].1
    }

    fn user_briefs(&self, kind: &str) -> Vec<Brief> {
        self.f
            .daemon
            .journal
            .briefs()
            .unwrap()
            .into_iter()
            .filter(|brief| brief.kind.as_deref() == Some(kind))
            .collect()
    }
}

#[test]
fn a_release_by_sha_pushes_fast_forwards_in_order_on_the_users_push_only() {
    let mut s = Shas::new("push");
    add_check(
        &mut s.f,
        "credits",
        "echo credits ok",
        ProdWhen::PrePush,
        None,
        None,
    );
    add_check(
        &mut s.f,
        "api-ci",
        "echo ci> post-push.txt",
        ProdWhen::PostPush,
        Some("api"),
        None,
    );
    add_check(
        &mut s.f,
        "web-deploy",
        "echo deployed> deployed.txt",
        ProdWhen::Deploy,
        Some("web"),
        None,
    );
    add_check(
        &mut s.f,
        "health",
        "echo healthy",
        ProdWhen::PostPush,
        None,
        None,
    );
    let plan = s.f.plan.clone();
    agent(
        &mut s.f,
        &plan,
        "agent-orch",
        "orchestrator",
        "orchestrator",
    );
    agent(&mut s.f, &plan, "agent-worker", "worker", "worker: stage-1");

    // Workers and a plain plan's orchestrator do not propose; nothing
    // unconfigured is pushed.
    for by in ["agent-worker", "agent-orch", "agent-nobody"] {
        let refused = s.propose(Some(by)).unwrap_err();
        assert!(
            refused.contains("release plan's orchestrator"),
            "{by}: {refused}"
        );
    }
    let workspace = s.f.workspace.clone();
    let unconfigured = prod::propose_sha(
        &mut s.f.daemon,
        &workspace,
        &[ReleasePin {
            repo: "docs".into(),
            sha: s.develop[0].clone(),
        }],
        None,
    )
    .unwrap_err()
    .to_string();
    assert!(
        unconfigured.contains("has no release branch"),
        "{unconfigured}"
    );

    // The Coordinator proposes.
    let coordinator = coordinator_agent(&mut s.f);
    let id = s.propose(Some(&coordinator)).unwrap();
    let brief = s.brief(&id);
    assert_eq!(brief.kind.as_deref(), Some(BRIEF_KIND_RELEASE));
    assert_eq!(brief.to, BriefTarget::User);
    let BriefBlock::Markdown { text } = &brief.blocks[0] else {
        panic!("markdown body");
    };
    let api_at = text.find("### 1. api → origin/master").expect(text);
    let web_at = text.find("### 2. web → origin/master").expect(text);
    assert!(api_at < web_at);
    for want in [
        "Fast-forward: yes",
        "(2 commits)",
        "api: feature b",
        "`credits`: `echo credits ok` (never run)",
        "`web-deploy`",
        "`api-ci`",
        "`health`",
        "never forced",
        "nothing is rolled back",
    ] {
        assert!(text.contains(want), "{want} in {text}");
    }
    assert!(text.contains(&format!("{}..{}", &s.master[0][..7], &s.develop[0][..7])));
    let Some(Command::ReleasePushSha { steps, .. }) = brief.actions[0].command.clone() else {
        panic!("push command");
    };
    let repos: Vec<&str> = steps.iter().map(|step| step.repo.as_str()).collect();
    assert_eq!(repos, ["api", "web"]);
    assert_eq!(steps[0].sha, s.develop[0], "the short SHA resolved");
    assert_eq!(s.propose(Some(&coordinator)).unwrap(), id, "asked once");

    // Not the command on its own, not an agent's or a role's answer.
    let rpc = s.f.daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 1,
        method: "cmd".into(),
        params: brief.actions[0].command.clone().unwrap(),
        trace_id: None,
        request_id: None,
    });
    assert!(rpc.error.is_some(), "{rpc:?}");
    let by_agent = s.answer(&id, "push", Some("agent-orch")).unwrap_err();
    assert!(by_agent.contains("only the user answers it"), "{by_agent}");
    let by_role = s.answer(&id, "push", Some(&coordinator)).unwrap_err();
    assert!(by_role.contains("only the user answers it"), "{by_role}");
    let role = s.f.coordinator();
    assert!(role_command_refusal(&role, brief.actions[0].command.as_ref().unwrap()).is_some());
    assert_eq!(s.origin_master(0), s.master[0]);
    assert_eq!(s.origin_master(1), s.master[1]);

    // The user's Push.
    s.answer(&id, "push", None).unwrap();
    assert_eq!(s.origin_master(0), s.develop[0]);
    assert_eq!(s.origin_master(1), s.develop[1]);
    assert_eq!(s.brief(&id).status, BriefStatus::Answered);
    assert!(s.repo(0).join("post-push.txt").is_file());
    assert!(s.repo(1).join("deployed.txt").is_file());
    let pushes = s.f.daemon.journal.release_pushes().unwrap();
    let pushed: Vec<(&str, Option<&str>, Option<&str>)> = pushes
        .iter()
        .map(|push| {
            (
                push.repo.as_str(),
                push.target_branch.as_deref(),
                push.brief_id.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        pushed,
        [
            ("api", Some("master"), Some(id.as_str())),
            ("web", Some("master"), Some(id.as_str()))
        ]
    );
    assert_eq!(pushes[0].from, s.master[0]);
    assert_eq!(pushes[0].to, s.develop[0]);
    assert_eq!(pushes[0].by, "user");
    let ran: Vec<(String, Option<String>)> =
        s.f.daemon
            .journal
            .prod_runs()
            .unwrap()
            .into_iter()
            .map(|run| (run.name, run.brief_id))
            .collect();
    let names: Vec<&str> = ran.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(names, ["credits", "api-ci", "web-deploy", "health"]);
    assert!(ran
        .iter()
        .all(|(_, brief)| brief.as_deref() == Some(id.as_str())));
    let told: Vec<OrchestrationMessage> =
        s.f.daemon
            .journal
            .messages_of_run(&role_run_id(&workspace, COORDINATOR_ROLE))
            .unwrap()
            .into_iter()
            .filter(|message| message.message_type == "release_pushed")
            .collect();
    assert_eq!(told.len(), 1);
    assert!(told[0].body.contains("ran to the end"), "{}", told[0].body);
    let log = s.f.daemon.prod_log(Some(&workspace)).unwrap();
    assert_eq!((log.runs.len(), log.pushes.len()), (4, 2));
    // It ran to the end: each repo's last release, with its tree.
    let records = s.f.daemon.journal.release_records().unwrap();
    let released: Vec<(&str, &str, &str, Option<&str>)> = records
        .iter()
        .map(|record| {
            (
                record.repo.as_str(),
                record.branch.as_str(),
                record.commit.as_str(),
                record.brief_id.as_deref(),
            )
        })
        .collect();
    assert_eq!(
        released,
        [
            ("api", "master", s.develop[0].as_str(), Some(id.as_str())),
            ("web", "master", s.develop[1].as_str(), Some(id.as_str()))
        ]
    );
    for (index, record) in records.iter().enumerate() {
        let tree = git(
            s.repo(index),
            &["rev-parse", &format!("{}^{{tree}}", s.develop[index])],
        );
        assert_eq!(record.tree, tree);
        assert_eq!(record.from, s.master[index]);
    }

    // Up to date: nothing left to propose.
    let nothing = s.propose(None).unwrap_err();
    assert!(
        nothing.contains("is at") && nothing.contains("already"),
        "{nothing}"
    );
}

#[test]
fn a_release_by_sha_refuses_non_fast_forwards_and_stops_at_the_first_failure() {
    let mut s = Shas::new("stop");
    // Origin moved past what develop holds: refused when proposed.
    let other = s.repo(0).parent().unwrap().join("other-api");
    git(
        s.repo(0).parent().unwrap(),
        &["clone", "-q", &s.repos[0].2.to_string_lossy(), "other-api"],
    );
    git(&other, &["config", "user.email", "o@example.com"]);
    git(&other, &["config", "user.name", "O"]);
    git(&other, &["config", "core.autocrlf", "false"]);
    let hotfix = commit(&other, "hotfix.txt", "fix\n", "hotfix on master");
    git(&other, &["push", "-q", "origin", "master"]);
    let refused = s.propose(None).unwrap_err();
    assert!(
        refused.contains("api: ") && refused.contains("not a fast-forward"),
        "{refused}"
    );
    assert!(s.user_briefs(BRIEF_KIND_RELEASE).is_empty());

    // Bring the hotfix into develop: a fast-forward again.
    git(
        s.repo(0),
        &["pull", "-q", "--no-rebase", "--no-edit", "origin", "master"],
    );
    s.develop[0] = git(s.repo(0), &["rev-parse", "HEAD"]);
    s.master[0] = hotfix;
    let id = s.propose(None).unwrap();

    // Origin moves again after the brief: the Push refuses api and pushes
    // nothing at all, web included.
    commit(&other, "late.txt", "late\n", "another hotfix");
    git(&other, &["push", "-q", "origin", "master"]);
    let late = git(&other, &["rev-parse", "HEAD"]);
    let stopped = s.answer(&id, "push", None).unwrap_err();
    assert!(stopped.contains("not a fast-forward"), "{stopped}");
    assert!(
        stopped.contains("Not done: push") && stopped.contains("of web"),
        "{stopped}"
    );
    assert_eq!(s.origin_master(0), late);
    assert_eq!(s.origin_master(1), s.master[1]);
    assert_eq!(s.brief(&id).status, BriefStatus::Withdrawn);
    let failed = s.user_briefs(BRIEF_KIND_RELEASE_FAILED);
    assert_eq!(failed.len(), 1);
    let BriefBlock::Markdown { text } = &failed[0].blocks[0] else {
        panic!("markdown body");
    };
    assert!(text.contains("Done:\n- nothing"), "{text}");
    assert!(text.contains("Nothing was forced or rolled back"), "{text}");
    assert!(s.f.daemon.journal.release_pushes().unwrap().is_empty());

    // A failing pre-push command of web: api is pushed and checked, web
    // is not pushed, its post-push command does not run.
    git(
        s.repo(0),
        &["pull", "-q", "--no-rebase", "--no-edit", "origin", "master"],
    );
    s.develop[0] = git(s.repo(0), &["rev-parse", "HEAD"]);
    add_check(
        &mut s.f,
        "api-ci",
        "echo ci> post-push.txt",
        ProdWhen::PostPush,
        Some("api"),
        None,
    );
    add_check(
        &mut s.f,
        "web-credits",
        "exit 1",
        ProdWhen::PrePush,
        Some("web"),
        None,
    );
    add_check(
        &mut s.f,
        "web-ci",
        "echo ci> post-push.txt",
        ProdWhen::PostPush,
        Some("web"),
        None,
    );
    let id = s.propose(None).unwrap();
    let stopped = s.answer(&id, "push", None).unwrap_err();
    assert!(
        stopped.contains("pre-push `web-credits` (web) failed: exited with code 1"),
        "{stopped}"
    );
    assert!(stopped.contains("post-push `web-ci`"), "{stopped}");
    assert_eq!(s.origin_master(0), s.develop[0], "api went out");
    assert_eq!(s.origin_master(1), s.master[1], "web did not");
    assert!(s.repo(0).join("post-push.txt").is_file());
    assert!(!s.repo(1).join("post-push.txt").exists());
    let pushes = s.f.daemon.journal.release_pushes().unwrap();
    assert_eq!(pushes.len(), 1);
    assert_eq!(pushes[0].repo, "api");
    // A release that stopped records no last release, api's push included.
    assert!(s.f.daemon.journal.release_records().unwrap().is_empty());
    let names: Vec<String> =
        s.f.daemon
            .journal
            .prod_runs()
            .unwrap()
            .into_iter()
            .map(|run| run.name)
            .collect();
    assert_eq!(names, ["api-ci", "web-credits"]);
    let failed = s.user_briefs(BRIEF_KIND_RELEASE_FAILED);
    assert_eq!(failed.len(), 2);
    let text = failed
        .iter()
        .find_map(|brief| match &brief.blocks[0] {
            BriefBlock::Markdown { text } if text.contains("web-credits") => Some(text.clone()),
            _ => None,
        })
        .expect("the second stop's brief");
    assert!(text.contains("- pushed master of api"), "{text}");
    assert!(text.contains("Not done:\n- push"), "{text}");

    // Not yet on web alone: the Coordinator is told, nothing moves.
    let workspace = s.f.workspace.clone();
    let (ids, _) = prod::propose_sha(
        &mut s.f.daemon,
        &workspace,
        &[ReleasePin {
            repo: "web".into(),
            sha: s.develop[1].clone(),
        }],
        None,
    )
    .unwrap();
    s.answer(&ids[0], "not-yet", None).unwrap();
    assert_eq!(s.origin_master(1), s.master[1]);
    let declined =
        s.f.daemon
            .journal
            .messages_of_run(&role_run_id(&workspace, COORDINATOR_ROLE))
            .unwrap()
            .into_iter()
            .filter(|message| message.message_type == "release_declined")
            .count();
    assert_eq!(declined, 1);
}

#[test]
fn a_release_plans_orchestrator_proposes_by_sha() {
    let mut s = Shas::new("release-plan");
    s.f.daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: PlanPreset::Release.testing(),
            name: "release".into(),
            root: root(&s.f).to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let release =
        s.f.daemon
            .snapshot()
            .unwrap()
            .runs
            .last()
            .unwrap()
            .id
            .clone();
    agent(
        &mut s.f,
        &release,
        "agent-release",
        "orchestrator",
        "orchestrator",
    );
    let id = s.propose(Some("agent-release")).unwrap();
    let BriefBlock::Markdown { text } = &s.brief(&id).blocks[0] else {
        panic!("markdown body");
    };
    assert!(
        text.contains(&format!("the orchestrator of {}", release.0)),
        "{text}"
    );
}
