//! Slider suggestions (`sliders`): who may suggest, apply and dismiss, one
//! open suggestion per slider, applying writes the stop's plan settings,
//! journaling, and the orchestrator prompt paragraph. Never a real agent:
//! plans are manual and have no stages unless a test adds one, and the
//! orchestrators are journaled agents without a process.

use crate::*;

/// An empty plan root of its own (a marked test folder), removed when
/// dropped.
struct Root(sambl_natives::scratch::TempGuard);

impl Root {
    fn new(tag: &str) -> Self {
        Self(sambl_natives::scratch::TempGuard::new(&format!(
            "sliders-{tag}"
        )))
    }
}

/// A manual plan (a subplan of `parent` if given) titled `title`, with an
/// orchestrator agent `agent-orch-<title>`.
fn plan(daemon: &mut Daemon, root: &Root, title: &str, parent: Option<&RunId>) -> RunId {
    daemon
        .execute(Command::RunCreate {
            by: None,
            parent: parent.cloned(),
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: title.into(),
            root: root.0.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let run = daemon
        .snapshot()
        .unwrap()
        .runs
        .into_iter()
        .find(|run| run.title == title)
        .unwrap();
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                ..run.settings
            },
        })
        .unwrap();
    let pane: Pane = serde_json::from_value(serde_json::json!({
        "id": format!("pane-orch-{title}"), "run_id": run.id.0, "title": "orchestrator",
    }))
    .unwrap();
    daemon
        .journal
        .append(&Event::AgentSpawned {
            agent: Agent {
                id: AgentId(format!("agent-orch-{title}")),
                profile: "orchestrator".into(),
                run_id: run.id.clone(),
                pane_id: pane.id.clone(),
            },
            pane,
        })
        .unwrap();
    run.id
}

fn suggest(
    daemon: &mut Daemon,
    run_id: &RunId,
    slider: PlanSlider,
    to: &str,
    reason: &str,
    by: Option<&str>,
) -> Result<Vec<u64>, DaemonError> {
    daemon.execute(Command::RunSuggestSlider {
        run_id: run_id.clone(),
        slider,
        to: to.into(),
        reason: reason.into(),
        by: by.map(String::from),
    })
}

fn resolve(
    daemon: &mut Daemon,
    run_id: &RunId,
    slider: PlanSlider,
    apply: bool,
    by: Option<&str>,
) -> Result<Vec<u64>, DaemonError> {
    daemon.execute(Command::RunResolveSliderSuggestion {
        run_id: run_id.clone(),
        slider,
        apply,
        by: by.map(String::from),
    })
}

fn refused(result: Result<Vec<u64>, DaemonError>) -> String {
    match result {
        Err(DaemonError::Rejected(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn open(daemon: &Daemon, run_id: &RunId) -> Vec<SliderSuggestion> {
    daemon.run_by_id(run_id).unwrap().slider_suggestions
}

#[test]
fn only_orchestrators_of_the_plan_or_its_parent_suggest_and_only_the_user_resolves() {
    let root = Root::new("permissions");
    let mut daemon = Daemon::in_memory().unwrap();
    let parent = plan(&mut daemon, &root, "parent", None);
    let child = plan(&mut daemon, &root, "child", Some(&parent));
    let other = plan(&mut daemon, &root, "other", None);

    // A worker of the plan, with a created attempt; nothing is launched.
    daemon
        .execute(Command::PlanAddStage {
            run_id: child.clone(),
            stage_kind: StageKind::Implementor,
            title: "work".into(),
            spec: String::new(),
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
    let run = daemon.run_by_id(&child).unwrap();
    let stage = daemon
        .stage_for_run(&child, run.pipeline.stages.last().unwrap())
        .unwrap();
    daemon.ensure_attempt(&child, &stage.id, None).unwrap();
    let attempt = daemon.active_attempt(&child, &stage.id).unwrap().unwrap();
    daemon
        .journal
        .append(&Event::AttemptStarted {
            attempt_id: attempt.id.clone(),
            agent_id: Some(AgentId("agent-worker".into())),
            started_at: "1".into(),
            test_level: daemon.attempt_test_level(&child, &attempt.stage_id),
        })
        .unwrap();

    let reason = "Step 2 touches packages/daemon/src/briefs.rs (risky, min affected)";
    let message = refused(suggest(
        &mut daemon,
        &child,
        PlanSlider::Testing,
        "careful",
        reason,
        Some("agent-worker"),
    ));
    assert!(
        message.contains("workers cannot suggest slider moves"),
        "{message}"
    );
    let message = refused(suggest(
        &mut daemon,
        &child,
        PlanSlider::Testing,
        "careful",
        reason,
        None,
    ));
    assert!(
        message.contains("only the plan's orchestrator suggests"),
        "{message}"
    );
    // Another plan's orchestrator is not this plan's.
    let message = refused(suggest(
        &mut daemon,
        &child,
        PlanSlider::Testing,
        "careful",
        reason,
        Some("agent-orch-other"),
    ));
    assert!(message.contains("is not an orchestrator of"), "{message}");
    // Nor is a subplan's orchestrator its parent's.
    refused(suggest(
        &mut daemon,
        &parent,
        PlanSlider::Size,
        "focused",
        reason,
        Some("agent-orch-child"),
    ));
    assert!(open(&daemon, &child).is_empty() && open(&daemon, &parent).is_empty());

    // Bad stops and reasons.
    let message = refused(suggest(
        &mut daemon,
        &child,
        PlanSlider::Parallel,
        "8",
        reason,
        Some("agent-orch-child"),
    ));
    assert!(
        message.contains("unknown parallel stop '8'; use 1, 2, 3, 4"),
        "{message}"
    );
    let message = refused(suggest(
        &mut daemon,
        &child,
        PlanSlider::Testing,
        "careful",
        " \n ",
        Some("agent-orch-child"),
    ));
    assert!(message.contains("needs a reason"), "{message}");
    let message = refused(suggest(
        &mut daemon,
        &child,
        PlanSlider::Testing,
        "careful",
        &"x".repeat(SLIDER_REASON_MAX_CHARS + 1),
        Some("agent-orch-child"),
    ));
    assert!(message.contains("at most 400"), "{message}");

    // The plan's orchestrator and its parent's may.
    suggest(
        &mut daemon,
        &child,
        PlanSlider::Testing,
        "Careful",
        "Step 2 touches\n  packages/daemon/src/briefs.rs",
        Some("agent-orch-child"),
    )
    .unwrap();
    suggest(
        &mut daemon,
        &child,
        PlanSlider::Autonomy,
        "ask on changes",
        reason,
        Some("agent-orch-parent"),
    )
    .unwrap();
    let suggestions = open(&daemon, &child);
    assert_eq!(suggestions.len(), 2);
    assert_eq!(suggestions[0].slider, PlanSlider::Testing);
    assert_eq!(suggestions[0].to, "careful");
    assert_eq!(
        suggestions[0].reason,
        "Step 2 touches packages/daemon/src/briefs.rs"
    );
    assert_eq!(suggestions[0].by, "agent-orch-child");
    assert!(!suggestions[0].created_at.is_empty());
    assert_eq!(suggestions[1].to, "ask-on-changes");
    assert_eq!(suggestions[1].by, "agent-orch-parent");

    // Agents neither apply nor dismiss.
    for agent in ["agent-orch-child", "agent-worker"] {
        for apply in [true, false] {
            let message = refused(resolve(
                &mut daemon,
                &child,
                PlanSlider::Testing,
                apply,
                Some(agent),
            ));
            assert!(message.contains("only the user"), "{message}");
        }
    }
    assert_eq!(open(&daemon, &child).len(), 2);

    // Sessions have no sliders.
    let session = Run {
        id: RunId("session-1".into()),
        kind: RunKind::Session,
        ..daemon.run_by_id(&other).unwrap()
    };
    daemon
        .journal
        .append(&Event::SessionCreated { run: session })
        .unwrap();
    let message = refused(suggest(
        &mut daemon,
        &RunId("session-1".into()),
        PlanSlider::Size,
        "broad",
        reason,
        Some("agent-orch-other"),
    ));
    assert!(message.contains("only plans have sliders"), "{message}");
}

#[test]
fn a_new_suggestion_replaces_the_open_one_for_its_slider() {
    let root = Root::new("replace");
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id = plan(&mut daemon, &root, "replace", None);
    let by = Some("agent-orch-replace");
    suggest(&mut daemon, &run_id, PlanSlider::Size, "focused", "a", by).unwrap();
    suggest(&mut daemon, &run_id, PlanSlider::Parallel, "2", "b", by).unwrap();
    suggest(&mut daemon, &run_id, PlanSlider::Size, "broad", "c", by).unwrap();
    let suggestions = open(&daemon, &run_id);
    let shown: Vec<_> = suggestions
        .iter()
        .map(|open| (open.slider, open.to.as_str(), open.reason.as_str()))
        .collect();
    assert_eq!(
        shown,
        [
            (PlanSlider::Parallel, "2", "b"),
            (PlanSlider::Size, "broad", "c")
        ]
    );
}

#[test]
fn applying_writes_the_stop_settings_and_dismissing_writes_none() {
    let root = Root::new("apply");
    let journal = root.0.join("journal.db");
    let mut daemon = Daemon::open(&journal).unwrap();
    let run_id = plan(&mut daemon, &root, "apply", None);
    let by = Some("agent-orch-apply");
    let before = daemon.run_by_id(&run_id).unwrap().settings;
    assert!(before.testing.is_unset());

    for (slider, to) in [
        (PlanSlider::Testing, "release"),
        (PlanSlider::Size, "focused"),
        (PlanSlider::Parallel, "1"),
        (PlanSlider::Autonomy, "full-auto"),
    ] {
        suggest(&mut daemon, &run_id, slider, to, "evidence", by).unwrap();
    }
    // Dismissing changes no setting.
    let seqs = resolve(&mut daemon, &run_id, PlanSlider::Autonomy, false, None).unwrap();
    assert_eq!(seqs.len(), 1);
    assert_eq!(daemon.run_by_id(&run_id).unwrap().settings, before);
    let message = refused(resolve(
        &mut daemon,
        &run_id,
        PlanSlider::Autonomy,
        true,
        None,
    ));
    assert!(
        message.contains("has no open autonomy suggestion"),
        "{message}"
    );

    resolve(&mut daemon, &run_id, PlanSlider::Testing, true, None).unwrap();
    resolve(&mut daemon, &run_id, PlanSlider::Size, true, Some("user")).unwrap();
    resolve(&mut daemon, &run_id, PlanSlider::Parallel, true, None).unwrap();
    assert!(open(&daemon, &run_id).is_empty());
    drop(daemon);

    // Journaled: a reopened daemon sees the settings and no open suggestion.
    let daemon = Daemon::open(&journal).unwrap();
    let run = daemon.run_by_id(&run_id).unwrap();
    assert!(run.slider_suggestions.is_empty());
    let settings = run.settings;
    assert_eq!(settings.testing, PlanPreset::Release.testing());
    assert_eq!(settings.granularity, PlanningGranularity::Focused);
    assert_eq!(settings.max_workers, Some(1));
    assert_eq!(settings.worktree_policy, WorktreePolicy::AutoWhenBusy);
    // Untouched by the applied sliders; Autonomy was dismissed.
    assert_eq!(settings.start_policy, StartPolicy::Manual);
    assert_eq!(settings.auto_accept_stages, None);
    assert_eq!(settings.claude_skip_permissions, None);
    let closed: Vec<_> = daemon
        .journal
        .events_with_kind_prefix("run-slider-suggestion-closed")
        .unwrap()
        .into_iter()
        .filter_map(|event| match event {
            Event::RunSliderSuggestionClosed {
                slider,
                applied,
                by,
                ..
            } => Some((slider, applied, by)),
            _ => None,
        })
        .collect();
    assert_eq!(
        closed,
        [
            (PlanSlider::Autonomy, false, "user".to_string()),
            (PlanSlider::Testing, true, "user".to_string()),
            (PlanSlider::Size, true, "user".to_string()),
            (PlanSlider::Parallel, true, "user".to_string()),
        ]
    );
}

#[test]
fn the_orchestrator_is_told_to_suggest_instead_of_changing_settings() {
    let root = Root::new("prompt");
    let mut daemon = Daemon::in_memory().unwrap();
    let run_id = plan(&mut daemon, &root, "prompt", None);
    let snapshot = daemon.snapshot().unwrap();
    let run = family::find_run(&snapshot.runs, &run_id).unwrap();
    let prompt = orchestrator_context_prompt(
        &run.id,
        &run.title,
        &run.root,
        run.settings.clone(),
        &daemon.plan_context(&snapshot, run),
    );
    assert!(
        prompt.contains(&format!(
            "suggest a stop instead of changing the settings yourself: `sambl plan suggest --run {} --slider testing|autonomy|size|parallel --to <stop> --reason '<one line>'`",
            run_id.0
        )),
        "{prompt}"
    );
    assert!(prompt.contains("a step touches a risky path while Testing is hotfix"));
}
