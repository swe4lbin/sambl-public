//! `sambl workspace sliders`: where a workspace's new plans start their four
//! sliders (Testing, Autonomy, Step size, Parallel). Only starting
//! positions: nothing is written into plans. Stops are named as in
//! `sambl_wire::PlanSliderDefaults`; `none` unsets a slider (it then starts
//! where the settings a new plan inherits put it).
//!
//! `sambl plan suggest`: the orchestrator suggests moving one of a plan's
//! sliders; the user applies (`--apply`, writes the stop's plan settings)
//! or dismisses (`--dismiss`) it. Without a flag it prints the open ones.

use super::{fail, has_flag, rpc_result, take_flag, testing, workspace_target, Common};
use sambl_wire::{AutonomyStop, PlanPreset, PlanSlider, PlanningGranularity, PARALLEL_STOP_MAX};

/// The sliders: flag, `PlanSliderDefaults` key, and their stops in slider
/// order.
const SLIDERS: [(&str, &str, &[&str]); 4] = [
    (
        "--testing",
        "testing",
        &["hotfix", "normal", "careful", "release"],
    ),
    (
        "--autonomy",
        "autonomy",
        &["ask-first", "ask-on-changes", "brief-me", "full-auto"],
    ),
    ("--size", "size", &["broad", "balanced", "focused"]),
    ("--parallel", "parallel", &["1", "2", "3", "4"]),
];

/// Usage of the slider flags.
pub(crate) const SLIDER_FLAGS_USAGE: &str = "[--testing hotfix|normal|careful|release] [--autonomy ask-first|ask-on-changes|brief-me|full-auto] [--size broad|balanced|focused] [--parallel 1|2|3|4]";

/// The stored value of one slider flag, `Null` for `none`; refuses an
/// unknown stop.
fn stop_value(flag: &str, key: &str, stops: &[&str], text: &str) -> serde_json::Value {
    let text = text.trim();
    if text.eq_ignore_ascii_case("none") {
        return serde_json::Value::Null;
    }
    let value = match key {
        "testing" => PlanPreset::parse(text).map(|stop| stop.as_str().into()),
        "autonomy" => AutonomyStop::parse(text).map(|stop| stop.as_str().into()),
        "size" => serde_json::from_value::<PlanningGranularity>(text.to_ascii_lowercase().into())
            .ok()
            .map(|stop| serde_json::to_value(stop).unwrap()),
        _ => text
            .parse::<u8>()
            .ok()
            .filter(|workers| (1..=PARALLEL_STOP_MAX).contains(workers))
            .map(Into::into),
    };
    value.unwrap_or_else(|| {
        fail(&format!(
            "unknown {flag} '{text}'; use {} or none",
            stops.join(", ")
        ))
    })
}

/// The workspace's stored defaults (`{}` when none).
fn stored(snapshot: &serde_json::Value, workspace_id: &str) -> serde_json::Value {
    snapshot["workspace_settings"]
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|settings| settings["workspace_id"] == workspace_id)
        })
        .map(|settings| settings["plan_slider_defaults"].clone())
        .filter(serde_json::Value::is_object)
        .unwrap_or_else(|| serde_json::json!({}))
}

/// `defaults` with the slider flags in `rest` applied; `None` when no flag
/// is given.
fn changed_defaults(rest: &[String], defaults: &serde_json::Value) -> Option<serde_json::Value> {
    let mut changed = None;
    for (flag, key, stops) in SLIDERS {
        let Some(text) = take_flag(rest, flag, false) else {
            continue;
        };
        let value = stop_value(flag, key, stops, &text);
        let next = changed.get_or_insert_with(|| defaults.clone());
        let object = next.as_object_mut().expect("defaults are an object");
        if value.is_null() {
            object.remove(key);
        } else {
            object.insert(key.to_string(), value);
        }
    }
    changed
}

fn format_sliders(workspace_id: &str, defaults: &serde_json::Value) -> String {
    let mut out = format!("{workspace_id}\n");
    for (_, key, _) in SLIDERS {
        let value = &defaults[key];
        let shown = match value {
            serde_json::Value::String(text) => text.clone(),
            serde_json::Value::Number(number) => number.to_string(),
            _ => "none (from the settings a new plan inherits)".to_string(),
        };
        out.push_str(&format!("{key}: {shown}\n"));
    }
    out
}

/// `sambl workspace sliders`: show the workspace's slider defaults, or
/// change them (`workspace-set-plan-slider-defaults` with the others kept).
pub(crate) fn cmd_workspace_sliders(common: &Common, rest: &[String]) -> ! {
    let mut snapshot = super::lean_snapshot(common, false);
    let workspace_id = workspace_target(rest, &snapshot);
    if let Some(defaults) = changed_defaults(rest, &stored(&snapshot, &workspace_id)) {
        rpc_result(
            common,
            serde_json::json!({
                "kind": "workspace-set-plan-slider-defaults",
                "workspace_id": workspace_id,
                "defaults": defaults,
            }),
        );
        snapshot = super::lean_snapshot(common, false);
    }
    let defaults = stored(&snapshot, &workspace_id);
    if common.json {
        let value = if defaults
            .as_object()
            .is_some_and(|object| !object.is_empty())
        {
            defaults
        } else {
            serde_json::Value::Null
        };
        println!(
            "{}",
            serde_json::json!({"workspace_id": workspace_id, "plan_slider_defaults": value})
        );
    } else {
        print!("{}", format_sliders(&workspace_id, &defaults));
    }
    std::process::exit(0);
}

/// Usage of `sambl plan suggest`.
pub(crate) const SUGGEST_USAGE: &str = "sambl plan suggest --run <id> [--slider testing|autonomy|size|parallel --to <stop> --reason '<one line>' | --apply <slider> | --dismiss <slider>] [--json] [common]";

fn slider_flag(flag: &str, text: &str) -> PlanSlider {
    PlanSlider::parse(text).unwrap_or_else(|| {
        fail(&format!(
            "unknown {flag} '{}'; use testing, autonomy, size or parallel",
            text.trim()
        ))
    })
}

/// The command the `plan suggest` flags ask for; `None` = read-only.
pub(crate) fn suggest_params(
    rest: &[String],
    run_id: &str,
    by: Option<String>,
) -> Option<serde_json::Value> {
    let resolve = [("--apply", true), ("--dismiss", false)]
        .into_iter()
        .filter(|(flag, _)| has_flag(rest, flag))
        .collect::<Vec<_>>();
    let suggest = has_flag(rest, "--slider");
    if resolve.len() + usize::from(suggest) > 1 {
        fail("plan suggest takes one of --slider, --apply or --dismiss");
    }
    if let Some((flag, apply)) = resolve.first() {
        let text = take_flag(rest, flag, true).unwrap_or_default();
        return Some(serde_json::json!({
            "kind": "run-resolve-slider-suggestion",
            "run_id": run_id,
            "slider": slider_flag(flag, &text),
            "apply": apply,
            "by": by,
        }));
    }
    if !suggest {
        return None;
    }
    let slider = slider_flag(
        "--slider",
        &take_flag(rest, "--slider", true).unwrap_or_default(),
    );
    Some(serde_json::json!({
        "kind": "run-suggest-slider",
        "run_id": run_id,
        "slider": slider,
        "to": take_flag(rest, "--to", true),
        "reason": take_flag(rest, "--reason", true),
        "by": by,
    }))
}

/// The plan's open suggestions from a snapshot (`[]` for an older daemon).
fn open_suggestions(snapshot: &serde_json::Value, run_id: &str) -> serde_json::Value {
    let run = snapshot["runs"]
        .as_array()
        .and_then(|runs| runs.iter().find(|run| run["id"] == run_id))
        .unwrap_or_else(|| fail(&format!("unknown run {run_id}")));
    match &run["slider_suggestions"] {
        serde_json::Value::Array(list) => serde_json::Value::Array(list.clone()),
        _ => serde_json::json!([]),
    }
}

fn format_suggestions(run_id: &str, open: &serde_json::Value) -> String {
    let list = open.as_array().cloned().unwrap_or_default();
    if list.is_empty() {
        return format!("{run_id} has no open slider suggestions.\n");
    }
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
    let mut out = format!("Open slider suggestions of {run_id}:\n");
    for open in list {
        out.push_str(&format!(
            "{} -> {} (by {}): {}\n",
            text(&open["slider"]),
            text(&open["to"]),
            text(&open["by"]),
            text(&open["reason"]),
        ));
    }
    out
}

/// `sambl plan suggest`: suggest, apply or dismiss, then print the plan's
/// open suggestions.
pub(crate) fn cmd_plan_suggest(common: &Common, rest: &[String], run_id: &str) -> ! {
    if let Some(params) = suggest_params(rest, run_id, testing::issuing_agent()) {
        rpc_result(common, params);
    }
    let snapshot = super::lean_snapshot(common, false);
    let open = open_suggestions(&snapshot, run_id);
    if common.json {
        println!(
            "{}",
            serde_json::json!({"run_id": run_id, "slider_suggestions": open})
        );
    } else {
        print!("{}", format_suggestions(run_id, &open));
    }
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn slider_flags_merge_into_the_stored_defaults() {
        let stored = serde_json::json!({"testing": "careful", "parallel": 2});
        assert_eq!(changed_defaults(&args(&["--json"]), &stored), None);
        let changed = changed_defaults(
            &args(&[
                "--autonomy",
                "Brief-Me",
                "--parallel",
                "none",
                "--size",
                "FOCUSED",
            ]),
            &stored,
        )
        .unwrap();
        assert_eq!(
            changed,
            serde_json::json!({"testing": "careful", "autonomy": "brief-me", "size": "focused"})
        );
        // The result deserializes as the wire type.
        let typed: sambl_wire::PlanSliderDefaults = serde_json::from_value(changed).unwrap();
        assert_eq!(typed.autonomy, Some(AutonomyStop::BriefMe));
        let release = changed_defaults(&args(&["--testing", "release"]), &stored).unwrap();
        assert_eq!(release["testing"], "release");
    }

    #[test]
    fn every_listed_stop_parses() {
        for (flag, key, stops) in SLIDERS {
            for stop in stops {
                let value = stop_value(flag, key, stops, stop);
                assert!(!value.is_null(), "{flag} {stop}");
            }
        }
        assert_eq!(
            stop_value("--parallel", "parallel", &[], "3"),
            serde_json::json!(3)
        );
    }

    #[test]
    fn suggest_flags_pick_one_command() {
        assert_eq!(
            suggest_params(&args(&["suggest", "--json"]), "run-1", None),
            None
        );
        let suggested = suggest_params(
            &args(&[
                "suggest",
                "--slider",
                "Testing",
                "--to",
                "careful",
                "--reason",
                "risky path",
            ]),
            "run-1",
            Some("agent-1".into()),
        )
        .unwrap();
        assert_eq!(
            suggested,
            serde_json::json!({
                "kind": "run-suggest-slider", "run_id": "run-1", "slider": "testing",
                "to": "careful", "reason": "risky path", "by": "agent-1",
            })
        );
        // It deserializes as the wire command.
        let command: sambl_wire::Command = serde_json::from_value(suggested).unwrap();
        assert!(matches!(
            command,
            sambl_wire::Command::RunSuggestSlider {
                slider: PlanSlider::Testing,
                ..
            }
        ));
        for (flag, apply) in [("--apply", true), ("--dismiss", false)] {
            let params = suggest_params(&args(&["suggest", flag, "size"]), "run-1", None).unwrap();
            assert_eq!(
                params,
                serde_json::json!({
                    "kind": "run-resolve-slider-suggestion", "run_id": "run-1",
                    "slider": "size", "apply": apply, "by": null,
                })
            );
            let _: sambl_wire::Command = serde_json::from_value(params).unwrap();
        }
    }

    #[test]
    fn open_suggestions_print_one_line_each() {
        let snapshot = serde_json::json!({"runs": [
            {"id": "run-1", "slider_suggestions": [
                {"slider": "parallel", "to": "1", "reason": "steps share one file",
                 "created_at": "1", "by": "agent-o"},
            ]},
            {"id": "run-2"},
        ]});
        assert_eq!(
            format_suggestions("run-1", &open_suggestions(&snapshot, "run-1")),
            "Open slider suggestions of run-1:\nparallel -> 1 (by agent-o): steps share one file\n"
        );
        // An older daemon's run has no field.
        assert_eq!(open_suggestions(&snapshot, "run-2"), serde_json::json!([]));
        assert_eq!(
            format_suggestions("run-2", &serde_json::json!([])),
            "run-2 has no open slider suggestions.\n"
        );
    }

    #[test]
    fn sliders_print_one_line_each() {
        assert_eq!(
            format_sliders(
                "root:c:/w",
                &serde_json::json!({"testing": "release", "parallel": 1})
            ),
            "root:c:/w\ntesting: release\nautonomy: none (from the settings a new plan inherits)\nsize: none (from the settings a new plan inherits)\nparallel: 1\n"
        );
    }
}
