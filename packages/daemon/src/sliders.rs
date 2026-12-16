//! Plan settings changes (`RunSetSettings`) and the orchestrator's slider
//! suggestions. The four plan sliders (Testing, Autonomy, Step size,
//! Parallel) are presets over plan settings (`sambl_wire::PlanSlider`). An
//! orchestrator that finds a slider clearly wrong for its drafted steps
//! suggests a stop (`RunSuggestSlider`) instead of changing the settings;
//! the user applies it in one click, which writes the stop's values as the
//! same plan settings change the UI makes, or dismisses it
//! (`RunResolveSliderSuggestion`). Open suggestions sit on the run in the
//! snapshot, one per slider; nothing is typed into panes for them.

use crate::*;

/// What the orchestrator context says about slider suggestions.
pub(crate) fn orchestrator_sliders_prompt(run_id: &RunId) -> String {
    format!(
        "Plan sliders: the user sets this plan's Testing (hotfix, normal, careful, release), Autonomy (ask-first, ask-on-changes, brief-me, full-auto), Step size (broad, balanced, focused) and Parallel (1-4 workers) sliders. When the steps you draft make one clearly wrong (for example a step touches a risky path while Testing is hotfix, or the steps are much larger than the Step size stop), suggest a stop instead of changing the settings yourself: `sambl plan suggest --run {id} --slider testing|autonomy|size|parallel --to <stop> --reason '<one line>'`, with the evidence in the reason (which step, which path or size). The user applies or dismisses it in one click; a new suggestion for the same slider replaces yours.",
        id = run_id.0
    )
}

impl Daemon {
    /// `RunSetSettings`: journal the plan's new settings, tell its
    /// orchestrator about a new planning granularity, and under an automatic
    /// start policy dispatch waiting stages again and start ready ones.
    pub(crate) fn set_run_settings(
        &mut self,
        run_id: RunId,
        settings: PlanSettings,
    ) -> Result<Vec<u64>, DaemonError> {
        test_levels::validate_testing("plan", &settings.testing)?;
        settings
            .validate_max_workers()
            .map_err(DaemonError::Rejected)?;
        let settings = self.checked_plan_claude_account(&run_id, settings)?;
        let previous = self
            .journal
            .runs()?
            .into_iter()
            .find(|run| run.id == run_id)
            .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", run_id.0)))?
            .settings;
        let mut seqs = vec![self.journal.append(&Event::RunSettingsChanged {
            run_id: run_id.clone(),
            settings: settings.clone(),
        })?];
        if previous.granularity != settings.granularity {
            let panes = self.journal.panes()?;
            for agent in self
                .journal
                .agents()?
                .into_iter()
                .filter(|agent| agent.run_id == run_id)
            {
                let is_orchestrator = panes.iter().any(|pane| {
                    pane.id == agent.pane_id
                        && pane.title.to_ascii_lowercase().contains("orchestrator")
                });
                if is_orchestrator && self.ptys.contains_key(&agent.id.0) {
                    let instruction = format!(
                        "Plan settings changed for run {}. For the next plan draft: {}",
                        run_id.0,
                        granularity_instruction(settings.granularity)
                    );
                    if let Err(error) = self.send_to_agent(&agent.id, instruction, "plan settings")
                    {
                        tracing::warn!(%error, "could not deliver updated planning granularity");
                    }
                }
            }
        }
        if previous.memory_limit_mb != settings.memory_limit_mb {
            self.refresh_memory_limits()?;
        }
        // The worktree policy or max workers may lift a wait: waiting steps
        // are dispatched again (their stale wait cleared at once) and ready
        // ones start. A manual plan's waiter waits for its Start.
        if settings.start_policy == StartPolicy::Auto {
            seqs.extend(self.reconcile_runnable_stage(&run_id)?);
        }
        Ok(seqs)
    }

    /// `RunSuggestSlider`: an orchestrator of the plan or of its parent
    /// suggests a stop; replaces the plan's open suggestion for the slider.
    pub(crate) fn suggest_slider(
        &mut self,
        run_id: &RunId,
        slider: PlanSlider,
        to: &str,
        reason: &str,
        by: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let run = self.slider_plan(run_id)?;
        let by = by
            .map(|by| by.trim().to_string())
            .filter(|by| !by.is_empty() && by != "user")
            .ok_or_else(|| {
                DaemonError::Rejected(format!(
                    "only the plan's orchestrator suggests slider moves; change the plan settings instead (`sambl plan settings --run {}` or Plan settings in the UI)",
                    run_id.0
                ))
            })?;
        let suggests = self.is_orchestrator(run_id, &by)?
            || match &run.parent {
                Some(parent) => self.is_orchestrator(parent, &by)?,
                None => false,
            };
        if !suggests {
            let worker = self
                .journal
                .attempts()?
                .iter()
                .any(|attempt| attempt.agent_id.as_ref().is_some_and(|agent| agent.0 == by));
            return Err(DaemonError::Rejected(if worker {
                "workers cannot suggest slider moves; ask the orchestrator with `sambl worker ask`"
                    .into()
            } else {
                format!(
                    "{by} is not an orchestrator of {} or of its parent plan",
                    run_id.0
                )
            }));
        }
        let to = slider.stop_name(to).ok_or_else(|| {
            DaemonError::Rejected(format!(
                "unknown {} stop '{}'; use {}",
                slider.as_str(),
                to.trim(),
                slider.stops().join(", ")
            ))
        })?;
        let reason = reason.split_whitespace().collect::<Vec<_>>().join(" ");
        if reason.is_empty() {
            return Err(DaemonError::Rejected(
                "a slider suggestion needs a reason: one line with the evidence".into(),
            ));
        }
        let chars = reason.chars().count();
        if chars > SLIDER_REASON_MAX_CHARS {
            return Err(DaemonError::Rejected(format!(
                "the reason is {chars} characters; keep it to one line of at most {SLIDER_REASON_MAX_CHARS}"
            )));
        }
        let secrets = knowledge::secret_findings(&reason);
        if !secrets.is_empty() {
            return Err(DaemonError::Rejected(format!(
                "the reason looks like it contains a secret ({}); leave it out",
                secrets.join(", ")
            )));
        }
        Ok(vec![self.journal.append(&Event::RunSliderSuggested {
            run_id: run_id.clone(),
            suggestion: SliderSuggestion {
                slider,
                to: to.to_string(),
                reason,
                created_at: Self::now_millis().to_string(),
                by,
            },
        })?])
    }

    /// `RunResolveSliderSuggestion`: the user applies the open suggestion
    /// (the stop's values become the plan's settings through
    /// `set_run_settings`, with its notices) or dismisses it.
    pub(crate) fn resolve_slider_suggestion(
        &mut self,
        run_id: &RunId,
        slider: PlanSlider,
        apply: bool,
        by: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(agent) = by
            .as_deref()
            .map(str::trim)
            .filter(|by| !by.is_empty() && *by != "user")
        {
            return Err(DaemonError::Rejected(format!(
                "only the user applies or dismisses slider suggestions, not {agent}"
            )));
        }
        let run = self.slider_plan(run_id)?;
        let suggestion = run
            .slider_suggestions
            .iter()
            .find(|open| open.slider == slider)
            .cloned()
            .ok_or_else(|| {
                DaemonError::Rejected(format!(
                    "{} has no open {} suggestion",
                    run_id.0,
                    slider.as_str()
                ))
            })?;
        let mut seqs = Vec::new();
        if apply {
            let mut settings = run.settings;
            slider
                .apply(&suggestion.to, &mut settings)
                .map_err(DaemonError::Rejected)?;
            seqs.extend(self.set_run_settings(run_id.clone(), settings)?);
        }
        seqs.push(self.journal.append(&Event::RunSliderSuggestionClosed {
            run_id: run_id.clone(),
            slider,
            applied: apply,
            at: Self::now_millis().to_string(),
            by: "user".into(),
        })?);
        Ok(seqs)
    }

    /// The plan `run_id`; sessions and unknown runs are refused.
    fn slider_plan(&self, run_id: &RunId) -> Result<Run, DaemonError> {
        let run = self
            .journal
            .runs()?
            .into_iter()
            .find(|run| run.id == *run_id)
            .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", run_id.0)))?;
        if run.is_session() {
            return Err(DaemonError::Rejected(format!(
                "{} is a session; only plans have sliders",
                run_id.0
            )));
        }
        Ok(run)
    }
}
