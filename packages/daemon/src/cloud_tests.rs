//! Cloud workers, build stages 1 and 2 (docs/adr/009-cloud-workers.md): a
//! cloud stage waits with its refusal reason and the way to run it locally,
//! and never starts; local stages dispatch as before. Stage 2: the push
//! approval brief, the preflight and the push of the brief commit, only
//! ever into a local bare repo carrying the fake origin marker (test mode
//! refuses a real origin). Stage 3: the pushed attempt's session is
//! started by the fake `claude --cloud` (sambl-test-fakes, never the real
//! one: the test-mode guard panics on it) from the launcher clone, and runs
//! in the cloud; failed starts, and restarts after and during a start. No
//! agent is launched: free space reads as nearly none, so a local stage
//! stops at its checkout ("Waiting for disk space").

use crate::tests::{git_in, plan_on, test_repo};
use crate::*;
use sambl_natives::scratch::TempGuard;

/// A daemon whose worktrees go under `root` with no free space: local
/// dispatches wait for disk space instead of launching a worker.
fn daemon(root: &TempGuard) -> Daemon {
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(root.to_path_buf());
    daemon.set_free_space_probe(|_| Some(1 << 20));
    daemon
}

fn auto_start(daemon: &mut Daemon, run_id: &RunId) {
    let settings = daemon.run_by_id(run_id).unwrap().settings;
    daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Auto,
                ..settings
            },
        })
        .unwrap();
}

fn add_stage(daemon: &mut Daemon, run_id: &RunId, runs_on: Option<RunsOn>) -> StageId {
    daemon
        .execute(Command::PlanAddStage {
            run_id: run_id.clone(),
            stage_kind: StageKind::Implementor,
            title: "work".into(),
            spec: "do it".into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: None,
            runs_on,
            by: None,
        })
        .unwrap();
    let run = daemon.run_by_id(run_id).unwrap();
    run.pipeline.stages.last().unwrap().clone()
}

/// The one attempt of `stage`: created, with no agent, its reason.
fn waiting_reason(daemon: &Daemon, run_id: &RunId, stage: &StageId) -> String {
    let attempts: Vec<StageAttempt> = daemon
        .journal
        .attempts()
        .unwrap()
        .into_iter()
        .filter(|attempt| attempt.run_id == *run_id && attempt.stage_id == *stage)
        .collect();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(attempts[0].status, AttemptStatus::Created, "{attempts:?}");
    assert_eq!(attempts[0].agent_id, None, "nothing starts: {attempts:?}");
    assert_eq!(
        daemon.stage_for_run(run_id, stage).unwrap().status,
        StageStatus::Queued
    );
    attempts[0].exit_reason.clone().unwrap_or_default()
}

/// The snapshot's wait for `stage`, as the UI and `plan status` show it.
fn shown_wait(daemon: &Daemon, stage: &StageId) -> String {
    daemon
        .snapshot()
        .unwrap()
        .stage_waits
        .into_iter()
        .find(|wait| wait.stage_id == *stage)
        .map(|wait| wait.wait_reason)
        .unwrap_or_default()
}

/// A real GitHub origin's wait in test mode: nothing is pushed there.
const GITHUB_REFUSED: &str = "nothing pushed: test mode pushes only to a fake origin";

fn set_global_cloud(daemon: &mut Daemon, enabled: bool) {
    let mut settings = daemon.journal.global_settings().unwrap();
    settings.cloud_workers.enabled = enabled;
    daemon.execute(Command::SettingsSet { settings }).unwrap();
}

fn set_workspace_cloud(daemon: &mut Daemon, repo: &Path, run_id: &RunId, enabled: Option<bool>) {
    daemon
        .execute(Command::WorkspaceSetCloudWorkers {
            workspace_id: workspace_key(&repo.to_string_lossy(), run_id),
            enabled,
        })
        .unwrap();
}

#[test]
fn a_cloud_stage_waits_while_off_then_for_the_cloud_start_and_never_starts() {
    let root = TempGuard::new("cloud-off");
    let mut daemon = daemon(&root);
    let (repo, _) = test_repo("cloud-off");
    git_in(
        &repo,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    let run_id = plan_on(&mut daemon, &repo, "cloud", WorktreePolicy::Isolated);
    let stage = add_stage(&mut daemon, &run_id, Some(RunsOn::Cloud));
    assert_eq!(
        daemon.stage_for_run(&run_id, &stage).unwrap().runs_on,
        Some(RunsOn::Cloud)
    );
    auto_start(&mut daemon, &run_id);

    // Off by default: it waits, and says how to run it locally.
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.starts_with(
            "Waiting for cloud: cloud workers are off (run it locally with sambl plan edit --run "
        ),
        "{reason}"
    );
    assert!(reason.contains("--runs-on local"), "{reason}");
    assert!(reason.contains("--cloud-workers on"), "{reason}");
    let shown = shown_wait(&daemon, &stage);
    assert!(
        shown.starts_with("cloud: cloud workers are off ("),
        "{shown}"
    );
    assert!(waits::needs_person(&shown));
    assert_eq!(waits::wait_key(&shown), "cloud: cloud workers are off");

    // On for the workspace: on to the push, which test mode refuses for a
    // real GitHub origin before asking anything.
    set_workspace_cloud(&mut daemon, &repo, &run_id, Some(true));
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.starts_with(
            "Waiting for cloud: nothing pushed: test mode pushes only to a fake origin (a local bare repo marked sambl-fake-origin), not https://github.com/o/r.git (run it locally"
        ),
        "{reason}"
    );
    // The workspace follows the machine again: off.
    set_workspace_cloud(&mut daemon, &repo, &run_id, None);
    assert!(waiting_reason(&daemon, &run_id, &stage).contains("cloud workers are off"));
    let record = daemon.workspace_settings_of(&daemon.run_by_id(&run_id).unwrap());
    assert_eq!(record.cloud_workers, None, "an empty override is dropped");
    // The machine's setting on: on to the push again.
    set_global_cloud(&mut daemon, true);
    assert!(waiting_reason(&daemon, &run_id, &stage).contains(GITHUB_REFUSED));
    // A workspace's own off wins over the machine's on.
    set_workspace_cloud(&mut daemon, &repo, &run_id, Some(false));
    assert!(waiting_reason(&daemon, &run_id, &stage).contains("cloud workers are off"));

    // A running stage keeps where it runs; a queued one may change.
    let running = add_stage(&mut daemon, &run_id, None);
    daemon
        .journal
        .append(&Event::StageUpdated {
            run_id: run_id.clone(),
            stage_id: running.clone(),
            status: StageStatus::Running,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        })
        .unwrap();
    let error = daemon
        .execute(Command::PlanEditStage {
            run_id: run_id.clone(),
            stage_id: running,
            stage_kind: None,
            title: None,
            spec: None,
            parallel_group: None,
            repos: None,
            test_level: None,
            clear_test_level: false,
            test_level_reason: None,
            runs_on: Some(RunsOn::Cloud),
            by: None,
        })
        .unwrap_err()
        .to_string();
    assert!(error.contains("--runs-on"), "{error}");
}

#[test]
fn stages_without_a_github_origin_are_refused() {
    let root = TempGuard::new("cloud-origin");
    let mut daemon = daemon(&root);
    let (repo, _) = test_repo("cloud-origin");
    let run_id = plan_on(&mut daemon, &repo, "cloud", WorktreePolicy::Isolated);
    set_global_cloud(&mut daemon, true);
    let stage = add_stage(&mut daemon, &run_id, Some(RunsOn::Cloud));
    auto_start(&mut daemon, &run_id);
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.starts_with(
            "Waiting for cloud: the repo has no origin remote on github.com (run it locally"
        ),
        "{reason}"
    );

    // A token in the URL never reaches the reason.
    git_in(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            "https://user:s3cret@gitlab.example.com/o/r.git",
        ],
    );
    daemon.reconcile_waiting_stages().unwrap();
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.starts_with(
            "Waiting for cloud: the origin of the repo is on gitlab.example.com, not github.com ("
        ),
        "{reason}"
    );
    assert!(!reason.contains("s3cret"), "{reason}");

    git_in(
        &repo,
        &["remote", "set-url", "origin", "git@github.com:o/r.git"],
    );
    daemon.reconcile_waiting_stages().unwrap();
    assert!(waiting_reason(&daemon, &run_id, &stage).contains(GITHUB_REFUSED));
}

#[test]
fn a_stage_over_several_repos_is_refused() {
    let root = TempGuard::new("cloud-multi");
    let workspace = TempGuard::new("cloud-multi-ws");
    let mut daemon = daemon(&root);
    for repo in ["acme-web", "acme-api"] {
        let dir = workspace.join(repo);
        std::fs::create_dir_all(&dir).unwrap();
        git_in(&dir, &["init", "-q", "-b", "main"]);
        git_in(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    }
    git_in(
        &workspace.join("acme-web"),
        &[
            "remote",
            "add",
            "origin",
            "https://github.com/o/acme-web.git",
        ],
    );
    set_global_cloud(&mut daemon, true);
    let run_id = plan_on(&mut daemon, &workspace, "multi", WorktreePolicy::Isolated);
    let stage = add_stage(&mut daemon, &run_id, Some(RunsOn::Cloud));
    auto_start(&mut daemon, &run_id);
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.starts_with(
            "Waiting for cloud: a cloud step works in one GitHub repo, this one in 2: acme-api, acme-web (run it locally"
        ),
        "{reason}"
    );

    // Pinned to one repo, that repo's origin decides.
    let edit = |repos: &[&str]| Command::PlanEditStage {
        run_id: run_id.clone(),
        stage_id: stage.clone(),
        stage_kind: None,
        title: None,
        spec: None,
        parallel_group: None,
        repos: Some(repos.iter().map(|repo| repo.to_string()).collect()),
        test_level: None,
        clear_test_level: false,
        test_level_reason: None,
        runs_on: None,
        by: None,
    };
    daemon.execute(edit(&["acme-api"])).unwrap();
    assert!(waiting_reason(&daemon, &run_id, &stage)
        .starts_with("Waiting for cloud: repo acme-api has no origin remote on github.com"),);
    daemon.execute(edit(&["acme-web"])).unwrap();
    assert!(waiting_reason(&daemon, &run_id, &stage).contains(GITHUB_REFUSED));
}

#[test]
fn local_stages_dispatch_as_before_and_run_locally_lifts_the_wait() {
    let root = TempGuard::new("cloud-local");
    let mut daemon = daemon(&root);
    let (repo, _) = test_repo("cloud-local");
    git_in(
        &repo,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    set_global_cloud(&mut daemon, true);
    // No `runs_on` and an explicit local both reach the checkout, which
    // waits for disk space as any local worker's would.
    for (name, runs_on) in [("default", None), ("local", Some(RunsOn::Local))] {
        let run_id = plan_on(&mut daemon, &repo, name, WorktreePolicy::Isolated);
        let stage = add_stage(&mut daemon, &run_id, runs_on);
        auto_start(&mut daemon, &run_id);
        let reason = waiting_reason(&daemon, &run_id, &stage);
        assert!(
            reason.starts_with("Waiting for disk space"),
            "{name}: {reason}"
        );
    }

    // "Run locally": the cloud stage's wait lifts and it dispatches as a
    // local stage.
    let run_id = plan_on(&mut daemon, &repo, "cloud", WorktreePolicy::Isolated);
    let stage = add_stage(&mut daemon, &run_id, Some(RunsOn::Cloud));
    auto_start(&mut daemon, &run_id);
    assert!(waiting_reason(&daemon, &run_id, &stage).starts_with(cloud::CLOUD_WAIT));
    daemon
        .execute(Command::PlanEditStage {
            run_id: run_id.clone(),
            stage_id: stage.clone(),
            stage_kind: None,
            title: None,
            spec: None,
            parallel_group: None,
            repos: None,
            test_level: None,
            clear_test_level: false,
            test_level_reason: None,
            runs_on: Some(RunsOn::Local),
            by: None,
        })
        .unwrap();
    assert_eq!(
        daemon.stage_for_run(&run_id, &stage).unwrap().runs_on,
        Some(RunsOn::Local)
    );
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(reason.starts_with("Waiting for disk space"), "{reason}");
}

// -- Build stage 2: approval, preflight, brief commit and push --------------------

/// A bare repo standing in for GitHub: test mode pushes only to one
/// carrying the fake origin marker.
fn fake_origin(tag: &str) -> TempGuard {
    let bare = TempGuard::new(tag);
    git_in(&bare, &["init", "-q", "--bare", "-b", "main"]);
    std::fs::write(
        bare.join(cloud_push::FAKE_ORIGIN_FILE),
        cloud_push::FAKE_ORIGIN_MARKER,
    )
    .unwrap();
    bare
}

/// Every ref of `repo` (`git for-each-ref`).
fn refs_of(repo: &Path) -> Vec<String> {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(["for-each-ref", "--format=%(refname)"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

fn git_out(repo: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

/// A repo whose origin is `origin`, with cloud workers on.
fn cloud_repo(daemon: &mut Daemon, tag: &str, origin: &Path) -> PathBuf {
    let (repo, _) = test_repo(tag);
    git_in(
        &repo,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    );
    set_global_cloud(daemon, true);
    repo
}

fn cloud_plan(daemon: &mut Daemon, repo: &Path, name: &str) -> (RunId, StageId) {
    let run_id = plan_on(daemon, repo, name, WorktreePolicy::Isolated);
    let stage = add_stage(daemon, &run_id, Some(RunsOn::Cloud));
    auto_start(daemon, &run_id);
    (run_id, stage)
}

/// The push approval briefs, oldest first.
fn approval_briefs(daemon: &Daemon) -> Vec<Brief> {
    daemon
        .journal
        .briefs()
        .unwrap()
        .into_iter()
        .filter(cloud::is_push_approval)
        .collect()
}

fn answer(
    daemon: &mut Daemon,
    brief: &str,
    action: &str,
    by_id: Option<&str>,
) -> Result<Vec<u64>, String> {
    daemon
        .execute(Command::BriefAnswer {
            brief_id: brief.into(),
            answer: BriefAnswer {
                action: Some(action.into()),
                ..Default::default()
            },
            by: None,
            by_id: by_id.map(str::to_string),
        })
        .map_err(|error| error.to_string())
}

fn the_attempt(daemon: &Daemon, run_id: &RunId, stage: &StageId) -> StageAttempt {
    daemon.active_attempt(run_id, stage).unwrap().unwrap()
}

/// The starts the fake `claude --cloud` made from `origin`, one line each:
/// branch, commit, the `SAMBL_`/`CLAUDE`/`ANTHROPIC` variables it got
/// (`-`: none), task; tab-separated.
fn fake_starts(origin: &Path) -> Vec<String> {
    std::fs::read_to_string(origin.join("sambl-fake-cloud-starts.txt"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

/// How the fake `claude --cloud` answers starts from `origin`.
fn fake_cloud_mode(origin: &Path, mode: &str) {
    std::fs::write(origin.join("sambl-fake-cloud.txt"), mode).unwrap();
}

/// `stage`'s attempt runs in the cloud (running, no agent, no wait, its
/// stage running); its session, `""` when unknown.
fn running_session(daemon: &Daemon, run_id: &RunId, stage: &StageId) -> String {
    let attempt = the_attempt(daemon, run_id, stage);
    assert_eq!(attempt.status, AttemptStatus::Running, "{attempt:?}");
    assert_eq!(attempt.agent_id, None, "{attempt:?}");
    assert_eq!(attempt.exit_reason, None, "{attempt:?}");
    assert_eq!(
        daemon.stage_for_run(run_id, stage).unwrap().status,
        StageStatus::Running
    );
    let cloud = attempt.cloud.unwrap();
    assert!(
        cloud.start_begun_at.is_some() && cloud.started_at.is_some(),
        "{cloud:?}"
    );
    cloud.session.unwrap_or_default()
}

/// Every attempt of `stage`, oldest first.
fn attempts_of(daemon: &Daemon, run_id: &RunId, stage: &StageId) -> Vec<StageAttempt> {
    daemon
        .journal
        .attempts()
        .unwrap()
        .into_iter()
        .filter(|attempt| attempt.run_id == *run_id && attempt.stage_id == *stage)
        .collect()
}

/// Attention items of `kind`.
fn items(daemon: &Daemon, kind: &str) -> Vec<AttentionItem> {
    daemon
        .attention()
        .unwrap()
        .into_iter()
        .filter(|item| item.kind.as_deref() == Some(kind))
        .collect()
}

/// Allow the workspace's (one) push approval brief.
fn allow_pushes(daemon: &mut Daemon) {
    let brief = approval_briefs(daemon).remove(0);
    answer(daemon, &brief.id, "allow", None).unwrap();
}

#[test]
fn an_approved_cloud_stage_pushes_one_brief_commit_into_the_fake_origin_once() {
    let root = TempGuard::new("cloud-push");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-push-origin");
    let repo = cloud_repo(&mut daemon, "cloud-push", &origin);
    let main_before = git_out(&repo, &["rev-parse", "main"]);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");

    // Not approved: one brief to the user, nothing pushed.
    let reason = waiting_reason(&daemon, &run_id, &stage);
    let briefs = approval_briefs(&daemon);
    assert_eq!(briefs.len(), 1, "{briefs:?}");
    let brief = briefs[0].clone();
    let origin_url = origin.to_string_lossy().into_owned();
    assert_eq!(
        reason,
        format!(
            "Waiting for cloud: waiting for your approval to push sambl/cloud/* branches to {origin_url} ({}) (run it locally with sambl plan edit --run {} --stage {} --runs-on local)",
            brief.id, run_id.0, stage.0
        )
    );
    assert_eq!(brief.kind.as_deref(), Some(BRIEF_KIND_APPROVAL));
    assert_eq!(brief.to, BriefTarget::User);
    let attempt = the_attempt(&daemon, &run_id, &stage);
    let BriefBlock::Markdown { text } = &brief.blocks[0] else {
        panic!("markdown body: {brief:?}");
    };
    for part in [
        format!("- Origin: {origin_url}\n"),
        format!("`sambl/cloud/{}/{}`", run_id.0, attempt.id),
        format!("`sambl/cloud/{}/{}-result`", run_id.0, attempt.id),
        "- CI: no GitHub Actions workflow runs on a push of these branches".into(),
        "https://github.com/apps/claude".into(),
        "--runs-on local".into(),
    ] {
        assert!(text.contains(&part), "{part}\n{text}");
    }
    assert!(refs_of(&origin).is_empty(), "nothing pushed yet");

    // Asked once: dispatch again, and a second plan of the workspace.
    daemon.reconcile_waiting_stages().unwrap();
    let (run_2, stage_2) = cloud_plan(&mut daemon, &repo, "cloud-2");
    assert!(waiting_reason(&daemon, &run_2, &stage_2).contains(&brief.id));
    assert_eq!(approval_briefs(&daemon).len(), 1);

    // Only the user's answer approves: not the command on its own, not an
    // agent's answer.
    let approve = brief.actions[0].command.clone().unwrap();
    let rpc = daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 1,
        method: "cmd".into(),
        params: approve,
        trace_id: None,
        request_id: None,
    });
    assert!(rpc.error.is_some(), "{rpc:?}");
    let by_agent = answer(&mut daemon, &brief.id, "allow", Some("agent-77")).unwrap_err();
    assert!(by_agent.contains("only the user answers it"), "{by_agent}");
    assert!(refs_of(&origin).is_empty());

    // Allow: remembered for the workspace, and both steps push their own
    // branch, nothing else.
    answer(&mut daemon, &brief.id, "allow", None).unwrap();
    let run = daemon.run_by_id(&run_id).unwrap();
    let approval = daemon
        .workspace_settings_of(&run)
        .cloud_workers
        .and_then(|own| own.push_approved)
        .unwrap();
    assert_eq!(approval.origin, origin_url);
    let attempt_2 = the_attempt(&daemon, &run_2, &stage_2);
    let mut expected = vec![
        format!("refs/heads/sambl/cloud/{}/{}", run_id.0, attempt.id),
        format!("refs/heads/sambl/cloud/{}/{}", run_2.0, attempt_2.id),
    ];
    expected.sort();
    assert_eq!(refs_of(&origin), expected);
    assert_eq!(approval_briefs(&daemon).len(), 1, "asked once");

    // The pushed commit: the plan tip plus only the brief.
    let attempt = the_attempt(&daemon, &run_id, &stage);
    let cloud = attempt.cloud.clone().unwrap();
    assert_eq!(
        cloud.branch,
        format!("sambl/cloud/{}/{}", run_id.0, attempt.id)
    );
    assert_eq!(cloud.result_branch, format!("{}-result", cloud.branch));
    assert_eq!(cloud.status_branch, format!("{}-status", cloud.branch));
    assert_eq!(cloud.origin, origin_url);
    assert_eq!(cloud.base_commit, main_before);
    assert_eq!(
        git_out(
            &origin,
            &["rev-parse", &format!("refs/heads/{}", cloud.branch)]
        ),
        cloud.brief_commit
    );
    assert_eq!(
        git_out(&origin, &["rev-parse", &format!("{}^", cloud.brief_commit)]),
        main_before
    );
    assert_eq!(
        git_out(
            &origin,
            &["diff", "--name-only", &main_before, &cloud.brief_commit]
        ),
        cloud_push::BRIEF_PATH
    );
    let brief_text = git_out(
        &origin,
        &[
            "show",
            &format!("{}:{}", cloud.brief_commit, cloud_push::BRIEF_PATH),
        ],
    );
    for part in [
        format!("git push origin HEAD:refs/heads/{}", cloud.result_branch),
        format!("git push origin \"$c:refs/heads/{}\"", cloud.status_branch),
        format!("git commit-tree {}", cloud_push::EMPTY_TREE),
        "Never run a bare `git push`".into(),
        "never force-push".into(),
        "do it".into(),
    ] {
        assert!(brief_text.contains(&part), "{part}\n{brief_text}");
    }
    assert!(!brief_text.contains("sambl worker"), "{brief_text}");
    assert!(knowledge::secret_findings(&brief_text).is_empty());

    // Started once, from the launcher clone: the attempt runs in the
    // cloud, with no agent.
    let session = running_session(&daemon, &run_id, &stage);
    assert_eq!(cloud.session.as_deref(), Some(session.as_str()));
    let starts = fake_starts(&origin);
    assert_eq!(starts.len(), 2, "one start per plan: {starts:?}");
    assert!(
        starts
            .iter()
            .any(|start| start.starts_with(&format!("{}	{}	-	", cloud.branch, cloud.brief_commit))),
        "{starts:?}"
    );

    // Never pushed or started twice: with the plan tip moved, dispatch
    // finds it running; no new brief commit, the pushed branch as it was.
    let brief_ref = cloud_push::brief_ref(&attempt.id);
    assert_eq!(
        git_out(&repo, &["rev-parse", &brief_ref]),
        cloud.brief_commit
    );
    git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "more"]);
    let main_after = git_out(&repo, &["rev-parse", "main"]);
    daemon.reconcile_waiting_stages().unwrap();
    assert_eq!(running_session(&daemon, &run_id, &stage), session);
    assert_eq!(
        the_attempt(&daemon, &run_id, &stage).cloud,
        Some(cloud.clone())
    );
    assert_eq!(fake_starts(&origin).len(), 2);
    assert_eq!(
        git_out(&repo, &["rev-parse", &brief_ref]),
        cloud.brief_commit
    );
    assert_eq!(
        git_out(
            &origin,
            &["rev-parse", &format!("refs/heads/{}", cloud.branch)]
        ),
        cloud.brief_commit
    );
    assert_eq!(refs_of(&origin), expected);

    // The user's checkout is as it was.
    assert_eq!(git_out(&repo, &["rev-parse", "main"]), main_after);
    assert_eq!(git_out(&repo, &["status", "--porcelain"]), "");
    assert_eq!(
        git_out(&repo, &["branch", "--list", "sambl/cloud/*"]),
        "",
        "no local branch"
    );
}

#[test]
fn a_github_origin_is_refused_in_test_mode_before_anything_is_asked_or_pushed() {
    let root = TempGuard::new("cloud-gh");
    let mut daemon = daemon(&root);
    let (repo, _) = test_repo("cloud-gh");
    git_in(
        &repo,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    set_global_cloud(&mut daemon, true);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(reason.contains(GITHUB_REFUSED), "{reason}");
    assert!(reason.contains("--runs-on local"), "{reason}");
    assert!(approval_briefs(&daemon).is_empty());
    assert_eq!(the_attempt(&daemon, &run_id, &stage).cloud, None);

    // The push itself refuses it too.
    let head = git_out(&repo, &["rev-parse", "HEAD"]);
    let dest = format!("refs/heads/sambl/cloud/{}/x", run_id.0);
    let error = cloud_push::guarded_push(&repo, &head, &dest, true).unwrap_err();
    assert!(
        error.starts_with("refusing to push to https://github.com/o/r.git in test mode"),
        "{error}"
    );
    // A bare repo without the marker is no fake origin.
    let unmarked = TempGuard::new("cloud-gh-unmarked");
    git_in(&unmarked, &["init", "-q", "--bare"]);
    git_in(
        &repo,
        &["remote", "set-url", "origin", &unmarked.to_string_lossy()],
    );
    let error = cloud_push::guarded_push(&repo, &head, &dest, true).unwrap_err();
    assert!(error.contains("in test mode"), "{error}");
    assert!(refs_of(&unmarked).is_empty());
}

#[test]
fn the_guarded_push_writes_only_cloud_branches_and_never_forces() {
    let origin = fake_origin("cloud-guard-origin");
    let (repo, _) = test_repo("cloud-guard");
    git_in(
        &repo,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    );
    let head = git_out(&repo, &["rev-parse", "HEAD"]);
    for dest in [
        "refs/heads/main",
        "refs/heads/sambl/plan/1/run-1",
        "refs/tags/sambl/cloud/x",
        "+refs/heads/sambl/cloud/x",
    ] {
        let error = cloud_push::guarded_push(&repo, &head, dest, true).unwrap_err();
        assert!(error.starts_with("refusing to push to"), "{dest}: {error}");
    }
    assert!(refs_of(&origin).is_empty());
    cloud_push::guarded_push(&repo, &head, "refs/heads/sambl/cloud/r/a", true).unwrap();
    assert_eq!(
        refs_of(&origin),
        vec!["refs/heads/sambl/cloud/r/a".to_string()]
    );
    // No force: a commit that does not descend from the pushed one is
    // refused, and the branch stays.
    git_in(&repo, &["checkout", "-q", "--orphan", "other"]);
    git_in(&repo, &["commit", "-q", "--allow-empty", "-m", "unrelated"]);
    let other = git_out(&repo, &["rev-parse", "HEAD"]);
    let error =
        cloud_push::guarded_push(&repo, &other, "refs/heads/sambl/cloud/r/a", true).unwrap_err();
    assert!(error.contains("git push to"), "{error}");
    assert_eq!(
        git_out(&origin, &["rev-parse", "refs/heads/sambl/cloud/r/a"]),
        head
    );
}

#[test]
fn the_preflight_refuses_secrets_and_deploys_and_pushes_nothing() {
    let root = TempGuard::new("cloud-pre");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-pre-origin");
    let repo = cloud_repo(&mut daemon, "cloud-pre", &origin);
    let commit = |files: &[(&str, Option<&str>)]| {
        for (path, text) in files {
            let file = repo.join(path);
            match text {
                Some(text) => {
                    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                    std::fs::write(&file, text).unwrap();
                    git_in(&repo, &["add", path]);
                }
                None => git_in(&repo, &["rm", "-q", path]),
            }
        }
        git_in(&repo, &["commit", "-q", "-m", "change"]);
    };
    commit(&[("config/secrets.env", Some("A=1\n"))]);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    // Chosen: a deploying workflow on main does not make it ask for a base.
    daemon
        .execute(Command::RunSetBaseBranch {
            run_id: run_id.clone(),
            repo: String::new(),
            base_branch: "main".into(),
            create_local: false,
        })
        .unwrap();
    let brief = approval_briefs(&daemon).remove(0);
    answer(&mut daemon, &brief.id, "allow", None).unwrap();
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.starts_with("Waiting for cloud: nothing pushed: the preflight found secret files that would reach GitHub: config/secrets.env (environment file); untrack them (run it locally with sambl plan edit"),
        "{reason}"
    );

    let deploy = "name: deploy\non:\n  push:\njobs:\n  ship:\n    runs-on: ubuntu-latest\n    steps:\n      - run: firebase deploy --only hosting\n";
    commit(&[
        ("config/secrets.env", None),
        (".github/workflows/deploy.yml", Some(deploy)),
    ]);
    daemon.reconcile_waiting_stages().unwrap();
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.contains(
            "workflow deploy (.github/workflows/deploy.yml) runs on a push of sambl/cloud/* branches and may deploy"
        ),
        "{reason}"
    );

    // A token planted in history new to origin: refused by kind and path,
    // its value nowhere in the journal or the snapshot.
    let token = "ghp_0123456789abcdefghij0123456789ABCD";
    let planted = format!("export const key = '{token}';\n");
    commit(&[
        (".github/workflows/deploy.yml", None),
        ("src/config.ts", Some(&planted)),
    ]);
    commit(&[(
        "src/config.ts",
        Some("export const key = process.env.KEY;\n"),
    )]);
    daemon.reconcile_waiting_stages().unwrap();
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.contains("looks like a secret (API token) in files new to origin: src/config.ts"),
        "{reason}"
    );
    let snapshot = serde_json::to_string(&daemon.snapshot().unwrap()).unwrap();
    assert!(!snapshot.contains(token));
    let events = serde_json::to_string(&daemon.read_after(0, 100_000).unwrap()).unwrap();
    assert!(!events.contains(token));
    assert!(refs_of(&origin).is_empty(), "nothing pushed");
    assert_eq!(the_attempt(&daemon, &run_id, &stage).cloud, None);
}

#[test]
fn not_now_is_remembered_and_not_asked_again() {
    let root = TempGuard::new("cloud-no");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-no-origin");
    let repo = cloud_repo(&mut daemon, "cloud-no", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    let brief = approval_briefs(&daemon).remove(0);
    answer(&mut daemon, &brief.id, "not-now", None).unwrap();
    daemon.reconcile_waiting_stages().unwrap();
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.starts_with(&format!(
            "Waiting for cloud: you said Not now to pushing sambl/cloud/* branches to {} ({}); ask again with sambl workspace cloud --root \"{}\" --ask-again (run it locally",
            origin.to_string_lossy(),
            brief.id,
            daemon.run_by_id(&run_id).unwrap().root
        )),
        "{reason}"
    );
    assert_eq!(approval_briefs(&daemon).len(), 1);
    let run = daemon.run_by_id(&run_id).unwrap();
    assert_eq!(daemon.workspace_settings_of(&run).cloud_workers, None);
    assert!(refs_of(&origin).is_empty());
}

// -- Build stage 3: the fake claude --cloud, the launcher, starts ---------------

#[test]
fn a_start_runs_from_the_launcher_clone_without_sambl_variables_and_trusts_it_once() {
    let root = TempGuard::new("cloud-start");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-start-origin");
    let repo = cloud_repo(&mut daemon, "cloud-start", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    assert!(
        fake_starts(&origin).is_empty(),
        "nothing before the approval"
    );
    allow_pushes(&mut daemon);

    let session = running_session(&daemon, &run_id, &stage);
    assert!(session.starts_with("session_fake"), "{session}");
    let attempt = the_attempt(&daemon, &run_id, &stage);
    let cloud = attempt.cloud.clone().unwrap();
    assert_eq!(
        cloud.url.as_deref(),
        Some(format!("https://claude.ai/code/{session}").as_str()),
        "the URL without the launcher's query"
    );

    // The launcher clone: on the pushed branch, origin the pushed-to repo,
    // its trust prompt answered ("No" preselected: Down, then Enter).
    let run = daemon.run_by_id(&run_id).unwrap();
    let launcher = daemon.cloud_launcher_dir(&run, "");
    assert!(
        trust::within(&launcher, root.as_ref()),
        "{}",
        launcher.display()
    );
    assert_eq!(
        git_out(&launcher, &["rev-parse", "--abbrev-ref", "HEAD"]),
        cloud.branch
    );
    assert_eq!(
        git_out(&launcher, &["rev-parse", "HEAD"]),
        cloud.brief_commit
    );
    assert_eq!(
        git_out(&launcher, &["remote", "get-url", "origin"]),
        origin.to_string_lossy()
    );
    let git_dir = launcher.join(".git");
    assert!(git_dir.join("sambl-fake-cloud-trusted").is_file());
    let keys = std::fs::read_to_string(git_dir.join("sambl-fake-trust-keys.txt")).unwrap();
    assert_eq!(keys.lines().collect::<Vec<_>>(), ["down", "enter"]);

    // One start, from the pushed commit, with no SAMBL_*, CLAUDE* or
    // ANTHROPIC* variable, the brief as its task.
    let starts = fake_starts(&origin);
    assert_eq!(starts.len(), 1, "{starts:?}");
    let fields: Vec<&str> = starts[0].split('\t').collect();
    assert_eq!(fields[0], cloud.branch);
    assert_eq!(fields[1], cloud.brief_commit);
    assert_eq!(fields[2], "-", "variables passed on: {}", fields[2]);
    assert_eq!(fields[3], cloud_start::task(&attempt.id));
    assert!(fields[3].contains(cloud_push::BRIEF_PATH));
    assert!(items(&daemon, cloud_start::ATTENTION_START_FAILED).is_empty());
    assert!(items(&daemon, cloud_start::ATTENTION_START_UNCONFIRMED).is_empty());
    let shown = shown_wait(&daemon, &stage);
    assert_eq!(shown, "", "a running cloud step waits for nothing");

    // The next plan of the workspace starts from the same clone, which
    // asks nothing again; dispatching the running one starts nothing.
    let (run_2, stage_2) = cloud_plan(&mut daemon, &repo, "cloud-2");
    let session_2 = running_session(&daemon, &run_2, &stage_2);
    assert_ne!(session_2, session);
    let cloud_2 = the_attempt(&daemon, &run_2, &stage_2).cloud.unwrap();
    assert_eq!(
        git_out(&launcher, &["rev-parse", "--abbrev-ref", "HEAD"]),
        cloud_2.branch
    );
    let keys_after = std::fs::read_to_string(git_dir.join("sambl-fake-trust-keys.txt")).unwrap();
    assert_eq!(keys_after, keys);
    daemon.reconcile_waiting_stages().unwrap();
    assert_eq!(fake_starts(&origin).len(), 2);
    assert_eq!(attempts_of(&daemon, &run_id, &stage).len(), 1);
    assert_eq!(running_session(&daemon, &run_id, &stage), session);

    // The user's checkout knows nothing of it.
    assert_eq!(git_out(&repo, &["status", "--porcelain"]), "");
    assert_eq!(git_out(&repo, &["branch", "--list", "sambl/cloud/*"]), "");
}

#[test]
fn a_start_without_the_github_app_fails_with_the_install_steps_and_is_not_retried() {
    let root = TempGuard::new("cloud-noapp");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-noapp-origin");
    fake_cloud_mode(&origin, "no-app");
    let repo = cloud_repo(&mut daemon, "cloud-noapp", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    allow_pushes(&mut daemon);

    let attempts = attempts_of(&daemon, &run_id, &stage);
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    let attempt = &attempts[0];
    assert_eq!(attempt.status, AttemptStatus::Failed);
    assert_eq!(attempt.agent_id, None);
    let reason = attempt.exit_reason.clone().unwrap();
    assert!(
        reason.starts_with("cloud start failed: Error: Repo is too large to teleport. Please set up GitHub on https://claude.ai/code"),
        "{reason}"
    );
    assert!(reason.contains(cloud_start::APP_URL), "{reason}");
    let cloud = attempt.cloud.clone().unwrap();
    assert!(cloud.start_begun_at.is_some());
    assert_eq!((cloud.session, cloud.started_at), (None, None));
    assert_eq!(
        daemon.stage_for_run(&run_id, &stage).unwrap().status,
        StageStatus::Failed
    );
    let failed = items(&daemon, cloud_start::ATTENTION_START_FAILED);
    assert_eq!(failed.len(), 1, "{failed:?}");
    let item = &failed[0];
    assert_eq!(item.attempt_id.as_deref(), Some(attempt.id.as_str()));
    assert_eq!(item.stage_id.as_ref(), Some(&stage));
    for part in [
        "the Claude GitHub App is not installed on",
        "https://github.com/apps/claude",
        "Only select repositories",
        "--runs-on local",
        "does not retry",
    ] {
        assert!(item.label.contains(part), "{part}: {}", item.label);
    }
    assert!(
        item.screen_lines
            .iter()
            .any(|line| line.contains("Repo is too large to teleport")),
        "{:?}",
        item.screen_lines
    );

    // Never retried on its own.
    assert_eq!(fake_starts(&origin).len(), 1);
    daemon.reconcile_waiting_stages().unwrap();
    assert_eq!(fake_starts(&origin).len(), 1);
    assert_eq!(attempts_of(&daemon, &run_id, &stage).len(), 1);
}

#[test]
fn an_error_line_fails_the_start_with_the_line_quoted() {
    let root = TempGuard::new("cloud-err");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-err-origin");
    fake_cloud_mode(&origin, "error Could not create the cloud environment.");
    let repo = cloud_repo(&mut daemon, "cloud-err", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    allow_pushes(&mut daemon);

    let attempts = attempts_of(&daemon, &run_id, &stage);
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert_eq!(attempts[0].status, AttemptStatus::Failed);
    assert_eq!(
        attempts[0].exit_reason.as_deref(),
        Some("cloud start failed: Error: Could not create the cloud environment.")
    );
    let failed = items(&daemon, cloud_start::ATTENTION_START_FAILED);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0].label.contains(
            "failed: Error: Could not create the cloud environment.. Sambl does not retry"
        ),
        "{}",
        failed[0].label
    );
    assert!(
        !failed[0].label.contains("GitHub App"),
        "{}",
        failed[0].label
    );
    assert_eq!(fake_starts(&origin).len(), 1);
    daemon.reconcile_waiting_stages().unwrap();
    assert_eq!(fake_starts(&origin).len(), 1);
}

#[test]
fn a_start_without_a_terminal_is_refused_and_reads_as_a_failed_start() {
    let origin = fake_origin("cloud-tty-origin");
    let (repo, _) = test_repo("cloud-tty");
    git_in(
        &repo,
        &["remote", "add", "origin", &origin.to_string_lossy()],
    );
    let claude = sambl_test_fakes::fake_agent("claude");
    let out = std::process::Command::new(&claude)
        .args(["--cloud", &cloud_start::task("attempt-1")])
        .current_dir(&repo)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.starts_with("Error: --cloud requires an interactive terminal."),
        "{text}"
    );
    match cloud_start::parse_start(&text, Some(1)) {
        cloud_start::StartOutcome::Failed { line, app_missing } => {
            assert!(line.contains("run from a TTY"), "{line}");
            assert!(!app_missing);
        }
        other => panic!("{other:?}"),
    }
    assert!(fake_starts(&origin).is_empty(), "nothing was started");

    // Follow-ups need no terminal (F6).
    let out = std::process::Command::new(&claude)
        .args([
            "-p",
            "hello",
            "--cloud",
            "session_fake1",
            "--output-format",
            "json",
        ])
        .current_dir(&repo)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(0));
    let json: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(json["ok"], true);
    assert_eq!(json["session_id"], "session_fake1");
    assert_eq!(
        json["url"],
        "https://claude.ai/code/session_fake1?from=cli&m=0"
    );
    let inbox = std::fs::read_to_string(origin.join("sambl-fake-cloud-inbox.txt")).unwrap();
    assert_eq!(inbox.trim(), "session_fake1\thello");
}

/// A journal-backed daemon in `root` that dispatches no local worker.
fn reopened(root: &TempGuard) -> Daemon {
    let mut daemon = Daemon::open(&root.join("journal.db")).unwrap();
    daemon.set_worktree_root(root.join("worktrees"));
    daemon.set_free_space_probe(|_| Some(1 << 20));
    daemon
}

#[test]
fn a_restart_after_a_start_keeps_the_attempt_running_and_starts_nothing() {
    let root = TempGuard::new("cloud-restart");
    let origin = fake_origin("cloud-restart-origin");
    let (run_id, stage, session) = {
        let mut daemon = reopened(&root);
        let repo = cloud_repo(&mut daemon, "cloud-restart", &origin);
        let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
        allow_pushes(&mut daemon);
        let session = running_session(&daemon, &run_id, &stage);
        (run_id, stage, session)
    };
    assert_eq!(fake_starts(&origin).len(), 1);

    let mut daemon = reopened(&root);
    assert_eq!(running_session(&daemon, &run_id, &stage), session);
    daemon.reconcile_waiting_stages().unwrap();
    assert_eq!(running_session(&daemon, &run_id, &stage), session);
    assert_eq!(fake_starts(&origin).len(), 1, "never started again");
    assert_eq!(attempts_of(&daemon, &run_id, &stage).len(), 1);
    assert!(items(&daemon, cloud_start::ATTENTION_START_UNCONFIRMED).is_empty());
}

#[test]
fn a_restart_mid_start_never_starts_the_session_again() {
    let root = TempGuard::new("cloud-midstart");
    let origin = fake_origin("cloud-midstart-origin");
    // The daemon died while its launcher ran: the push and the start's
    // begin are journaled, the start's end is not.
    let (run_id, stage, attempt_id) = {
        let mut daemon = reopened(&root);
        let repo = cloud_repo(&mut daemon, "cloud-midstart", &origin);
        let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
        let attempt = the_attempt(&daemon, &run_id, &stage);
        let branches = cloud_push::branches(&run_id.0, &attempt.id);
        let head = git_out(&repo, &["rev-parse", "HEAD"]);
        daemon
            .journal
            .append_all(&[
                Event::CloudAttemptPushed {
                    attempt_id: attempt.id.clone(),
                    cloud: CloudAttempt {
                        repo: String::new(),
                        origin: origin.to_string_lossy().into_owned(),
                        branch: branches.base,
                        result_branch: branches.result,
                        status_branch: branches.status,
                        brief_commit: head.clone(),
                        base_commit: head,
                        pushed_at: "1".into(),
                        start_begun_at: None,
                        started_at: None,
                        session: None,
                        url: None,
                        status_commit: None,
                        status_at: None,
                        status_note: None,
                        start_held: None,
                        wake_sent_at: None,
                        intake: None,
                    },
                },
                Event::CloudAttemptStarting {
                    attempt_id: attempt.id.clone(),
                    at: "2".into(),
                },
            ])
            .unwrap();
        (run_id, stage, attempt.id)
    };

    let mut daemon = reopened(&root);
    assert_eq!(
        running_session(&daemon, &run_id, &stage),
        "",
        "session unknown"
    );
    let unconfirmed = items(&daemon, cloud_start::ATTENTION_START_UNCONFIRMED);
    assert_eq!(unconfirmed.len(), 1, "{unconfirmed:?}");
    assert_eq!(
        unconfirmed[0].attempt_id.as_deref(),
        Some(attempt_id.as_str())
    );
    for part in ["daemon restarted", "does not start it again", "-status"] {
        assert!(
            unconfirmed[0].label.contains(part),
            "{part}: {}",
            unconfirmed[0].label
        );
    }
    // Neither the approval nor another dispatch starts it.
    allow_pushes(&mut daemon);
    daemon.reconcile_waiting_stages().unwrap();
    assert!(fake_starts(&origin).is_empty(), "never started");
    assert_eq!(attempts_of(&daemon, &run_id, &stage).len(), 1);
    assert_eq!(running_session(&daemon, &run_id, &stage), "");
    // A second restart changes nothing.
    drop(daemon);
    let daemon = reopened(&root);
    assert_eq!(running_session(&daemon, &run_id, &stage), "");
    assert_eq!(
        items(&daemon, cloud_start::ATTENTION_START_UNCONFIRMED).len(),
        1
    );
}

// -- Build stage 4: the status mailbox, follow-ups, stalls and cancel ------------

/// A cloud step started by the fake from a fake origin: its daemon (in
/// `root`, journal-backed when `journal`), the origin, the plan and stage.
struct Started {
    root: TempGuard,
    origin: TempGuard,
    daemon: Daemon,
    run_id: RunId,
    stage: StageId,
    session: String,
}

fn started(tag: &str, journal: bool) -> Started {
    let root = TempGuard::new(tag);
    let origin = fake_origin(&format!("{tag}-origin"));
    let mut daemon = if journal {
        reopened(&root)
    } else {
        daemon(&root)
    };
    let repo = cloud_repo(&mut daemon, tag, &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    allow_pushes(&mut daemon);
    let session = running_session(&daemon, &run_id, &stage);
    assert!(session.starts_with("session_fake"), "{session}");
    Started {
        root,
        origin,
        daemon,
        run_id,
        stage,
        session,
    }
}

impl Started {
    fn attempt(&self) -> StageAttempt {
        attempts_of(&self.daemon, &self.run_id, &self.stage)
            .pop()
            .unwrap()
    }

    /// Push one status event as the session does: an empty-tree commit on
    /// top of the status branch, straight into the fake origin.
    fn push_status(&self, message: &str) -> String {
        let branch = format!("refs/heads/{}", self.attempt().cloud.unwrap().status_branch);
        let origin: &Path = self.origin.as_ref();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
                .arg("-C")
                .arg(origin)
                .args(args)
                .env("GIT_AUTHOR_NAME", "cloud")
                .env("GIT_AUTHOR_EMAIL", "cloud@example.invalid")
                .env("GIT_COMMITTER_NAME", "cloud")
                .env("GIT_COMMITTER_EMAIL", "cloud@example.invalid")
                .output()
                .unwrap();
            (
                out.status.success(),
                String::from_utf8_lossy(&out.stdout).trim().to_string(),
            )
        };
        let (_, parent) = git(&["rev-parse", "-q", "--verify", &branch]);
        let mut args = vec!["commit-tree", cloud_push::EMPTY_TREE, "-m", message];
        if !parent.is_empty() {
            args.extend(["-p", parent.as_str()]);
        }
        let (ok, commit) = git(&args);
        assert!(ok && !commit.is_empty(), "commit-tree in the fake origin");
        assert!(git(&["update-ref", &branch, &commit]).0);
        commit
    }

    /// One mailbox round with every poll and follow-up due.
    fn poll(&mut self) {
        cloud_mailbox::round(&mut self.daemon, true).unwrap();
    }

    /// The follow-ups the fake session got: session, tab, text.
    fn inbox(&self) -> Vec<String> {
        std::fs::read_to_string(self.origin.join("sambl-fake-cloud-inbox.txt"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }

    fn send(&mut self, from: &str, body: &str) -> String {
        self.daemon
            .execute(Command::MessageSend {
                run_id: self.run_id.clone(),
                from: from.into(),
                to: self.stage.0.clone(),
                message_type: "message".into(),
                subject: String::new(),
                body: body.into(),
                stage_id: None,
                attempt_id: None,
                urgent: false,
                forward_of: None,
            })
            .unwrap();
        self.daemon
            .journal
            .messages_of_run(&self.run_id)
            .unwrap()
            .into_iter()
            .rev()
            .find(|message| message.body == body)
            .unwrap()
            .id
    }

    fn message(&self, id: &str) -> OrchestrationMessage {
        self.daemon.journal.message(id).unwrap().unwrap()
    }

    fn stage_now(&self) -> Stage {
        self.daemon
            .stage_for_run(&self.run_id, &self.stage)
            .unwrap()
    }

    fn question_briefs(&self) -> Vec<Brief> {
        self.daemon
            .journal
            .briefs()
            .unwrap()
            .into_iter()
            .filter(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_QUESTION))
            .collect()
    }
}

#[test]
fn progress_and_asks_are_applied_once_even_across_a_restart() {
    let mut s = started("cloud-mail-progress", true);
    // Nothing pushed yet: nothing changes.
    s.poll();
    assert_eq!(s.stage_now().progress, 0.0);
    assert_eq!(s.attempt().cloud.unwrap().status_commit, None);

    s.push_status(&format!(
        "started\n\nSambl-Event: started\nSambl-Session: {}",
        s.session
    ));
    let tip = s.push_status("progress\n\nSambl-Event: progress\nSambl-Progress: 0.4");
    s.poll();
    let stage = s.stage_now();
    assert_eq!(stage.status, StageStatus::Running);
    assert!((stage.progress - 0.4).abs() < 1e-6, "{stage:?}");
    let attempt = s.attempt();
    assert!(attempt.heartbeat_at.is_some(), "{attempt:?}");
    let cloud = attempt.cloud.clone().unwrap();
    assert_eq!(cloud.status_commit.as_deref(), Some(tip.as_str()));
    assert!(cloud.status_at.is_some());
    assert_eq!(cloud.session.as_deref(), Some(s.session.as_str()));
    // Fetched into the workspace repo, onto no branch.
    let run = s.daemon.run_by_id(&s.run_id).unwrap();
    let repo = PathBuf::from(&run.root);
    let kept = format!("{}{}", cloud_mailbox::STATUS_REF_PREFIX, attempt.id);
    assert_eq!(git_out(&repo, &["rev-parse", &kept]), tip);
    assert_eq!(git_out(&repo, &["branch", "--list", "sambl/cloud/*"]), "");

    s.push_status("Which database?\n\nSambl-Event: ask\nSambl-Choice: sqlite");
    s.poll();
    s.poll();
    assert_eq!(s.question_briefs().len(), 1);

    // A restart reads the last applied commit from the journal.
    let Started {
        root,
        origin,
        daemon,
        run_id,
        stage,
        session,
    } = s;
    drop(daemon);
    let mut s = Started {
        daemon: reopened(&root),
        root,
        origin,
        run_id,
        stage,
        session,
    };
    s.poll();
    assert_eq!(s.question_briefs().len(), 1, "applied once");
    assert!((s.stage_now().progress - 0.4).abs() < 1e-6);
}

#[test]
fn a_started_event_names_an_unknown_session() {
    let mut s = started("cloud-mail-session", false);
    // As if the launcher had shown no session.
    let attempt = s.attempt();
    s.daemon
        .journal
        .append(&Event::CloudAttemptStarted {
            attempt_id: attempt.id.clone(),
            session: None,
            url: None,
            branches: Vec::new(),
            started_at: "1".into(),
        })
        .unwrap();
    assert_eq!(s.attempt().cloud.unwrap().session, None);
    s.push_status("started\n\nSambl-Event: started\nSambl-Session: session_named1");
    s.poll();
    let cloud = s.attempt().cloud.unwrap();
    assert_eq!(cloud.session.as_deref(), Some("session_named1"));
    assert_eq!(
        cloud.url.as_deref(),
        Some("https://claude.ai/code/session_named1")
    );
}

#[test]
fn an_ask_becomes_a_question_brief_and_its_answer_a_follow_up() {
    let mut s = started("cloud-mail-ask", false);
    s.push_status(
        "Which database?\n\nThe spec names two.\n\nSambl-Event: ask\nSambl-Choice: sqlite\nSambl-Choice: postgres",
    );
    s.poll();
    let briefs = s.question_briefs();
    assert_eq!(briefs.len(), 1, "{briefs:?}");
    let brief = &briefs[0];
    assert_eq!(brief.title, "Which database?");
    assert_eq!(brief.from, s.stage.0, "asked as the stage");
    assert_eq!(brief.attempt_id.as_deref(), Some(s.attempt().id.as_str()));
    assert_eq!(brief.answer_spec, BriefAnswerKind::Choice);
    assert!(brief.blocks.iter().any(|block| matches!(
        block,
        BriefBlock::Choice { options, .. } if options.len() == 2 && options[1].label == "postgres"
    )));
    assert!(brief.blocks.iter().any(
        |block| matches!(block, BriefBlock::Markdown { text } if text == "The spec names two.")
    ));
    assert_eq!(s.stage_now().status, StageStatus::Blocked);

    s.daemon
        .execute(Command::BriefAnswer {
            brief_id: brief.id.clone(),
            answer: BriefAnswer {
                choice: Some("2".into()),
                ..Default::default()
            },
            by: Some(BriefResponder::Orchestrator),
            by_id: None,
        })
        .unwrap();
    let answer = s
        .daemon
        .journal
        .messages_of_run(&s.run_id)
        .unwrap()
        .into_iter()
        .find(|message| message.message_type == crate::briefs::BRIEF_ANSWER_MESSAGE)
        .unwrap();
    assert_eq!(answer.to, s.stage.0);
    assert!(s.inbox().is_empty(), "sent by the mailbox round");
    s.poll();
    let inbox = s.inbox();
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert!(
        inbox[0].starts_with(&format!("{}\t", s.session)),
        "{inbox:?}"
    );
    assert!(inbox[0].contains("postgres"), "{inbox:?}");
    assert!(s.message(&answer.id).delivered_at.is_some());
    s.poll();
    assert_eq!(s.inbox().len(), 1, "sent once");
}

#[test]
fn done_finishes_the_attempt_with_its_report_and_late_pushes_are_ignored() {
    let mut s = started("cloud-mail-done", false);
    s.landing_allowed();
    let brief = s.attempt().cloud.unwrap().brief_commit;
    s.push_result(&[&brief], &[("parser.txt", "parser")]);
    s.push_status(
        "Built the parser\n\nRan cargo test on Linux.\n\nSambl-Event: done\nSambl-Outcome: succeeded",
    );
    s.poll();
    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Succeeded, "{attempt:?}");
    let stage = s.stage_now();
    assert_eq!(stage.status, StageStatus::Done);
    assert_eq!(stage.progress, 1.0);
    let done = s
        .daemon
        .journal
        .messages_of_run(&s.run_id)
        .unwrap()
        .into_iter()
        .find(|message| message.message_type == "worker_done")
        .unwrap();
    assert!(done.body.contains("Built the parser"), "{}", done.body);
    assert!(
        done.body.contains("Ran cargo test on Linux."),
        "{}",
        done.body
    );
    assert!(done.body.contains("-result"), "{}", done.body);
    let reports: Vec<Brief> = s
        .daemon
        .journal
        .briefs()
        .unwrap()
        .into_iter()
        .filter(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_DONE_REPORT))
        .collect();
    assert_eq!(reports.len(), 1, "{reports:?}");

    s.push_status("progress\n\nSambl-Event: progress\nSambl-Progress: 0.2");
    s.poll();
    assert_eq!(s.stage_now().status, StageStatus::Done);
    assert_eq!(s.attempt().status, AttemptStatus::Succeeded);
}

#[test]
fn failed_fails_the_attempt_with_the_reason() {
    let mut s = started("cloud-mail-failed", false);
    s.push_status("The tests need Windows\n\nSambl-Event: failed");
    s.poll();
    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Failed, "{attempt:?}");
    assert_eq!(
        attempt.exit_reason.as_deref(),
        Some("cloud worker failed: The tests need Windows")
    );
    assert_eq!(s.stage_now().status, StageStatus::Failed);
}

#[test]
fn messages_to_the_stage_go_as_one_follow_up_and_failures_are_retried_then_given_up() {
    let mut s = started("cloud-mail-send", false);
    let first = s.send("orchestrator", "use sqlite");
    assert_eq!(
        s.daemon.delivery(&first).unwrap(),
        crate::messages::Delivery::Queued,
        "message send says it waits for the follow-up"
    );
    let second = s.send("user", "and hurry");
    s.poll();
    let inbox = s.inbox();
    assert_eq!(inbox.len(), 1, "one follow-up for both: {inbox:?}");
    assert!(
        inbox[0].contains("use sqlite") && inbox[0].contains("and hurry"),
        "{inbox:?}"
    );
    for id in [&first, &second] {
        assert!(s.message(id).delivered_at.is_some());
    }

    // The session answers ok:false: retried, shown, then given up.
    fake_cloud_mode(&s.origin, "archived");
    let lost = s.send("orchestrator", "one more thing");
    s.poll();
    let failed = items(&s.daemon, cloud_mailbox::ATTENTION_DELIVERY_FAILED);
    assert_eq!(failed.len(), 1, "{failed:?}");
    assert!(
        failed[0].label.contains("try 1 of 3"),
        "{}",
        failed[0].label
    );
    assert!(
        failed[0].label.contains("session is archived"),
        "{}",
        failed[0].label
    );
    assert!(failed[0].label.contains(&s.session), "{}", failed[0].label);
    let message = s.message(&lost);
    assert!(message.delivered_at.is_none() && message.undeliverable.is_none());
    // Not due again before its backoff.
    cloud_mailbox::round(&mut s.daemon, false).unwrap();
    let failed = items(&s.daemon, cloud_mailbox::ATTENTION_DELIVERY_FAILED);
    assert!(
        failed[0].label.contains("try 1 of 3"),
        "{}",
        failed[0].label
    );
    s.poll();
    s.poll();
    let failed = items(&s.daemon, cloud_mailbox::ATTENTION_DELIVERY_FAILED);
    assert!(failed[0].label.contains("gave up"), "{}", failed[0].label);
    let message = s.message(&lost);
    assert!(message.delivered_at.is_none());
    assert!(
        message
            .undeliverable
            .as_deref()
            .is_some_and(|why| why.contains("failed 3 times")),
        "{message:?}"
    );
    s.poll();
    assert_eq!(s.inbox().len(), 1, "given up: not sent again");

    // The next follow-up that works clears the item.
    fake_cloud_mode(&s.origin, "ok");
    s.send("orchestrator", "back again");
    s.poll();
    assert_eq!(s.inbox().len(), 2);
    assert!(items(&s.daemon, cloud_mailbox::ATTENTION_DELIVERY_FAILED).is_empty());
}

#[test]
fn a_quiet_status_branch_is_nudged_once_then_flagged_until_it_moves() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let mut s = started("cloud-mail-stall", false);
    let clock = Arc::new(AtomicU64::new(1_000_000));
    s.daemon.set_clock({
        let clock = Arc::clone(&clock);
        Arc::new(move || clock.load(Ordering::SeqCst))
    });
    let mut settings = s.daemon.journal.global_settings().unwrap();
    settings.worker_stall_minutes = 10;
    s.daemon.execute(Command::SettingsSet { settings }).unwrap();
    let minute = 60_000;

    s.poll();
    clock.fetch_add(9 * minute, Ordering::SeqCst);
    s.poll();
    assert!(s.inbox().is_empty());
    assert_eq!(s.attempt().stalled_since, None);

    clock.fetch_add(2 * minute, Ordering::SeqCst);
    s.poll();
    let inbox = s.inbox();
    assert_eq!(inbox.len(), 1, "one nudge: {inbox:?}");
    assert!(inbox[0].contains("no status event"), "{inbox:?}");
    assert!(s.attempt().stalled_since.is_some());
    assert!(items(&s.daemon, ATTENTION_WORKER_STALLED).is_empty());

    clock.fetch_add(5 * minute, Ordering::SeqCst);
    s.poll();
    assert!(items(&s.daemon, ATTENTION_WORKER_STALLED).is_empty());
    clock.fetch_add(6 * minute, Ordering::SeqCst);
    s.poll();
    let stalled = items(&s.daemon, ATTENTION_WORKER_STALLED);
    assert_eq!(stalled.len(), 1, "{stalled:?}");
    assert!(
        stalled[0]
            .label
            .contains(&format!("https://claude.ai/code/{}", s.session)),
        "{}",
        stalled[0].label
    );
    assert_eq!(s.inbox().len(), 1, "nudged once only");
    clock.fetch_add(30 * minute, Ordering::SeqCst);
    s.poll();
    assert_eq!(s.inbox().len(), 1);

    // The branch moves: the stall is over.
    s.push_status("progress\n\nSambl-Event: progress\nSambl-Progress: 0.5");
    s.poll();
    assert!(items(&s.daemon, ATTENTION_WORKER_STALLED).is_empty());
    assert_eq!(s.attempt().stalled_since, None);
    assert_eq!(s.attempt().status, AttemptStatus::Running);
}

#[test]
fn a_cancelled_cloud_attempt_is_told_to_stop_settles_locally_and_ignores_late_pushes() {
    let mut s = started("cloud-mail-cancel", false);
    s.daemon
        .execute(Command::RunSetPaused {
            run_id: s.run_id.clone(),
            paused: true,
            stop_workers: true,
            by: Some("user".into()),
        })
        .unwrap();
    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Cancelled, "{attempt:?}");
    assert_eq!(s.stage_now().status, StageStatus::Queued);
    assert_eq!(attempts_of(&s.daemon, &s.run_id, &s.stage).len(), 1);
    let cancelled = items(&s.daemon, cloud_mailbox::ATTENTION_CANCELLED);
    assert_eq!(cancelled.len(), 1, "{cancelled:?}");
    assert!(
        cancelled[0]
            .label
            .contains(&format!("https://claude.ai/code/{}", s.session)),
        "{}",
        cancelled[0].label
    );
    let notice = s
        .daemon
        .journal
        .messages_of_run(&s.run_id)
        .unwrap()
        .into_iter()
        .find(|message| message.subject == "Plan paused")
        .unwrap();
    assert!(
        notice.body.contains("told to stop in the cloud"),
        "{}",
        notice.body
    );

    s.poll();
    let inbox = s.inbox();
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert!(inbox[0].contains(cloud_mailbox::STOP_TEXT), "{inbox:?}");
    s.poll();
    assert_eq!(s.inbox().len(), 1, "told once");

    // What it pushes after is not used.
    s.push_status(
        "Done anyway

Sambl-Event: done
Sambl-Outcome: succeeded",
    );
    s.poll();
    assert_eq!(s.attempt().status, AttemptStatus::Cancelled);
    assert_eq!(s.stage_now().status, StageStatus::Queued);
    assert_eq!(s.attempt().cloud.unwrap().status_commit, None);
}

#[test]
fn a_cloud_stage_failed_by_hand_tells_its_session_to_stop() {
    let mut s = started("cloud-mail-fail-hand", false);
    s.daemon
        .execute(Command::PlanUpdateStage {
            run_id: s.run_id.clone(),
            stage_id: s.stage.clone(),
            status: StageStatus::Failed,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        })
        .unwrap();
    assert_eq!(s.attempt().status, AttemptStatus::Failed);
    s.poll();
    let inbox = s.inbox();
    assert_eq!(inbox.len(), 1, "{inbox:?}");
    assert!(inbox[0].contains(cloud_mailbox::STOP_TEXT), "{inbox:?}");
}

// -- Build stage 5: landing the result back and the intake check ------------------

/// Passes once the session's commit adds `fixed.txt`.
#[cfg(windows)]
const NEEDS_FIXED: &str = "if exist fixed.txt (echo fixed) else (echo not-fixed& exit /b 5)";
#[cfg(not(windows))]
const NEEDS_FIXED: &str = "test -f fixed.txt && echo fixed || { echo not-fixed; exit 5; }";

/// `git` in `dir` as the cloud session, with `env` and `stdin`; its
/// trimmed stdout.
fn git_env(dir: &Path, args: &[&str], env: &[(&str, &Path)], stdin: Option<&str>) -> String {
    use std::io::Write as _;
    let mut command = std::process::Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_NAME", "cloud")
        .env("GIT_AUTHOR_EMAIL", "cloud@example.invalid")
        .env("GIT_COMMITTER_NAME", "cloud")
        .env("GIT_COMMITTER_EMAIL", "cloud@example.invalid")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    for (key, value) in env {
        command.env(key, value);
    }
    let mut child = command.spawn().unwrap();
    let mut pipe = child.stdin.take().unwrap();
    if let Some(text) = stdin {
        pipe.write_all(text.as_bytes()).unwrap();
    }
    drop(pipe);
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

impl Started {
    /// The landing makes a plan checkout: give it room (no local stage
    /// exists to dispatch).
    fn landing_allowed(&mut self) {
        self.daemon.set_free_space_probe(|_| Some(1 << 40));
    }

    fn cloud(&self) -> CloudAttempt {
        self.attempt().cloud.unwrap()
    }

    fn intake(&self) -> CloudIntake {
        self.cloud().intake.unwrap()
    }

    /// The workspace repo (the user's checkout).
    fn repo(&self) -> PathBuf {
        PathBuf::from(self.daemon.run_by_id(&self.run_id).unwrap().root)
    }

    /// Push a result commit as the session does, straight into the fake
    /// origin: the tree of `parents[0]` with `files` written, on top of
    /// `parents`.
    fn push_result(&self, parents: &[&str], files: &[(&str, &str)]) -> String {
        let origin: &Path = self.origin.as_ref();
        let index = self.root.join("result.index");
        let _ = std::fs::remove_file(&index);
        let env = [("GIT_INDEX_FILE", index.as_path())];
        git_env(origin, &["read-tree", parents[0]], &env, None);
        for (path, text) in files {
            let blob = git_env(origin, &["hash-object", "-w", "--stdin"], &env, Some(text));
            git_env(
                origin,
                &[
                    "update-index",
                    "--add",
                    "--cacheinfo",
                    &format!("100644,{blob},{path}"),
                ],
                &env,
                None,
            );
        }
        let tree = git_env(origin, &["write-tree"], &env, None);
        let mut args = vec!["commit-tree", tree.as_str(), "-m", "cloud work"];
        for parent in parents {
            args.extend(["-p", parent]);
        }
        let commit = git_env(origin, &args, &[], None);
        let branch = format!("refs/heads/{}", self.cloud().result_branch);
        git_env(origin, &["update-ref", &branch, &commit], &[], None);
        commit
    }

    /// The session's `done` (succeeded), and one mailbox round.
    fn done(&mut self) {
        self.push_status(
            "Built it\n\nRan the Linux checks.\n\nSambl-Event: done\nSambl-Outcome: succeeded",
        );
        self.poll();
    }

    /// Mailbox rounds and finished checks until `done` holds (60 s at most).
    fn settle(&mut self, what: &str, done: impl Fn(&Started) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        loop {
            self.daemon.apply_check_results().unwrap();
            self.poll();
            if done(self) {
                return;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "timed out waiting for {what}: {:?}",
                self.attempt()
            );
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }

    /// The whole follow-up inbox of the fake session.
    fn inbox_text(&self) -> String {
        std::fs::read_to_string(self.origin.join("sambl-fake-cloud-inbox.txt")).unwrap_or_default()
    }

    /// The plan branch, if the plan has one.
    fn plan_branch(&self) -> Option<String> {
        self.daemon
            .run_by_id(&self.run_id)
            .unwrap()
            .branches
            .first()
            .map(|plan| plan.plan_branch.clone())
    }

    /// The files of the plan branch's tip.
    fn plan_files(&self) -> Vec<String> {
        let branch = self.plan_branch().expect("a plan branch");
        git_out(&self.repo(), &["ls-tree", "-r", "--name-only", &branch])
            .lines()
            .map(str::to_string)
            .collect()
    }

    /// No commit of the plan branch ever held the brief.
    fn assert_no_brief_on_plan_branch(&self) {
        let branch = self.plan_branch().expect("a plan branch");
        let touched = git_out(
            &self.repo(),
            &["log", "--format=%H", &branch, "--", ".sambl-cloud"],
        );
        assert!(touched.is_empty(), "the brief reached {branch}: {touched}");
        let files = self.plan_files();
        assert!(
            !files.iter().any(|file| file.starts_with(".sambl-cloud")),
            "{files:?}"
        );
    }

    fn worker_done_message(&self) -> OrchestrationMessage {
        self.daemon
            .journal
            .messages_of_run(&self.run_id)
            .unwrap()
            .into_iter()
            .find(|message| message.message_type == "worker_done")
            .unwrap()
    }

    fn test_commands(&mut self, command: &str) {
        let run = self.daemon.run_by_id(&self.run_id).unwrap();
        let all = vec![command.to_string()];
        crate::checks_tests::write_commands(
            &mut self.daemon,
            &run,
            TestCommands {
                hotfix: all.clone(),
                change_only: all.clone(),
                affected: all.clone(),
                full: all,
                ..TestCommands::default()
            },
        );
    }
}

#[test]
fn a_clean_result_lands_without_the_brief_and_passes_its_intake_check() {
    let mut s = started("cloud-land-clean", false);
    s.landing_allowed();
    s.test_commands("echo intake-ok");
    let cloud = s.cloud();
    let first = s.push_result(&[&cloud.brief_commit], &[("feature.txt", "one")]);
    let result = s.push_result(&[&first], &[("feature.txt", "two"), ("more.txt", "more")]);
    s.done();
    s.settle("the intake", |s| {
        s.attempt().status != AttemptStatus::Running
    });

    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Succeeded, "{attempt:?}");
    assert_eq!(s.stage_now().status, StageStatus::Done);
    let intake = attempt.cloud.as_ref().unwrap().intake.clone().unwrap();
    assert_eq!(intake.round, 1);
    assert_eq!(intake.result_commit.as_deref(), Some(result.as_str()));
    let check = crate::checks_tests::check_of(&s.daemon, intake.check_id.as_deref().unwrap());
    assert_eq!(check.status, CheckState::Pass);
    assert_eq!(check.attempt_id.as_deref(), Some(attempt.id.as_str()));
    assert!(crate::checks_tests::log_of(&check).contains("intake-ok"));

    // The plan branch has the work, never the brief, and the merge is the
    // daemon's own.
    let files = s.plan_files();
    for file in ["feature.txt", "more.txt", "f.txt"] {
        assert!(files.iter().any(|found| found == file), "{file}: {files:?}");
    }
    s.assert_no_brief_on_plan_branch();
    let repo = s.repo();
    let branch = s.plan_branch().unwrap();
    let landed = intake.landed_commit.clone().unwrap();
    assert_eq!(
        git_out(&repo, &["log", "-1", "--format=%s", &branch]),
        format!("merge {}", cloud.result_branch)
    );
    assert_eq!(
        git_out(&repo, &["show", &format!("{branch}:feature.txt")]),
        "two"
    );
    // Authors and messages survive the copy; a copy made again is the same.
    assert_eq!(
        git_out(&repo, &["log", "-1", "--format=%an %s", &landed]),
        "cloud cloud work"
    );
    let briefs = vec![(cloud.brief_commit.clone(), cloud.base_commit.clone())];
    assert_eq!(
        cloud_intake::strip_brief(&repo, &result, &briefs).unwrap(),
        landed
    );

    // Fetched into private refs, never a local branch named like the remote.
    let refs = refs_of(&repo);
    assert!(
        refs.contains(&format!("refs/sambl/cloud/{}", attempt.id)),
        "{refs:?}"
    );
    assert!(
        refs.contains(&format!("refs/sambl/cloud-land/{}", attempt.id)),
        "{refs:?}"
    );
    assert!(
        !refs
            .iter()
            .any(|name| name.starts_with("refs/heads/sambl/cloud")),
        "{refs:?}"
    );
    // Nothing deleted the remote branches; the record keeps their names.
    let remote = refs_of(&s.origin);
    for name in [&cloud.branch, &cloud.result_branch, &cloud.status_branch] {
        assert!(
            remote.contains(&format!("refs/heads/{name}")),
            "{name}: {remote:?}"
        );
    }
    assert_eq!(attempt.cloud.as_ref().unwrap().branch, cloud.branch);

    let done = s.worker_done_message();
    assert!(done.body.contains("Built it"), "{}", done.body);
    assert!(
        done.body.contains(&format!("Landed on {branch}")),
        "{}",
        done.body
    );
    assert!(
        done.body
            .contains(&format!("Intake check {} passed", check.id)),
        "{}",
        done.body
    );
    assert!(s.inbox_text().is_empty(), "nothing sent back");
}

#[test]
fn a_result_not_based_on_the_brief_commit_is_refused_and_sent_back() {
    let mut s = started("cloud-land-unbased", false);
    s.landing_allowed();
    let cloud = s.cloud();
    // Built on the plan commit, not on the brief commit.
    s.push_result(&[&cloud.base_commit], &[("feature.txt", "one")]);
    s.done();

    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Running, "{attempt:?}");
    let intake = s.intake();
    assert_eq!(intake.phase, CloudIntakePhase::Returned);
    assert_eq!(intake.round, 1);
    let returned = intake.returned.unwrap();
    assert!(
        returned.contains("is not based on the brief commit"),
        "{returned}"
    );
    assert!(
        s.plan_branch().is_none(),
        "nothing landed, no plan branch made"
    );
    let inbox = s.inbox_text();
    assert!(inbox.starts_with(&s.session), "{inbox}");
    assert!(inbox.contains("did not take your result"), "{inbox}");
    assert!(inbox.contains(&cloud.result_branch), "{inbox}");

    // A second round that changes .github/ is refused too: no round left.
    s.push_result(
        &[&cloud.brief_commit],
        &[(".github/workflows/deploy.yml", "on: push")],
    );
    s.done();
    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Failed, "{attempt:?}");
    let reason = attempt.exit_reason.unwrap_or_default();
    assert!(reason.starts_with("cloud intake failed:"), "{reason}");
    assert!(reason.contains(".github/"), "{reason}");
    assert_eq!(s.stage_now().status, StageStatus::Failed);
    assert!(s.plan_branch().is_none());
}

#[test]
fn a_failing_intake_check_goes_back_for_a_second_round_that_passes() {
    let mut s = started("cloud-land-rounds", false);
    s.landing_allowed();
    s.test_commands(NEEDS_FIXED);
    let cloud = s.cloud();
    let first = s.push_result(&[&cloud.brief_commit], &[("feature.txt", "one")]);
    s.done();
    s.settle("the first intake check", |s| {
        s.intake().phase != CloudIntakePhase::Checking
    });

    // Merged, checked, failed: back to the session with the check output.
    let intake = s.intake();
    assert_eq!(intake.phase, CloudIntakePhase::Returned, "{intake:?}");
    assert_eq!(intake.round, 1);
    let failed = crate::checks_tests::check_of(&s.daemon, intake.check_id.as_deref().unwrap());
    assert_eq!(failed.status, CheckState::Fail);
    assert!(s.plan_files().contains(&"feature.txt".to_string()));
    s.assert_no_brief_on_plan_branch();
    let inbox = s.inbox_text();
    assert!(inbox.contains("not-fixed"), "{inbox}");
    assert!(inbox.contains(&failed.id), "{inbox}");
    assert!(inbox.contains("round 2 of 2"), "{inbox}");
    assert_eq!(s.attempt().status, AttemptStatus::Running);
    assert_eq!(s.stage_now().status, StageStatus::Running);

    // The second round adds the fix on top of the first.
    s.push_result(&[&first], &[("fixed.txt", "yes")]);
    s.done();
    s.settle("the second intake", |s| {
        s.attempt().status != AttemptStatus::Running
    });
    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Succeeded, "{attempt:?}");
    assert_eq!(s.stage_now().status, StageStatus::Done);
    let intake = s.intake();
    assert_eq!(intake.round, 2);
    assert_ne!(intake.check_id.as_deref(), Some(failed.id.as_str()));
    let files = s.plan_files();
    for file in ["feature.txt", "fixed.txt"] {
        assert!(files.iter().any(|found| found == file), "{file}: {files:?}");
    }
    s.assert_no_brief_on_plan_branch();
    let done = s.worker_done_message();
    assert!(done.body.contains("round 2 of 2"), "{}", done.body);
}

#[test]
fn a_last_failing_intake_check_fails_the_stage_with_its_output() {
    let mut s = started("cloud-land-fail", false);
    s.landing_allowed();
    s.test_commands(NEEDS_FIXED);
    let cloud = s.cloud();
    let first = s.push_result(&[&cloud.brief_commit], &[("feature.txt", "one")]);
    s.done();
    s.settle("the first intake check", |s| {
        s.intake().phase == CloudIntakePhase::Returned
    });
    s.push_result(&[&first], &[("feature.txt", "two")]);
    s.done();
    s.settle("the second intake", |s| {
        s.attempt().status != AttemptStatus::Running
    });
    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Failed, "{attempt:?}");
    let reason = attempt.exit_reason.clone().unwrap_or_default();
    assert!(reason.contains("intake check"), "{reason}");
    assert_eq!(s.stage_now().status, StageStatus::Failed);
    let done = s.worker_done_message();
    assert!(done.body.contains("not-fixed"), "{}", done.body);
    assert!(done.body.contains("is merged on"), "{}", done.body);
    // Told once (round 1), not again when the stage failed.
    assert_eq!(s.inbox_text().matches("round 2 of 2").count(), 1);
}

#[test]
fn a_conflict_changes_nothing_and_the_session_merges_the_new_plan_tip() {
    let mut s = started("cloud-land-conflict", false);
    s.landing_allowed();
    let cloud = s.cloud();
    // The base moves on after the brief commit was pushed: the plan branch
    // is made from it, so the result conflicts with it in f.txt.
    let repo = s.repo();
    std::fs::write(repo.join("f.txt"), "from main").unwrap();
    git_in(&repo, &["commit", "-qam", "main moves"]);
    let first = s.push_result(&[&cloud.brief_commit], &[("f.txt", "from the cloud")]);
    s.done();

    let intake = s.intake();
    assert_eq!(intake.phase, CloudIntakePhase::Returned, "{intake:?}");
    assert!(
        intake.returned.as_deref().unwrap().contains("f.txt"),
        "{intake:?}"
    );
    assert_eq!(intake.result_commit.as_deref(), Some(first.as_str()));
    let branch = s.plan_branch().unwrap();
    let plan_tip = git_out(&repo, &["rev-parse", &branch]);
    assert_eq!(
        git_out(&repo, &["show", &format!("{branch}:f.txt")]),
        "from main",
        "the plan branch is untouched"
    );
    let plan = s.daemon.run_by_id(&s.run_id).unwrap().branches[0].clone();
    assert!(
        crate::worktrees::is_clean(Path::new(&plan.worktree)).unwrap(),
        "the merge was aborted"
    );
    // The plan's new tip went to origin with the same brief.
    assert_eq!(intake.rebases.len(), 1, "{intake:?}");
    let rebase = intake.rebases[0].clone();
    assert_eq!(rebase.branch, format!("{}-base2", cloud.branch));
    assert_eq!(rebase.base_commit, plan_tip);
    let origin: &Path = s.origin.as_ref();
    assert_eq!(
        git_out(
            origin,
            &["rev-parse", &format!("refs/heads/{}", rebase.branch)]
        ),
        rebase.brief_commit
    );
    assert_eq!(
        git_out(origin, &["rev-parse", &format!("{}^", rebase.brief_commit)]),
        plan_tip
    );
    assert_eq!(
        git_out(
            origin,
            &[
                "show",
                &format!("{}:.sambl-cloud/brief.md", rebase.brief_commit)
            ]
        ),
        git_out(
            origin,
            &[
                "show",
                &format!("{}:.sambl-cloud/brief.md", cloud.brief_commit)
            ]
        ),
    );
    let inbox = s.inbox_text();
    assert!(inbox.contains("conflicts in f.txt"), "{inbox}");
    assert!(inbox.contains(&rebase.branch), "{inbox}");
    assert!(inbox.contains("resolve the conflicts yourself"), "{inbox}");
    assert_eq!(s.attempt().status, AttemptStatus::Running);

    // The session merges the new base and resolves the conflict itself.
    s.push_result(
        &[&rebase.brief_commit, &first],
        &[("f.txt", "from main and the cloud")],
    );
    s.done();
    s.settle("the second round", |s| {
        s.attempt().status != AttemptStatus::Running
    });
    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Succeeded, "{attempt:?}");
    assert_eq!(
        git_out(&repo, &["show", &format!("{branch}:f.txt")]),
        "from main and the cloud"
    );
    assert!(
        crate::worktrees::is_merged_into(&repo, &plan_tip, &branch),
        "the plan branch only moved forward"
    );
    s.assert_no_brief_on_plan_branch();
    let done = s.worker_done_message();
    assert!(done.body.contains("No intake check ran"), "{}", done.body);
}

// -- Build stage 6: caps, usage limits, deny paths, ask again, wake, risky intake --

fn set_max_parallel(daemon: &mut Daemon, max: u32) {
    let mut settings = daemon.journal.global_settings().unwrap();
    settings.cloud_workers.max_parallel = max;
    daemon.execute(Command::SettingsSet { settings }).unwrap();
}

/// The `sambl/cloud/*` base branches pushed into `origin`.
fn pushed_bases(origin: &Path) -> Vec<String> {
    refs_of(origin)
        .into_iter()
        .filter(|name| name.starts_with("refs/heads/sambl/cloud/"))
        .filter(|name| !name.ends_with("-result") && !name.ends_with("-status"))
        .collect()
}

/// The brief actions the snapshot shows for the attention items of `kind`.
fn item_actions(daemon: &Daemon, kind: &str) -> Vec<BriefAction> {
    attention_briefs(&items(daemon, kind))
        .into_iter()
        .flat_map(|brief| brief.actions)
        .collect()
}

#[test]
fn cloud_stages_over_max_parallel_wait_for_a_slot_and_start_when_one_frees() {
    let root = TempGuard::new("cloud-cap");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-cap-origin");
    let repo = cloud_repo(&mut daemon, "cloud-cap", &origin);
    set_max_parallel(&mut daemon, 1);
    let (run_a, stage_a) = cloud_plan(&mut daemon, &repo, "cloud a");
    let (run_b, stage_b) = cloud_plan(&mut daemon, &repo, "cloud b");
    // One approval for the workspace answers both plans.
    assert_eq!(approval_briefs(&daemon).len(), 1);
    allow_pushes(&mut daemon);

    // One runs; the other waits for the slot with nothing pushed.
    let a = the_attempt(&daemon, &run_a, &stage_a);
    let b = the_attempt(&daemon, &run_b, &stage_b);
    let (running, waiting) = if a.status == AttemptStatus::Running {
        (
            (run_a.clone(), stage_a.clone(), a),
            (run_b.clone(), stage_b.clone(), b),
        )
    } else {
        (
            (run_b.clone(), stage_b.clone(), b),
            (run_a.clone(), stage_a.clone(), a),
        )
    };
    assert!(running_session(&daemon, &running.0, &running.1).starts_with("session_fake"));
    let reason = waiting_reason(&daemon, &waiting.0, &waiting.1);
    assert!(
        reason.starts_with(&format!(
            "Waiting for cloud: a free cloud slot: 1 of 1 cloud sessions at once run or start ({})",
            running.2.id
        )),
        "{reason}"
    );
    assert!(reason.contains("--runs-on local"), "{reason}");
    assert_eq!(the_attempt(&daemon, &waiting.0, &waiting.1).cloud, None);
    assert_eq!(pushed_bases(&origin).len(), 1, "{:?}", refs_of(&origin));
    assert_eq!(fake_starts(&origin).len(), 1);
    // The snapshot says why too, as a cloud wait.
    let shown = shown_wait(&daemon, &waiting.1);
    assert!(shown.contains("a free cloud slot"), "{shown}");
    // Another look changes nothing while the slot is held.
    daemon.reconcile_waiting_stages().unwrap();
    daemon.retry_lifted_waits().unwrap();
    assert_eq!(fake_starts(&origin).len(), 1);

    // The first ends: the slot frees and the second is pushed and started.
    daemon
        .execute(Command::PlanUpdateStage {
            run_id: running.0.clone(),
            stage_id: running.1.clone(),
            status: StageStatus::Failed,
            progress: 0.0,
            done_items: 0,
            total_items: 0,
        })
        .unwrap();
    daemon.retry_lifted_waits().unwrap();
    assert!(running_session(&daemon, &waiting.0, &waiting.1).starts_with("session_fake"));
    assert_eq!(pushed_bases(&origin).len(), 2);
    assert_eq!(fake_starts(&origin).len(), 2);
}

#[test]
fn a_raised_max_parallel_lets_a_waiting_cloud_stage_start() {
    let root = TempGuard::new("cloud-cap-raise");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-cap-raise-origin");
    let repo = cloud_repo(&mut daemon, "cloud-cap-raise", &origin);
    set_max_parallel(&mut daemon, 1);
    let (run_a, stage_a) = cloud_plan(&mut daemon, &repo, "cloud a");
    let (run_b, stage_b) = cloud_plan(&mut daemon, &repo, "cloud b");
    allow_pushes(&mut daemon);
    assert_eq!(fake_starts(&origin).len(), 1);
    set_max_parallel(&mut daemon, 2);
    daemon.retry_lifted_waits().unwrap();
    running_session(&daemon, &run_a, &stage_a);
    running_session(&daemon, &run_b, &stage_b);
    assert_eq!(fake_starts(&origin).len(), 2);
}

#[test]
fn a_running_cloud_attempt_takes_no_local_worker_slot() {
    let root = TempGuard::new("cloud-local-cap");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-local-cap-origin");
    let repo = cloud_repo(&mut daemon, "cloud-local-cap", &origin);
    let run_id = plan_on(&mut daemon, &repo, "mixed", WorktreePolicy::Isolated);
    let mut stages = Vec::new();
    for runs_on in [Some(RunsOn::Cloud), None] {
        daemon
            .execute(Command::PlanAddStage {
                run_id: run_id.clone(),
                stage_kind: StageKind::Implementor,
                title: "work".into(),
                spec: "do it".into(),
                after: None,
                as_proposed: false,
                parallel_group: Some("both".into()),
                repos: Vec::new(),
                test_level: None,
                test_level_reason: None,
                runs_on,
                by: None,
            })
            .unwrap();
        stages.push(
            daemon
                .run_by_id(&run_id)
                .unwrap()
                .pipeline
                .stages
                .last()
                .unwrap()
                .clone(),
        );
    }
    let settings = daemon.run_by_id(&run_id).unwrap().settings;
    daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Auto,
                max_workers: Some(1),
                ..settings
            },
        })
        .unwrap();
    allow_pushes(&mut daemon);

    // The cloud step runs, and the plan's one local slot is still free: the
    // local step is dispatched (and stops at its checkout for disk space).
    running_session(&daemon, &run_id, &stages[0]);
    let local = waiting_reason(&daemon, &run_id, &stages[1]);
    assert!(local.starts_with("Waiting for disk space"), "{local}");
    assert!(!local.contains(SLOT_WAIT), "{local}");
    assert_eq!(daemon.started_workers(&run_id).unwrap(), 0);
}

#[test]
fn the_workspaces_deny_paths_refuse_the_push_with_an_item_that_runs_it_locally() {
    let root = TempGuard::new("cloud-deny");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-deny-origin");
    let repo = cloud_repo(&mut daemon, "cloud-deny", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    let workspace_id = workspace_key(&repo.to_string_lossy(), &run_id);
    // Absolute and parent paths are refused; blanks and repeats dropped.
    for bad in ["C:/secrets/x", "../up.txt"] {
        let error = daemon
            .execute(Command::WorkspaceSetCloudDenyPaths {
                workspace_id: workspace_id.clone(),
                deny_paths: vec![bad.into()],
            })
            .unwrap_err()
            .to_string();
        assert!(error.contains("relative to the repo root"), "{error}");
    }
    daemon
        .execute(Command::WorkspaceSetCloudDenyPaths {
            workspace_id: workspace_id.clone(),
            deny_paths: vec![
                " f.txt ".into(),
                "".into(),
                "f.txt".into(),
                "*.secret".into(),
            ],
        })
        .unwrap();
    let own = daemon
        .snapshot()
        .unwrap()
        .workspace_settings
        .into_iter()
        .find(|settings| settings.workspace_id == workspace_id)
        .and_then(|settings| settings.cloud_workers)
        .unwrap();
    assert_eq!(own.deny_paths, vec!["f.txt".to_string(), "*.secret".into()]);
    allow_pushes(&mut daemon);

    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.contains("nothing pushed: the preflight found files under the workspace's cloud deny paths that would reach GitHub: f.txt (deny paths f.txt)"),
        "{reason}"
    );
    assert!(pushed_bases(&origin).is_empty(), "{:?}", refs_of(&origin));
    let refused = items(&daemon, ATTENTION_CLOUD_PREFLIGHT_REFUSED);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(
        refused[0].label.starts_with("Cloud step 'work' was not pushed: the preflight found files under the workspace's cloud deny paths"),
        "{}",
        refused[0].label
    );
    assert_eq!(refused[0].stage_id.as_ref(), Some(&stage));
    // Another dispatch raises nothing new.
    let before = daemon.journal.attention().unwrap().len();
    daemon.reconcile_waiting_stages().unwrap();
    assert_eq!(daemon.journal.attention().unwrap().len(), before);
    let actions = item_actions(&daemon, ATTENTION_CLOUD_PREFLIGHT_REFUSED);
    let locally = actions
        .iter()
        .find(|action| action.id == BRIEF_ACTION_RUN_LOCALLY)
        .unwrap();
    assert!(locally.recommended);
    let Some(command) = locally.command.clone() else {
        panic!("Run locally carries a command")
    };
    assert!(
        matches!(&command, Command::StageRunLocally { run_id: r, stage_id: s } if *r == run_id && *s == stage),
        "{command:?}"
    );

    // Run locally: the cloud attempt goes, the step dispatches here.
    let held = the_attempt(&daemon, &run_id, &stage);
    daemon.execute(command).unwrap();
    assert!(items(&daemon, ATTENTION_CLOUD_PREFLIGHT_REFUSED).is_empty());
    assert_eq!(
        daemon.stage_for_run(&run_id, &stage).unwrap().runs_on,
        Some(RunsOn::Local)
    );
    let attempts = attempts_of(&daemon, &run_id, &stage);
    assert_eq!(attempts[0].id, held.id);
    assert_eq!(attempts[0].status, AttemptStatus::Cancelled);
    let local = attempts.last().unwrap();
    assert_eq!(local.status, AttemptStatus::Created);
    assert!(
        local
            .exit_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with("Waiting for disk space")),
        "{local:?}"
    );
    assert!(pushed_bases(&origin).is_empty());
}

#[test]
fn clearing_the_deny_paths_lets_a_refused_step_push() {
    let root = TempGuard::new("cloud-deny-clear");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-deny-clear-origin");
    let repo = cloud_repo(&mut daemon, "cloud-deny-clear", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    let workspace_id = workspace_key(&repo.to_string_lossy(), &run_id);
    let deny = |daemon: &mut Daemon, paths: Vec<String>| {
        daemon
            .execute(Command::WorkspaceSetCloudDenyPaths {
                workspace_id: workspace_id.clone(),
                deny_paths: paths,
            })
            .unwrap();
    };
    deny(&mut daemon, vec!["f.txt".into()]);
    allow_pushes(&mut daemon);
    assert_eq!(items(&daemon, ATTENTION_CLOUD_PREFLIGHT_REFUSED).len(), 1);
    deny(&mut daemon, Vec::new());
    assert!(running_session(&daemon, &run_id, &stage).starts_with("session_fake"));
    assert_eq!(pushed_bases(&origin).len(), 1);
    assert!(items(&daemon, ATTENTION_CLOUD_PREFLIGHT_REFUSED).is_empty());
}

#[test]
fn a_refused_origin_raises_the_item_too() {
    let root = TempGuard::new("cloud-refused-origin");
    let mut daemon = daemon(&root);
    let (repo, _) = test_repo("cloud-refused-origin");
    git_in(
        &repo,
        &["remote", "add", "origin", "https://github.com/o/r.git"],
    );
    set_global_cloud(&mut daemon, true);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(reason.contains(GITHUB_REFUSED), "{reason}");
    let refused = items(&daemon, ATTENTION_CLOUD_PREFLIGHT_REFUSED);
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert!(approval_briefs(&daemon).is_empty());
}

#[test]
fn not_now_holds_until_the_user_asks_again() {
    let root = TempGuard::new("cloud-ask-again");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-ask-again-origin");
    let repo = cloud_repo(&mut daemon, "cloud-ask-again", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    let pause = || std::thread::sleep(std::time::Duration::from_millis(5));
    let first = approval_briefs(&daemon).remove(0);
    answer(&mut daemon, &first.id, "not-now", None).unwrap();
    daemon.reconcile_waiting_stages().unwrap();
    pause();
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.contains(&format!(
            "you said Not now to pushing sambl/cloud/* branches to {} ({}); ask again with sambl workspace cloud --root",
            origin.to_string_lossy(),
            first.id
        )) && reason.contains("--ask-again"),
        "{reason}"
    );
    // Never asked again on its own.
    daemon.reconcile_waiting_stages().unwrap();
    assert_eq!(approval_briefs(&daemon).len(), 1);

    let workspace_id = workspace_key(&repo.to_string_lossy(), &run_id);
    daemon
        .execute(Command::CloudPushAskAgain {
            workspace_id: workspace_id.clone(),
        })
        .unwrap();
    pause();
    let briefs = approval_briefs(&daemon);
    assert_eq!(briefs.len(), 2, "{briefs:?}");
    assert!(briefs[1].is_open());
    let reason = waiting_reason(&daemon, &run_id, &stage);
    assert!(
        reason.contains(&format!(
            "waiting for your approval to push sambl/cloud/* branches to {} ({})",
            origin.to_string_lossy(),
            briefs[1].id
        )),
        "{reason}"
    );
    // A second "Not now" holds again; the record keeps when it was asked.
    answer(&mut daemon, &briefs[1].id, "not-now", None).unwrap();
    daemon.reconcile_waiting_stages().unwrap();
    assert_eq!(approval_briefs(&daemon).len(), 2);
    assert!(waiting_reason(&daemon, &run_id, &stage).contains("you said Not now"));
    let own = daemon
        .snapshot()
        .unwrap()
        .workspace_settings
        .into_iter()
        .find(|settings| settings.workspace_id == workspace_id)
        .and_then(|settings| settings.cloud_workers)
        .unwrap();
    assert!(own.push_asked_again_at.is_some());
    assert!(own.push_approved.is_none());
    // An unknown workspace is refused.
    assert!(daemon
        .execute(Command::CloudPushAskAgain {
            workspace_id: "root:nowhere".into(),
        })
        .is_err());
}

#[test]
fn a_usage_limit_holds_the_start_until_the_user_starts_it_again() {
    let root = TempGuard::new("cloud-usage");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-usage-origin");
    fake_cloud_mode(
        &origin,
        "error You have reached your limit for cloud sessions.",
    );
    let repo = cloud_repo(&mut daemon, "cloud-usage", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    allow_pushes(&mut daemon);

    // Waiting, not failed: the line is its reason.
    let reason = waiting_reason(&daemon, &run_id, &stage);
    let attempt = the_attempt(&daemon, &run_id, &stage);
    assert!(
        reason.starts_with("Waiting for cloud: usage limit: Error: You have reached your limit for cloud sessions.; start it again with sambl plan cloud-start --run"),
        "{reason}"
    );
    assert!(reason.contains("--runs-on local"), "{reason}");
    let cloud = attempt.cloud.clone().unwrap();
    assert_eq!(
        cloud.start_held.as_deref(),
        Some("Error: You have reached your limit for cloud sessions.")
    );
    assert!(items(&daemon, cloud_start::ATTENTION_START_FAILED).is_empty());
    let held = items(&daemon, ATTENTION_CLOUD_USAGE_LIMIT);
    assert_eq!(held.len(), 1, "{held:?}");
    assert!(
        held[0].label.contains("hit the usage limit"),
        "{}",
        held[0].label
    );
    let actions = item_actions(&daemon, ATTENTION_CLOUD_USAGE_LIMIT);
    let ids: Vec<&str> = actions.iter().map(|action| action.id.as_str()).collect();
    assert_eq!(ids, vec![BRIEF_ACTION_RUN_LOCALLY, "cloud-start-again"]);
    // It holds its cloud slot, and is never started again on its own, nor
    // after a restart.
    assert_eq!(
        daemon.cloud_slots_held("other").unwrap(),
        vec![attempt.id.clone()]
    );
    daemon.reconcile_waiting_stages().unwrap();
    assert_eq!(fake_starts(&origin).len(), 1);
    assert!(!daemon
        .recover_cloud_attempt(&attempt, &daemon.stage_for_run(&run_id, &stage).unwrap())
        .unwrap());
    assert_eq!(
        the_attempt(&daemon, &run_id, &stage).status,
        AttemptStatus::Created
    );

    // Usage is back: the user starts it again.
    std::fs::remove_file(origin.join("sambl-fake-cloud.txt")).unwrap();
    let start = actions
        .iter()
        .find(|action| action.id == "cloud-start-again")
        .and_then(|action| action.command.clone())
        .unwrap();
    daemon.execute(start).unwrap();
    assert!(running_session(&daemon, &run_id, &stage).starts_with("session_fake"));
    assert_eq!(fake_starts(&origin).len(), 2);
    assert!(items(&daemon, ATTENTION_CLOUD_USAGE_LIMIT).is_empty());
    assert_eq!(
        the_attempt(&daemon, &run_id, &stage)
            .cloud
            .unwrap()
            .start_held,
        None
    );
    // Only a held start can be started again.
    assert!(daemon
        .execute(Command::CloudStartRetry {
            attempt_id: attempt.id.clone(),
        })
        .is_err());
}

#[test]
fn run_locally_queues_a_failed_cloud_step_again() {
    let root = TempGuard::new("cloud-run-locally");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-run-locally-origin");
    fake_cloud_mode(&origin, "no-app");
    let repo = cloud_repo(&mut daemon, "cloud-run-locally", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    allow_pushes(&mut daemon);
    assert_eq!(
        daemon.stage_for_run(&run_id, &stage).unwrap().status,
        StageStatus::Failed
    );
    let actions = item_actions(&daemon, cloud_start::ATTENTION_START_FAILED);
    let locally = actions
        .iter()
        .find(|action| action.id == BRIEF_ACTION_RUN_LOCALLY)
        .and_then(|action| action.command.clone())
        .unwrap();
    daemon.execute(locally).unwrap();
    assert!(items(&daemon, cloud_start::ATTENTION_START_FAILED).is_empty());
    let stage_now = daemon.stage_for_run(&run_id, &stage).unwrap();
    assert_eq!(stage_now.runs_on, Some(RunsOn::Local));
    let reason = waiting_reason_of_last(&daemon, &run_id, &stage);
    assert!(reason.starts_with("Waiting for disk space"), "{reason}");
    assert_eq!(fake_starts(&origin).len(), 1);
}

/// The reason of the newest attempt of `stage`, which waits.
fn waiting_reason_of_last(daemon: &Daemon, run_id: &RunId, stage: &StageId) -> String {
    let attempt = attempts_of(daemon, run_id, stage).pop().unwrap();
    assert_eq!(attempt.status, AttemptStatus::Created, "{attempt:?}");
    assert_eq!(attempt.agent_id, None);
    attempt.exit_reason.unwrap_or_default()
}

#[test]
fn a_running_cloud_step_cannot_be_moved_to_run_locally() {
    let mut s = started("cloud-run-locally-running", false);
    let error = s
        .daemon
        .execute(Command::StageRunLocally {
            run_id: s.run_id.clone(),
            stage_id: s.stage.clone(),
        })
        .unwrap_err()
        .to_string();
    assert!(error.contains("runs already"), "{error}");
    assert_eq!(s.attempt().status, AttemptStatus::Running);
}

#[test]
fn the_cloud_brief_carries_the_testing_section_and_knowledge_without_sambl_commands() {
    let root = TempGuard::new("cloud-brief-kn");
    let mut daemon = daemon(&root);
    let origin = fake_origin("cloud-brief-kn-origin");
    let repo = cloud_repo(&mut daemon, "cloud-brief-kn", &origin);
    let (run_id, stage) = cloud_plan(&mut daemon, &repo, "cloud");
    let workspace_id = workspace_key(&repo.to_string_lossy(), &run_id);
    daemon
        .execute(Command::KnowledgeWrite {
            workspace_id,
            entry_id: None,
            section: KnowledgeSection::Test,
            title: "Frobnicator tests need the fixture".into(),
            body: "Run the frobnicator tests with the fixture folder in place.".into(),
            paths: Vec::new(),
            repos: Vec::new(),
            risky: None,
            retire: false,
            by: None,
            test_commands: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    allow_pushes(&mut daemon);
    let cloud = the_attempt(&daemon, &run_id, &stage).cloud.unwrap();
    let brief = git_out(
        &origin,
        &[
            "show",
            &format!("{}:{}", cloud.branch, cloud_push::BRIEF_PATH),
        ],
    );
    assert!(brief.contains("TESTING FOR THIS STAGE"), "{brief}");
    assert!(brief.contains("Level: "), "{brief}");
    assert!(brief.contains("## Workspace knowledge"), "{brief}");
    assert!(
        brief.contains("Frobnicator tests need the fixture"),
        "{brief}"
    );
    assert!(!brief.contains("`sambl "), "no sambl commands: {brief}");
    assert!(!brief.contains("sambl check run"), "{brief}");
    assert!(!brief.contains("knowledge propose"), "{brief}");
    for needle in ["SAMBL_", "daemon-token"] {
        assert!(!brief.contains(needle), "{needle}: {brief}");
    }
}

#[test]
fn a_quiet_session_is_woken_once_even_across_a_restart_then_flagged() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let mut s = started("cloud-wake-restart", true);
    let clock = Arc::new(AtomicU64::new(5_000_000));
    let set_clock = |daemon: &mut Daemon, clock: &Arc<AtomicU64>| {
        let clock = Arc::clone(clock);
        daemon.set_clock(Arc::new(move || clock.load(Ordering::SeqCst)));
    };
    set_clock(&mut s.daemon, &clock);
    let mut settings = s.daemon.journal.global_settings().unwrap();
    settings.worker_stall_minutes = 10;
    s.daemon.execute(Command::SettingsSet { settings }).unwrap();
    let minute = 60_000;

    s.poll();
    clock.fetch_add(11 * minute, Ordering::SeqCst);
    s.poll();
    let inbox = s.inbox();
    assert_eq!(inbox.len(), 1, "one wake: {inbox:?}");
    assert!(inbox[0].contains("this message resumed it"), "{inbox:?}");
    let woken = s.attempt().cloud.unwrap().wake_sent_at;
    assert_eq!(woken, Some((5_000_000 + 11 * minute).to_string()));

    // A restart remembers the wake: none is sent again.
    let old = std::mem::replace(&mut s.daemon, Daemon::in_memory().unwrap());
    drop(old);
    s.daemon = reopened(&s.root);
    set_clock(&mut s.daemon, &clock);
    clock.fetch_add(minute, Ordering::SeqCst);
    s.poll();
    assert_eq!(s.inbox().len(), 1, "not woken twice");
    assert!(items(&s.daemon, ATTENTION_WORKER_STALLED).is_empty());
    clock.fetch_add(10 * minute, Ordering::SeqCst);
    s.poll();
    assert_eq!(items(&s.daemon, ATTENTION_WORKER_STALLED).len(), 1);
    assert_eq!(s.inbox().len(), 1);

    // The branch moves: the wake is over, a later quiet spell gets its own.
    s.push_status("progress\n\nSambl-Event: progress\nSambl-Progress: 0.5");
    s.poll();
    let cloud = s.attempt().cloud.unwrap();
    assert_eq!(cloud.wake_sent_at, None);
    assert_eq!(cloud.status_note.as_deref(), Some("progress 50%"));
    assert!(items(&s.daemon, ATTENTION_WORKER_STALLED).is_empty());
    clock.fetch_add(11 * minute, Ordering::SeqCst);
    s.poll();
    assert_eq!(s.inbox().len(), 2);
}

#[test]
fn status_events_leave_a_one_line_note_for_the_step_view() {
    let mut s = started("cloud-note", false);
    s.push_status("started\n\nSambl-Event: started");
    s.poll();
    assert_eq!(s.cloud_note(), "started");
    s.push_status("Which database?\n\nThe spec names none.\n\nSambl-Event: ask\nSambl-Choice: sqlite\nSambl-Choice: postgres");
    s.poll();
    assert_eq!(s.cloud_note(), "asked: Which database?");
    let long = "x".repeat(400);
    s.push_status(&format!("{long}\n\nSambl-Event: failed"));
    s.poll();
    let note = s.attempt().cloud.unwrap().status_note.unwrap();
    assert!(
        note.starts_with("failed: xxx") && note.ends_with("...") && note.chars().count() == 200,
        "{note}"
    );
}

impl Started {
    fn cloud_note(&self) -> String {
        self.attempt()
            .cloud
            .and_then(|cloud| cloud.status_note)
            .unwrap_or_default()
    }

    fn risky(&mut self, glob: &str, min_level: TestLevel) {
        let workspace_id = workspace_key(&self.repo().to_string_lossy(), &self.run_id);
        self.daemon
            .execute(Command::KnowledgeWrite {
                workspace_id,
                entry_id: None,
                section: KnowledgeSection::RiskyPaths,
                title: String::new(),
                body: "touches the journal format".into(),
                paths: Vec::new(),
                repos: Vec::new(),
                risky: Some(RiskyPath {
                    glob: glob.into(),
                    min_level,
                }),
                retire: false,
                by: None,
                test_commands: None,
                anchors: Default::default(),
                scope: None,
            })
            .unwrap();
    }
}

#[test]
fn a_result_touching_a_risky_path_is_checked_at_its_level_and_the_report_says_so() {
    let mut s = started("cloud-land-risky", false);
    s.landing_allowed();
    s.test_commands("echo intake-ok");
    s.risky("journal/**", TestLevel::Full);
    let cloud = s.cloud();
    s.push_result(
        &[&cloud.brief_commit],
        &[("journal/format.txt", "v2"), ("other.txt", "x")],
    );
    s.done();
    s.settle("the intake", |s| {
        s.attempt().status != AttemptStatus::Running
    });

    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Succeeded, "{attempt:?}");
    let raised = attempt.test_level.clone().unwrap();
    assert_eq!(raised.level, TestLevel::Full);
    assert_eq!(raised.source, TestingSource::RiskyPaths);
    assert_eq!(raised.risky.len(), 1, "{raised:?}");
    assert_eq!(raised.risky[0].path, "journal/format.txt");
    let intake = attempt.cloud.unwrap().intake.unwrap();
    let check = crate::checks_tests::check_of(&s.daemon, intake.check_id.as_deref().unwrap());
    assert_eq!(check.level, Some(TestLevel::Full));
    let done = s.worker_done_message();
    assert!(
        done.body.contains("passed at level full. Level raised to full for risky paths: journal/format.txt (`journal/**`)."),
        "{}",
        done.body
    );
    // No question was asked, nothing waits on a worker.
    assert!(items(&s.daemon, ATTENTION_RISKY_RERUN).is_empty());
    assert!(items(&s.daemon, ATTENTION_RISKY_CEILING).is_empty());
}

#[test]
fn a_result_away_from_risky_paths_keeps_the_stage_level() {
    let mut s = started("cloud-land-not-risky", false);
    s.landing_allowed();
    s.test_commands("echo intake-ok");
    s.risky("journal/**", TestLevel::Full);
    let cloud = s.cloud();
    s.push_result(&[&cloud.brief_commit], &[("other.txt", "x")]);
    s.done();
    s.settle("the intake", |s| {
        s.attempt().status != AttemptStatus::Running
    });
    let attempt = s.attempt();
    assert_eq!(attempt.status, AttemptStatus::Succeeded, "{attempt:?}");
    assert!(attempt
        .test_level
        .as_ref()
        .is_none_or(|level| level.source != TestingSource::RiskyPaths));
    assert!(!s.worker_done_message().body.contains("risky"));
}
