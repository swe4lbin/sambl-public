//! `sambl plan handover`: the handover a stage's worker left at `worker
//! done --handover`, which the plan's orchestrator may trim or correct
//! before the next stage starts. Without a flag it prints it; `--set`,
//! `--file` or `--clear` replace it first.

use super::{fail, notes, rpc_result, take_flag, testing, Common};

/// What `plan handover` shows of `stage`: its latest finished attempt and
/// that attempt's handover (null when it left none).
pub(crate) fn handover_info(
    snapshot: &serde_json::Value,
    run_id: &str,
    stage: &str,
) -> Result<serde_json::Value, String> {
    let status = super::plan_status(snapshot, run_id, Some(stage))?;
    let row = &status["stages"][0];
    Ok(serde_json::json!({
        "run_id": run_id,
        "stage_id": stage,
        "title": row["title"],
        "attempt_id": row["handover_attempt"],
        "handover": row["handover"],
    }))
}

/// The text `plan handover` prints.
pub(crate) fn format_handover(info: &serde_json::Value) -> String {
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
    match info["handover"].as_str() {
        Some(handover) => format!(
            "Handover of {} \"{}\" (attempt {}; worker-reported, verify before relying on it):\n{}\n",
            text(&info["stage_id"]),
            text(&info["title"]),
            text(&info["attempt_id"]),
            handover.trim_end()
        ),
        None => format!(
            "{} \"{}\" has no handover.\n",
            text(&info["stage_id"]),
            text(&info["title"])
        ),
    }
}

pub(crate) fn cmd_plan_handover(common: &Common, rest: &[String], run_id: &str) -> ! {
    let stage = take_flag(rest, "--stage", true).unwrap_or_default();
    let requested =
        notes::requested_text(rest, "plan handover").unwrap_or_else(|error| fail(&error));
    if let Some(handover) = requested {
        if let Err(error) = sambl_wire::checked_handover(&handover) {
            fail(&error);
        }
        rpc_result(
            common,
            serde_json::json!({
                "kind": "plan-set-handover",
                "run_id": run_id,
                "stage_id": stage,
                "handover": handover,
                "by": testing::issuing_agent(),
            }),
        );
    }
    let snapshot = super::lean_snapshot(common, false);
    let info = handover_info(&snapshot, run_id, &stage).unwrap_or_else(|error| fail(&error));
    if common.json {
        println!("{info}");
    } else {
        print!("{}", format_handover(&info));
    }
    std::process::exit(0);
}
