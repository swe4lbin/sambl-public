//! Reuse of passed check commands by tree across plans (`verify_reuse`):
//! stage checks of workers skip what an earlier pass at the same trees,
//! test-commands version and an equal or higher level stands for. Fake
//! commands only (`echo`); checks run inline (not serving).

use crate::checks_tests::*;
use crate::*;

/// A worker's check of `attempt` at `level` running `commands` (the
/// level's test commands when empty), reusing passes unless `no_reuse`.
fn check(
    daemon: &mut Daemon,
    run: &Run,
    (attempt, agent): (&str, &AgentId),
    level: TestLevel,
    commands: &[&str],
    no_reuse: bool,
) -> Check {
    let (id, _, _) = daemon
        .start_attempt_check(
            &run.id,
            attempt,
            agent,
            Some(level),
            false,
            commands.iter().map(|command| command.to_string()).collect(),
            None,
            CheckWhere::Auto,
            CommandLimits::default(),
            no_reuse,
        )
        .unwrap();
    let check = daemon.journal.check(&id).unwrap().unwrap();
    assert!(
        matches!(check.status, CheckState::Pass | CheckState::Fail),
        "{}",
        log_of(&check)
    );
    check
}

/// Each test command of `check` and the check its pass came from.
fn kept(check: &Check) -> Vec<(&str, Option<&str>)> {
    check
        .commands
        .iter()
        .filter(|step| step.kind == CheckStepKind::Test)
        .map(|step| (step.command.as_str(), step.unchanged_since.as_deref()))
        .collect()
}

/// An attempt of a new stage of `run` with its own agent, in the plan root.
fn attempt_of(daemon: &mut Daemon, run: &Run, name: &str) -> (String, AgentId) {
    let stage_id = add_stage(daemon, run, name);
    daemon.ensure_attempt(&run.id, &stage_id, None).unwrap();
    let attempt = daemon.active_attempt(&run.id, &stage_id).unwrap().unwrap();
    let agent = AgentId(format!("agent-{name}"));
    daemon
        .journal
        .append(&Event::AttemptStarted {
            attempt_id: attempt.id.clone(),
            agent_id: Some(agent.clone()),
            started_at: "1".into(),
            test_level: None,
        })
        .unwrap();
    (attempt.id, agent)
}

fn level_commands() -> TestCommands {
    TestCommands {
        change_only: vec!["echo lint-ok".into()],
        affected: vec!["echo suite-ok".into()],
        ..TestCommands::default()
    }
}

/// (a) A stage check of one plan reuses the pass of another plan's check
/// at the same tree and a higher level, and takes no slot.
#[test]
fn a_stage_check_reuses_another_plans_pass_at_the_same_tree_and_a_higher_level() {
    let dir = Dir::new("reuse-across");
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let first_plan = plan(&mut daemon, &repo, TestingSettings::default());
    let other_plan = plan(&mut daemon, &repo, TestingSettings::default());
    assert_eq!(
        workspace_key(&first_plan.root, &first_plan.id),
        workspace_key(&other_plan.root, &other_plan.id)
    );
    write_commands(&mut daemon, &first_plan, level_commands());
    let first = attempt_of(&mut daemon, &first_plan, "first");
    let other = attempt_of(&mut daemon, &other_plan, "other");

    let affected = check(
        &mut daemon,
        &first_plan,
        (&first.0, &first.1),
        TestLevel::Affected,
        &[],
        false,
    );
    assert_eq!(affected.status, CheckState::Pass, "{}", log_of(&affected));
    assert_eq!(
        kept(&affected),
        [("echo lint-ok", None), ("echo suite-ok", None)]
    );
    let tree = git(&repo, &["rev-parse", "HEAD^{tree}"]);
    assert_eq!(affected.trees.len(), 1);
    assert_eq!(affected.trees[0].tree, tree);
    assert!(affected.commands[0]
        .knowledge
        .as_deref()
        .is_some_and(|knowledge| knowledge.starts_with("kn-") && knowledge.ends_with(" v1")));

    // The other plan's change-only check: its one command passed there.
    let reused = check(
        &mut daemon,
        &other_plan,
        (&other.0, &other.1),
        TestLevel::ChangeOnly,
        &[],
        false,
    );
    assert_eq!(reused.status, CheckState::Pass);
    assert_eq!(
        kept(&reused),
        [("echo lint-ok", Some(affected.id.as_str()))]
    );
    let evidence = format!(
        "unchanged since {} (passed at affected, just now)",
        affected.id
    );
    assert_eq!(reused.results[0].detail.as_deref(), Some(evidence.as_str()));
    assert_eq!(reused.results[0].duration_ms, 0);
    assert!(reused.waiting_for.is_none());
    let log = log_of(&reused);
    assert!(log.contains(&format!("# not run: {evidence}")), "{log}");
    assert!(
        log.contains("1 of 1 commands are not run: the check takes no slot"),
        "{log}"
    );
    assert!(!log.contains("\nlint-ok"), "{log}");
    assert_eq!(
        reused.trees[0].reason,
        format!("unchanged since {} (tree {})", affected.id, &tree[..10])
    );

    // --no-reuse runs it all the same.
    let forced = check(
        &mut daemon,
        &other_plan,
        (&other.0, &other.1),
        TestLevel::ChangeOnly,
        &[],
        true,
    );
    assert_eq!(kept(&forced), [("echo lint-ok", None)]);
    assert!(log_of(&forced).contains("\nlint-ok"));
    assert_eq!(
        forced.trees[0].reason,
        "full run: sambl check run --no-reuse"
    );
}

/// (b) No reuse at a lower level, at another tree, for another command
/// text or test-commands version, nor from a failed pass.
#[test]
fn a_pass_is_not_reused_below_its_level_or_after_a_change() {
    let dir = Dir::new("reuse-not");
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    write_commands(&mut daemon, &run, level_commands());
    let (attempt, agent) = attempt_of(&mut daemon, &run, "worker");
    let me = (attempt.as_str(), &agent);

    // Passed at change-only: an affected check runs it again.
    let low = check(&mut daemon, &run, me, TestLevel::ChangeOnly, &[], false);
    assert_eq!(kept(&low), [("echo lint-ok", None)]);
    let higher = check(&mut daemon, &run, me, TestLevel::Affected, &[], false);
    assert_eq!(
        kept(&higher),
        [("echo lint-ok", None), ("echo suite-ok", None)]
    );
    let again = check(&mut daemon, &run, me, TestLevel::Affected, &[], false);
    assert_eq!(
        kept(&again),
        [
            ("echo lint-ok", Some(higher.id.as_str())),
            ("echo suite-ok", Some(higher.id.as_str()))
        ]
    );

    // A new commit: another tree.
    commit(&repo, "more.txt", "more\n", "more work");
    let moved = check(&mut daemon, &run, me, TestLevel::Affected, &[], false);
    assert_eq!(
        kept(&moved),
        [("echo lint-ok", None), ("echo suite-ok", None)]
    );

    // Another command text.
    let given = check(
        &mut daemon,
        &run,
        me,
        TestLevel::Affected,
        &["echo lint-ok "],
        false,
    );
    assert_eq!(kept(&given), [("echo lint-ok", Some(moved.id.as_str()))]);
    let other_text = check(
        &mut daemon,
        &run,
        me,
        TestLevel::Affected,
        &["echo lint-ok2"],
        false,
    );
    assert_eq!(kept(&other_text), [("echo lint-ok2", None)]);

    // A new version of the test-commands entry.
    let entry = daemon
        .journal
        .knowledge()
        .unwrap()
        .into_iter()
        .find(|entry| entry.test_commands.is_some())
        .unwrap();
    daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: workspace_key(&run.root, &run.id),
            entry_id: Some(entry.id.clone()),
            section: KnowledgeSection::TestCommands,
            title: String::new(),
            body: "notes changed".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: Some(level_commands()),
            retire: false,
            by: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    let revised = check(&mut daemon, &run, me, TestLevel::Affected, &[], false);
    assert_eq!(
        kept(&revised),
        [("echo lint-ok", None), ("echo suite-ok", None)]
    );
    assert!(revised.commands[0]
        .knowledge
        .as_deref()
        .is_some_and(|knowledge| knowledge.ends_with(" v2")));

    // A failed command is no evidence; one that passed before it is.
    let failed = check(
        &mut daemon,
        &run,
        me,
        TestLevel::Affected,
        &["echo first-ok", FAIL],
        false,
    );
    assert_eq!(failed.status, CheckState::Fail);
    let rerun = check(
        &mut daemon,
        &run,
        me,
        TestLevel::Affected,
        &["echo first-ok", FAIL],
        false,
    );
    assert_eq!(
        kept(&rerun),
        [("echo first-ok", Some(failed.id.as_str())), (FAIL, None)]
    );
}

/// (d) Uncommitted and untracked files are part of the tree: a change
/// prevents reuse, undoing it allows it again; a command that changes the
/// checkout while it runs leaves no evidence.
#[test]
fn an_uncommitted_change_prevents_reuse() {
    let dir = Dir::new("reuse-dirty");
    let repo = repo_in(&dir.0);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    let (attempt, agent) = attempt_of(&mut daemon, &run, "worker");
    let me = (attempt.as_str(), &agent);
    let clean = check(
        &mut daemon,
        &run,
        me,
        TestLevel::ChangeOnly,
        &["echo ok"],
        false,
    );
    assert_eq!(kept(&clean), [("echo ok", None)]);
    assert_eq!(
        clean.trees[0].tree,
        git(&repo, &["rev-parse", "HEAD^{tree}"])
    );
    assert_eq!(clean.commands[0].knowledge, None);

    std::fs::write(repo.join("readme.md"), "edited\n").unwrap();
    let edited = check(
        &mut daemon,
        &run,
        me,
        TestLevel::ChangeOnly,
        &["echo ok"],
        false,
    );
    assert_eq!(kept(&edited), [("echo ok", None)]);
    assert_ne!(edited.trees[0].tree, clean.trees[0].tree);
    std::fs::write(repo.join("readme.md"), "a\n").unwrap();
    std::fs::write(repo.join("new.txt"), "untracked\n").unwrap();
    let untracked = check(
        &mut daemon,
        &run,
        me,
        TestLevel::ChangeOnly,
        &["echo ok"],
        false,
    );
    assert_eq!(kept(&untracked), [("echo ok", None)]);
    // Back as it was: the clean pass stands for it again. Nothing was
    // staged or committed meanwhile.
    std::fs::remove_file(repo.join("new.txt")).unwrap();
    let back = check(
        &mut daemon,
        &run,
        me,
        TestLevel::ChangeOnly,
        &["echo ok"],
        false,
    );
    assert_eq!(kept(&back), [("echo ok", Some(clean.id.as_str()))]);
    assert_eq!(git(&repo, &["status", "--porcelain"]), "");

    // A command that writes into the checkout: what it passed is no
    // evidence for the tree it started from.
    let writer = "echo made> made.txt";
    let wrote = check(
        &mut daemon,
        &run,
        me,
        TestLevel::ChangeOnly,
        &[writer],
        false,
    );
    assert_eq!(wrote.status, CheckState::Pass, "{}", log_of(&wrote));
    let note = wrote.not_reusable.clone().expect("the checkout moved");
    assert!(
        note.starts_with("changed while the check ran") && note.contains("the checkout (tree "),
        "{note}"
    );
    std::fs::remove_file(repo.join("made.txt")).unwrap();
    let after = check(
        &mut daemon,
        &run,
        me,
        TestLevel::ChangeOnly,
        &[writer],
        false,
    );
    assert_eq!(kept(&after), [(writer, None)]);
}

/// (c) A command at the workspace root reads every repo: reused only while
/// all their trees are as they were; a repo's own command only needs its
/// repo.
#[test]
fn a_root_command_is_reused_only_while_every_repo_is_unchanged() {
    let root = crate::tests::multi_repo_workspace("reuse-root", &["app", "dev", "site"], &[]);
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id = crate::tests::plan_on(&mut daemon, &root, "reuse-root", WorktreePolicy::Isolated);
    let run = daemon.run_by_id(&run_id).unwrap();
    for (repos, command) in [
        (vec!["app".to_string()], "echo app-ok"),
        (Vec::new(), "echo stack-ok"),
    ] {
        daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: workspace_key(&run.root, &run.id),
                entry_id: None,
                section: KnowledgeSection::TestCommands,
                title: String::new(),
                body: String::new(),
                paths: vec![],
                repos,
                risky: None,
                test_commands: Some(TestCommands {
                    change_only: vec![command.into()],
                    ..TestCommands::default()
                }),
                retire: false,
                by: None,
                anchors: Default::default(),
                scope: None,
            })
            .unwrap();
    }
    let (attempt, agent, cwd) = crate::tests::repo_attempt(&mut daemon, &run_id, "work", &["app"]);
    let run = daemon.run_by_id(&run_id).unwrap();
    let me = (attempt.as_str(), &agent);
    let sorted = |check: &Check| {
        let mut list: Vec<(String, Option<String>)> = kept(check)
            .into_iter()
            .map(|(command, since)| (command.to_string(), since.map(str::to_string)))
            .collect();
        list.sort();
        list
    };
    let first = check(&mut daemon, &run, me, TestLevel::ChangeOnly, &[], false);
    assert_eq!(first.status, CheckState::Pass, "{}", log_of(&first));
    let repos: Vec<&str> = first.trees.iter().map(|tree| tree.repo.as_str()).collect();
    assert_eq!(repos, ["app", "dev", "site"]);
    assert_eq!(first.unchanged_commands(), 0);

    let second = check(&mut daemon, &run, me, TestLevel::ChangeOnly, &[], false);
    assert_eq!(
        sorted(&second),
        [
            ("echo app-ok".to_string(), Some(first.id.clone())),
            ("echo stack-ok".to_string(), Some(first.id.clone())),
        ]
    );

    // A repo the stage does not change, as the root reaches it: only the
    // command at the root runs.
    // Where the check reads it: under the attempt's checkout root.
    let checkout = crate::tests::attempt_of(&daemon, &attempt)
        .worktree
        .unwrap();
    let site = PathBuf::from(&checkout.path).join("site");
    assert!(site.is_dir(), "{} (cwd {})", site.display(), cwd.display());
    std::fs::write(site.join("local.txt"), "a local change\n").unwrap();
    let third = check(&mut daemon, &run, me, TestLevel::ChangeOnly, &[], false);
    assert_eq!(
        sorted(&third),
        [
            ("echo app-ok".to_string(), Some(first.id.clone())),
            ("echo stack-ok".to_string(), None),
        ]
    );
    std::fs::remove_file(site.join("local.txt")).unwrap();
    crate::tests::remove_multi_repo(&daemon, &root, &run_id);
}

/// (d) A release is evidence: a repo whose tree is its last-released tree
/// counts as passed at full for the commands of that repo that passed in
/// the check that released it ("unchanged since release brief-N
/// (check-N)"); a changed repo's commands run. A pass the index would not
/// reuse (a lower level) stands for them through the release.
#[test]
fn a_train_check_skips_a_repo_unchanged_since_its_release_and_runs_a_changed_one() {
    let root = crate::tests::multi_repo_workspace("reuse-release", &["app", "site"], &[]);
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id = crate::tests::plan_on(
        &mut daemon,
        &root,
        "reuse-release",
        WorktreePolicy::Isolated,
    );
    let run = daemon.run_by_id(&run_id).unwrap();
    let workspace = workspace_key(&run.root, &run.id);
    for (repo, command) in [("app", "echo app-ok"), ("site", "echo site-ok")] {
        daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: workspace.clone(),
                entry_id: None,
                section: KnowledgeSection::TestCommands,
                title: String::new(),
                body: String::new(),
                paths: vec![],
                repos: vec![repo.to_string()],
                risky: None,
                test_commands: Some(TestCommands {
                    change_only: vec![command.into()],
                    ..TestCommands::default()
                }),
                retire: false,
                by: None,
                anchors: Default::default(),
                scope: None,
            })
            .unwrap();
    }
    let (attempt, agent, _) =
        crate::tests::repo_attempt(&mut daemon, &run_id, "work", &["app", "site"]);
    let run = daemon.run_by_id(&run_id).unwrap();
    let me = (attempt.as_str(), &agent);
    let sorted = |check: &Check| {
        let mut list: Vec<(String, Option<String>)> = kept(check)
            .into_iter()
            .map(|(command, since)| (command.to_string(), since.map(str::to_string)))
            .collect();
        list.sort();
        list
    };
    // The check that releases both repos, at change-only.
    let released = check(&mut daemon, &run, me, TestLevel::ChangeOnly, &[], false);
    assert_eq!(released.status, CheckState::Pass, "{}", log_of(&released));
    assert_eq!(released.unchanged_commands(), 0);
    for tree in &released.trees {
        daemon
            .record_release(
                &workspace,
                &tree.repo,
                "main",
                "",
                &git(&root.join(&tree.repo), &["rev-parse", "main"]),
                Some(tree.tree.clone()),
                "brief-50",
            )
            .unwrap();
    }
    let records = daemon.last_releases(&workspace, None).unwrap();
    assert_eq!(records.len(), 2);
    assert!(records
        .iter()
        .all(|record| record.check_id.as_deref() == Some(released.id.as_str())));

    // site changes; app is as released. At full the change-only pass is
    // no evidence by itself, the release is.
    let checkout = crate::tests::attempt_of(&daemon, &attempt)
        .worktree
        .unwrap();
    let site = PathBuf::from(&checkout.path).join("site");
    std::fs::write(site.join("local.txt"), "a local change\n").unwrap();
    let train = check(&mut daemon, &run, me, TestLevel::Full, &[], false);
    assert_eq!(train.status, CheckState::Pass, "{}", log_of(&train));
    assert_eq!(
        sorted(&train),
        [
            ("echo app-ok".to_string(), Some(released.id.clone())),
            ("echo site-ok".to_string(), None),
        ]
    );
    let evidence = format!("unchanged since release brief-50 ({})", released.id);
    let app_step = train
        .commands
        .iter()
        .position(|step| step.command == "echo app-ok")
        .unwrap();
    let result = train
        .results
        .iter()
        .find(|result| result.index as usize == app_step)
        .unwrap();
    assert_eq!(result.detail.as_deref(), Some(evidence.as_str()));
    assert_eq!(result.duration_ms, 0);
    let log = log_of(&train);
    assert!(log.contains(&format!("# not run: {evidence}")), "{log}");
    assert!(
        log.contains(&format!(
            "#   app: unchanged since release brief-50 ({}, tree ",
            released.id
        )),
        "{log}"
    );
    assert!(log.contains("site-ok"), "{log}");

    // --no-reuse runs everything, the release notwithstanding.
    let full = check(&mut daemon, &run, me, TestLevel::Full, &[], true);
    assert_eq!(full.unchanged_commands(), 0);
    std::fs::remove_file(site.join("local.txt")).unwrap();
    crate::tests::remove_multi_repo(&daemon, &root, &run_id);
}

/// Write `text` to `path` under `dir`, folders included.
pub(crate) fn put(dir: &Path, path: &str, text: &str) {
    let file = dir.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, text).unwrap();
}

/// The files of a workspace with Rust crates, a web UI and a phone app,
/// with this repo's own input areas (`scripts/check-areas.json`).
pub(crate) fn areas_layout(repo: &Path) {
    for (path, text) in [
        ("Cargo.toml", "[workspace]\n"),
        ("Cargo.lock", "# lock 1\n"),
        ("packages/daemon/src/lib.rs", "// daemon\n"),
        ("packages/wire/src/lib.rs", "// wire\n"),
        ("packages/ui/src/app.tsx", "// ui\n"),
        ("apps/mobile/app.ts", "// phone\n"),
        ("docs/notes.md", "notes\n"),
        (
            "scripts/check-areas.json",
            include_str!("../../../scripts/check-areas.json"),
        ),
    ] {
        put(repo, path, text);
    }
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "layout"]);
}

/// Commands that declare their inputs, and one that does not.
fn input_commands() -> TestCommands {
    TestCommands {
        change_only: vec![
            "[sambl inputs=area:rust] echo rust-ok".into(),
            "[sambl inputs=area:ui] echo ui-ok".into(),
            "[sambl no-output=30 inputs=packages/wire/,Cargo.lock] echo wire-ok".into(),
            "echo whole-ok".into(),
        ],
        ..TestCommands::default()
    }
}

/// (e) A command that declares its inputs is reused while they are
/// unchanged, whatever else changed (committed, uncommitted or untracked);
/// a change under them, an untracked file there, a declared Cargo.lock or a
/// new entry version runs it; a command without inputs keys on the whole
/// tree as before; the level rule and --no-reuse hold.
#[test]
fn a_command_with_inputs_is_reused_while_its_inputs_are_unchanged() {
    let dir = Dir::new("reuse-inputs");
    let repo = repo_in(&dir.0);
    areas_layout(&repo);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    write_commands(&mut daemon, &run, input_commands());
    let (attempt, agent) = attempt_of(&mut daemon, &run, "worker");
    let me = (attempt.as_str(), &agent);
    let at = |daemon: &mut Daemon| check(daemon, &run, me, TestLevel::ChangeOnly, &[], false);

    let first = at(&mut daemon);
    assert_eq!(first.status, CheckState::Pass, "{}", log_of(&first));
    assert!(kept(&first).iter().all(|(_, since)| since.is_none()));
    // The areas come from the repo's file; each path gets its Git id.
    let wire = &first.commands[2];
    assert_eq!(wire.command, "echo wire-ok");
    assert_eq!(wire.limits.no_output_minutes, Some(30));
    let wire_inputs: Vec<&str> = wire
        .inputs
        .iter()
        .map(|input| input.path.as_str())
        .collect();
    assert_eq!(wire_inputs, ["packages/wire/", "Cargo.lock"]);
    assert_eq!(
        wire.inputs[0].id,
        git(&repo, &["rev-parse", "HEAD:packages/wire"])
    );
    assert!(first.commands[0]
        .inputs
        .iter()
        .any(|input| input.path == "packages/daemon/"));
    assert!(first.commands[3].inputs.is_empty());

    // A docs-only commit: every command with inputs keeps its pass, the
    // undeclared one runs (whole tree).
    commit(&repo, "docs/notes.md", "more notes\n", "docs");
    let docs = at(&mut daemon);
    let one = Some(first.id.as_str());
    assert_eq!(
        kept(&docs),
        [
            ("echo rust-ok", one),
            ("echo ui-ok", one),
            ("echo wire-ok", one),
            ("echo whole-ok", None),
        ]
    );
    let evidence = format!(
        "unchanged since {}: packages/wire, Cargo.lock (passed at change-only, just now)",
        first.id
    );
    assert_eq!(docs.results[2].detail.as_deref(), Some(evidence.as_str()));
    assert_eq!(docs.trees[0].unchanged_since, None);
    assert!(
        docs.trees[0].reason.ends_with(
            "; 3 commands are not run: their own inputs are unchanged since an earlier pass"
        ),
        "{}",
        docs.trees[0].reason
    );
    let log = log_of(&docs);
    assert!(log.contains(&format!("# not run: {evidence}")), "{log}");
    assert!(checks::report(&docs).contains(&evidence));

    // An uncommitted UI change: the UI command runs, the Rust ones do not.
    put(&repo, "packages/ui/src/app.tsx", "// ui changed\n");
    let ui = at(&mut daemon);
    assert_eq!(
        kept(&ui),
        [
            ("echo rust-ok", one),
            ("echo ui-ok", None),
            ("echo wire-ok", one),
            ("echo whole-ok", None),
        ]
    );
    // An uncommitted daemon change on top: the UI command keeps its pass.
    put(&repo, "packages/daemon/src/lib.rs", "// daemon changed\n");
    let daemon_only = at(&mut daemon);
    assert_eq!(
        kept(&daemon_only),
        [
            ("echo rust-ok", None),
            ("echo ui-ok", Some(ui.id.as_str())),
            ("echo wire-ok", one),
            ("echo whole-ok", None),
        ]
    );

    // An untracked file under packages/wire: everything reading it runs.
    put(&repo, "packages/wire/src/new.rs", "// new\n");
    let untracked = at(&mut daemon);
    assert!(kept(&untracked).iter().all(|(_, since)| since.is_none()));
    std::fs::remove_file(repo.join("packages/wire/src/new.rs")).unwrap();
    let removed = at(&mut daemon);
    assert_eq!(kept(&removed)[2], ("echo wire-ok", one));

    // A declared Cargo.lock changed: the wire and Rust commands run, the UI
    // one (which does not read it) keeps its pass.
    put(&repo, "Cargo.lock", "# lock 2\n");
    let lock = at(&mut daemon);
    assert_eq!(
        kept(&lock),
        [
            ("echo rust-ok", None),
            ("echo ui-ok", Some(ui.id.as_str())),
            ("echo wire-ok", None),
            ("echo whole-ok", None),
        ]
    );

    // The level rule: an affected check does not reuse change-only passes.
    let higher = check(&mut daemon, &run, me, TestLevel::Affected, &[], false);
    assert!(kept(&higher).iter().all(|(_, since)| since.is_none()));
    // --no-reuse runs everything, and still records the input ids.
    let forced = check(&mut daemon, &run, me, TestLevel::ChangeOnly, &[], true);
    assert!(kept(&forced).iter().all(|(_, since)| since.is_none()));
    assert!(forced.commands[2]
        .inputs
        .iter()
        .all(|input| !input.id.is_empty()));

    // A new version of the entry: nothing is reused.
    let entry = daemon
        .journal
        .knowledge()
        .unwrap()
        .into_iter()
        .find(|entry| entry.test_commands.is_some())
        .unwrap();
    daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: workspace_key(&run.root, &run.id),
            entry_id: Some(entry.id.clone()),
            section: KnowledgeSection::TestCommands,
            title: String::new(),
            body: "notes changed".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: Some(input_commands()),
            retire: false,
            by: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    let revised = at(&mut daemon);
    assert!(kept(&revised).iter().all(|(_, since)| since.is_none()));
}

/// An area the repo's `scripts/check-areas.json` does not give leaves the
/// command on the whole tree, and the log says so; a command given with
/// `--commands` takes the inputs of the entry that lists it.
#[test]
fn an_unknown_area_keys_on_the_whole_tree_and_given_commands_take_the_listed_inputs() {
    let dir = Dir::new("reuse-inputs-unknown");
    let repo = repo_in(&dir.0);
    areas_layout(&repo);
    let mut daemon = Daemon::in_memory().unwrap();
    daemon.set_worktree_root(dir.0.join("worktrees"));
    let run = plan(&mut daemon, &repo, TestingSettings::default());
    write_commands(
        &mut daemon,
        &run,
        TestCommands {
            change_only: vec![
                "[sambl inputs=area:nope] echo nope-ok".into(),
                "[sambl inputs=area:ui] echo ui-ok".into(),
            ],
            ..TestCommands::default()
        },
    );
    let (attempt, agent) = attempt_of(&mut daemon, &run, "worker");
    let me = (attempt.as_str(), &agent);
    let first = check(&mut daemon, &run, me, TestLevel::ChangeOnly, &[], false);
    assert_eq!(first.commands[0].inputs[0].path, "area:nope");
    assert_eq!(first.commands[0].inputs[0].id, "");
    let log = log_of(&first);
    assert!(
        log.contains(
            "`echo nope-ok`: its inputs (area:nope) could not all be read, so it keys on whole trees"
        ),
        "{log}"
    );
    commit(&repo, "docs/notes.md", "more\n", "docs");
    let given = check(
        &mut daemon,
        &run,
        me,
        TestLevel::ChangeOnly,
        &["echo nope-ok", "echo ui-ok"],
        false,
    );
    assert_eq!(
        kept(&given),
        [
            ("echo nope-ok", None),
            ("echo ui-ok", Some(first.id.as_str()))
        ]
    );
}
