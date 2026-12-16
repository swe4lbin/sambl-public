//! `sambl release`: the release train (ADR-008, "Release duty"). `status`
//! shows, per repo of the workspace, the landed work on its base that
//! `origin` lacks (as last fetched; `--fetch` fetches first, the user's
//! only), what a push runs and the after-landing checks. `propose` raises
//! a release brief for the user (Push / Not yet); only the user's Push
//! pushes. `propose --repo <rel> --sha <sha>` (repeatable pairs; `--sha`
//! alone in a single-repo workspace) proposes a release by SHA to the
//! release branches of the workspace's production config. `last` shows
//! each repo's last release that went through: commit, tree, when, from
//! which brief, and the check that released it. The workspace defaults like `role` (`--workspace`, `--root`,
//! `$SAMBL_WORKSPACE_ID`, the plan of `$SAMBL_RUN_ID`, the current folder).

use super::{fail, has_flag, rpc_result, take_flag};

pub(crate) fn cmd_release(args: &[String]) -> ! {
    let (common, rest) = super::parse_common(args);
    let sub = rest
        .first()
        .map(String::as_str)
        .unwrap_or_else(|| fail("release needs status, propose or last"));
    let workspace = super::roles::role_workspace(&common, &rest);
    let repo = take_flag(&rest, "--repo", false);
    let by = std::env::var("SAMBL_AGENT_ID")
        .ok()
        .filter(|id| !id.trim().is_empty());
    match sub {
        "status" => {
            let states = rpc_result(
                &common,
                serde_json::json!({
                    "kind": "release-status",
                    "workspace_id": workspace,
                    "repo": repo,
                    "fetch": has_flag(&rest, "--fetch"),
                    "by": by,
                }),
            );
            if common.json {
                println!("{states}");
            } else {
                print!("{}", format_status(&workspace, &states));
            }
        }
        "propose" => {
            let shas = super::take_all(&rest, "--sha");
            let raised = if shas.is_empty() {
                rpc_result(
                    &common,
                    serde_json::json!({
                        "kind": "release-propose",
                        "workspace_id": workspace,
                        "repo": repo,
                        "by": by,
                    }),
                )
            } else {
                rpc_result(
                    &common,
                    serde_json::json!({
                        "kind": "release-propose-sha",
                        "workspace_id": workspace,
                        "pins": sha_pins(&rest),
                        "by": by,
                    }),
                )
            };
            if common.json {
                println!("{raised}");
            } else {
                let briefs: Vec<&str> = raised["briefs"]
                    .as_array()
                    .map(|briefs| briefs.iter().filter_map(|b| b.as_str()).collect())
                    .unwrap_or_default();
                println!(
                    "release brief{} for the user: {} (only the user's Push answer pushes)",
                    if briefs.len() == 1 { "" } else { "s" },
                    briefs.join(", ")
                );
            }
        }
        "last" => {
            let last = rpc_result(
                &common,
                serde_json::json!({
                    "kind": "release-last",
                    "workspace_id": workspace,
                    "repo": repo,
                }),
            );
            if common.json {
                println!("{last}");
            } else {
                print!("{}", format_last(&workspace, repo.as_deref(), &last));
            }
        }
        _ => fail(&format!("unknown release subcommand '{sub}'")),
    }
    std::process::exit(0);
}

/// `--repo <rel> --sha <sha>` pairs, in the order given; `--sha` alone is
/// the single-repo workspace's repo.
pub(crate) fn sha_pins(rest: &[String]) -> Vec<serde_json::Value> {
    let repos = super::take_all(rest, "--repo");
    let shas = super::take_all(rest, "--sha");
    if repos.is_empty() && shas.len() == 1 {
        return vec![serde_json::json!({"repo": "", "sha": shas[0]})];
    }
    if repos.len() != shas.len() {
        fail("release propose by SHA needs one --sha after each --repo");
    }
    repos
        .iter()
        .zip(&shas)
        .map(|(repo, sha)| serde_json::json!({"repo": repo, "sha": sha}))
        .collect()
}

fn text(value: &serde_json::Value) -> &str {
    value.as_str().unwrap_or_default()
}

fn short(value: &serde_json::Value) -> String {
    let sha = text(value);
    if sha.is_empty() {
        "nothing".into()
    } else {
        sha.chars().take(7).collect()
    }
}

/// `status` for people.
pub(crate) fn format_status(workspace_id: &str, states: &serde_json::Value) -> String {
    let states = states.as_array().cloned().unwrap_or_default();
    let mut out = format!("Release state of {workspace_id}:\n");
    for state in &states {
        let repo = match text(&state["repo"]) {
            "" => "the repo",
            repo => repo,
        };
        let base = text(&state["base_branch"]);
        out.push_str(&format!(
            "\n{repo} {base}: local {}, origin/{base} {} (as last fetched)\n",
            short(&state["local_sha"]),
            short(&state["origin_sha"]),
        ));
        if let Some(error) = state["error"].as_str() {
            out.push_str(&format!("  cannot read it: {error}\n"));
            continue;
        }
        let ahead = state["ahead"].as_u64().unwrap_or(0);
        let behind = state["behind"].as_u64().unwrap_or(0);
        out.push_str(&format!(
            "  {ahead} commit{} to push{}\n",
            if ahead == 1 { "" } else { "s" },
            if behind > 0 {
                format!(", {behind} on origin missing locally")
            } else {
                String::new()
            }
        ));
        let list = |key: &str| state[key].as_array().cloned().unwrap_or_default();
        for plan in list("plans") {
            out.push_str(&format!(
                "  plan \"{}\" ({}) landed at {}\n",
                text(&plan["title"]),
                text(&plan["run_id"]),
                short(&plan["landed_to"])
            ));
        }
        for commit in list("commits") {
            out.push_str(&format!(
                "  {} {}\n",
                short(&commit["sha"]),
                text(&commit["subject"])
            ));
        }
        for trigger in list("push_triggers") {
            out.push_str(&format!(
                "  a push runs {} ({}, {})\n",
                text(&trigger["name"]),
                text(&trigger["file"]),
                text(&trigger["class"])
            ));
        }
        for other in list("other_ci") {
            out.push_str(&format!("  also {}\n", text(&other)));
        }
        for migration in list("pending_migrations") {
            out.push_str(&format!(
                "  migration {} {}\n",
                text(&migration["tool"]),
                text(&migration["path"])
            ));
        }
        for check in list("checks") {
            out.push_str(&format!(
                "  after-landing check {} of {}: {}\n",
                text(&check["check_id"]),
                text(&check["run_id"]),
                text(&check["status"])
            ));
        }
        for warning in list("warnings") {
            out.push_str(&format!("  ! {}\n", text(&warning)));
        }
        if let Some(release) = state.get("last_release").filter(|r| !r.is_null()) {
            out.push_str(&format!(
                "  last release: {} to {} on {} (tree {}){}\n",
                short(&release["commit"]),
                text(&release["branch"]),
                super::date_of_millis(text(&release["at"])),
                short(&release["tree"]),
                if state["unchanged_since_release"].as_bool() == Some(true) {
                    "; unchanged since then, nothing to release"
                } else {
                    ""
                }
            ));
        }
        if let Some(push) = state.get("last_push").filter(|push| !push.is_null()) {
            out.push_str(&format!(
                "  last pushed by Sambl: {}..{} on {}\n",
                short(&push["from"]),
                short(&push["to"]),
                super::date_of_millis(text(&push["at"]))
            ));
        }
    }
    if states.is_empty() {
        out.push_str("  (no repos)\n");
    }
    out
}

/// `last` for people: per repo, the last release that went through.
pub(crate) fn format_last(
    workspace_id: &str,
    repo: Option<&str>,
    records: &serde_json::Value,
) -> String {
    let records = records.as_array().cloned().unwrap_or_default();
    let mut out = format!("Last release per repo of {workspace_id}:\n");
    if records.is_empty() {
        out.push_str(&format!(
            "  {} no release recorded yet (one is recorded when a Push and every step after it pass)\n",
            match repo {
                Some(repo) => format!("{repo}:"),
                None => "(no repos)".into(),
            }
        ));
        return out;
    }
    for record in &records {
        let name = match text(&record["repo"]) {
            "" => "the repo",
            repo => repo,
        };
        let full = |key: &str| {
            let value = text(&record[key]);
            if value.is_empty() {
                "unknown".to_string()
            } else {
                value.to_string()
            }
        };
        out.push_str(&format!(
            "\n{name}: {} to {} on {}\n",
            short(&record["commit"]),
            text(&record["branch"]),
            super::date_of_millis(text(&record["at"]))
        ));
        out.push_str(&format!("  commit {}\n", full("commit")));
        out.push_str(&format!("  tree   {}\n", full("tree")));
        out.push_str(&format!(
            "  push   {}..{} of {}, release brief {}\n",
            match text(&record["from"]) {
                "" => "new".to_string(),
                _ => short(&record["from"]),
            },
            short(&record["commit"]),
            text(&record["branch"]),
            record["brief_id"].as_str().unwrap_or("unknown")
        ));
        out.push_str(&match record["check_id"].as_str() {
            Some(check) => format!(
                "  check  {check} passed at this tree: checks reuse its passes while {name} is unchanged\n"
            ),
            None => "  check  none passed at this tree: no check reuses this release\n".into(),
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn last_shows_commit_tree_when_and_the_brief_per_repo() {
        let records = serde_json::json!([
            {
                "workspace_id": "booking",
                "repo": "api",
                "branch": "main",
                "from": "1111111aaaa",
                "commit": "2222222bbbbcccc",
                "tree": "3333333dddd",
                "at": "1764800000000",
                "by": "user",
                "brief_id": "brief-9",
                "check_id": "check-12"
            },
            {
                "workspace_id": "booking",
                "repo": "web",
                "branch": "main",
                "from": "",
                "commit": "4444444eeee",
                "tree": "5555555ffff",
                "at": "1764800000000",
                "by": "user",
                "brief_id": "brief-10"
            }
        ]);
        let text = format_last("booking", None, &records);
        assert!(
            text.starts_with("Last release per repo of booking:\n"),
            "{text}"
        );
        assert!(text.contains("\napi: 2222222 to main on "), "{text}");
        assert!(text.contains("  commit 2222222bbbbcccc\n"), "{text}");
        assert!(text.contains("  tree   3333333dddd\n"), "{text}");
        assert!(
            text.contains("  push   1111111..2222222 of main, release brief brief-9\n"),
            "{text}"
        );
        assert!(
            text.contains("  check  check-12 passed at this tree"),
            "{text}"
        );
        assert!(
            text.contains("  push   new..4444444 of main, release brief brief-10\n"),
            "{text}"
        );
        assert!(text.contains("  check  none passed at this tree"), "{text}");
        let none = format_last("booking", Some("api"), &serde_json::json!([]));
        assert!(none.contains("api: no release recorded yet"), "{none}");
    }

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    #[test]
    fn sha_pins_pair_each_repo_with_its_sha_in_the_order_given() {
        assert_eq!(
            sha_pins(&args(
                "propose --repo web --sha 4567def --repo api --sha 0123abc"
            )),
            [
                serde_json::json!({"repo": "web", "sha": "4567def"}),
                serde_json::json!({"repo": "api", "sha": "0123abc"}),
            ]
        );
        assert_eq!(
            sha_pins(&args("propose --sha 0123abc")),
            [serde_json::json!({"repo": "", "sha": "0123abc"})]
        );
    }
}
