//! The generated testing section of worker briefs (`testing_brief`): per
//! level, per workspace commands, the fallback without commands, the reason
//! and the risky-path raise; then through the daemon, from test-commands
//! knowledge into a worker brief. Never a real agent: plans are manual and
//! no worker is launched.

use crate::testing_brief::{testing_section, CommandSet};
use crate::*;

fn plan_testing(settings: TestingSettings) -> EffectiveTesting {
    resolve_testing(&[(TestingSource::Plan, &settings)])
}

fn at(level: TestLevel) -> AttemptTestLevel {
    AttemptTestLevel {
        level,
        source: TestingSource::BuiltIn,
        reason: String::new(),
        risky: Vec::new(),
    }
}

/// Commands like this workspace's (Sambl), shortened.
fn sambl_commands() -> TestCommands {
    TestCommands {
        hotfix: vec!["cargo build -p {changed_packages}".into()],
        change_only: vec![
            "cargo build".into(),
            "cargo fmt --check".into(),
            "cargo test -p {changed_packages} {test_filter}".into(),
        ],
        affected: vec!["cargo test -p {changed_packages}".into()],
        full: vec!["cargo test --workspace".into()],
        e2e: vec!["node packages/ui/scripts/verify-plan-branches-e2e.mjs".into()],
        real_agent: vec!["node packages/ui/scripts/verify-session-fixes-e2e.mjs".into()],
    }
}

fn section(level: AttemptTestLevel, commands: Option<&TestCommands>, notes: &str) -> String {
    let sets: Vec<CommandSet> = commands
        .map(|commands| CommandSet {
            repos: &[],
            commands,
            notes,
        })
        .into_iter()
        .collect();
    testing_section(
        &level,
        &plan_testing(TestingSettings::default()),
        &sets,
        "Add the feature.",
    )
}

fn run_part(text: &str) -> &str {
    &text[text.find("Run:").unwrap()..text.find("Do not run:").unwrap()]
}

fn skip_part(text: &str) -> &str {
    &text[text.find("Do not run:").unwrap()..]
}

#[test]
fn the_section_differs_per_level() {
    let commands = sambl_commands();
    let hotfix = section(at(TestLevel::Hotfix), Some(&commands), "");
    let change = section(at(TestLevel::ChangeOnly), Some(&commands), "");
    let affected = section(at(TestLevel::Affected), Some(&commands), "");
    let full = section(at(TestLevel::Full), Some(&commands), "");

    assert!(hotfix.contains("Level: hotfix (built-in default)."));
    assert!(run_part(&hotfix).contains("`cargo build -p {changed_packages}`"));
    assert!(run_part(&hotfix).contains("ONE test that reproduces the bug"));
    assert!(skip_part(&hotfix).contains("`cargo fmt --check`"));
    assert!(hotfix.contains(
        "Time budget: 5 minutes of testing at hotfix (built-in default). If this attempt runs longer than 3x that (15 minutes)"
    ));

    assert!(run_part(&change).contains("`cargo fmt --check`"));
    assert!(
        !run_part(&change).contains("cargo build -p"),
        "hotfix's own list is not change-only's"
    );
    assert!(skip_part(&change).contains("`cargo test -p {changed_packages}`"));
    assert!(skip_part(&change).contains("`cargo test --workspace`"));
    assert!(skip_part(&change).contains("verify-plan-branches-e2e.mjs"));
    assert!(change.contains("Time budget: 15 minutes"));

    // Affected runs change-only's commands too.
    assert!(run_part(&affected).contains("`cargo fmt --check`"));
    assert!(run_part(&affected).contains("`cargo test -p {changed_packages}`"));
    assert!(!run_part(&affected).contains("--workspace"));
    assert!(skip_part(&affected).contains("`cargo test --workspace`"));
    assert!(affected.contains("Time budget: 30 minutes"));

    assert!(run_part(&full).contains("`cargo test --workspace`"));
    assert!(run_part(&full).contains(
        "the e2e checks relevant to this stage, from: `node packages/ui/scripts/verify-plan-branches-e2e.mjs`"
    ));
    assert!(!skip_part(&full).contains("any e2e script"));
    assert!(full.contains("Time budget: 60 minutes"));

    let all = [&hotfix, &change, &affected, &full];
    for (i, text) in all.iter().enumerate() {
        for other in &all[i + 1..] {
            assert_ne!(text, other);
        }
        assert!(text.starts_with("TESTING FOR THIS STAGE"));
        assert!(text.contains(
            "under \"Deferred to final verification\" in your `sambl worker done` summary"
        ));
        assert!(
            text.contains("run only in the final verification (built-in default): do not run them")
        );
        assert!(text.contains("verify-session-fixes-e2e.mjs"));
    }
    assert!(change.contains("Fill in the placeholders: {changed_packages} = the packages"));
    assert!(change.contains("{test_filter} = a name filter"));
    // Where commands are listed, one line names the level checks pass on.
    for (text, level) in [
        (&hotfix, "hotfix"),
        (&change, "change-only"),
        (&affected, "affected"),
        (&full, "full"),
    ] {
        let line = format!("`sambl check run` gives each command SAMBL_CHECK_LEVEL={level}.");
        assert_eq!(run_part(text).matches(&line).count(), 1, "{text}");
    }
    let generic = section(at(TestLevel::ChangeOnly), None, "");
    assert!(!generic.contains("SAMBL_CHECK_LEVEL"), "{generic}");
}

#[test]
fn the_section_follows_the_workspace_commands_and_notes() {
    let sambl = section(at(TestLevel::ChangeOnly), Some(&sambl_commands()), "");
    let booking_commands = TestCommands {
        change_only: vec![
            "npx ng test --include {changed_files} --watch=false".into(),
            "npx ng lint".into(),
        ],
        full: vec!["npx ng test --watch=false".into()],
        ..TestCommands::default()
    };
    let booking = section(
        at(TestLevel::ChangeOnly),
        Some(&booking_commands),
        "ng test needs 16-29 GB; use --include <spec>",
    );
    assert_ne!(sambl, booking);
    assert!(booking.contains("- `npx ng test --include {changed_files} --watch=false`"));
    assert!(booking.contains("- `npx ng lint`"));
    assert!(!booking.contains("cargo"));
    assert!(booking.contains("Do not run:\n- `npx ng test --watch=false`"));
    assert!(booking.contains(
        "Notes on testing in this workspace:\n- ng test needs 16-29 GB; use --include <spec>"
    ));
    assert!(booking.contains("{changed_files} = the files you changed"));
    assert!(
        !booking.contains("{test_filter} ="),
        "only placeholders in use are explained"
    );
    // No real-agent checks listed: the rule stays, without a list.
    assert!(booking.contains("Real-agent checks cost money and run only in the final verification"));

    // Multi-repo: commands limited to repos say where they run.
    let repos = ["api".to_string()];
    let sets = [CommandSet {
        repos: &repos,
        commands: &booking_commands,
        notes: "",
    }];
    let text = testing_section(
        &at(TestLevel::ChangeOnly),
        &plan_testing(TestingSettings::default()),
        &sets,
        "",
    );
    assert!(text.contains("- `npx ng lint` (in api)"));
}

#[test]
fn without_commands_the_level_is_described() {
    let change = section(at(TestLevel::ChangeOnly), None, "");
    assert!(change.contains(&format!(
        "Run:\n- {} (this workspace has no test commands for this level yet",
        TestLevel::ChangeOnly.what_to_run()
    )));
    assert!(change.contains(&format!("- {}", TestLevel::ChangeOnly.what_not_to_run())));
    assert!(change.contains("- any e2e script: write the e2e script the stage needs"));
    assert!(
        change.contains("propose them: `sambl workspace knowledge propose --section test-commands")
    );
    let hotfix = section(at(TestLevel::Hotfix), None, "");
    assert!(hotfix.contains("ONE test that reproduces the bug"));
    assert!(hotfix.contains("Time budget: 5 minutes"));
    assert_ne!(change, hotfix);
    // Commands for other levels only: this level still falls back.
    let only_full = TestCommands {
        full: vec!["npm test".into()],
        ..TestCommands::default()
    };
    let text = section(at(TestLevel::ChangeOnly), Some(&only_full), "");
    assert!(text.contains("no test commands for this level yet"));
    assert!(text.contains("Do not run:\n- `npm test`"));
}

#[test]
fn the_reason_the_raise_and_the_plan_rules_are_stated() {
    let chosen = AttemptTestLevel {
        level: TestLevel::Affected,
        source: TestingSource::Stage,
        reason: "touches the store".into(),
        risky: Vec::new(),
    };
    let text = section(chosen, Some(&sambl_commands()), "");
    assert!(text.contains("Level: affected (set for this stage). Why: touches the store."));
    assert!(!text.contains("Raised to"));

    let raised = AttemptTestLevel {
        level: TestLevel::Full,
        source: TestingSource::RiskyPaths,
        reason: "packages/journal/src/lib.rs: journal migrations".into(),
        risky: vec![RiskyMatch {
            repo: String::new(),
            path: "packages/journal/src/lib.rs".into(),
            glob: "packages/journal".into(),
            min_level: TestLevel::Full,
            reason: "journal migrations: replay every old journal".into(),
            knowledge_id: KnowledgeId("kn-4".into()),
        }],
    };
    let text = section(raised, Some(&sambl_commands()), "");
    assert!(text.contains("Level: full (raised for risky paths)."));
    assert!(text.contains(
        "Raised to full because your changes touch risky paths of the workspace:\n- packages/journal/src/lib.rs matches `packages/journal` (needs full): journal migrations: replay every old journal"
    ));

    // A spec with testing instructions of its own: the section wins.
    let commands = sambl_commands();
    let sets = [CommandSet {
        repos: &[],
        commands: &commands,
        notes: "",
    }];
    let defaults = plan_testing(TestingSettings::default());
    let plain = testing_section(
        &at(TestLevel::ChangeOnly),
        &defaults,
        &sets,
        "Add a button.",
    );
    assert!(!plain.contains("this section wins"));
    let with_tests = testing_section(
        &at(TestLevel::ChangeOnly),
        &defaults,
        &sets,
        "Add a button. Run cargo test --workspace before finishing.",
    );
    assert!(with_tests.contains(
        "The specification above also has testing instructions: where they differ from this section, this section wins."
    ));

    // The plan's budget, multiple, real-agent rule and final verification.
    let plan = plan_testing(TestingSettings {
        real_agent_checks: Some(RealAgentChecks::Never),
        budgets: TestBudgets {
            change_only: Some(20),
            ..TestBudgets::default()
        },
        over_budget_multiple: Some(2),
        final_verification: FinalVerification {
            mode: Some(FinalVerificationMode::None),
            when: None,
            scope: None,
        },
        ..TestingSettings::default()
    });
    let text = testing_section(&at(TestLevel::ChangeOnly), &plan, &sets, "");
    assert!(text.contains(
        "Time budget: 20 minutes of testing at change-only (from plan). If this attempt runs longer than 2x that (40 minutes)"
    ));
    assert!(text.contains("this plan never runs them (from plan): do not run any"));
    assert!(text.contains("This plan has no final verification"));
    let every = plan_testing(TestingSettings {
        real_agent_checks: Some(RealAgentChecks::EveryStage),
        ..TestingSettings::default()
    });
    let text = testing_section(&at(TestLevel::ChangeOnly), &every, &sets, "");
    assert!(text.contains(
        "this plan runs them in every stage (from plan): run the ones relevant to your change"
    ));
}

#[test]
fn test_commands_are_normalized_and_bounded() {
    let messy = TestCommands {
        change_only: vec![
            "  cargo fmt --check ".into(),
            "".into(),
            "cargo fmt --check".into(),
        ],
        ..TestCommands::default()
    };
    assert_eq!(
        messy.normalized().unwrap().change_only,
        ["cargo fmt --check"]
    );
    assert!(TestCommands::default()
        .normalized()
        .unwrap_err()
        .contains("at least one command"));
    let multi_line = TestCommands {
        full: vec!["a\nb".into()],
        ..TestCommands::default()
    };
    assert!(multi_line.normalized().unwrap_err().contains("one line"));
    let many = TestCommands {
        e2e: (0..=TEST_COMMANDS_LIST_MAX)
            .map(|n| format!("script-{n}"))
            .collect(),
        ..TestCommands::default()
    };
    assert!(many.normalized().unwrap_err().contains("keep it to"));
    assert_eq!(
        sambl_commands().runs_at(TestLevel::Affected),
        [
            "cargo build",
            "cargo fmt --check",
            "cargo test -p {changed_packages} {test_filter}",
            "cargo test -p {changed_packages}"
        ]
    );
    assert_eq!(
        sambl_commands().runs_at(TestLevel::Hotfix),
        ["cargo build -p {changed_packages}"]
    );
}

// ---------------------------------------------------------------------------
// Through the daemon: knowledge -> worker brief.
// ---------------------------------------------------------------------------

/// An empty plan root of its own under `%TEMP%`, removed when dropped.
struct Root(sambl_natives::scratch::TempGuard);

impl Root {
    fn new(tag: &str) -> Self {
        Self(sambl_natives::scratch::TempGuard::unique(&format!(
            "testing-brief-{tag}"
        )))
    }
}

/// A manual plan with one stage at `level` (reason `why`) and its created
/// attempt; nothing is launched.
fn plan_with_stage(
    daemon: &mut Daemon,
    root: &Root,
    level: Option<TestLevel>,
    why: Option<&str>,
    spec: &str,
) -> (Run, Stage, StageAttempt) {
    daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: "brief".into(),
            root: root.0.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let run = daemon.snapshot().unwrap().runs.pop().unwrap();
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                ..run.settings
            },
        })
        .unwrap();
    daemon
        .execute(Command::PlanAddStage {
            run_id: run.id.clone(),
            stage_kind: StageKind::Implementor,
            title: "work".into(),
            spec: spec.into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: level,
            test_level_reason: why.map(String::from),
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })
        .unwrap();
    let stage = daemon.snapshot().unwrap().stages.pop().unwrap();
    daemon.ensure_attempt(&run.id, &stage.id, None).unwrap();
    let attempt = daemon.active_attempt(&run.id, &stage.id).unwrap().unwrap();
    let run = daemon.snapshot().unwrap().runs.pop().unwrap();
    (run, stage, attempt)
}

fn write_commands(daemon: &mut Daemon, run: &Run, commands: TestCommands, notes: &str) {
    daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: workspace_key(&run.root, &run.id),
            entry_id: None,
            section: KnowledgeSection::TestCommands,
            title: String::new(),
            body: notes.into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: Some(commands),
            retire: false,
            by: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
}

#[test]
fn worker_briefs_carry_the_section_from_the_workspace_commands() {
    let root = Root::new("brief");
    let mut daemon = Daemon::in_memory().unwrap();
    let (run, stage, attempt) = plan_with_stage(
        &mut daemon,
        &root,
        Some(TestLevel::Affected),
        Some("touches the store"),
        "Add the store. Run cargo test --workspace at the end.",
    );

    // No commands yet: the generic description of the level.
    let brief = daemon.worker_brief(&attempt, &stage).unwrap();
    assert!(brief.contains("TESTING FOR THIS STAGE"), "{brief}");
    assert!(brief.contains("Level: affected (set for this stage). Why: touches the store."));
    assert!(brief.contains("no test commands for this level yet"));
    assert!(brief.contains("this section wins"));
    // After the spec, before the knowledge and checkout text.
    let spec_at = brief.find("Acceptance specification").unwrap();
    let testing_at = brief.find("TESTING FOR THIS STAGE").unwrap();
    assert!(spec_at < testing_at);

    write_commands(
        &mut daemon,
        &run,
        sambl_commands(),
        "Isolated daemons only; never touch the live :4499 daemon.",
    );
    let brief = daemon.worker_brief(&attempt, &stage).unwrap();
    assert!(!brief.contains("no test commands for this level yet"));
    assert!(brief.contains("- `cargo test -p {changed_packages}`"));
    assert!(brief.contains("Do not run:\n- `cargo test --workspace`"));
    assert!(brief.contains("- Isolated daemons only; never touch the live :4499 daemon."));
    assert!(brief.contains("Time budget: 30 minutes"));
    // The commands are not repeated in the worker's knowledge block...
    assert_eq!(brief.matches("cargo fmt --check").count(), 1, "{brief}");
    // ...but the orchestrator sees them there.
    let snapshot = daemon.snapshot().unwrap();
    let block = daemon.knowledge_block(
        &snapshot,
        &run,
        crate::knowledge::Audience::Orchestrator,
        None,
    );
    assert!(
        block.contains("## test-commands\n- [kn-")
            && block.contains("Test commands (hotfix: `cargo build -p {changed_packages}`; change-only: `cargo build`"),
        "{block}"
    );

    // A plan layer changes the budget the brief states.
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                testing: TestingSettings {
                    budgets: TestBudgets {
                        affected: Some(45),
                        ..TestBudgets::default()
                    },
                    ..TestingSettings::default()
                },
                ..run.settings
            },
        })
        .unwrap();
    let brief = daemon.worker_brief(&attempt, &stage).unwrap();
    assert!(brief.contains(
        "Time budget: 45 minutes of testing at affected (from plan). If this attempt runs longer than 3x that (135 minutes)"
    ));
    assert!(!brief.contains("check host"), "{brief}");

    // A workspace that uses the machine's check host: one sentence sends
    // builds and tests through `sambl check run`, right after the
    // long-runs line, and says they run in a Linux shell there.
    let host = CheckHost {
        destination: "sambl@box".into(),
        port: None,
        #[cfg(sambl_check_host)]
        pin: Default::default(),
        base_dir: "/srv/sambl".into(),
        slots: None,
        memory_limit_mb: None,
        boot_wait_secs: None,
        identity_file: None,
        enabled: true,
        power: None,
        fallback: CheckHostFallback::Local,
        local_up_to: None,
    };
    daemon
        .execute(Command::SetCheckHost {
            host: Some(host.clone()),
        })
        .unwrap();
    let with_host = daemon.worker_brief(&attempt, &stage).unwrap();
    let sentence = "Checks run on the check host sambl@box: run builds and tests with `sambl check run` (`--commands '<cmd>'` for one), not in your shell. They run in a Linux shell there, so commands must be POSIX (no cmd syntax, no Windows paths).";
    assert_eq!(with_host.matches(sentence).count(), 1, "{with_host}");
    let long_runs = with_host.find("Long runs go through Sambl").unwrap();
    assert!(with_host[long_runs..].lines().nth(1) == Some(sentence));
    assert_eq!(with_host.replace(&format!("\n{sentence}"), ""), brief);
    // The workspace turns it off: it is gone.
    let own = |daemon: &mut Daemon, enabled: bool| {
        daemon
            .execute(Command::WorkspaceSetCheckHost {
                workspace_id: workspace_key(&run.root, &run.id),
                host: Some(WorkspaceCheckHost {
                    enabled,
                    ..WorkspaceCheckHost::default()
                }),
            })
            .unwrap();
    };
    own(&mut daemon, false);
    assert_eq!(daemon.worker_brief(&attempt, &stage).unwrap(), brief);
    // On again; then the machine turns the host off: gone too.
    own(&mut daemon, true);
    assert_eq!(daemon.worker_brief(&attempt, &stage).unwrap(), with_host);
    daemon
        .execute(Command::SetCheckHost {
            host: Some(CheckHost {
                enabled: false,
                ..host
            }),
        })
        .unwrap();
    assert_eq!(daemon.worker_brief(&attempt, &stage).unwrap(), brief);
}

#[test]
fn test_commands_knowledge_is_checked_on_every_write_path() {
    let root = Root::new("knowledge");
    let mut daemon = Daemon::in_memory().unwrap();
    let (run, _, _) = plan_with_stage(&mut daemon, &root, None, None, "");
    let workspace_id = workspace_key(&run.root, &run.id);
    let write = |daemon: &mut Daemon, section, commands: Option<TestCommands>| {
        daemon.execute(Command::KnowledgeWrite {
            workspace_id: workspace_id.clone(),
            entry_id: None,
            section,
            title: String::new(),
            body: String::new(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: commands,
            retire: false,
            by: None,
            anchors: Default::default(),
            scope: None,
        })
    };
    let refused = |result: Result<Vec<u64>, DaemonError>| match result {
        Err(DaemonError::Rejected(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    };
    assert!(
        refused(write(&mut daemon, KnowledgeSection::TestCommands, None))
            .contains("needs commands")
    );
    assert!(refused(write(
        &mut daemon,
        KnowledgeSection::Test,
        Some(sambl_commands())
    ))
    .contains("only test-commands entries"));
    assert!(refused(write(
        &mut daemon,
        KnowledgeSection::TestCommands,
        Some(TestCommands {
            full: vec!["deploy --token ghp_abcdefghijklmnopqrstuvwxyz0123456789".into()],
            ..TestCommands::default()
        })
    ))
    .to_lowercase()
    .contains("secret"));
    // Title defaults, the body (notes) may be empty.
    write(
        &mut daemon,
        KnowledgeSection::TestCommands,
        Some(TestCommands {
            change_only: vec![" cargo build ".into()],
            ..TestCommands::default()
        }),
    )
    .unwrap();
    let entry = daemon.snapshot().unwrap().knowledge.pop().unwrap();
    assert_eq!(entry.title, "Test commands");
    assert_eq!(entry.body, "");
    assert_eq!(
        entry.test_commands.as_ref().unwrap().change_only,
        ["cargo build"]
    );

    // An agent proposes; the user accepts with edited commands.
    daemon
        .execute(Command::KnowledgePropose {
            run_id: run.id.clone(),
            agent_id: None,
            attempt_id: None,
            target: Some(entry.id.clone()),
            retire: false,
            section: KnowledgeSection::TestCommands,
            title: String::new(),
            body: "ng test needs 16-29 GB".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: Some(sambl_commands()),
            reason: "ran them in a worker".into(),
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    let proposal = daemon
        .snapshot()
        .unwrap()
        .knowledge_proposals
        .pop()
        .unwrap();
    assert_eq!(proposal.test_commands, Some(sambl_commands()));
    daemon
        .execute(Command::KnowledgeResolve {
            proposal_id: proposal.id.clone(),
            accept: true,
            by: None,
            edit: Some(KnowledgeEdit {
                test_commands: Some(TestCommands {
                    full: vec!["cargo test --workspace".into()],
                    ..sambl_commands()
                }),
                ..KnowledgeEdit::default()
            }),
            note: None,
        })
        .unwrap();
    let entry = daemon
        .snapshot()
        .unwrap()
        .knowledge
        .into_iter()
        .find(|candidate| candidate.id == entry.id)
        .unwrap();
    assert_eq!(entry.version, 2);
    assert_eq!(entry.body, "ng test needs 16-29 GB");
    assert_eq!(entry.test_commands, Some(sambl_commands()));
}

#[test]
fn a_bad_limits_annotation_is_refused_to_the_proposer() {
    let root = Root::new("knowledge-limits");
    let mut daemon = Daemon::in_memory().unwrap();
    let (run, _, _) = plan_with_stage(&mut daemon, &root, None, None, "");
    let propose = |daemon: &mut Daemon, command: &str| {
        daemon.execute(Command::KnowledgePropose {
            run_id: run.id.clone(),
            agent_id: None,
            attempt_id: None,
            target: None,
            retire: false,
            section: KnowledgeSection::TestCommands,
            title: String::new(),
            body: String::new(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: Some(TestCommands {
                full: vec![command.into()],
                ..TestCommands::default()
            }),
            reason: "long e2e".into(),
            anchors: Default::default(),
            scope: None,
        })
    };
    for (command, why) in [
        ("[sambl silence=60] npx ng test", "unknown limit 'silence'"),
        ("[sambl no-output=1h] npx ng test", "bad no-output '1h'"),
        ("[sambl no-output=60 npx ng test", "no closing ]"),
    ] {
        match propose(&mut daemon, command) {
            Err(DaemonError::Rejected(message)) => {
                assert!(message.contains(why), "{message}");
                assert!(message.contains(command), "{message}");
            }
            other => panic!("expected a refusal of {command}, got {other:?}"),
        }
    }
    propose(
        &mut daemon,
        "[sambl no-output=60 command-limit=90] npx ng test",
    )
    .unwrap();
}

#[test]
fn the_section_shows_own_limits_in_plain_words() {
    let commands = TestCommands {
        affected: vec![
            "[sambl no-output=60 command-limit=0] npx ng test --watch=false".into(),
            "npx ng lint".into(),
        ],
        e2e: vec!["[sambl no-output=0] node e2e.mjs".into()],
        ..TestCommands::default()
    };
    let text = section(at(TestLevel::Affected), Some(&commands), "");
    assert!(!text.contains("[sambl"), "{text}");
    assert!(
        run_part(&text).contains(
            "- `npx ng test --watch=false` (own limits: stopped after 60 min without output, no limit of its own)\n"
        ),
        "{text}"
    );
    assert!(run_part(&text).contains("- `npx ng lint`\n"), "{text}");
    assert!(
        run_part(&text).contains("--no-output-minutes <m>"),
        "{text}"
    );
    assert!(
        skip_part(&text).contains("`node e2e.mjs` (own limits: no no-output limit)"),
        "{text}"
    );
    // Without own limits, no note.
    let plain = section(at(TestLevel::Affected), Some(&sambl_commands()), "");
    assert!(!plain.contains("own limits"), "{plain}");
}

/// Over budget, with an injected clock and no live worker: the check sees
/// the attempts it is given.
#[test]
fn an_attempt_over_its_budget_multiple_gets_an_attention_item_unless_stalled() {
    let root = Root::new("budget");
    let mut daemon = Daemon::in_memory().unwrap();
    let (run, _, attempt) =
        plan_with_stage(&mut daemon, &root, Some(TestLevel::ChangeOnly), None, "");
    const START: u64 = 1_000_000_000;
    const MINUTE: u64 = 60_000;
    let started = StageAttempt {
        status: AttemptStatus::Running,
        started_at: Some(START.to_string()),
        test_level: Some(AttemptTestLevel {
            level: TestLevel::ChangeOnly,
            source: TestingSource::Stage,
            reason: String::new(),
            risky: Vec::new(),
        }),
        ..attempt
    };
    let item = |daemon: &Daemon| {
        daemon
            .attention()
            .unwrap()
            .into_iter()
            .find(|item| item.id == over_budget_attention_id(&started.id))
    };
    // change-only: 15 minutes, 3x = 45.
    assert!(daemon
        .check_budgets(std::slice::from_ref(&started), START + 45 * MINUTE)
        .unwrap()
        .is_empty());
    assert!(item(&daemon).is_none());
    // Stalled: stall detection handles it.
    let stalled = StageAttempt {
        stalled_since: Some(START.to_string()),
        ..started.clone()
    };
    daemon
        .check_budgets(&[stalled], START + 50 * MINUTE)
        .unwrap();
    assert!(item(&daemon).is_none());
    daemon
        .check_budgets(std::slice::from_ref(&started), START + 46 * MINUTE)
        .unwrap();
    let raised = item(&daemon).expect("over budget");
    assert_eq!(raised.kind.as_deref(), Some(ATTENTION_OVER_BUDGET));
    assert_eq!(raised.attempt_id.as_deref(), Some(started.id.as_str()));
    assert_eq!(raised.test_level, Some(TestLevel::ChangeOnly));
    assert!(
        raised.label.contains("running for 46 minutes at testing level change-only: over 3x its 15-minute budget. Nothing was stopped."),
        "{}",
        raised.label
    );
    // Raised once, not again on every check, nor after the user dismissed it.
    assert!(daemon
        .check_budgets(std::slice::from_ref(&started), START + 60 * MINUTE)
        .unwrap()
        .is_empty());
    daemon
        .execute(Command::AttentionDismiss {
            id: over_budget_attention_id(&started.id),
        })
        .unwrap();
    daemon
        .check_budgets(std::slice::from_ref(&started), START + 61 * MINUTE)
        .unwrap();
    assert!(item(&daemon).is_none(), "dismissed stays dismissed");

    // A raised level (full: 60 min, 180) takes it back under budget.
    let raised_level = StageAttempt {
        test_level: Some(AttemptTestLevel {
            level: TestLevel::Full,
            source: TestingSource::RiskyPaths,
            reason: String::new(),
            risky: Vec::new(),
        }),
        ..started.clone()
    };
    daemon
        .check_budgets(&[raised_level], START + 62 * MINUTE)
        .unwrap();
    assert!(item(&daemon).is_none());

    // The multiple is a testing setting: 2x from the plan.
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                testing: TestingSettings {
                    over_budget_multiple: Some(2),
                    ..TestingSettings::default()
                },
                ..run.settings
            },
        })
        .unwrap();
    daemon
        .check_budgets(std::slice::from_ref(&started), START + 31 * MINUTE)
        .unwrap();
    assert!(item(&daemon)
        .unwrap()
        .label
        .contains("over 2x its 15-minute budget"));

    // The attempt ends: the item goes with it.
    daemon
        .journal
        .append(&Event::AttemptFinished {
            attempt_id: started.id.clone(),
            status: AttemptStatus::Succeeded,
            finished_at: (START + 32 * MINUTE).to_string(),
            exit_reason: None,
        })
        .unwrap();
    assert!(item(&daemon).is_none());
}

#[test]
fn a_long_command_is_cut_in_the_section_but_runs_whole() {
    let long = format!(
        "node scripts/fast-checks.mjs --repos {}",
        "web-app-one,".repeat(150)
    );
    assert!(long.chars().count() > TEST_COMMAND_SHOWN && long.chars().count() <= TEST_COMMAND_MAX);
    let commands = TestCommands {
        affected: vec![long.clone(), "cargo test".into()],
        full: vec![format!("{long} --full")],
        ..TestCommands::default()
    };
    assert_eq!(commands.normalized().unwrap(), commands);
    let text = section(at(TestLevel::Affected), Some(&commands), "");
    let (shown, _) = shown_command(&long);
    let cut = format!(
        "`{shown}` (cut here from {} characters; `sambl check run --level` runs it whole, `sambl workspace knowledge show --section test-commands` shows it)",
        long.chars().count()
    );
    assert!(run_part(&text).contains(&cut), "{text}");
    assert!(run_part(&text).contains("- `cargo test`\n"), "{text}");
    // A higher level's long command is cut in "Do not run" too.
    assert!(
        skip_part(&text).contains("characters; `sambl check run --level` runs it whole"),
        "{text}"
    );
    assert!(!text.contains(&long), "{text}");
    // What runs is the whole command.
    assert!(commands.runs_at(TestLevel::Affected).contains(&long));
}

#[test]
fn a_long_workspace_command_is_cut_in_briefs_and_the_orchestrator_block() {
    let root = Root::new("long-command");
    let mut daemon = Daemon::in_memory().unwrap();
    let (run, stage, attempt) = plan_with_stage(
        &mut daemon,
        &root,
        Some(TestLevel::Affected),
        Some("long commands"),
        "Add the store.",
    );
    let long = format!(
        "node scripts/fast-checks.mjs {}",
        "--repo web-app-one ".repeat(100)
    );
    let long = long.trim_end().to_string();
    assert!(long.chars().count() > TEST_COMMAND_SHOWN && long.chars().count() <= TEST_COMMAND_MAX);
    write_commands(
        &mut daemon,
        &run,
        TestCommands {
            affected: vec![long.clone()],
            ..TestCommands::default()
        },
        "",
    );
    let (shown, _) = shown_command(&long);
    let brief = daemon.worker_brief(&attempt, &stage).unwrap();
    assert!(
        brief.contains(&format!("- `{shown}` (cut here from")),
        "{brief}"
    );
    assert!(!brief.contains(&long), "{brief}");
    let snapshot = daemon.snapshot().unwrap();
    let block = daemon.knowledge_block(
        &snapshot,
        &run,
        crate::knowledge::Audience::Orchestrator,
        None,
    );
    assert!(block.contains(&format!("affected: `{shown}`")), "{block}");
    assert!(!block.contains(&long), "{block}");
}
