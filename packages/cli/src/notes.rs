//! `sambl plan notes`: a plan's standing instructions for every worker.
//! Without a flag it prints them (a subplan's parent notes as their own
//! part); `--set`, `--file` or `--clear` replace them first.

use super::{fail, has_flag, rpc_result, take_flag, testing, Common};

/// The new notes the flags ask for: `Ok(None)` = read-only.
pub(crate) fn requested_notes(rest: &[String]) -> Result<Option<String>, String> {
    requested_text(rest, "plan notes")
}

/// The new text `--set`, `--file` or `--clear` (empty) of `verb` ask for:
/// `Ok(None)` = read-only.
pub(crate) fn requested_text(rest: &[String], verb: &str) -> Result<Option<String>, String> {
    let set = take_flag(rest, "--set", false);
    let file = take_flag(rest, "--file", false);
    let clear = has_flag(rest, "--clear");
    let given = [set.is_some(), file.is_some(), clear]
        .iter()
        .filter(|given| **given)
        .count();
    if given > 1 {
        return Err(format!("{verb} takes one of --set, --file or --clear"));
    }
    if (has_flag(rest, "--set") && set.is_none()) || (has_flag(rest, "--file") && file.is_none()) {
        return Err(format!("{verb} needs '--set <text>' or '--file <path>'"));
    }
    if let Some(path) = file {
        return std::fs::read_to_string(&path)
            .map(Some)
            .map_err(|error| format!("cannot read {path}: {error}"));
    }
    Ok(set.or(clear.then(String::new)))
}

/// `plan notes --json`: the plan's own notes and its parent's.
pub(crate) fn notes_info(snapshot: &serde_json::Value, run_id: &str) -> serde_json::Value {
    let runs = snapshot["runs"].as_array().cloned().unwrap_or_default();
    let find = |id: &str| runs.iter().find(|run| run["id"] == id).cloned();
    let run = find(run_id).unwrap_or_else(|| fail(&format!("unknown run {run_id}")));
    let parent = run["parent"]
        .as_str()
        .and_then(find)
        .map(|parent| {
            serde_json::json!({
                "run_id": parent["id"],
                "title": parent["title"],
                "notes": parent["notes"].as_str().unwrap_or_default(),
            })
        })
        .unwrap_or(serde_json::Value::Null);
    serde_json::json!({
        "run_id": run["id"],
        "title": run["title"],
        "notes": run["notes"].as_str().unwrap_or_default(),
        "parent": parent,
    })
}

/// The text `plan notes` prints.
pub(crate) fn format_notes(info: &serde_json::Value) -> String {
    let text = |value: &serde_json::Value| value.as_str().unwrap_or_default().to_string();
    let notes = text(&info["notes"]);
    let mut out = if notes.trim().is_empty() {
        format!("{} has no plan notes.\n", text(&info["run_id"]))
    } else {
        format!(
            "Plan notes of {}:\n{}\n",
            text(&info["run_id"]),
            notes.trim_end()
        )
    };
    let parent = &info["parent"];
    let parent_notes = text(&parent["notes"]);
    if !parent_notes.trim().is_empty() {
        out.push_str(&format!(
            "From parent plan '{}' ({}):\n{}\n",
            text(&parent["title"]),
            text(&parent["run_id"]),
            parent_notes.trim_end()
        ));
    }
    out
}

pub(crate) fn cmd_plan_notes(common: &Common, rest: &[String], run_id: &str) -> ! {
    let requested = requested_notes(rest).unwrap_or_else(|error| fail(&error));
    if let Some(notes) = requested {
        rpc_result(
            common,
            serde_json::json!({
                "kind": "run-set-notes",
                "run_id": run_id,
                "notes": notes,
                "by": testing::issuing_agent(),
            }),
        );
    }
    let snapshot = super::lean_snapshot(common, false);
    let info = notes_info(&snapshot, run_id);
    if common.json {
        println!("{info}");
    } else {
        print!("{}", format_notes(&info));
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
    fn notes_flags_pick_one_source() {
        assert_eq!(requested_notes(&args(&["notes", "--json"])), Ok(None));
        assert_eq!(
            requested_notes(&args(&["notes", "--set", "Do not edit x"])),
            Ok(Some("Do not edit x".into()))
        );
        assert_eq!(
            requested_notes(&args(&["notes", "--clear"])),
            Ok(Some(String::new()))
        );
        assert!(requested_notes(&args(&["notes", "--set", "a", "--clear"])).is_err());
        assert!(requested_notes(&args(&["notes", "--set"])).is_err());
        assert!(
            requested_notes(&args(&["notes", "--file", "no/such/file.md"]))
                .unwrap_err()
                .contains("cannot read no/such/file.md")
        );
    }

    #[test]
    fn notes_print_the_parent_part_separately() {
        let snapshot = serde_json::json!({"runs": [
            {"id": "run-1", "title": "parent", "notes": "Never touch :4499."},
            {"id": "run-2", "title": "child", "parent": "run-1"},
        ]});
        let info = notes_info(&snapshot, "run-2");
        assert_eq!(info["notes"], "");
        assert_eq!(info["parent"]["notes"], "Never touch :4499.");
        assert_eq!(
            format_notes(&info),
            "run-2 has no plan notes.\nFrom parent plan 'parent' (run-1):\nNever touch :4499.\n"
        );
        let info = notes_info(&snapshot, "run-1");
        assert!(info["parent"].is_null());
        assert_eq!(
            format_notes(&info),
            "Plan notes of run-1:\nNever touch :4499.\n"
        );
    }
}
