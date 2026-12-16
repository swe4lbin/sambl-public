//! Testing levels on the CLI: the testing flags of `sambl settings`,
//! `sambl workspace testing` and `sambl plan testing`, and the effective
//! values with their sources (built-in -> settings -> workspace -> plan).

use super::{fail, has_flag, rpc_result, run_workspace_id, take_flag, workspace_target, Common};
use sambl_wire::{
    resolve_testing, EffectiveTesting, FinalVerificationMode, FinalVerificationScope,
    FinalVerificationWhen, RealAgentChecks, Sourced, TestLevel, TestingSettings, TestingSource,
};

/// Flags that set one testing value; each also takes `inherit` (unset:
/// follow the layer above).
pub(crate) const TESTING_FLAGS: [&str; 15] = [
    "--test-level",
    "--min-test-level",
    "--max-test-level",
    "--final-verification",
    "--final-verification-when",
    "--final-verification-scope",
    "--real-agent-checks",
    "--budget-hotfix",
    "--budget-change-only",
    "--budget-affected",
    "--budget-full",
    "--budget-final",
    "--over-budget-multiple",
    "--no-output-minutes",
    "--command-limit-minutes",
];

/// Usage text of the testing flags.
pub(crate) const TESTING_FLAGS_USAGE: &str = "[--test-level <l>] [--min-test-level <l>] [--max-test-level <l>] [--final-verification none|full-suites|full-suites-e2e] [--final-verification-when before-landing|after-landing] [--final-verification-scope incremental|full] [--real-agent-checks never|final-only|every-stage] [--budget-hotfix|--budget-change-only|--budget-affected|--budget-full|--budget-final <minutes>] [--over-budget-multiple <n>] [--no-output-minutes <minutes, 0 = off>] [--command-limit-minutes <minutes, 0 = off>]";

fn choice<T>(
    flag: &str,
    value: &str,
    parse: fn(&str) -> Option<T>,
    allowed: &str,
) -> Result<Option<T>, String> {
    if value.eq_ignore_ascii_case("inherit") {
        return Ok(None);
    }
    parse(value)
        .map(Some)
        .ok_or_else(|| format!("bad {flag} '{value}'; use {allowed} or inherit"))
}

fn level(flag: &str, value: &str) -> Result<Option<TestLevel>, String> {
    choice(
        flag,
        value,
        TestLevel::parse,
        "hotfix, change-only, affected, full",
    )
}

/// `sambl plan add` help on choosing a stage's testing level.
pub(crate) const TEST_LEVEL_HELP: &str = "    Testing levels, least to most: hotfix = build/type-check the changed packages plus ONE test that reproduces the bug (no fmt, lint or e2e); change-only = build, fmt, lint, new tests and the existing tests of the touched modules; affected = change-only plus the full suites of the changed packages; full = all suites plus the stage's e2e checks. Without --test-level a stage runs at the plan's default (`sambl plan testing --run <id>` shows it and the plan's min and max level). Give every level a one-line --test-reason. Raise it for process launching, persistence and migrations, landing/merge and security; lower it for docs-only or copy-only changes. From a Sambl pane ($SAMBL_AGENT_ID set) a level outside the plan's min..max is refused: ask the user, who may set any level.";

/// `--test-level` of `plan add|edit`, checked: the level's wire name, and
/// whether it is `default` (edit only: back to the plan's default).
pub(crate) fn stage_test_level(rest: &[String], edit: bool) -> (Option<String>, bool) {
    let Some(value) = take_flag(rest, "--test-level", false) else {
        if has_flag(rest, "--test-level") {
            fail("needs '--test-level <level>'");
        }
        return (None, false);
    };
    if edit && value.trim().eq_ignore_ascii_case("default") {
        return (None, true);
    }
    match TestLevel::parse(&value) {
        Some(level) => (Some(level.as_str().to_string()), false),
        None => fail(&format!(
            "bad --test-level '{value}'; use hotfix, change-only, affected or full{}",
            if edit { ", or default" } else { "" }
        )),
    }
}

/// The agent a command comes from (`$SAMBL_AGENT_ID`, set in Sambl panes);
/// `None` = the user.
pub(crate) fn issuing_agent() -> Option<String> {
    std::env::var("SAMBL_AGENT_ID")
        .ok()
        .filter(|agent| !agent.trim().is_empty())
}

fn minutes(flag: &str, value: &str) -> Result<Option<u32>, String> {
    choice(flag, value, |text| text.parse().ok(), "a number of minutes")
}

/// Apply the testing flags in `rest` to one layer. `Ok(true)` when any was
/// given. Only the syntax is checked here; `TestingSettings::validate`
/// checks the result.
pub(crate) fn apply_testing_flags(
    rest: &[String],
    testing: &mut TestingSettings,
) -> Result<bool, String> {
    let mut changed = false;
    for flag in TESTING_FLAGS {
        let Some(value) = take_flag(rest, flag, false) else {
            if has_flag(rest, flag) {
                return Err(format!("needs '{flag} <value>'"));
            }
            continue;
        };
        changed = true;
        let value = value.trim();
        match flag {
            "--test-level" => testing.test_level = level(flag, value)?,
            "--min-test-level" => testing.min_test_level = level(flag, value)?,
            "--max-test-level" => testing.max_test_level = level(flag, value)?,
            "--final-verification" => {
                testing.final_verification.mode = choice(
                    flag,
                    value,
                    FinalVerificationMode::parse,
                    "none, full-suites, full-suites-e2e",
                )?
            }
            "--final-verification-when" => {
                testing.final_verification.when = choice(
                    flag,
                    value,
                    FinalVerificationWhen::parse,
                    "before-landing, after-landing",
                )?
            }
            "--final-verification-scope" => {
                testing.final_verification.scope = choice(
                    flag,
                    value,
                    FinalVerificationScope::parse,
                    "incremental, full",
                )?
            }
            "--real-agent-checks" => {
                testing.real_agent_checks = choice(
                    flag,
                    value,
                    RealAgentChecks::parse,
                    "never, final-only, every-stage",
                )?
            }
            "--budget-hotfix" => testing.budgets.hotfix = minutes(flag, value)?,
            "--budget-change-only" => testing.budgets.change_only = minutes(flag, value)?,
            "--budget-affected" => testing.budgets.affected = minutes(flag, value)?,
            "--budget-full" => testing.budgets.full = minutes(flag, value)?,
            "--budget-final" => testing.budgets.final_verification = minutes(flag, value)?,
            "--over-budget-multiple" => {
                testing.over_budget_multiple =
                    choice(flag, value, |text| text.parse().ok(), "a whole number")?
            }
            "--no-output-minutes" => testing.no_output_minutes = minutes(flag, value)?,
            "--command-limit-minutes" => testing.command_limit_minutes = minutes(flag, value)?,
            _ => unreachable!("every testing flag is handled"),
        }
    }
    Ok(changed)
}

/// A stored testing layer; missing (older daemons, unset) = all unset.
fn layer(value: &serde_json::Value) -> TestingSettings {
    if value.is_null() {
        return TestingSettings::default();
    }
    serde_json::from_value(value.clone())
        .unwrap_or_else(|error| fail(&format!("unreadable testing settings: {error}")))
}

fn workspace_layer(snapshot: &serde_json::Value, workspace_id: &str) -> TestingSettings {
    snapshot["workspace_settings"]
        .as_array()
        .and_then(|all| all.iter().find(|s| s["workspace_id"] == workspace_id))
        .map(|settings| layer(&settings["testing"]))
        .unwrap_or_default()
}

/// Apply the flags to `testing` and validate it; `false` when no flag was
/// given.
fn changed_layer(rest: &[String], testing: &mut TestingSettings, name: &str) -> bool {
    let changed = apply_testing_flags(rest, testing).unwrap_or_else(|error| fail(&error));
    if changed {
        if let Err(error) = testing.validate() {
            fail(&format!("{name} testing settings: {error}"));
        }
    }
    changed
}

/// `sambl settings` testing flags: the global layer inside the settings
/// record `settings-set` replaces. `true` when a flag changed it.
pub(crate) fn apply_global_testing(rest: &[String], settings: &mut serde_json::Value) -> bool {
    let mut testing = layer(&settings["testing"]);
    if !changed_layer(rest, &mut testing, "global") {
        return false;
    }
    settings["testing"] = serde_json::to_value(testing).unwrap();
    true
}

/// The global layer resolved over the built-in defaults.
pub(crate) fn global_effective(settings: &serde_json::Value) -> EffectiveTesting {
    resolve_testing(&[(TestingSource::Settings, &layer(&settings["testing"]))])
}

/// `workspace testing --json`: the workspace layer and its effective values
/// (built-in -> settings -> workspace).
pub(crate) fn workspace_testing_info(
    snapshot: &serde_json::Value,
    workspace_id: &str,
) -> serde_json::Value {
    let global = layer(&snapshot["settings"]["testing"]);
    let workspace = workspace_layer(snapshot, workspace_id);
    let effective = resolve_testing(&[
        (TestingSource::Settings, &global),
        (TestingSource::Workspace, &workspace),
    ]);
    serde_json::json!({
        "workspace_id": workspace_id,
        "testing": workspace,
        "effective": effective,
    })
}

/// `plan testing --json`: the plan layer and its effective values
/// (built-in -> settings -> workspace -> plan).
pub(crate) fn plan_testing_info(
    snapshot: &serde_json::Value,
    run: &serde_json::Value,
) -> serde_json::Value {
    let workspace_id = run_workspace_id(run);
    let global = layer(&snapshot["settings"]["testing"]);
    let workspace = workspace_layer(snapshot, &workspace_id);
    let plan = layer(&run["settings"]["testing"]);
    let effective = resolve_testing(&[
        (TestingSource::Settings, &global),
        (TestingSource::Workspace, &workspace),
        (TestingSource::Plan, &plan),
    ]);
    serde_json::json!({
        "run_id": run["id"],
        "workspace_id": workspace_id,
        "testing": plan,
        "effective": effective,
    })
}

/// One line per effective value: `test_level: change-only (built-in)`.
pub(crate) fn format_effective_testing(effective: &EffectiveTesting) -> String {
    fn line(key: &str, value: impl std::fmt::Display, source: TestingSource) -> String {
        format!("{key}: {value} ({})\n", source.as_str())
    }
    let named = |key, sourced: Sourced<&'static str>| line(key, sourced.value, sourced.source);
    let map = |sourced: Sourced<TestLevel>| Sourced {
        value: sourced.value.as_str(),
        source: sourced.source,
    };
    let minutes =
        |key, sourced: Sourced<u32>| line(key, format!("{} min", sourced.value), sourced.source);
    let mut out = String::new();
    out.push_str(&named("test_level", map(effective.test_level)));
    out.push_str(&named("min_test_level", map(effective.min_test_level)));
    out.push_str(&named("max_test_level", map(effective.max_test_level)));
    out.push_str(&line(
        "final_verification",
        effective.final_verification_mode.value.as_str(),
        effective.final_verification_mode.source,
    ));
    out.push_str(&line(
        "final_verification_when",
        effective.final_verification_when.value.as_str(),
        effective.final_verification_when.source,
    ));
    out.push_str(&line(
        "final_verification_scope",
        effective.final_verification_scope.value.as_str(),
        effective.final_verification_scope.source,
    ));
    out.push_str(&line(
        "real_agent_checks",
        effective.real_agent_checks.value.as_str(),
        effective.real_agent_checks.source,
    ));
    let budgets = &effective.budgets;
    out.push_str(&minutes("budget_hotfix", budgets.hotfix));
    out.push_str(&minutes("budget_change_only", budgets.change_only));
    out.push_str(&minutes("budget_affected", budgets.affected));
    out.push_str(&minutes("budget_full", budgets.full));
    out.push_str(&minutes("budget_final", budgets.final_verification));
    out.push_str(&line(
        "over_budget_multiple",
        format!("{}x", effective.over_budget_multiple.value),
        effective.over_budget_multiple.source,
    ));
    let limit = |key, sourced: Sourced<u32>| match sourced.value {
        0 => line(key, "off", sourced.source),
        _ => minutes(key, sourced),
    };
    out.push_str(&limit("no_output_minutes", effective.no_output_minutes));
    out.push_str(&limit(
        "command_limit_minutes",
        effective.command_limit_minutes,
    ));
    out
}

fn effective_of(info: &serde_json::Value) -> EffectiveTesting {
    serde_json::from_value(info["effective"].clone()).expect("effective testing values")
}

/// `sambl workspace testing`: show the workspace layer's effective values,
/// or change the layer (`workspace-set-testing`).
pub(crate) fn cmd_workspace_testing(common: &Common, rest: &[String]) -> ! {
    let mut snapshot = super::lean_snapshot(common, false);
    let workspace_id = workspace_target(rest, &snapshot);
    let mut testing = workspace_layer(&snapshot, &workspace_id);
    if changed_layer(rest, &mut testing, "workspace") {
        rpc_result(
            common,
            serde_json::json!({
                "kind": "workspace-set-testing",
                "workspace_id": workspace_id,
                "testing": testing,
            }),
        );
        snapshot = super::lean_snapshot(common, false);
    }
    let info = workspace_testing_info(&snapshot, &workspace_id);
    if common.json {
        println!("{info}");
    } else {
        print!(
            "{workspace_id}\n{}",
            format_effective_testing(&effective_of(&info))
        );
    }
    std::process::exit(0);
}

/// `sambl plan testing`: the plan's effective testing values and where each
/// comes from; testing flags change the plan layer first
/// (`run-set-settings` with every other value kept).
pub(crate) fn cmd_plan_testing(common: &Common, rest: &[String], run_id: &str) -> ! {
    let find_run = |snapshot: &serde_json::Value| -> serde_json::Value {
        snapshot["runs"]
            .as_array()
            .and_then(|runs| runs.iter().find(|run| run["id"] == run_id))
            .cloned()
            .unwrap_or_else(|| fail(&format!("unknown run {run_id}")))
    };
    let mut snapshot = super::lean_snapshot(common, false);
    let mut settings = find_run(&snapshot)["settings"].clone();
    if !settings.is_object() {
        fail(&format!("run {run_id} has no settings"));
    }
    let mut testing = layer(&settings["testing"]);
    if changed_layer(rest, &mut testing, "plan") {
        settings["testing"] = serde_json::to_value(testing).unwrap();
        rpc_result(
            common,
            serde_json::json!({"kind": "run-set-settings", "run_id": run_id, "settings": settings}),
        );
        snapshot = super::lean_snapshot(common, false);
    }
    let info = plan_testing_info(&snapshot, &find_run(&snapshot));
    if common.json {
        println!("{info}");
    } else {
        print!(
            "{run_id} (workspace {})\n{}",
            info["workspace_id"].as_str().unwrap_or_default(),
            format_effective_testing(&effective_of(&info))
        );
    }
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_wire::{FinalVerification, TestBudgets};

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn testing_flags_set_and_inherit_clears() {
        let mut testing = TestingSettings::default();
        assert!(!apply_testing_flags(&args(&["--json"]), &mut testing).unwrap());
        let given = args(&[
            "--test-level",
            "hotfix",
            "--max-test-level",
            "hotfix",
            "--final-verification",
            "full-suites",
            "--final-verification-when",
            "after-landing",
            "--final-verification-scope",
            "full",
            "--real-agent-checks",
            "never",
            "--budget-hotfix",
            "5",
            "--budget-final",
            "90",
            "--no-output-minutes",
            "45",
            "--command-limit-minutes",
            "0",
        ]);
        assert!(apply_testing_flags(&given, &mut testing).unwrap());
        assert_eq!(
            testing,
            TestingSettings {
                test_level: Some(TestLevel::Hotfix),
                min_test_level: None,
                max_test_level: Some(TestLevel::Hotfix),
                final_verification: FinalVerification {
                    mode: Some(FinalVerificationMode::FullSuites),
                    when: Some(FinalVerificationWhen::AfterLanding),
                    scope: Some(FinalVerificationScope::Full),
                },
                real_agent_checks: Some(RealAgentChecks::Never),
                budgets: TestBudgets {
                    hotfix: Some(5),
                    final_verification: Some(90),
                    ..Default::default()
                },
                over_budget_multiple: None,
                no_output_minutes: Some(45),
                command_limit_minutes: Some(0),
            }
        );
        assert!(testing.validate().is_ok());
        let cleared = args(&["--max-test-level", "inherit", "--budget-final", "inherit"]);
        apply_testing_flags(&cleared, &mut testing).unwrap();
        assert_eq!(testing.max_test_level, None);
        assert_eq!(testing.budgets.final_verification, None);
        assert_eq!(testing.test_level, Some(TestLevel::Hotfix));
        apply_testing_flags(&args(&["--no-output-minutes", "inherit"]), &mut testing).unwrap();
        assert_eq!(testing.no_output_minutes, None);
        assert_eq!(testing.command_limit_minutes, Some(0));
        assert!(
            apply_testing_flags(&args(&["--command-limit-minutes", "1h"]), &mut testing)
                .unwrap_err()
                .contains("a number of minutes")
        );

        assert_eq!(
            apply_testing_flags(&args(&["--test-level", "medium"]), &mut testing).unwrap_err(),
            "bad --test-level 'medium'; use hotfix, change-only, affected, full or inherit"
        );
        assert!(
            apply_testing_flags(&args(&["--budget-full", "soon"]), &mut testing)
                .unwrap_err()
                .contains("a number of minutes")
        );
        assert_eq!(
            apply_testing_flags(&args(&["--real-agent-checks"]), &mut testing).unwrap_err(),
            "needs '--real-agent-checks <value>'"
        );
    }

    #[test]
    fn plan_testing_shows_each_value_with_its_source() {
        let mut snapshot = serde_json::json!({
            "settings": {"testing": {"test_level": "hotfix", "budgets": {"full": 45}}},
            "workspace_settings": [
                {"workspace_id": "root:c:/w", "testing": {"test_level": "affected", "real_agent_checks": "never"}}
            ],
            "runs": [
                {"id": "run-1", "root": "C:\\w", "settings": {"granularity": "balanced"}},
            ],
        });
        let info = plan_testing_info(&snapshot, &snapshot["runs"][0]);
        assert_eq!(info["workspace_id"], "root:c:/w");
        assert_eq!(info["testing"], serde_json::json!({}));
        assert_eq!(
            info["effective"]["test_level"],
            serde_json::json!({"value": "affected", "source": "workspace"})
        );
        assert_eq!(
            format_effective_testing(&effective_of(&info)),
            "test_level: affected (workspace)\n\
             min_test_level: hotfix (built-in)\n\
             max_test_level: full (built-in)\n\
             final_verification: full-suites-e2e (built-in)\n\
             final_verification_when: before-landing (built-in)\n\
             final_verification_scope: incremental (built-in)\n\
             real_agent_checks: never (workspace)\n\
             budget_hotfix: 5 min (built-in)\n\
             budget_change_only: 15 min (built-in)\n\
             budget_affected: 30 min (built-in)\n\
             budget_full: 45 min (settings)\n\
             budget_final: 120 min (built-in)\n\
             over_budget_multiple: 3x (built-in)\n\
             no_output_minutes: 20 min (built-in)\n\
             command_limit_minutes: off (built-in)\n"
        );

        // The plan layer, set through the same flags, wins.
        let mut plan = TestingSettings::default();
        apply_testing_flags(&args(&["--test-level", "full"]), &mut plan).unwrap();
        snapshot["runs"][0]["settings"]["testing"] = serde_json::to_value(plan).unwrap();
        let info = plan_testing_info(&snapshot, &snapshot["runs"][0]);
        assert_eq!(info["testing"], serde_json::json!({"test_level": "full"}));
        assert_eq!(
            info["effective"]["test_level"],
            serde_json::json!({"value": "full", "source": "plan"})
        );

        // The workspace view stops at the workspace layer.
        let info = workspace_testing_info(&snapshot, "root:c:/w");
        assert_eq!(info["effective"]["test_level"]["source"], "workspace");
        let info = workspace_testing_info(&snapshot, "root:c:/other");
        assert_eq!(
            info["effective"]["test_level"],
            serde_json::json!({"value": "hotfix", "source": "settings"})
        );
    }

    #[test]
    fn global_testing_flags_keep_the_other_settings() {
        let mut settings = serde_json::json!({"default_cli": "claude", "auto_accept_stages": true});
        assert!(!apply_global_testing(&args(&[]), &mut settings));
        assert!(settings.get("testing").is_none());
        assert_eq!(
            global_effective(&settings).test_level.source,
            TestingSource::BuiltIn
        );
        assert!(apply_global_testing(
            &args(&["--min-test-level", "affected"]),
            &mut settings
        ));
        assert_eq!(settings["default_cli"], "claude");
        assert_eq!(
            settings["testing"],
            serde_json::json!({"min_test_level": "affected"})
        );
        let effective = global_effective(&settings);
        // The built-in change-only level is lifted to the floor.
        assert_eq!(effective.test_level.value, TestLevel::Affected);
        assert_eq!(effective.test_level.source, TestingSource::Settings);
    }
}
