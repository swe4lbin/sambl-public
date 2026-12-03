//! `sambl plan fork`: copy a plan in its current state into a new plan that
//! goes on separately (`run-fork`). Prints the new run ID like `plan create`.

use super::{fail, has_flag, rpc_result, take_flag, testing, Common};

pub(crate) const FORK_USAGE: &str =
    "sambl plan fork --run <source run ID> [--title <t>] [--done-only] [--json] [common]";

/// What `sambl plan fork --help` prints.
pub(crate) const FORK_HELP: &str = "\
Copy a plan in its current state into a new plan, so the two go on separately. The source plan does not change.

  --run <id>     the plan to fork (required)
  --title <t>    the new plan's title (default: \"<source title> (fork)\")
  --done-only    copy only the done stages; without it running, failed and queued stages are copied as queued and proposed ones stay proposed
  --json         print the new plan as JSON instead of its run ID

The fork gets the source's root, base branches, settings, notes, waits and parent (a fork of a subplan is a sibling under the same parent; a fork of a parent copies only its own stages). Each source plan branch gets a new plan branch at its current tip, so the done work is in the fork; unmerged worker results are not. Knowledge proposed on the source branch applies to the fork too. Attempts, workers, briefs, messages and checks are not copied. The fork starts paused: resume it with `sambl plan resume --run <new id>`. Sessions and archived plans cannot be forked.";

/// The `run-fork` params of `sambl plan fork <rest>`.
pub(crate) fn fork_params(rest: &[String]) -> Result<serde_json::Value, String> {
    let run_id = take_flag(rest, "--run", false)
        .filter(|run| !run.trim().is_empty())
        .ok_or("plan fork needs '--run <source run ID>'")?;
    if has_flag(rest, "--title") && take_flag(rest, "--title", false).is_none() {
        return Err("plan fork needs '--title <t>'".into());
    }
    let title = take_flag(rest, "--title", false).filter(|title| !title.trim().is_empty());
    Ok(serde_json::json!({
        "kind": "run-fork",
        "run_id": run_id,
        "title": title,
        "include_unfinished": !has_flag(rest, "--done-only"),
        "by": testing::issuing_agent(),
    }))
}

/// The fork of `source` that `after` has and `before` did not.
pub(crate) fn forked_run(
    before: &serde_json::Value,
    after: &serde_json::Value,
    source: &str,
) -> Option<serde_json::Value> {
    let known: Vec<&serde_json::Value> = before["runs"]
        .as_array()
        .map(|runs| runs.iter().map(|run| &run["id"]).collect())
        .unwrap_or_default();
    after["runs"]
        .as_array()?
        .iter()
        .rev()
        .find(|run| run["forked_from"]["run_id"] == source && !known.contains(&&run["id"]))
        .cloned()
}

pub(crate) fn cmd_plan_fork(common: &Common, rest: &[String]) -> ! {
    if has_flag(rest, "--help") || has_flag(rest, "-h") {
        println!("usage: {FORK_USAGE}\n\n{FORK_HELP}");
        std::process::exit(0);
    }
    let params = fork_params(rest).unwrap_or_else(|error| fail(&error));
    let source = params["run_id"].as_str().unwrap_or_default().to_string();
    let before = super::lean_snapshot(common, false);
    let forked = rpc_result(common, params);
    let after = super::lean_snapshot(common, false);
    let run =
        forked_run(&before, &after, &source).unwrap_or_else(|| fail("run-fork produced no run"));
    if common.json {
        println!(
            "{}",
            serde_json::json!({
                "run_id": run["id"],
                "title": run["title"],
                "root": run["root"],
                "parent": run["parent"],
                "paused": run["paused"],
                "forked_from": run["forked_from"],
                "branches": run["branches"],
                "seqs": forked["seqs"],
            })
        );
    } else {
        println!("{}", run["id"].as_str().unwrap_or_default());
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
    fn fork_flags_parse_into_run_fork() {
        let params = fork_params(&args(&["fork", "--run", "run-7"])).unwrap();
        assert_eq!(params["kind"], "run-fork");
        assert_eq!(params["run_id"], "run-7");
        assert_eq!(params["title"], serde_json::Value::Null);
        assert_eq!(params["include_unfinished"], true);

        let params = fork_params(&args(&[
            "fork",
            "--run",
            "run-7",
            "--title",
            "Try B",
            "--done-only",
        ]))
        .unwrap();
        assert_eq!(params["title"], "Try B");
        assert_eq!(params["include_unfinished"], false);
        // The daemon reads it as its wire command.
        let command: sambl_wire::Command = serde_json::from_value(params).unwrap();
        assert!(matches!(
            command,
            sambl_wire::Command::RunFork { include_unfinished: false, title: Some(ref title), .. } if title == "Try B"
        ));

        assert!(fork_params(&args(&["fork"])).unwrap_err().contains("--run"));
        assert!(fork_params(&args(&["fork", "--run", "run-7", "--title"]))
            .unwrap_err()
            .contains("--title"));
    }

    #[test]
    fn a_missing_include_unfinished_means_copy_everything() {
        let command: sambl_wire::Command =
            serde_json::from_value(serde_json::json!({"kind": "run-fork", "run_id": "run-1"}))
                .unwrap();
        assert!(matches!(
            command,
            sambl_wire::Command::RunFork {
                include_unfinished: true,
                title: None,
                by: None,
                ..
            }
        ));
    }

    #[test]
    fn the_help_documents_every_flag() {
        for flag in ["--run", "--title", "--done-only", "--json"] {
            assert!(FORK_USAGE.contains(flag), "{flag}");
            assert!(FORK_HELP.contains(flag), "{flag}");
        }
    }

    #[test]
    fn plan_list_shows_where_a_fork_came_from() {
        let snapshot = serde_json::json!({"runs": [
            {"id": "run-1", "title": "a", "root": "C:\\w", "pipeline": {"stages": []}},
            {"id": "run-2", "title": "a (fork)", "root": "C:\\w", "pipeline": {"stages": []},
             "forked_from": {"run_id": "run-1", "at": "1"}},
        ], "stages": []});
        let rows = crate::plan_rows(&snapshot, None);
        assert_eq!(rows[1]["forked_from"], "run-1");
        assert!(rows[0]["forked_from"].is_null());
        let text = crate::format_plan_rows(&rows, None);
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[1].contains("forked from run-1"), "{text}");
        assert!(!lines[0].contains("forked from"), "{text}");
    }

    #[test]
    fn the_forked_run_is_the_new_fork_of_the_source() {
        let before = serde_json::json!({"runs": [
            {"id": "run-1", "title": "a"},
            {"id": "run-2", "title": "older fork", "forked_from": {"run_id": "run-1", "at": "1"}},
        ]});
        let mut after = before.clone();
        after["runs"].as_array_mut().unwrap().extend([
            serde_json::json!({"id": "run-3", "title": "a (fork)", "forked_from": {"run_id": "run-1", "at": "2"}}),
            serde_json::json!({"id": "run-4", "title": "other"}),
        ]);
        assert_eq!(forked_run(&before, &after, "run-1").unwrap()["id"], "run-3");
        assert!(forked_run(&before, &before, "run-1").is_none());
    }
}
