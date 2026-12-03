//! Plan sliders: four presets (Testing, Autonomy, Step size, Parallel) over
//! plan settings. A stop writes a fixed set of plan settings; the UI derives
//! a plan's slider positions from its effective settings, so no plan stores
//! a position. Only a workspace stores where a new plan's sliders start
//! ([`PlanSliderDefaults`]).
//!
//! Stops are stored by name: Testing uses [`PlanPreset`] (`hotfix`,
//! `normal`, `careful`, `release`), Autonomy [`AutonomyStop`] (`ask-first`,
//! `ask-on-changes`, `brief-me`, `full-auto`), Step size
//! [`PlanningGranularity`] (`broad`, `balanced`, `focused`) and Parallel the
//! stop's worker count (1..=[`PARALLEL_STOP_MAX`]).

use crate::{
    ClaudePermissionMode, PlanPreset, PlanSettings, PlanningGranularity, StartPolicy,
    WorktreePolicy,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The highest stop of the Parallel slider (workers at once).
pub const PARALLEL_STOP_MAX: u8 = 4;

/// The stops of the Autonomy slider, from least to most autonomous.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum AutonomyStop {
    /// Stages start manually; nothing is auto-accepted; Claude Code asks
    /// before commands (default permission mode).
    AskFirst,
    /// Stages start on their own; proposed stages and knowledge wait;
    /// Claude Code asks before commands (default permission mode).
    AskOnChanges,
    /// Proposed stages and knowledge are accepted on their own; Claude Code
    /// starts in the user's own default permission mode.
    BriefMe,
    /// Like `brief-me`, and Claude Code skips its permission prompts.
    FullAuto,
}

impl AutonomyStop {
    pub const ALL: [AutonomyStop; 4] = [
        AutonomyStop::AskFirst,
        AutonomyStop::AskOnChanges,
        AutonomyStop::BriefMe,
        AutonomyStop::FullAuto,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            AutonomyStop::AskFirst => "ask-first",
            AutonomyStop::AskOnChanges => "ask-on-changes",
            AutonomyStop::BriefMe => "brief-me",
            AutonomyStop::FullAuto => "full-auto",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase().replace(['_', ' '], "-");
        Self::ALL.into_iter().find(|stop| stop.as_str() == text)
    }
}

/// Where a new plan's sliders start in a workspace
/// (`WorkspaceSettings::plan_slider_defaults`). Only starting positions:
/// nothing here is written into existing plans. An unset slider starts
/// where the settings a new plan inherits put it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PlanSliderDefaults {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub testing: Option<PlanPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub autonomy: Option<AutonomyStop>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<PlanningGranularity>,
    /// Workers at once, 1..=[`PARALLEL_STOP_MAX`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<u8>,
}

impl PlanSliderDefaults {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// Refuses a Parallel stop outside 1..=[`PARALLEL_STOP_MAX`].
    pub fn validate(&self) -> Result<(), String> {
        match self.parallel {
            Some(workers) if !(1..=PARALLEL_STOP_MAX).contains(&workers) => Err(format!(
                "parallel stop {workers} is outside 1..{PARALLEL_STOP_MAX}"
            )),
            _ => Ok(()),
        }
    }
}

/// The four plan sliders, as `sambl plan suggest --slider` names them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanSlider {
    Testing,
    Autonomy,
    /// Step size (planning granularity).
    Size,
    Parallel,
}

impl PlanSlider {
    pub const ALL: [PlanSlider; 4] = [
        PlanSlider::Testing,
        PlanSlider::Autonomy,
        PlanSlider::Size,
        PlanSlider::Parallel,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PlanSlider::Testing => "testing",
            PlanSlider::Autonomy => "autonomy",
            PlanSlider::Size => "size",
            PlanSlider::Parallel => "parallel",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|slider| slider.as_str() == text)
    }

    /// The slider's stops in slider order, by name.
    pub fn stops(self) -> &'static [&'static str] {
        match self {
            PlanSlider::Testing => &["hotfix", "normal", "careful", "release"],
            PlanSlider::Autonomy => &["ask-first", "ask-on-changes", "brief-me", "full-auto"],
            PlanSlider::Size => &["broad", "balanced", "focused"],
            PlanSlider::Parallel => &["1", "2", "3", "4"],
        }
    }

    /// The stop's name as stored (`Ask on changes` -> `ask-on-changes`);
    /// `None` when the slider has no such stop.
    pub fn stop_name(self, text: &str) -> Option<&'static str> {
        let text = text.trim().to_ascii_lowercase().replace(['_', ' '], "-");
        self.stops().iter().copied().find(|stop| *stop == text)
    }

    /// Writes the values of the slider's `stop` into `settings` (the plan
    /// layer), as moving the slider in the UI does:
    /// - Testing: the [`PlanPreset`]'s testing layer replaces the plan's
    ///   (Normal clears it, so the plan follows Settings and its workspace).
    /// - Autonomy: start policy, both auto-accepts, Claude Code's skip
    ///   permissions and its permission mode (see [`AutonomyStop`]; skip
    ///   permissions wins over the mode).
    /// - Step size: the planning granularity.
    /// - Parallel: `max_workers`; 1 isolates a worker only when busy, 2..4
    ///   isolate every worker.
    pub fn apply(self, stop: &str, settings: &mut PlanSettings) -> Result<(), String> {
        let unknown = || {
            format!(
                "unknown {} stop '{}'; use {}",
                self.as_str(),
                stop.trim(),
                self.stops().join(", ")
            )
        };
        let name = self.stop_name(stop).ok_or_else(unknown)?;
        match self {
            PlanSlider::Testing => {
                settings.testing = PlanPreset::parse(name).ok_or_else(unknown)?.testing();
            }
            PlanSlider::Autonomy => {
                let stop = AutonomyStop::parse(name).ok_or_else(unknown)?;
                settings.start_policy = if stop == AutonomyStop::AskFirst {
                    StartPolicy::Manual
                } else {
                    StartPolicy::Auto
                };
                let accepts = matches!(stop, AutonomyStop::BriefMe | AutonomyStop::FullAuto);
                settings.auto_accept_stages = Some(accepts);
                settings.auto_accept_knowledge = Some(accepts);
                settings.claude_skip_permissions = Some(stop == AutonomyStop::FullAuto);
                let asks = matches!(stop, AutonomyStop::AskFirst | AutonomyStop::AskOnChanges);
                settings.claude_permission_mode = asks.then_some(ClaudePermissionMode::Default);
            }
            PlanSlider::Size => {
                settings.granularity =
                    serde_json::from_value(name.into()).map_err(|_| unknown())?;
            }
            PlanSlider::Parallel => {
                let workers: u8 = name.parse().map_err(|_| unknown())?;
                settings.max_workers = Some(workers);
                settings.worktree_policy = if workers == 1 {
                    WorktreePolicy::AutoWhenBusy
                } else {
                    WorktreePolicy::Isolated
                };
            }
        }
        Ok(())
    }
}

/// An orchestrator's suggestion to move one of a plan's sliders
/// (`Run::slider_suggestions`), open until the user applies or dismisses
/// it. A plan holds at most one per slider; a new one replaces it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SliderSuggestion {
    pub slider: PlanSlider,
    /// The suggested stop, by name (see [`PlanSlider::stops`]).
    pub to: String,
    /// One line: the evidence for the move.
    pub reason: String,
    /// Milliseconds since the epoch, as text.
    pub created_at: String,
    /// The suggesting orchestrator's agent ID.
    pub by: String,
}

/// Longest slider suggestion reason accepted, in characters.
pub const SLIDER_REASON_MAX_CHARS: usize = 400;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn autonomy_stops_parse_by_name() {
        for stop in AutonomyStop::ALL {
            assert_eq!(AutonomyStop::parse(stop.as_str()), Some(stop));
            assert_eq!(
                serde_json::to_value(stop).unwrap(),
                serde_json::json!(stop.as_str())
            );
        }
        assert_eq!(
            AutonomyStop::parse("Ask on changes"),
            Some(AutonomyStop::AskOnChanges)
        );
        assert_eq!(AutonomyStop::parse("yolo"), None);
    }

    #[test]
    fn slider_defaults_are_stored_by_stop_name() {
        let defaults = PlanSliderDefaults {
            testing: Some(PlanPreset::Release),
            autonomy: Some(AutonomyStop::BriefMe),
            size: Some(PlanningGranularity::Focused),
            parallel: Some(2),
        };
        let json = serde_json::to_value(defaults).unwrap();
        assert_eq!(
            json,
            serde_json::json!({"testing": "release", "autonomy": "brief-me", "size": "focused", "parallel": 2})
        );
        assert_eq!(
            serde_json::from_value::<PlanSliderDefaults>(json).unwrap(),
            defaults
        );
        assert_eq!(
            serde_json::to_value(PlanSliderDefaults::default()).unwrap(),
            serde_json::json!({})
        );
        assert!(PlanSliderDefaults::default().is_unset());
    }

    #[test]
    fn every_slider_stop_writes_its_plan_settings() {
        use crate::{TestingSettings, WorktreePolicy};
        let applied = |slider: PlanSlider, stop: &str| {
            let mut settings = PlanSettings {
                testing: PlanPreset::Careful.testing(),
                ..Default::default()
            };
            slider.apply(stop, &mut settings).unwrap();
            settings
        };
        for preset in PlanPreset::ALL {
            assert_eq!(
                applied(PlanSlider::Testing, preset.as_str()).testing,
                preset.testing()
            );
        }
        // Normal writes nothing: the plan layer is cleared.
        assert_eq!(
            applied(PlanSlider::Testing, "normal").testing,
            TestingSettings::default()
        );
        let autonomy = |stop| {
            let settings = applied(PlanSlider::Autonomy, stop);
            (
                settings.start_policy,
                settings.auto_accept_stages,
                settings.auto_accept_knowledge,
                settings.claude_skip_permissions,
                settings.claude_permission_mode,
            )
        };
        let (off, on) = (Some(false), Some(true));
        let (asks, own) = (Some(ClaudePermissionMode::Default), None);
        assert_eq!(
            autonomy("ask-first"),
            (StartPolicy::Manual, off, off, off, asks)
        );
        assert_eq!(
            autonomy("Ask on changes"),
            (StartPolicy::Auto, off, off, off, asks)
        );
        assert_eq!(autonomy("brief-me"), (StartPolicy::Auto, on, on, off, own));
        assert_eq!(autonomy("full-auto"), (StartPolicy::Auto, on, on, on, own));
        // Moving off an asking stop clears the pin again.
        let mut settings = PlanSettings::default();
        PlanSlider::Autonomy
            .apply("ask-first", &mut settings)
            .unwrap();
        PlanSlider::Autonomy
            .apply("brief-me", &mut settings)
            .unwrap();
        assert_eq!(settings.claude_permission_mode, None);
        for (stop, granularity) in [
            ("broad", PlanningGranularity::Broad),
            ("balanced", PlanningGranularity::Balanced),
            ("FOCUSED", PlanningGranularity::Focused),
        ] {
            assert_eq!(applied(PlanSlider::Size, stop).granularity, granularity);
        }
        for workers in 1..=PARALLEL_STOP_MAX {
            let settings = applied(PlanSlider::Parallel, &workers.to_string());
            assert_eq!(settings.max_workers, Some(workers));
            let policy = if workers == 1 {
                WorktreePolicy::AutoWhenBusy
            } else {
                WorktreePolicy::Isolated
            };
            assert_eq!(settings.worktree_policy, policy);
        }
        // Each stop the slider lists applies; others are refused by name.
        for slider in PlanSlider::ALL {
            assert_eq!(PlanSlider::parse(slider.as_str()), Some(slider));
            for stop in slider.stops() {
                applied(slider, stop);
            }
        }
        let error = PlanSlider::Parallel
            .apply("5", &mut PlanSettings::default())
            .unwrap_err();
        assert_eq!(error, "unknown parallel stop '5'; use 1, 2, 3, 4");
        assert!(PlanSlider::Size
            .apply("huge", &mut PlanSettings::default())
            .is_err());
        assert_eq!(PlanSlider::parse("speed"), None);
    }

    #[test]
    fn parallel_stops_stay_in_range() {
        for workers in 1..=PARALLEL_STOP_MAX {
            PlanSliderDefaults {
                parallel: Some(workers),
                ..Default::default()
            }
            .validate()
            .unwrap();
        }
        for workers in [0, PARALLEL_STOP_MAX + 1] {
            let error = PlanSliderDefaults {
                parallel: Some(workers),
                ..Default::default()
            }
            .validate()
            .unwrap_err();
            assert!(error.starts_with("parallel stop"), "{error}");
        }
    }
}
