//! Testing levels: the settings chain built-in -> global settings ->
//! workspace -> plan (`sambl_wire::effective_testing`). This module stores
//! the workspace layer and refuses invalid layers; later stages read the
//! effective values through `effective_testing_of`. It also stores where a
//! workspace's new plans start their sliders (`set_plan_slider_defaults`).

use crate::*;

impl Daemon {
    /// `WorkspaceSetTesting`: replaces the workspace's testing layer.
    pub(crate) fn set_workspace_testing(
        &mut self,
        workspace_id: String,
        testing: TestingSettings,
    ) -> Result<Vec<u64>, DaemonError> {
        validate_testing("workspace", &testing)?;
        let mut settings = self.known_workspace_settings(workspace_id)?;
        if settings.testing == testing {
            return Ok(Vec::new());
        }
        settings.testing = testing;
        Ok(vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?])
    }

    /// `WorkspaceSetPlanSliderDefaults`: replaces where the workspace's new
    /// plans start their sliders. Writes nothing into plans.
    pub(crate) fn set_plan_slider_defaults(
        &mut self,
        workspace_id: String,
        defaults: Option<PlanSliderDefaults>,
    ) -> Result<Vec<u64>, DaemonError> {
        let defaults = defaults.filter(|defaults| !defaults.is_unset());
        if let Some(defaults) = &defaults {
            defaults
                .validate()
                .map_err(|error| DaemonError::Rejected(format!("plan slider defaults: {error}")))?;
        }
        let mut settings = self.known_workspace_settings(workspace_id)?;
        if settings.plan_slider_defaults == defaults {
            return Ok(Vec::new());
        }
        settings.plan_slider_defaults = defaults;
        Ok(vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?])
    }

    /// The stored settings of a workspace some plan belongs to (defaults
    /// when none are stored); unknown workspaces are refused.
    fn known_workspace_settings(
        &self,
        workspace_id: String,
    ) -> Result<WorkspaceSettings, DaemonError> {
        if !self
            .journal
            .runs()?
            .iter()
            .any(|run| workspace_key(&run.root, &run.id) == workspace_id)
        {
            return Err(DaemonError::Rejected(format!(
                "unknown workspace {workspace_id}"
            )));
        }
        Ok(self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id,
                ..Default::default()
            }))
    }

    /// The plan's effective testing values and their sources.
    pub(crate) fn effective_testing_of(&self, run: &Run) -> Result<EffectiveTesting, DaemonError> {
        let global = self.journal.global_settings()?;
        let workspace = self.workspace_settings_of(run);
        Ok(effective_testing(&global, Some(&workspace), &run.settings))
    }

    /// The test level choice a `PlanAddStage` (`current: None`) or
    /// `PlanEditStage` gives the stage, or `None` when it leaves it alone.
    /// An agent (`by`) must stay within the plan's effective min and max
    /// level and give a reason with a new level; the user may pick any
    /// level. A new level without a reason drops the old reason.
    pub(crate) fn stage_test_level_choice(
        &self,
        run: &Run,
        current: Option<&Stage>,
        level: Option<TestLevel>,
        clear: bool,
        reason: Option<String>,
        by: Option<&AgentId>,
    ) -> Result<Option<StageTestLevel>, DaemonError> {
        if level.is_some() && clear {
            return Err(DaemonError::Rejected(
                "give a test level or clear it, not both".into(),
            ));
        }
        if level.is_none() && !clear && reason.is_none() {
            return Ok(None);
        }
        let reason = reason
            .map(|reason| normalize_test_level_reason(&reason))
            .transpose()
            .map_err(DaemonError::Rejected)?;
        let current_level = current.and_then(|stage| stage.test_level);
        let new_level = if clear { None } else { level.or(current_level) };
        let changed = new_level != current_level;
        if let (Some(agent), Some(chosen)) = (by, level.filter(|_| changed)) {
            let plan = self.effective_testing_of(run)?;
            let (min, max) = (plan.min_test_level, plan.max_test_level);
            if chosen < min.value || chosen > max.value {
                return Err(DaemonError::Rejected(format!(
                    "test level {} is outside plan {}'s range {}..{} (min {}, max {}); only the user may choose a level beyond it, so ask the user (agent {})",
                    chosen.as_str(),
                    run.id.0,
                    min.value.as_str(),
                    max.value.as_str(),
                    min.source.label(),
                    max.source.label(),
                    agent.0,
                )));
            }
            if reason.as_deref().is_none_or(str::is_empty) {
                return Err(DaemonError::Rejected(format!(
                    "give a one-line reason (--test-reason) with test level {}",
                    chosen.as_str()
                )));
            }
        }
        let reason = match reason {
            Some(reason) => reason,
            None if changed => String::new(),
            None => current
                .map(|stage| stage.test_level_reason.clone())
                .unwrap_or_default(),
        };
        Ok(Some(StageTestLevel {
            level: new_level,
            reason,
            set_by: Some(match by {
                Some(agent) => TestLevelSetter::Agent {
                    agent_id: agent.clone(),
                },
                None => TestLevelSetter::User,
            }),
        }))
    }

    /// The level an attempt of `stage_id` runs at if it starts now (the
    /// stage's own, else the plan's default); `None` when the stage or plan
    /// can't be read.
    pub(crate) fn attempt_test_level(
        &self,
        run_id: &RunId,
        stage_id: &StageId,
    ) -> Option<AttemptTestLevel> {
        let run = self
            .journal
            .runs()
            .ok()?
            .into_iter()
            .find(|run| run.id == *run_id)?;
        let stage = self.stage_for_run(run_id, stage_id).ok()?;
        let plan = self.effective_testing_of(&run).ok()?;
        Some(AttemptTestLevel::of(&stage, &plan))
    }
}

/// Refuse a testing layer that breaks `TestingSettings::validate`.
pub(crate) fn validate_testing(layer: &str, testing: &TestingSettings) -> Result<(), DaemonError> {
    testing
        .validate()
        .map_err(|error| DaemonError::Rejected(format!("{layer} testing settings: {error}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An empty plan root of its own under `%TEMP%`, removed when dropped.
    struct Root(sambl_natives::scratch::TempGuard);

    impl Root {
        fn new(tag: &str) -> Self {
            Self(sambl_natives::scratch::TempGuard::unique(&format!(
                "test-levels-{tag}"
            )))
        }
    }

    fn plan(daemon: &mut Daemon, root: &Root) -> Run {
        daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "testing".into(),
                root: root.0.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        daemon.snapshot().unwrap().runs.pop().unwrap()
    }

    fn level(level: TestLevel) -> TestingSettings {
        TestingSettings {
            test_level: Some(level),
            ..Default::default()
        }
    }

    #[test]
    fn testing_layers_resolve_through_the_daemon() {
        let root = Root::new("resolve");
        let mut daemon = Daemon::in_memory().unwrap();
        let run = plan(&mut daemon, &root);
        let workspace_id = workspace_key(&run.root, &run.id);
        let effective = daemon.effective_testing_of(&run).unwrap();
        assert_eq!(effective.test_level.value, TestLevel::ChangeOnly);
        assert_eq!(effective.test_level.source, TestingSource::BuiltIn);

        daemon
            .execute(Command::SettingsSet {
                settings: GlobalSettings {
                    testing: level(TestLevel::Hotfix),
                    ..GlobalSettings::default()
                },
            })
            .unwrap();
        daemon
            .execute(Command::WorkspaceSetTesting {
                workspace_id: workspace_id.clone(),
                testing: TestingSettings {
                    real_agent_checks: Some(RealAgentChecks::Never),
                    ..level(TestLevel::Affected)
                },
            })
            .unwrap();
        let run = daemon.snapshot().unwrap().runs.pop().unwrap();
        let effective = daemon.effective_testing_of(&run).unwrap();
        assert_eq!(effective.test_level.value, TestLevel::Affected);
        assert_eq!(effective.test_level.source, TestingSource::Workspace);
        assert_eq!(effective.real_agent_checks.source, TestingSource::Workspace);

        daemon
            .execute(Command::RunSetSettings {
                run_id: run.id.clone(),
                settings: PlanSettings {
                    testing: level(TestLevel::Full),
                    ..run.settings
                },
            })
            .unwrap();
        let run = daemon.snapshot().unwrap().runs.pop().unwrap();
        let effective = daemon.effective_testing_of(&run).unwrap();
        assert_eq!(effective.test_level.value, TestLevel::Full);
        assert_eq!(effective.test_level.source, TestingSource::Plan);
        assert_eq!(effective.real_agent_checks.source, TestingSource::Workspace);

        // Clearing the workspace layer falls through to the global one.
        daemon
            .execute(Command::WorkspaceSetTesting {
                workspace_id,
                testing: TestingSettings::default(),
            })
            .unwrap();
        let effective = daemon.effective_testing_of(&run).unwrap();
        assert_eq!(effective.real_agent_checks.source, TestingSource::BuiltIn);
        assert_eq!(
            daemon.snapshot().unwrap().settings.testing,
            level(TestLevel::Hotfix)
        );
    }

    #[test]
    fn a_preset_at_creation_becomes_the_plan_layer() {
        let root = Root::new("preset");
        let mut daemon = Daemon::in_memory().unwrap();
        daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: PlanPreset::Hotfix.testing(),
                name: "hotfix".into(),
                root: root.0.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let run = daemon.snapshot().unwrap().runs.pop().unwrap();
        assert_eq!(run.settings.testing, PlanPreset::Hotfix.testing());
        let effective = daemon.effective_testing_of(&run).unwrap();
        assert_eq!(effective.test_level.value, TestLevel::Hotfix);
        assert_eq!(effective.test_level.source, TestingSource::Plan);
        assert_eq!(effective.real_agent_checks.value, RealAgentChecks::Never);
    }

    #[test]
    fn invalid_testing_layers_are_refused_and_not_journaled() {
        let root = Root::new("invalid");
        let mut daemon = Daemon::in_memory().unwrap();
        let run = plan(&mut daemon, &root);
        let inverted = TestingSettings {
            min_test_level: Some(TestLevel::Full),
            max_test_level: Some(TestLevel::Hotfix),
            ..Default::default()
        };
        let over_budget = TestingSettings {
            budgets: TestBudgets {
                full: Some(601),
                ..Default::default()
            },
            ..Default::default()
        };
        let rejected = |result: Result<Vec<u64>, DaemonError>| match result {
            Err(DaemonError::Rejected(message)) => message,
            other => panic!("expected a rejection, got {other:?}"),
        };
        let message = rejected(daemon.execute(Command::SettingsSet {
            settings: GlobalSettings {
                testing: inverted,
                ..GlobalSettings::default()
            },
        }));
        assert_eq!(
            message,
            "global testing settings: min test level full is above max test level hotfix"
        );
        let message = rejected(daemon.execute(Command::WorkspaceSetTesting {
            workspace_id: workspace_key(&run.root, &run.id),
            testing: over_budget,
        }));
        assert!(
            message.starts_with("workspace testing settings: full budget 601"),
            "{message}"
        );
        let message = rejected(daemon.execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                testing: over_budget,
                ..run.settings
            },
        }));
        assert!(message.starts_with("plan testing settings:"), "{message}");
        rejected(daemon.execute(Command::WorkspaceSetTesting {
            workspace_id: "root:c:/nowhere".into(),
            testing: TestingSettings::default(),
        }));
        let message = rejected(daemon.execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: inverted,
            name: "inverted".into(),
            root: root.0.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        }));
        assert!(message.starts_with("plan testing settings:"), "{message}");
        let snapshot = daemon.snapshot().unwrap();
        assert_eq!(snapshot.runs.len(), 1);
        assert!(snapshot.settings.testing.is_unset());
        assert!(snapshot
            .workspace_settings
            .iter()
            .all(|s| s.testing.is_unset()));
        assert!(snapshot.runs[0].settings.testing.is_unset());
    }

    #[test]
    fn max_workers_and_slider_defaults_are_journaled() {
        let root = Root::new("sliders");
        let journal = root.0.join("journal.db");
        let mut daemon = Daemon::open(&journal).unwrap();
        let run = plan(&mut daemon, &root);
        let workspace_id = workspace_key(&run.root, &run.id);
        let rejected = |result: Result<Vec<u64>, DaemonError>| match result {
            Err(DaemonError::Rejected(message)) => message,
            other => panic!("expected a rejection, got {other:?}"),
        };
        for workers in [0, MAX_WORKERS_MAX + 1] {
            let message = rejected(daemon.execute(Command::RunSetSettings {
                run_id: run.id.clone(),
                settings: PlanSettings {
                    max_workers: Some(workers),
                    ..run.settings.clone()
                },
            }));
            assert!(message.starts_with("max workers"), "{message}");
        }
        daemon
            .execute(Command::RunSetSettings {
                run_id: run.id.clone(),
                settings: PlanSettings {
                    max_workers: Some(3),
                    ..run.settings.clone()
                },
            })
            .unwrap();

        let message = rejected(daemon.execute(Command::WorkspaceSetPlanSliderDefaults {
            workspace_id: workspace_id.clone(),
            defaults: Some(PlanSliderDefaults {
                parallel: Some(PARALLEL_STOP_MAX + 1),
                ..Default::default()
            }),
        }));
        assert!(
            message.starts_with("plan slider defaults: parallel stop"),
            "{message}"
        );
        rejected(daemon.execute(Command::WorkspaceSetPlanSliderDefaults {
            workspace_id: "root:c:/nowhere".into(),
            defaults: None,
        }));
        let defaults = PlanSliderDefaults {
            testing: Some(PlanPreset::Release),
            autonomy: Some(AutonomyStop::AskOnChanges),
            size: Some(PlanningGranularity::Broad),
            parallel: Some(2),
        };
        let set = |daemon: &mut Daemon, defaults| {
            daemon
                .execute(Command::WorkspaceSetPlanSliderDefaults {
                    workspace_id: workspace_id.clone(),
                    defaults,
                })
                .unwrap()
        };
        assert_eq!(set(&mut daemon, Some(defaults)).len(), 1);
        // The same defaults again change nothing.
        assert!(set(&mut daemon, Some(defaults)).is_empty());
        drop(daemon);

        let mut daemon = Daemon::open(&journal).unwrap();
        let snapshot = daemon.snapshot().unwrap();
        assert_eq!(snapshot.runs[0].settings.max_workers, Some(3));
        // Only starting positions: the plan's settings are untouched.
        assert!(snapshot.runs[0].settings.testing.is_unset());
        assert_eq!(
            snapshot.runs[0].settings.granularity,
            PlanningGranularity::Balanced
        );
        let stored = |daemon: &Daemon| {
            daemon
                .snapshot()
                .unwrap()
                .workspace_settings
                .into_iter()
                .find(|settings| settings.workspace_id == workspace_id)
                .and_then(|settings| settings.plan_slider_defaults)
        };
        assert_eq!(stored(&daemon), Some(defaults));
        // Every slider unset clears them.
        set(&mut daemon, Some(PlanSliderDefaults::default()));
        assert_eq!(stored(&daemon), None);
    }

    /// A plan whose stages never start on their own (no agent is launched),
    /// with the plan layer `testing`.
    fn manual_plan(daemon: &mut Daemon, root: &Root, testing: TestingSettings) -> Run {
        let run = plan(daemon, root);
        daemon
            .execute(Command::RunSetSettings {
                run_id: run.id.clone(),
                settings: PlanSettings {
                    start_policy: StartPolicy::Manual,
                    testing,
                    ..run.settings
                },
            })
            .unwrap();
        daemon.snapshot().unwrap().runs.pop().unwrap()
    }

    fn add(
        daemon: &mut Daemon,
        run: &Run,
        level: Option<TestLevel>,
        reason: Option<&str>,
        by: Option<&str>,
    ) -> Result<Stage, DaemonError> {
        daemon.execute(Command::PlanAddStage {
            run_id: run.id.clone(),
            stage_kind: StageKind::Implementor,
            title: "work".into(),
            spec: "the spec".into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: level,
            test_level_reason: reason.map(String::from),
            by: by.map(|agent| AgentId(agent.into())),
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })?;
        Ok(daemon.snapshot().unwrap().stages.pop().unwrap())
    }

    /// A `PlanEditStage` that names only `level`, `clear` and `reason`.
    fn edit_command(
        run: &Run,
        stage: &Stage,
        level: Option<TestLevel>,
        clear: bool,
        reason: Option<&str>,
        by: Option<&str>,
    ) -> Command {
        Command::PlanEditStage {
            run_id: run.id.clone(),
            stage_id: stage.id.clone(),
            stage_kind: None,
            title: None,
            spec: None,
            parallel_group: None,
            repos: None,
            test_level: level,
            clear_test_level: clear,
            test_level_reason: reason.map(String::from),
            by: by.map(|agent| AgentId(agent.into())),
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        }
    }

    fn edit(
        daemon: &mut Daemon,
        run: &Run,
        stage: &Stage,
        level: Option<TestLevel>,
        reason: Option<&str>,
        by: Option<&str>,
    ) -> Result<Stage, DaemonError> {
        daemon.execute(edit_command(run, stage, level, false, reason, by))?;
        Ok(stage_of(daemon, &stage.id))
    }

    fn stage_of(daemon: &Daemon, id: &StageId) -> Stage {
        daemon
            .snapshot()
            .unwrap()
            .stages
            .into_iter()
            .find(|stage| stage.id == *id)
            .unwrap()
    }

    fn rejected<T: std::fmt::Debug>(result: Result<T, DaemonError>) -> String {
        match result {
            Err(DaemonError::Rejected(message)) => message,
            other => panic!("expected a rejection, got {other:?}"),
        }
    }

    fn agent(id: &str) -> Option<TestLevelSetter> {
        Some(TestLevelSetter::Agent {
            agent_id: AgentId(id.into()),
        })
    }

    #[test]
    fn stages_take_a_level_and_reason_on_add_and_edit() {
        let root = Root::new("stage-add");
        let mut daemon = Daemon::in_memory().unwrap();
        let run = manual_plan(&mut daemon, &root, TestingSettings::default());

        let plain = add(&mut daemon, &run, None, None, None).unwrap();
        assert_eq!(plain.test_level, None);
        assert_eq!(plain.test_level_reason, "");
        assert_eq!(plain.test_level_set_by, None);

        let stage = add(
            &mut daemon,
            &run,
            Some(TestLevel::Affected),
            Some("  touches the\n journal  "),
            Some("agent-orch"),
        )
        .unwrap();
        assert_eq!(stage.test_level, Some(TestLevel::Affected));
        assert_eq!(stage.test_level_reason, "touches the journal");
        assert_eq!(stage.test_level_set_by, agent("agent-orch"));

        // Reason only: the level stays, the reason and setter change.
        let stage = edit(
            &mut daemon,
            &run,
            &stage,
            None,
            Some("journal schema"),
            None,
        )
        .unwrap();
        assert_eq!(stage.test_level, Some(TestLevel::Affected));
        assert_eq!(stage.test_level_reason, "journal schema");
        assert_eq!(stage.test_level_set_by, Some(TestLevelSetter::User));

        // A new level without a reason drops the old reason (the user only;
        // agents must give one).
        let stage = edit(&mut daemon, &run, &stage, Some(TestLevel::Full), None, None).unwrap();
        assert_eq!(stage.test_level, Some(TestLevel::Full));
        assert_eq!(stage.test_level_reason, "");

        // Back to the plan default.
        daemon
            .execute(edit_command(&run, &stage, None, true, None, None))
            .unwrap();
        let cleared = stage_of(&daemon, &stage.id);
        assert_eq!(cleared.test_level, None);
        assert_eq!(cleared.test_level_reason, "");

        let long = "x".repeat(TEST_LEVEL_REASON_MAX + 1);
        assert!(
            rejected(edit(&mut daemon, &run, &stage, None, Some(&long), None)).contains("one line")
        );
        let both = daemon.execute(edit_command(
            &run,
            &stage,
            Some(TestLevel::Full),
            true,
            None,
            None,
        ));
        assert!(rejected(both).contains("not both"));

        // The snapshot carries the fields, and leaves them out when unset.
        let json = serde_json::to_value(daemon.snapshot().unwrap()).unwrap();
        let row = |id: &StageId| {
            json["stages"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| row["id"] == id.0.as_str())
                .unwrap()
                .clone()
        };
        assert!(row(&plain.id).get("test_level").is_none());
        assert_eq!(
            row(&stage.id)["test_level_set_by"],
            serde_json::json!({"role": "user"})
        );
    }

    #[test]
    fn edits_keep_the_fields_they_do_not_name() {
        let root = Root::new("stage-keep");
        let mut daemon = Daemon::in_memory().unwrap();
        let run = manual_plan(&mut daemon, &root, TestingSettings::default());
        let stage = add(
            &mut daemon,
            &run,
            Some(TestLevel::Hotfix),
            Some("typo fix"),
            None,
        )
        .unwrap();

        // A title edit keeps the spec and the level.
        daemon
            .execute(Command::PlanEditStage {
                run_id: run.id.clone(),
                stage_id: stage.id.clone(),
                stage_kind: None,
                title: Some("renamed".into()),
                spec: None,
                parallel_group: None,
                repos: None,
                test_level: None,
                clear_test_level: false,
                test_level_reason: None,
                by: None,
                runs_on: None,
                cloud_primary: None,
                local_reason: None,
            })
            .unwrap();
        let edited = stage_of(&daemon, &stage.id);
        assert_eq!(edited.title, "renamed");
        assert_eq!(edited.spec, "the spec");
        assert_eq!(edited.test_level, Some(TestLevel::Hotfix));
        assert_eq!(edited.test_level_reason, "typo fix");
        assert_eq!(edited.test_level_set_by, Some(TestLevelSetter::User));

        // A level edit keeps the spec and the title.
        let edited = edit(
            &mut daemon,
            &run,
            &stage,
            Some(TestLevel::Affected),
            Some("wider"),
            Some("agent-orch"),
        )
        .unwrap();
        assert_eq!(edited.title, "renamed");
        assert_eq!(edited.spec, "the spec");
        assert_eq!(edited.test_level, Some(TestLevel::Affected));

        // Replaying the events rebuilds the same stage (apply_stage_event).
        let mut replayed = stage.clone();
        for sequenced in daemon.journal.read_after(0, 10_000).unwrap() {
            sambl_journal::apply_stage_event(&mut replayed, &sequenced.event);
        }
        assert_eq!(replayed.title, "renamed");
        assert_eq!(replayed.spec, "the spec");
        assert_eq!(replayed.test_level, Some(TestLevel::Affected));
        assert_eq!(replayed.test_level_reason, "wider");
        assert_eq!(replayed.test_level_set_by, agent("agent-orch"));
    }

    #[test]
    fn agents_stay_within_the_plan_range_and_the_user_may_leave_it() {
        let root = Root::new("stage-limits");
        let mut daemon = Daemon::in_memory().unwrap();
        let run = manual_plan(
            &mut daemon,
            &root,
            TestingSettings {
                min_test_level: Some(TestLevel::ChangeOnly),
                max_test_level: Some(TestLevel::Affected),
                ..Default::default()
            },
        );
        let before = daemon.snapshot().unwrap().stages.len();
        let orch = Some("agent-orch");
        let message = rejected(add(
            &mut daemon,
            &run,
            Some(TestLevel::Full),
            Some("e2e"),
            orch,
        ));
        assert!(
            message.contains("test level full is outside plan")
                && message.contains("change-only..affected")
                && message.contains("ask the user"),
            "{message}"
        );
        let message = rejected(add(
            &mut daemon,
            &run,
            Some(TestLevel::Hotfix),
            Some("docs"),
            orch,
        ));
        assert!(message.contains("min from plan"), "{message}");
        // A level without a reason is refused for agents.
        let message = rejected(add(
            &mut daemon,
            &run,
            Some(TestLevel::Affected),
            None,
            orch,
        ));
        assert!(message.contains("--test-reason"), "{message}");
        assert_eq!(daemon.snapshot().unwrap().stages.len(), before);

        let stage = add(
            &mut daemon,
            &run,
            Some(TestLevel::Affected),
            Some("store change"),
            orch,
        )
        .unwrap();
        let message = rejected(edit(
            &mut daemon,
            &run,
            &stage,
            Some(TestLevel::Full),
            Some("more"),
            orch,
        ));
        assert!(message.contains("ask the user"), "{message}");
        assert_eq!(
            stage_of(&daemon, &stage.id).test_level,
            Some(TestLevel::Affected)
        );

        // The user may choose beyond the range; who set it is recorded.
        let stage = edit(
            &mut daemon,
            &run,
            &stage,
            Some(TestLevel::Full),
            Some("release"),
            None,
        )
        .unwrap();
        assert_eq!(stage.test_level, Some(TestLevel::Full));
        assert_eq!(stage.test_level_set_by, Some(TestLevelSetter::User));
        let user_added = add(&mut daemon, &run, Some(TestLevel::Hotfix), None, None).unwrap();
        assert_eq!(user_added.test_level, Some(TestLevel::Hotfix));

        // An agent that keeps the user's level (rewording the reason) is not
        // refused.
        let kept = edit(
            &mut daemon,
            &run,
            &stage,
            Some(TestLevel::Full),
            Some("ok"),
            orch,
        )
        .unwrap();
        assert_eq!(kept.test_level, Some(TestLevel::Full));
        assert_eq!(kept.test_level_reason, "ok");

        // An attempt runs at the stage's own level, beyond the range too,
        // else at the plan's default.
        let fixed = daemon.attempt_test_level(&run.id, &stage.id).unwrap();
        assert_eq!(
            (fixed.level, fixed.source),
            (TestLevel::Full, TestingSource::Stage)
        );
        let plain = add(&mut daemon, &run, None, None, None).unwrap();
        let fixed = daemon.attempt_test_level(&run.id, &plain.id).unwrap();
        assert_eq!(
            (fixed.level, fixed.source),
            (TestLevel::ChangeOnly, TestingSource::BuiltIn)
        );
    }

    #[test]
    fn the_orchestrator_context_explains_levels_and_the_plan_range() {
        let root = Root::new("stage-prompt");
        let mut daemon = Daemon::in_memory().unwrap();
        let run = manual_plan(
            &mut daemon,
            &root,
            TestingSettings {
                max_test_level: Some(TestLevel::Affected),
                ..Default::default()
            },
        );
        let snapshot = daemon.snapshot().unwrap();
        let ctx = daemon.plan_context(&snapshot, &run);
        let prompt =
            crate::orchestrator_context_prompt(&run.id, &run.title, &run.root, run.settings, &ctx);
        for text in [
            "hotfix: build/type-check only the changed packages plus ONE test",
            "change-only: build, fmt, lint",
            "affected: change-only plus the full suites",
            "full: all suites plus the e2e checks",
            "--test-level <hotfix|change-only|affected|full> --test-reason",
            "persistence or migrations",
            "docs-only or copy-only",
            "then you ask the user",
            "This plan's default level: change-only (built-in default); min level: hotfix (built-in default); max level: affected (from plan).",
        ] {
            assert!(prompt.contains(text), "missing {text:?}");
        }
    }

    /// The level is journaled on the attempt when its worker starts, so a
    /// later edit only affects the next attempt. The worker is a copy of
    /// the test fake agent, never a real agent.
    #[cfg(windows)]
    #[test]
    fn the_level_is_fixed_when_the_attempt_starts() {
        let root = Root::new("stage-attempt");
        let mut daemon = Daemon::in_memory().unwrap();
        let run = manual_plan(&mut daemon, &root, TestingSettings::default());
        let stage = add(
            &mut daemon,
            &run,
            Some(TestLevel::Affected),
            Some("store"),
            None,
        )
        .unwrap();
        daemon.ensure_attempt(&run.id, &stage.id, None).unwrap();
        let attempt = daemon.active_attempt(&run.id, &stage.id).unwrap().unwrap();
        assert_eq!(attempt.test_level, None);

        let omp = sambl_test_fakes::copy_fake_agent("omp", &root.0);
        let binary = omp.to_string_lossy().into_owned();
        daemon
            .spawn_session(
                run.id.clone(),
                PaneId("pane-level".into()),
                "worker".into(),
                AgentProfile {
                    skip_permissions: None,
                    permission_mode: None,
                    name: "worker".into(),
                    binary: binary.clone(),
                    args: Vec::new(),
                    profile: String::new(),
                    native_session: None,
                    allowed_tools: Vec::new(),
                    claude_account: None,
                    claude_fork_from: None,
                },
                binary,
                Vec::new(),
                root.0.to_string_lossy().into_owned(),
                100,
                30,
                false,
                Some(attempt.id.clone()),
            )
            .unwrap();
        let expected = AttemptTestLevel {
            level: TestLevel::Affected,
            source: TestingSource::Stage,
            reason: "store".into(),
            risky: Vec::new(),
        };
        let started = daemon.journal.attempt(&attempt.id).unwrap().unwrap();
        assert_eq!(started.test_level.as_ref(), Some(&expected));

        // The stage is still queued, so it can be edited: the started
        // attempt keeps its level, the next attempt gets the new one.
        edit(
            &mut daemon,
            &run,
            &stage,
            Some(TestLevel::Hotfix),
            Some("tiny"),
            None,
        )
        .unwrap();
        let started = daemon.journal.attempt(&attempt.id).unwrap().unwrap();
        assert_eq!(started.test_level.as_ref(), Some(&expected));
        assert_eq!(
            daemon.attempt_test_level(&run.id, &stage.id).unwrap().level,
            TestLevel::Hotfix
        );

        for agent in daemon.snapshot().unwrap().agents {
            let _ = daemon.execute(Command::AgentKill { agent_id: agent.id });
        }
    }
}
