//! Production work on the user's go (ADR-008 amendment, part 5).
//!
//! - `sambl workspace prod set|check|show`: the workspace's production
//!   config. The user's only: the daemon refuses it from any agent pane.
//! - `sambl prod check run <name>`: a named read check as a daemon job (the
//!   user, the workspace's roles and orchestrators; never workers).
//! - `sambl prod log`: production runs and pushes.
//!
//! The workspace defaults like `role` (`--workspace`, `--root`,
//! `$SAMBL_WORKSPACE_ID`, the plan of `$SAMBL_RUN_ID`, the current folder).

use super::{daemon_addr, fail, has_flag, rpc_http_within, rpc_result, take_flag, Common};

fn issuing_agent() -> Option<String> {
    std::env::var("SAMBL_AGENT_ID")
        .ok()
        .filter(|id| !id.trim().is_empty())
}

fn text(value: &serde_json::Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn repo_label(repo: &serde_json::Value) -> String {
    match repo.as_str() {
        None => "workspace root".into(),
        Some("") => "the repo".into(),
        Some(repo) => repo.to_string(),
    }
}

/// `sambl workspace prod set|check|show`.
pub(crate) fn cmd_workspace_prod(common: &Common, rest: &[String]) -> ! {
    let sub = rest
        .get(1)
        .map(String::as_str)
        .unwrap_or_else(|| fail("workspace prod needs set, check or show"));
    let workspace = super::roles::role_workspace(common, rest);
    let by = issuing_agent();
    match sub {
        "set" => {
            let repo = take_flag(rest, "--repo", false).unwrap_or_default();
            let remove = has_flag(rest, "--remove");
            let branch = if remove {
                String::new()
            } else {
                take_flag(rest, "--release-branch", true).unwrap_or_default()
            };
            let order = take_flag(rest, "--order", false).map(|order| {
                order
                    .parse::<u32>()
                    .unwrap_or_else(|_| fail(&format!("--order: not a number: {order}")))
            });
            rpc_result(
                common,
                serde_json::json!({
                    "kind": "workspace-prod-set",
                    "workspace_id": workspace,
                    "repo": repo,
                    "release_branch": branch,
                    "order": order,
                    "by": by,
                }),
            );
            let label = if repo.is_empty() { "the repo" } else { &repo };
            if remove {
                println!("{label}: removed from the production config");
            } else {
                println!("{label}: releases push to origin/{branch}");
            }
        }
        "check" => cmd_check_edit(common, rest, &workspace, by),
        "show" => {
            let show = rpc_result(
                common,
                serde_json::json!({"kind": "workspace-prod-show", "workspace_id": workspace}),
            );
            if common.json {
                println!("{show}");
            } else {
                print!("{}", format_show(&show));
            }
        }
        _ => fail(&format!("unknown workspace prod subcommand '{sub}'")),
    }
    std::process::exit(0);
}

fn cmd_check_edit(common: &Common, rest: &[String], workspace: &str, by: Option<String>) {
    let action = rest
        .get(2)
        .map(String::as_str)
        .unwrap_or_else(|| fail("workspace prod check needs add or remove"));
    let name = take_flag(rest, "--name", true).unwrap_or_default();
    match action {
        "add" => {
            let command = take_flag(rest, "--command", true).unwrap_or_default();
            let when = take_flag(rest, "--when", true).unwrap_or_default();
            let when = sambl_wire::ProdWhen::parse(&when).unwrap_or_else(|| {
                fail(&format!(
                    "--when: {when}; use read, pre-push, deploy or post-push"
                ))
            });
            let timeout = take_flag(rest, "--timeout", false).map(|value| {
                super::brief::parse_duration(&value)
                    .map(|duration| duration.as_secs().max(1) as u32)
                    .unwrap_or_else(|| fail(&format!("--timeout: not a duration: {value}")))
            });
            rpc_result(
                common,
                serde_json::json!({
                    "kind": "workspace-prod-check-add",
                    "workspace_id": workspace,
                    "name": name,
                    "command": command,
                    "when": when.as_str(),
                    "repo": take_flag(rest, "--repo", false),
                    "timeout_secs": timeout,
                    "confirm_write": has_flag(rest, "--confirm-write"),
                    "by": by,
                }),
            );
            println!("{name}: added as a {} command", when.as_str());
        }
        "remove" => {
            rpc_result(
                common,
                serde_json::json!({
                    "kind": "workspace-prod-check-remove",
                    "workspace_id": workspace,
                    "name": name,
                    "by": by,
                }),
            );
            println!("{name}: removed");
        }
        _ => fail(&format!(
            "unknown workspace prod check subcommand '{action}'"
        )),
    }
}

/// `workspace prod show` for people.
pub(crate) fn format_show(show: &serde_json::Value) -> String {
    let mut out = format!("Production config of {}:\n", text(&show["workspace_id"]));
    let config = &show["config"];
    let mut repos = config["repos"].as_array().cloned().unwrap_or_default();
    repos.sort_by_key(|repo| repo["order"].as_u64().unwrap_or(0));
    if repos.is_empty() {
        out.push_str("  no repos: releases by SHA need `sambl workspace prod set --repo <rel> --release-branch <branch>`\n");
    }
    for repo in &repos {
        out.push_str(&format!(
            "  {}. {} -> origin/{}\n",
            repo["order"],
            repo_label(&repo["repo"]),
            text(&repo["release_branch"])
        ));
    }
    let checks = config["checks"].as_array().cloned().unwrap_or_default();
    if checks.is_empty() {
        out.push_str("  no named commands\n");
    }
    let last_runs = show["last_runs"].as_array().cloned().unwrap_or_default();
    for check in &checks {
        let last = last_runs
            .iter()
            .find(|run| run["name"] == check["name"])
            .map(|run| match run["error"].as_str() {
                None => "last run passed".to_string(),
                Some(error) => format!("last run failed: {error}"),
            })
            .unwrap_or_else(|| "never run".into());
        out.push_str(&format!(
            "  {} [{}] in {}: {}  ({} s limit{}; {last})\n",
            text(&check["name"]),
            text(&check["when"]),
            repo_label(&check["repo"]),
            text(&check["command"]),
            check["timeout_secs"],
            if check["write_confirmed"].as_bool() == Some(true) {
                ", a write the user confirmed"
            } else {
                ""
            }
        ));
    }
    out
}

/// `sambl prod check run <name>` and `sambl prod log`.
pub(crate) fn cmd_prod(args: &[String]) -> ! {
    let (common, rest) = super::parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("prod needs check run or log"));
    match sub {
        "check" => {
            if rest.get(1).map(String::as_str) != Some("run") {
                fail("prod check needs run <name>");
            }
            let name = rest
                .get(2)
                .filter(|arg| !arg.starts_with("--"))
                .cloned()
                .or_else(|| take_flag(&rest, "--name", false))
                .unwrap_or_else(|| {
                    fail("prod check run needs a name (sambl workspace prod show lists them)")
                });
            let workspace = super::roles::role_workspace(&common, &rest);
            let params = serde_json::json!({
                "kind": "prod-check-run",
                "workspace_id": workspace,
                "name": name,
                "by": issuing_agent(),
            });
            let result = run_long(&common, &workspace, &name, params);
            if common.json {
                println!("{result}");
            } else {
                print!("{}", format_run(&result));
            }
            let passed = result["run"]["error"].is_null();
            std::process::exit(if passed { 0 } else { 1 });
        }
        "log" => {
            let workspace = take_flag(&rest, "--workspace", false);
            let log = rpc_result(
                &common,
                serde_json::json!({"kind": "prod-log", "workspace_id": workspace}),
            );
            if common.json {
                println!("{log}");
            } else {
                print!("{}", format_log(&log));
            }
        }
        _ => fail(&format!("unknown prod subcommand '{sub}'")),
    }
    std::process::exit(0);
}

/// Send the run and wait as long as its time limit (plus a minute): over
/// HTTP when the daemon has an address, else as any command.
fn run_long(
    common: &Common,
    workspace: &str,
    name: &str,
    params: serde_json::Value,
) -> serde_json::Value {
    if std::env::var("SAMBL_DAEMON_URL").is_err() {
        return rpc_result(common, params);
    }
    let show = rpc_result(
        common,
        serde_json::json!({"kind": "workspace-prod-show", "workspace_id": workspace}),
    );
    let limit = show["config"]["checks"]
        .as_array()
        .and_then(|checks| checks.iter().find(|check| check["name"] == name))
        .and_then(|check| check["timeout_secs"].as_u64())
        .unwrap_or(u64::from(sambl_wire::PROD_TIMEOUT_DEFAULT_SECS));
    let base = format!("http://{}", daemon_addr());
    let mut response = rpc_http_within(
        &base,
        common,
        params,
        std::time::Duration::from_secs(limit + 60),
    );
    if let Some(e) = response.get("error").filter(|e| !e.is_null()) {
        fail(&format!(
            "daemon: {}",
            e["message"].as_str().unwrap_or("error")
        ));
    }
    response["result"].take()
}

/// A run for people: what ran, how it ended, the masked output.
pub(crate) fn format_run(result: &serde_json::Value) -> String {
    let run = &result["run"];
    let ended = match (run["error"].as_str(), run["exit_code"].as_i64()) {
        (None, _) => "passed".to_string(),
        (Some(error), _) => format!("FAILED: {error}"),
    };
    format!(
        "{} ({}): {ended} in {} ms\nlog: {}\n{}\n",
        text(&run["name"]),
        text(&run["command"]),
        run["duration_ms"],
        text(&run["log"]),
        text(&result["output"]).trim_end()
    )
}

/// `prod log` for people, oldest first.
pub(crate) fn format_log(log: &serde_json::Value) -> String {
    let mut lines: Vec<(u64, String)> = Vec::new();
    for run in log["runs"].as_array().cloned().unwrap_or_default() {
        let at = text(&run["at"]).parse().unwrap_or(0);
        lines.push((
            at,
            format!(
                "run  {} {} [{}] by {}{}: {}  log {}",
                text(&run["at"]),
                text(&run["name"]),
                text(&run["when"]),
                text(&run["by"]),
                run["brief_id"]
                    .as_str()
                    .map(|brief| format!(" for {brief}"))
                    .unwrap_or_default(),
                run["error"]
                    .as_str()
                    .map(|error| format!("FAILED {error}"))
                    .unwrap_or_else(|| "passed".into()),
                text(&run["log"])
            ),
        ));
    }
    for push in log["pushes"].as_array().cloned().unwrap_or_default() {
        let at = text(&push["at"]).parse().unwrap_or(0);
        let from = text(&push["from"]);
        lines.push((
            at,
            format!(
                "push {} {} {} {}..{} by {}{}",
                text(&push["at"]),
                repo_label(&push["repo"]),
                push["target_branch"]
                    .as_str()
                    .unwrap_or_else(|| text(&push["base_branch"])),
                if from.is_empty() {
                    "new".to_string()
                } else {
                    from.chars().take(7).collect()
                },
                text(&push["to"]).chars().take(7).collect::<String>(),
                text(&push["by"]),
                push["brief_id"]
                    .as_str()
                    .map(|brief| format!(" for {brief}"))
                    .unwrap_or_default()
            ),
        ));
    }
    if lines.is_empty() {
        return "No production runs or pushes.\n".into();
    }
    lines.sort_by_key(|(at, _)| *at);
    lines.into_iter().map(|(_, line)| line + "\n").collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn show_lists_repos_in_order_and_commands_with_their_last_run() {
        let show = serde_json::json!({
            "workspace_id": "root:c:/booking",
            "config": {
                "repos": [
                    {"repo": "web-app", "release_branch": "master", "order": 3},
                    {"repo": "directus-do", "release_branch": "master", "order": 1},
                ],
                "checks": [
                    {"name": "rows", "command": "psql -c 'select 1'", "when": "read", "timeout_secs": 300, "added_at": "1"},
                    {"name": "purge", "command": "psql -c 'DELETE FROM x'", "when": "deploy", "repo": "directus-do", "timeout_secs": 60, "write_confirmed": true, "added_at": "1"},
                ],
            },
            "last_runs": [{"name": "rows", "error": "exited with code 2"}],
        });
        let text = format_show(&show);
        let directus = text.find("1. directus-do -> origin/master").expect(&text);
        let booking = text.find("3. web-app -> origin/master").expect(&text);
        assert!(directus < booking);
        assert!(text.contains("rows [read] in workspace root: psql -c 'select 1'  (300 s limit; last run failed: exited with code 2)"), "{text}");
        assert!(text.contains("purge [deploy] in directus-do"), "{text}");
        assert!(
            text.contains("a write the user confirmed; never run"),
            "{text}"
        );
    }

    #[test]
    fn a_run_and_the_log_read_for_people() {
        let result = serde_json::json!({
            "run": {"name": "rows", "command": "psql", "duration_ms": 12, "log": "C:/x.log", "exit_code": 0},
            "output": "12 rows\n[line hidden: looks like a password]\n",
        });
        assert_eq!(
            format_run(&result),
            "rows (psql): passed in 12 ms\nlog: C:/x.log\n12 rows\n[line hidden: looks like a password]\n"
        );
        let log = serde_json::json!({
            "runs": [{"at": "20", "name": "ci", "when": "post-push", "by": "user", "brief_id": "brief-9", "log": "l", "error": "timed out after 1 s"}],
            "pushes": [{"at": "10", "repo": "api", "base_branch": "master", "target_branch": "master", "from": "", "to": "0123456789", "by": "user", "brief_id": "brief-9"}],
        });
        assert_eq!(
            format_log(&log),
            "push 10 api master new..0123456 by user for brief-9\nrun  20 ci [post-push] by user for brief-9: FAILED timed out after 1 s  log l\n"
        );
        assert_eq!(
            format_log(&serde_json::json!({})),
            "No production runs or pushes.\n"
        );
    }
}
