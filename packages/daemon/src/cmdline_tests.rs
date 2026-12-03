//! The Windows command-line limit of agent launches (`cmdline`): quoting,
//! then a plan family whose notes and booking knowledge push the
//! orchestrator context and a worker brief past the limit. Launch
//! arguments are built as `spawn_session` builds them; no agent process
//! ever starts.

use crate::cmdline::{command_line_chars, fit_command_line, COMMAND_LINE_SAFE_MAX};
use crate::knowledge::Rendered;
use crate::knowledge_sync_tests::Fixture;
use crate::*;

#[test]
fn cmdline_counts_quoted_arguments_like_create_process() {
    // `"two words"`, `"say \"hi\""`, `"C:\dir with space\\"`.
    assert_eq!(command_line_chars("claude", &[]), 6);
    assert_eq!(command_line_chars("a", &["plain".into()]), 7);
    assert_eq!(command_line_chars("a", &["".into()]), 4);
    assert_eq!(command_line_chars("a", &["two words".into()]), 13);
    assert_eq!(command_line_chars("a", &["say \"hi\"".into()]), 2 + 12);
    assert_eq!(
        command_line_chars("a", &["C:\\dir with space\\".into()]),
        2 + 21
    );
    // UTF-16 units: one per BMP character.
    assert_eq!(command_line_chars("a", &["ä€".into()]), 4);
}

/// A plan and its subplan in a workspace with the 40 booking entries, the
/// parent's and the child's notes `notes` characters each.
fn family(tag: &str, notes: usize) -> (Fixture, RunId) {
    let mut fixture = Fixture::new(tag);
    let parent = fixture.plan("parent", None);
    let parent_id = fixture.run_id(parent);
    let child = fixture.plan("child", Some(&parent_id));
    let child_id = fixture.run_id(child);
    let entries: Vec<KnowledgeEntry> =
        serde_json::from_str(include_str!("knowledge_booking.fixture.json")).unwrap();
    for entry in entries {
        fixture
            .daemon
            .journal
            .append(&Event::KnowledgeEntryWritten {
                entry: Box::new(KnowledgeEntry {
                    workspace_id: fixture.workspace_id.clone(),
                    origin: None,
                    landed_version: None,
                    ..entry
                }),
            })
            .unwrap();
    }
    for run_id in [&parent_id, &child_id] {
        let line = format!(
            "Standing rule for {}: keep the booking flow stable. ",
            run_id.0
        );
        let text: String = line
            .repeat(notes / line.len() + 1)
            .chars()
            .take(notes)
            .collect();
        fixture
            .daemon
            .execute(Command::RunSetNotes {
                run_id: run_id.clone(),
                notes: text,
                by: None,
            })
            .unwrap();
    }
    (fixture, child_id)
}

fn run_of(daemon: &Daemon, run_id: &RunId) -> Run {
    daemon.journal.run(run_id).unwrap().unwrap()
}

fn orchestrator_argv(daemon: &Daemon, run: &Run, cli: AgentCli) -> Vec<String> {
    let snapshot = daemon.journal.snapshot().unwrap();
    let ctx = daemon.plan_context(&snapshot, run);
    let context = orchestrator_context_prompt(&run.id, &run.title, &run.root, run.settings, &ctx);
    agent_cli_argv(
        cli,
        SessionRole::Orchestrator,
        false,
        true,
        false,
        None,
        &[],
        &context,
        "session-1",
        Vec::new(),
    )
}

/// Fixture paths (pid, fixture counter) vary by a few characters between
/// runs: launches sized to fit once the knowledge bodies go keep this much
/// room, so a full suite run cannot tip them over the limit.
const BARE_HEADROOM: usize = 500;

/// `argv` with the knowledge block `full` swapped for its bare index (`bare`)
/// fits under the limit with [`BARE_HEADROOM`] to spare.
fn fits_bare_with_headroom(program: &str, argv: &[String], full: &str, bare: &str) {
    let bare_argv: Vec<String> = argv.iter().map(|arg| arg.replacen(full, bare, 1)).collect();
    let chars = command_line_chars(program, &bare_argv);
    assert!(
        chars + BARE_HEADROOM <= COMMAND_LINE_SAFE_MAX,
        "without knowledge bodies {chars} chars: shrink the fixture notes"
    );
}

/// Every entry id of the orchestrator's knowledge is somewhere in `text`:
/// in full or in the index.
fn all_ids_in(text: &str, rendered: &Rendered) {
    for row in &rendered.entries {
        assert!(
            text.contains(&format!("[{}]", row.id.0)),
            "{} missing",
            row.id.0
        );
    }
}

#[test]
fn cmdline_omp_orchestrator_context_loses_knowledge_bodies_not_the_index() {
    // Notes sized so the prompt fits once the bodies go, but not with them.
    let (fixture, child) = family("cmdline-omp", 5_000);
    let daemon = &fixture.daemon;
    let run = run_of(daemon, &child);
    let mut argv = orchestrator_argv(daemon, &run, AgentCli::Omp);
    let before = command_line_chars("omp", &argv);
    assert!(before > COMMAND_LINE_SAFE_MAX, "{before}");
    let render = |cap: usize| {
        daemon
            .launch_knowledge(&run, SessionRole::Orchestrator, None, cap)
            .unwrap()
    };
    let full = render(KNOWLEDGE_ORCHESTRATOR_CAP);
    fits_bare_with_headroom("omp", &argv, &full.text, &render(0).text);
    let dir = std::env::temp_dir().join(format!("sambl-cmdline-{}", std::process::id()));
    let fit = fit_command_line(
        AgentCli::Omp,
        false,
        "omp",
        &mut argv,
        &dir,
        Some((&render, KNOWLEDGE_ORCHESTRATOR_CAP)),
    )
    .unwrap();
    // omp reads no file for --system-prompt: the knowledge bodies shrink.
    assert!(fit.relocated.is_empty(), "{fit:?}");
    assert_eq!(fit.before, before);
    assert!(fit.after <= COMMAND_LINE_SAFE_MAX, "{fit:?}");
    assert_eq!(fit.after, command_line_chars("omp", &argv));
    let cut = fit.knowledge.as_ref().expect("knowledge cut");
    assert!(cut.cap < KNOWLEDGE_ORCHESTRATOR_CAP);
    assert!(!cut.entries.is_empty() && cut.chars > 0, "{cut:?}");
    // Accounted for: the cut entries are exactly those in full before and
    // not now, and every entry is still named (the index is complete).
    let now = render(cut.cap);
    for id in &cut.entries {
        assert!(full.entries.iter().any(|row| row.id == *id && row.full));
        assert!(now.entries.iter().any(|row| row.id == *id && !row.full));
    }
    assert_eq!(full.full - now.full, cut.entries.len());
    assert_eq!(full.body_chars - now.body_chars, cut.chars);
    let context = &argv[argv
        .iter()
        .position(|arg| arg == "--system-prompt")
        .unwrap()
        + 1];
    assert!(context.contains(&now.text));
    all_ids_in(context, &full);
    assert!(
        fit.summary().contains("only in the index"),
        "{}",
        fit.summary()
    );
}

#[test]
fn cmdline_claude_orchestrator_context_goes_to_a_system_prompt_file() {
    let (fixture, child) = family("cmdline-claude", 6_000);
    let daemon = &fixture.daemon;
    let run = run_of(daemon, &child);
    let mut argv = orchestrator_argv(daemon, &run, AgentCli::Claude);
    let flag = sambl_harness_claude::SYSTEM_PROMPT_FLAG;
    let context = argv[argv.iter().position(|arg| arg == flag).unwrap() + 1].clone();
    let dir = std::env::temp_dir().join(format!("sambl-cmdline-claude-{}", std::process::id()));
    let fit = fit_command_line(AgentCli::Claude, false, "claude", &mut argv, &dir, None).unwrap();
    assert!(
        fit.before > COMMAND_LINE_SAFE_MAX && fit.after < 2_000,
        "{fit:?}"
    );
    assert!(fit.knowledge.is_none());
    let moved = &fit.relocated[0];
    let at = argv
        .iter()
        .position(|arg| arg == &format!("{flag}-file"))
        .expect("--append-system-prompt-file");
    assert_eq!(argv[at + 1], moved.file.to_string_lossy());
    assert!(!argv.iter().any(|arg| arg == flag));
    assert_eq!(std::fs::read_to_string(&moved.file).unwrap(), context);
    assert_eq!(moved.chars, context.chars().count());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn cmdline_claude_worker_brief_loses_knowledge_bodies() {
    let (fixture, child) = family("cmdline-worker", 8_000);
    let daemon = &fixture.daemon;
    let attempt = daemon.journal.attempt("attempt-child").unwrap().unwrap();
    let stage = daemon
        .journal
        .snapshot()
        .unwrap()
        .stages
        .into_iter()
        .find(|stage| stage.id == attempt.stage_id)
        .unwrap();
    let brief = daemon.worker_brief(&attempt, &stage).unwrap();
    let mut argv = agent_cli_argv(
        AgentCli::Claude,
        SessionRole::Worker,
        false,
        true,
        false,
        None,
        &[],
        "",
        "session-1",
        vec![brief.clone()],
    );
    let run = run_of(daemon, &child);
    let render = |cap: usize| {
        daemon
            .launch_knowledge(&run, SessionRole::Worker, Some("attempt-child"), cap)
            .unwrap()
    };
    let full = render(KNOWLEDGE_WORKER_CAP);
    assert!(brief.contains(&full.text), "the same block as the brief's");
    let before = command_line_chars("claude", &argv);
    assert!(before > COMMAND_LINE_SAFE_MAX, "{before}");
    fits_bare_with_headroom("claude", &argv, &full.text, &render(0).text);
    let dir = std::env::temp_dir().join(format!("sambl-cmdline-worker-{}", std::process::id()));
    let fit = fit_command_line(
        AgentCli::Claude,
        true,
        "claude",
        &mut argv,
        &dir,
        Some((&render, KNOWLEDGE_WORKER_CAP)),
    )
    .unwrap();
    assert!(
        fit.relocated.is_empty(),
        "Claude takes no prompt file: {fit:?}"
    );
    assert!(fit.after <= COMMAND_LINE_SAFE_MAX, "{fit:?}");
    let cut = fit.knowledge.expect("cut");
    assert_eq!(full.full - render(cut.cap).full, cut.entries.len());
    all_ids_in(argv.last().unwrap(), &full);
    // omp takes the brief as an @file first message instead.
    let mut omp = vec!["--model".to_string(), "default".into(), brief.clone()];
    let fit = fit_command_line(AgentCli::Omp, true, "omp", &mut omp, &dir, None).unwrap();
    assert_eq!(fit.relocated[0].what, "first prompt");
    assert_eq!(omp[2], format!("@{}", fit.relocated[0].file.display()));
    assert_eq!(
        std::fs::read_to_string(&fit.relocated[0].file).unwrap(),
        brief
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cmdline_notes_alone_over_the_limit_go_to_a_file_to_read() {
    // 20,000 characters of notes in the plan and as much in its parent:
    // even without knowledge bodies the context does not fit.
    let (fixture, child) = family("cmdline-notes", 20_000);
    let daemon = &fixture.daemon;
    let run = run_of(daemon, &child);
    let mut argv = orchestrator_argv(daemon, &run, AgentCli::Omp);
    let context = argv[1].clone();
    let render = |cap: usize| {
        daemon
            .launch_knowledge(&run, SessionRole::Orchestrator, None, cap)
            .unwrap()
    };
    let dir = std::env::temp_dir().join(format!("sambl-cmdline-notes-{}", std::process::id()));
    let fit = fit_command_line(
        AgentCli::Omp,
        false,
        "omp",
        &mut argv,
        &dir,
        Some((&render, KNOWLEDGE_ORCHESTRATOR_CAP)),
    )
    .unwrap();
    assert!(fit.after <= COMMAND_LINE_SAFE_MAX, "{fit:?}");
    // Cutting every body would not be enough: the bodies stay, in the file.
    assert!(fit.knowledge.is_none(), "{fit:?}");
    let moved = fit.relocated.last().unwrap();
    assert_eq!(moved.what, "--system-prompt");
    assert!(argv[1].contains(&format!(
        "read the file {} in full now",
        moved.file.display()
    )));
    assert_eq!(std::fs::read_to_string(&moved.file).unwrap(), context);
    assert_eq!(moved.chars, context.chars().count());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A role's wake brief inlines its whole state file: one just under
/// `ROLE_STATE_MAX` alone is over the limit, so the brief goes to a file
/// for Claude Code and omp alike (wake and keep-awake refresh both launch
/// through `wake_role_as`). The brief stays last, after the role's context.
#[test]
fn cmdline_role_wake_brief_with_a_full_state_file_goes_to_a_file() {
    let role = coordinator();
    let mut state =
        String::from("## Facts\n- The host is up.\n  verified: 2026-11-21\n\n## Decisions\n");
    let decision = "- 2026-11-21 10:00 · Plans that touch roles wait for each other.\n";
    while state.len() + decision.len() + 20 < ROLE_STATE_MAX {
        state.push_str(decision);
    }
    state.push_str("\n## Open items\n");
    assert!((ROLE_STATE_MAX - 100..ROLE_STATE_MAX).contains(&state.len()));
    // And the most a refresh carries over of the old conversation.
    let recent = format!(
        "- User: {}",
        "x".repeat(crate::recent_chat::RECENT_CHAT_MAX - 20)
    );
    let plans = HashMap::new();
    let brief = crate::role_panes::wake_brief(&crate::role_panes::WakeBrief {
        role: &role,
        workspace_root: "C:/ws",
        state_file: Path::new("C:/data/roles/ws/coordinator/state.md"),
        state_body: &state,
        state_version: 40,
        user_edits: None,
        messages: &[],
        plans: &plans,
        own_run: &RunId("role-coordinator-1".into()),
        reason: Some(ROLE_WAKE_TURN_REFRESH),
        rules_note: true,
        memory: None,
        recent_chat: Some(&recent),
    });
    let context = crate::role_panes::role_context_prompt(&role, "C:/ws");
    let guard = sambl_natives::scratch::TempGuard::unique("cmdline-role");
    for (cli, program, args) in role_clis() {
        let mut argv = role_argv(cli, &context, args, &brief);
        let dir = guard.join(program);
        let fit = fit_command_line(cli, true, program, &mut argv, &dir, None).unwrap();
        assert!(fit.before > COMMAND_LINE_SAFE_MAX, "{program}: {fit:?}");
        assert!(fit.after <= COMMAND_LINE_SAFE_MAX, "{program}: {fit:?}");
        let moved = fit
            .relocated
            .iter()
            .find(|moved| moved.what == "first prompt")
            .unwrap_or_else(|| panic!("{program}: the brief moves to a file: {fit:?}"));
        assert_eq!(std::fs::read_to_string(&moved.file).unwrap(), brief);
        let path = moved.file.display().to_string();
        assert!(argv.last().unwrap().contains(&path), "{program}: {argv:?}");
    }
}

/// Charter v2 (2026-11-22): the Coordinator's context names each new duty
/// in one sentence (the user's decisions saved at once, knowledge rights,
/// production on the user's go), other roles' context does not, and a
/// first wake with the whole charter, a small state file and a few messages
/// still fits the command line as it is, for Claude Code and omp.
#[test]
fn cmdline_coordinator_context_names_its_duties_and_a_first_wake_fits() {
    let role = coordinator();
    let context = crate::role_panes::role_context_prompt(&role, "C:/ws");
    for duty in [
        "Save each decision the user makes",
        "`sambl role save`",
        "retire workspace knowledge",
        "a closed plan's scoped knowledge",
        "`sambl prod check run <name>`",
        "runs only on the user's Push",
    ] {
        assert!(context.contains(duty), "{duty}: {context}");
    }
    let other = Role {
        id: "role:check-host".into(),
        builtin: false,
        ..coordinator()
    };
    assert!(!crate::role_panes::role_context_prompt(&other, "C:/ws")
        .contains(crate::role_panes::COORDINATOR_DUTIES));
    let state = "## Rules and promises\n- rule · Workers never touch production.\n  since: 2026-11-21\n\n## Facts\n- The host is up.\n  verified: 2026-11-21\n\n## Decisions\n- 2026-11-21 10:00 · Plans that touch roles wait for each other.\n\n## Open items\n";
    let messages: Vec<OrchestrationMessage> = (1..=3)
        .map(|n| OrchestrationMessage {
            id: format!("message-{n}"),
            run_id: RunId("run-1".into()),
            from: "daemon".into(),
            to: "role:coordinator".into(),
            message_type: "user_decision".into(),
            subject: "rule".into(),
            body: "The user decided: releases wait for the after-landing checks.".repeat(4),
            stage_id: None,
            attempt_id: None,
            created_at: "1".into(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        })
        .collect();
    let plans = HashMap::new();
    let brief = crate::role_panes::wake_brief(&crate::role_panes::WakeBrief {
        role: &role,
        workspace_root: "C:/ws",
        state_file: Path::new("C:/data/roles/ws/coordinator/state.md"),
        state_body: state,
        state_version: 3,
        user_edits: None,
        messages: &messages,
        plans: &plans,
        own_run: &RunId("role-coordinator-1".into()),
        reason: None,
        rules_note: false,
        memory: None,
        recent_chat: None,
    });
    assert!(brief.contains("The user's decisions"), "{brief}");
    let guard = sambl_natives::scratch::TempGuard::unique("cmdline-coordinator");
    for (cli, program, args) in role_clis() {
        let mut argv = role_argv(cli, &context, args, &brief);
        let dir = guard.join(program);
        let fit = fit_command_line(cli, true, program, &mut argv, &dir, None).unwrap();
        assert!(fit.relocated.is_empty(), "{program}: {fit:?}");
        assert!(fit.after <= COMMAND_LINE_SAFE_MAX, "{program}: {fit:?}");
    }
}

/// The CLIs a role pane runs, with their extra arguments.
fn role_clis() -> [(AgentCli, &'static str, Vec<String>); 2] {
    [
        (AgentCli::Claude, "claude", Vec::new()),
        (
            AgentCli::Omp,
            "omp",
            vec!["--model".into(), "default".into()],
        ),
    ]
}

/// A role pane's launch, as `wake_role_as` and `spawn_session` build it.
fn role_argv(cli: AgentCli, context: &str, args: Vec<String>, brief: &str) -> Vec<String> {
    let mut argv = agent_cli_argv(
        cli,
        SessionRole::Role,
        false,
        true,
        false,
        None,
        &[],
        context,
        "session-1",
        args.into_iter().chain([brief.to_string()]).collect(),
    );
    if cli == AgentCli::Claude {
        argv.splice(0..0, sambl_harness_claude::session_hooks_argv(Some(600)));
    }
    argv
}

/// The built-in Coordinator with charter v2.
fn coordinator() -> Role {
    Role {
        id: "role:coordinator".into(),
        workspace_id: "root:c:/ws".into(),
        name: "Coordinator".into(),
        charter: crate::roles::COORDINATOR_CHARTER.into(),
        subscriptions: Vec::new(),
        batch_minutes: 5,
        model: None,
        budget_wakes: 20,
        budget_tokens: 500_000,
        stale_after_days: 7,
        idle_minutes: 2,
        keep_awake: Some(true),
        memory_dir: None,
        refresh_at: ROLE_REFRESH_AT.into(),
        refresh_turns: ROLE_REFRESH_TURNS,
        refresh_tokens: ROLE_REFRESH_TOKENS,
        builtin: true,
        created_by: "user".into(),
        created_at: "1".into(),
        updated_at: "1".into(),
        state: None,
        last_wake: None,
        run_id: None,
    }
}
