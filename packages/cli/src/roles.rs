//! `sambl role`: standing roles of a workspace (ADR-008 section 9). Every
//! workspace has the Coordinator (`role:coordinator`); the user creates
//! others. `--role` takes `role:<slug>` or the bare slug and defaults to
//! `$SAMBL_ROLE_ID` (a role's own pane); the workspace defaults like
//! `workspace show` (`--workspace`, `--root`, `$SAMBL_WORKSPACE_ID`, the
//! plan of `$SAMBL_RUN_ID`, the current folder).

use super::{
    fail, has_flag, rpc_result, take_all, take_flag, take_flag_or_env, testing, workspace_target,
    Common,
};

pub(crate) fn cmd_role(args: &[String]) -> ! {
    let (common, rest) = super::parse_common(args);
    let sub = rest.first().map(String::as_str).unwrap_or_else(|| {
        fail("role needs list, show, create, edit, save, state, revert or claim")
    });
    let workspace = || role_workspace(&common, &rest);
    match sub {
        "list" => cmd_role_list(&common, &workspace()),
        "show" => cmd_role_show(&common, &rest, &workspace()),
        "create" => cmd_role_create(&common, &rest, &workspace()),
        "edit" => cmd_role_edit(&common, &rest, &workspace()),
        "save" => cmd_role_save(&common, &rest, &workspace()),
        "state" => cmd_role_state(&common, &rest, &workspace()),
        "revert" => cmd_role_revert(&common, &rest, &workspace()),
        "claim" => cmd_role_claim(&common, &rest),
        _ => fail(&format!("unknown role subcommand '{sub}'")),
    }
}

/// The workspace a role command acts on.
pub(crate) fn role_workspace(common: &Common, rest: &[String]) -> String {
    if let Some(id) = take_flag(rest, "--workspace", false) {
        return id;
    }
    if take_flag(rest, "--root", false).is_none() {
        if let Some(id) = std::env::var("SAMBL_WORKSPACE_ID")
            .ok()
            .filter(|id| !id.trim().is_empty())
        {
            return id;
        }
    }
    let snapshot = super::lean_snapshot(common, false);
    workspace_target(rest, &snapshot)
}

/// Why a role's own pane (`$SAMBL_ROLE_ID` set) may not run `args`, or
/// `None` (ADR-008 section 5, amended 2026-11-21: a role runs every
/// command but a push). The daemon checks the same for the pane's agent,
/// so this only fails early with a clearer message.
pub(crate) fn role_cli_refusal(args: &[String]) -> Option<String> {
    let role = std::env::var("SAMBL_ROLE_ID")
        .ok()
        .filter(|role| !role.trim().is_empty())?;
    refusal_for(&role, args)
}

/// [`role_cli_refusal`] for `role`: `release push`, and a raw `cmd` of a
/// release push. Only the user's Push answer to a release brief pushes.
fn refusal_for(role: &str, args: &[String]) -> Option<String> {
    let words: Vec<&str> = args
        .iter()
        .skip(1)
        .map(String::as_str)
        .filter(|arg| !arg.starts_with("--"))
        .collect();
    let push = match (words.first().copied(), words.get(1).copied()) {
        (Some("release"), Some("push")) => true,
        (Some("cmd"), _) => args.iter().any(|arg| arg.contains("release-push")),
        _ => false,
    };
    push.then(|| {
        format!(
            "{role} is a role: a push runs production deploys and migrations, so only the user's Push answer to a release brief pushes, and `sambl {}` is refused in a role's pane. Propose a release instead: sambl release propose [--repo <rel>]",
            words.join(" ")
        )
    })
}

/// `--role`, else `$SAMBL_ROLE_ID`.
fn role_flag(rest: &[String]) -> String {
    take_flag_or_env(rest, "--role", "SAMBL_ROLE_ID", true).unwrap_or_default()
}

/// A number flag, failing the CLI on anything else.
fn number<T: std::str::FromStr>(rest: &[String], flag: &str) -> Option<T> {
    take_flag(rest, flag, false).map(|value| {
        value
            .trim()
            .parse()
            .unwrap_or_else(|_| fail(&format!("{flag} takes a number, not '{value}'")))
    })
}

/// The charter from `--charter-file <f>` or `--charter <text>`.
fn charter(rest: &[String]) -> Option<String> {
    if let Some(path) = take_flag(rest, "--charter-file", false) {
        return Some(
            std::fs::read_to_string(&path)
                .unwrap_or_else(|error| fail(&format!("cannot read {path}: {error}"))),
        );
    }
    take_flag(rest, "--charter", false)
}

/// `--subscribe a,b` (repeatable); `None` when absent, `--subscribe ''`
/// clears.
fn subscriptions(rest: &[String]) -> Option<Vec<String>> {
    has_flag(rest, "--subscribe").then(|| {
        take_all(rest, "--subscribe")
            .iter()
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_string)
            .collect()
    })
}

fn cmd_role_list(common: &Common, workspace_id: &str) -> ! {
    let roles = rpc_result(
        common,
        serde_json::json!({"kind": "role-list", "workspace_id": workspace_id}),
    );
    if common.json {
        println!("{roles}");
    } else {
        print!("{}", format_role_list(workspace_id, &roles));
    }
    std::process::exit(0);
}

fn text(value: &serde_json::Value) -> &str {
    value.as_str().unwrap_or_default()
}

/// A state version's line: `v3 by user on 2026-11-05`.
fn version_line(state: &serde_json::Value) -> String {
    let mut line = format!(
        "v{} by {} on {}",
        state["version"],
        text(&state["by"]),
        super::date_of_millis(text(&state["at"]))
    );
    if let Some(old) = state["reverted_from"].as_u64() {
        line.push_str(&format!(" (reverted to v{old})"));
    }
    line
}

pub(crate) fn format_role_list(workspace_id: &str, roles: &serde_json::Value) -> String {
    let roles = roles.as_array().cloned().unwrap_or_default();
    let mut out = format!("Roles of {workspace_id}:\n");
    for role in &roles {
        let state = match role.get("state").filter(|state| !state.is_null()) {
            Some(state) => format!("state {}", version_line(state)),
            None => "no state saved yet".to_string(),
        };
        let awake = if keep_awake_line(role).starts_with("Keep awake: on") {
            "kept awake, "
        } else {
            ""
        };
        out.push_str(&format!(
            "  {}  {}  ({awake}{state})\n",
            text(&role["id"]),
            text(&role["name"]),
        ));
    }
    if roles.is_empty() {
        out.push_str("  (none)\n");
    }
    out
}

fn cmd_role_show(common: &Common, rest: &[String], workspace_id: &str) -> ! {
    let role_id = role_flag(rest);
    let log = has_flag(rest, "--log");
    let state_only = has_flag(rest, "--state");
    if log && state_only {
        fail("role show takes --state or --log, not both");
    }
    let info = rpc_result(
        common,
        serde_json::json!({
            "kind": "role-show",
            "workspace_id": workspace_id,
            "role_id": role_id,
            "log": log,
        }),
    );
    if state_only {
        print_state(common, &info);
    } else if log {
        if common.json {
            println!("{}", info["log"]);
        } else {
            print!("{}", format_role_log(&info));
        }
    } else if common.json {
        println!("{info}");
    } else {
        print!("{}", format_role(&info));
    }
    std::process::exit(0);
}

/// The current state file: its text (a template before the first save),
/// or its version as JSON.
fn print_state(common: &Common, info: &serde_json::Value) {
    let state = &info["role"]["state"];
    if common.json {
        println!(
            "{}",
            serde_json::json!({
                "role_id": info["role"]["id"],
                "state_file": info["state_file"],
                "version": state["version"].as_u64().unwrap_or(0),
                "by": state["by"],
                "at": state["at"],
                "body": info["state_body"],
            })
        );
    } else {
        print!("{}", text(&info["state_body"]));
    }
}

pub(crate) fn format_role(info: &serde_json::Value) -> String {
    let role = &info["role"];
    let list = |value: &serde_json::Value| {
        let items: Vec<&str> = value
            .as_array()
            .map(|items| items.iter().map(text).collect())
            .unwrap_or_default();
        if items.is_empty() {
            "none".to_string()
        } else {
            items.join(", ")
        }
    };
    let mut out = format!(
        "{} ({}) in {}\n",
        text(&role["name"]),
        text(&role["id"]),
        text(&role["workspace_id"])
    );
    out.push_str(&format!(
        "Subscribes to: {}\nBatch: {} min · asleep after {} idle min · budget {} wakes and {} tokens a day · model {} · facts stale after {} days\n",
        list(&role["subscriptions"]),
        role["batch_minutes"],
        role["idle_minutes"],
        role["budget_wakes"],
        role["budget_tokens"],
        role["model"].as_str().unwrap_or("default"),
        role["stale_after_days"],
    ));
    out.push_str(&format!("{}\n", keep_awake_line(role)));
    out.push_str(&format!("{}\n", memory_line(info)));
    match role.get("state").filter(|state| !state.is_null()) {
        Some(state) => out.push_str(&format!("State: {}\n", version_line(state))),
        None => out.push_str("State: none saved yet\n"),
    }
    if let Some(wake) = role.get("last_wake").filter(|wake| !wake.is_null()) {
        let count = wake["messages"].as_array().map_or(0, Vec::len);
        let reason = wake["reason"]
            .as_str()
            .map(|reason| format!(" ({reason})"))
            .unwrap_or_default();
        out.push_str(&format!(
            "Last wake: {} with {count} message{}{}{reason}\n",
            super::date_of_millis(text(&wake["at"])),
            if count == 1 { "" } else { "s" },
            if wake["urgent"].as_bool() == Some(true) {
                " (urgent)"
            } else {
                ""
            }
        ));
    }
    out.push_str(&format!("State file: {}\n", text(&info["state_file"])));
    out.push_str(&format!("Charter:\n{}\n", indented(text(&role["charter"]))));
    out
}

/// The Claude Code memory folder a role shares (`memory_dir`).
fn memory_line(info: &serde_json::Value) -> String {
    let role = &info["role"];
    let setting = role["memory_dir"].as_str().unwrap_or(
        if text(&role["id"]) == sambl_wire::COORDINATOR_ROLE {
            sambl_wire::ROLE_MEMORY_AUTO
        } else {
            sambl_wire::ROLE_MEMORY_OFF
        },
    );
    match info["memory_folder"].as_str() {
        Some(folder) if setting == sambl_wire::ROLE_MEMORY_AUTO => {
            format!("Shared memory: auto · {folder}")
        }
        Some(folder) => format!("Shared memory: {folder}"),
        None if setting == sambl_wire::ROLE_MEMORY_OFF => "Shared memory: off".into(),
        None => format!(
            "Shared memory: {setting} (no folder yet: the workspace has no plan or session)"
        ),
    }
}

/// Whether a role is kept awake, and its refresh rules.
fn keep_awake_line(role: &serde_json::Value) -> String {
    let on = role["keep_awake"]
        .as_bool()
        .unwrap_or(text(&role["id"]) == sambl_wire::COORDINATOR_ROLE);
    if on {
        format!(
            "Keep awake: on · refreshed daily at {}, at {}k tokens of conversation and after {} turns of unknown size",
            role["refresh_at"]
                .as_str()
                .unwrap_or(sambl_wire::ROLE_REFRESH_AT),
            role["refresh_tokens"]
                .as_u64()
                .unwrap_or(sambl_wire::ROLE_REFRESH_TOKENS)
                / 1000,
            role["refresh_turns"]
                .as_u64()
                .unwrap_or(u64::from(sambl_wire::ROLE_REFRESH_TURNS))
        )
    } else {
        "Keep awake: off (sleeps when idle, wakes for messages)".to_string()
    }
}

fn indented(text: &str) -> String {
    text.lines()
        .map(|line| format!("  {line}"))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn format_role_log(info: &serde_json::Value) -> String {
    let mut out = format!("Log of {}:\n", text(&info["role"]["id"]));
    let entries = info["log"].as_array().cloned().unwrap_or_default();
    for entry in &entries {
        out.push_str(&format!(
            "  {} {}: {}\n",
            super::date_of_millis(text(&entry["at"])),
            text(&entry["by"]),
            text(&entry["text"])
        ));
    }
    if entries.is_empty() {
        out.push_str("  (empty)\n");
    }
    out
}

fn cmd_role_create(common: &Common, rest: &[String], workspace_id: &str) -> ! {
    let role_id = take_flag(rest, "--role", true).unwrap_or_default();
    let name = take_flag(rest, "--name", true).unwrap_or_default();
    let charter = charter(rest).unwrap_or_else(|| fail("role create needs --charter-file <f>"));
    let result = rpc_result(
        common,
        serde_json::json!({
            "kind": "role-create",
            "workspace_id": workspace_id,
            "role_id": role_id,
            "name": name,
            "charter": charter,
            "subscriptions": subscriptions(rest).unwrap_or_default(),
            "batch_minutes": number::<u32>(rest, "--batch-minutes"),
            "model": take_flag(rest, "--model", false),
            "budget_wakes": number::<u32>(rest, "--budget-wakes"),
            "budget_tokens": number::<u64>(rest, "--budget-tokens"),
            "stale_after_days": number::<u32>(rest, "--stale-after-days"),
            "idle_minutes": number::<u32>(rest, "--idle-minutes"),
            "by": testing::issuing_agent(),
        }),
    );
    if common.json {
        println!("{result}");
    } else {
        println!("{}: created in {workspace_id}", text(&result["role_id"]));
    }
    std::process::exit(0);
}

fn cmd_role_edit(common: &Common, rest: &[String], workspace_id: &str) -> ! {
    let role_id = role_flag(rest);
    let mut params = serde_json::json!({
        "kind": "role-edit",
        "workspace_id": workspace_id,
        "role_id": role_id,
        "by": testing::issuing_agent(),
    });
    if let Some(name) = take_flag(rest, "--name", false) {
        params["name"] = name.into();
    }
    if let Some(charter) = charter(rest) {
        params["charter"] = charter.into();
    }
    if let Some(list) = subscriptions(rest) {
        params["subscriptions"] = list.into();
    }
    if let Some(model) = take_flag(rest, "--model", false) {
        // `--model default` goes back to the role's default model.
        params["model"] = match model.trim() {
            "default" | "" => serde_json::Value::Null,
            model => model.into(),
        };
    }
    if let Some(keep) = take_flag(rest, "--keep-awake", false) {
        params["keep_awake"] = match keep.trim() {
            "on" | "true" | "yes" => true,
            "off" | "false" | "no" => false,
            other => fail(&format!("--keep-awake takes on or off, not '{other}'")),
        }
        .into();
    }
    if let Some(at) = take_flag(rest, "--refresh-at", false) {
        params["refresh_at"] = at.trim().into();
    }
    if let Some(dir) = take_flag(rest, "--memory-dir", false) {
        params["memory_dir"] = dir.trim().into();
    }
    for (flag, key) in [
        ("--batch-minutes", "batch_minutes"),
        ("--budget-wakes", "budget_wakes"),
        ("--budget-tokens", "budget_tokens"),
        ("--stale-after-days", "stale_after_days"),
        ("--idle-minutes", "idle_minutes"),
        ("--refresh-turns", "refresh_turns"),
        ("--refresh-tokens", "refresh_tokens"),
    ] {
        if let Some(value) = number::<u64>(rest, flag) {
            params[key] = value.into();
        }
    }
    let result = rpc_result(common, params);
    let changed = result["seqs"]
        .as_array()
        .is_some_and(|seqs| !seqs.is_empty());
    if common.json {
        println!("{result}");
    } else if changed {
        println!("{}: changed", sambl_wire::role_id(&role_id));
    } else {
        println!("{}: nothing to change", sambl_wire::role_id(&role_id));
    }
    std::process::exit(0);
}

fn cmd_role_save(common: &Common, rest: &[String], workspace_id: &str) -> ! {
    let role_id = role_flag(rest);
    let body = take_flag(rest, "--file", false).map(|path| {
        std::fs::read_to_string(&path)
            .unwrap_or_else(|error| fail(&format!("cannot read {path}: {error}")))
    });
    let result = rpc_result(
        common,
        serde_json::json!({
            "kind": "role-save",
            "workspace_id": workspace_id,
            "role_id": role_id,
            "body": body,
            "by": testing::issuing_agent(),
        }),
    );
    if common.json {
        println!("{result}");
    } else {
        println!("{}", saved_line(&result));
    }
    std::process::exit(0);
}

pub(crate) fn saved_line(result: &serde_json::Value) -> String {
    if result["saved"].as_bool().unwrap_or(false) {
        format!(
            "{}: state version {} saved",
            text(&result["role_id"]),
            result["version"]
        )
    } else {
        format!(
            "{}: state unchanged (version {})",
            text(&result["role_id"]),
            result["version"]
        )
    }
}

fn cmd_role_state(common: &Common, rest: &[String], workspace_id: &str) -> ! {
    let role_id = role_flag(rest);
    if has_flag(rest, "--decisions") {
        if has_flag(rest, "--history") {
            fail("role state takes --history or --decisions, not both");
        }
        let info = rpc_result(
            common,
            serde_json::json!({
                "kind": "role-show",
                "workspace_id": workspace_id,
                "role_id": role_id,
                "decisions": true,
            }),
        );
        if common.json {
            println!(
                "{}",
                serde_json::json!({
                    "role_id": info["role"]["id"],
                    "archived": info.get("decisions_archived").cloned().unwrap_or_else(|| serde_json::json!([])),
                    "live": info.get("decisions_live").cloned().unwrap_or_else(|| serde_json::json!([])),
                })
            );
        } else {
            print!("{}", format_decisions(&info));
        }
        std::process::exit(0);
    }
    if !has_flag(rest, "--history") {
        let info = rpc_result(
            common,
            serde_json::json!({
                "kind": "role-show",
                "workspace_id": workspace_id,
                "role_id": role_id,
            }),
        );
        print_state(common, &info);
        std::process::exit(0);
    }
    let history = rpc_result(
        common,
        serde_json::json!({
            "kind": "role-state-history",
            "workspace_id": workspace_id,
            "role_id": role_id,
        }),
    );
    if common.json {
        println!("{history}");
    } else {
        print!("{}", format_history(&history));
    }
    std::process::exit(0);
}

/// Every decision of a role, oldest first: the archived ones, then those
/// still in the state file.
pub(crate) fn format_decisions(info: &serde_json::Value) -> String {
    let list = |key: &str| info[key].as_array().cloned().unwrap_or_default();
    let (archived, live) = (list("decisions_archived"), list("decisions_live"));
    let mut out = format!(
        "Decisions of {}: {} archived, {} in the state file\n",
        text(&info["role"]["id"]),
        archived.len(),
        live.len()
    );
    let item = |out: &mut String, decision: &serde_json::Value| {
        let mut lines = text(decision).lines();
        out.push_str(&format!("- {}\n", lines.next().unwrap_or_default()));
        for more in lines {
            out.push_str(&format!("  {more}\n"));
        }
    };
    if !archived.is_empty() {
        out.push_str("Archived:\n");
    }
    archived
        .iter()
        .for_each(|decision| item(&mut out, decision));
    if !archived.is_empty() && !live.is_empty() {
        out.push_str("In the state file:\n");
    }
    live.iter().for_each(|decision| item(&mut out, decision));
    out
}

pub(crate) fn format_history(history: &serde_json::Value) -> String {
    let versions = history["versions"].as_array().cloned().unwrap_or_default();
    let mut out = format!("State history of {}:\n", text(&history["role_id"]));
    if versions.is_empty() {
        out.push_str("  (no version saved yet)\n");
    }
    for version in &versions {
        out.push_str(&format!("{}\n", version_line(version)));
        for line in version["diff"].as_array().cloned().unwrap_or_default() {
            let prefix = match text(&line["kind"]) {
                "added" => "  + ",
                "removed" => "  - ",
                _ => "    ",
            };
            out.push_str(&format!("{prefix}{}\n", text(&line["text"])));
        }
    }
    out
}

fn cmd_role_revert(common: &Common, rest: &[String], workspace_id: &str) -> ! {
    let role_id = role_flag(rest);
    let version: u32 =
        number(rest, "--version").unwrap_or_else(|| fail("role revert needs --version <n>"));
    let result = rpc_result(
        common,
        serde_json::json!({
            "kind": "role-revert",
            "workspace_id": workspace_id,
            "role_id": role_id,
            "version": version,
            "by": testing::issuing_agent(),
        }),
    );
    if common.json {
        println!("{result}");
    } else {
        println!(
            "{}: version {version} restored as version {}",
            text(&result["role_id"]),
            result["version"]
        );
    }
    std::process::exit(0);
}

/// `sambl role claim --plan <run> [--role <id>]`: from a role's pane, ask
/// the user to let the role own the plan; from the user, make the role its
/// owner (`--role coordinator` gives it back).
fn cmd_role_claim(common: &Common, rest: &[String]) -> ! {
    let run_id = take_flag(rest, "--plan", false)
        .or_else(|| take_flag(rest, "--run", false))
        .unwrap_or_else(|| fail("role claim needs --plan <run>"));
    let role_id = role_flag(rest);
    if role_id.trim().is_empty() {
        fail("role claim needs --role <id> outside a role's pane");
    }
    let by = testing::issuing_agent();
    let asked = by.is_some();
    let result = rpc_result(
        common,
        serde_json::json!({
            "kind": "role-claim-plan",
            "run_id": run_id,
            "role_id": role_id,
            "by": by,
        }),
    );
    if common.json {
        println!("{result}");
    } else if asked {
        println!("asked the user to let {role_id} own plan {run_id} (a brief); until they approve, its owner stays as it is");
    } else {
        println!("{role_id} owns plan {run_id} now");
    }
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_texts_show_versions_and_diffs() {
        let roles = serde_json::json!([
            {"id": "role:coordinator", "name": "Coordinator",
             "state": {"version": 2, "by": "user", "at": "1762300800000", "body": ""}},
            {"id": "role:check-host", "name": "Check host"},
        ]);
        assert_eq!(
            format_role_list("root:c:/w", &roles),
            "Roles of root:c:/w:\n  role:coordinator  Coordinator  (kept awake, state v2 by user on 2025-11-05)\n  role:check-host  Check host  (no state saved yet)\n"
        );
        // Without `keep_awake` (older daemons) the Coordinator is on.
        assert_eq!(
            keep_awake_line(&roles[0]),
            "Keep awake: on · refreshed daily at 04:00, at 100k tokens of conversation and after 40 turns of unknown size"
        );
        let edited = serde_json::json!({"id": "role:coordinator", "keep_awake": true,
            "refresh_at": "23:15", "refresh_turns": 12, "refresh_tokens": 60000});
        assert_eq!(
            keep_awake_line(&edited),
            "Keep awake: on · refreshed daily at 23:15, at 60k tokens of conversation and after 12 turns of unknown size"
        );
        let off = serde_json::json!({"id": "role:coordinator", "keep_awake": false});
        assert!(keep_awake_line(&off).starts_with("Keep awake: off"));
        // Shared memory: auto by default for the Coordinator, off for others.
        let folder = r"C:\c\projects\C--w\memory";
        assert_eq!(
            memory_line(&serde_json::json!({"role": roles[0], "memory_folder": folder})),
            format!("Shared memory: auto · {folder}")
        );
        assert_eq!(
            memory_line(&serde_json::json!({"role": roles[1]})),
            "Shared memory: off"
        );
        assert_eq!(
            memory_line(
                &serde_json::json!({"role": {"id": "role:x", "memory_dir": "D:\\m"},
                "memory_folder": "D:\\m"})
            ),
            "Shared memory: D:\\m"
        );
        assert!(keep_awake_line(&roles[1]).starts_with("Keep awake: off"));
        let history = serde_json::json!({"role_id": "role:coordinator", "versions": [
            {"version": 2, "by": "user", "at": "1762300800000", "reverted_from": 1, "body": "",
             "diff": [{"kind": "heading", "text": "## Facts"}, {"kind": "removed", "text": "- b"}]},
        ]});
        assert_eq!(
            format_history(&history),
            "State history of role:coordinator:\nv2 by user on 2025-11-05 (reverted to v1)\n    ## Facts\n  - - b\n"
        );
        assert_eq!(
            saved_line(&serde_json::json!({"role_id": "role:x", "version": 3, "saved": false})),
            "role:x: state unchanged (version 3)"
        );
        let info = serde_json::json!({"role": {"id": "role:coordinator"},
            "decisions_archived": ["2026-11-01 · First.", "2026-11-02 · Second.\nWhy: it was asked."],
            "decisions_live": ["2026-11-20 · Third."]});
        assert_eq!(
            format_decisions(&info),
            "Decisions of role:coordinator: 2 archived, 1 in the state file\nArchived:\n- 2026-11-01 · First.\n- 2026-11-02 · Second.\n  Why: it was asked.\nIn the state file:\n- 2026-11-20 · Third.\n"
        );
        let none = serde_json::json!({"role": {"id": "role:x"}});
        assert_eq!(
            format_decisions(&none),
            "Decisions of role:x: 0 archived, 0 in the state file\n"
        );
    }
}

#[cfg(test)]
mod role_pane_tests {
    use super::refusal_for;

    fn refused(line: &str) -> bool {
        let args: Vec<String> = std::iter::once("sambl")
            .chain(line.split_whitespace())
            .map(str::to_string)
            .collect();
        refusal_for("role:coordinator", &args).is_some()
    }

    /// A role's pane runs every command (ADR-008 section 5, amended
    /// 2026-11-21) but a push, which is refused before it reaches the
    /// daemon (which refuses it too).
    #[test]
    fn a_role_pane_runs_every_command_but_a_push() {
        for allowed in [
            "plan list",
            "plan status --run run-1",
            "plan create --title x",
            "plan start --run run-1 --request x",
            "plan add --run run-9 --kind implementor --title x",
            "plan edit --run run-1 --stage stage-1 --spec x",
            "plan edit --run run-1 --title y",
            "plan accept --run run-1 --stage stage-1",
            "plan update --run run-1 --stage stage-1 --status done",
            "plan pause --run run-1 --stop-workers",
            "plan archive --run run-1",
            "plan land --run run-1",
            "plan settings --run run-1",
            "worker done --outcome succeeded",
            "session new",
            "settings --default-cli omp",
            "role edit --charter x",
            "workspace knowledge verify kn-1",
            "workspace knowledge accept kp-1",
            "workspace knowledge flag kn-1",
            "check run --level affected",
            "release status --fetch",
            "release propose --repo api",
            "release propose --repo api --sha 0123abc --repo web --sha 4567def",
            "prod check run rows",
            "prod log --json",
            "workspace prod show",
            "message send --to coordinator --body x",
            "cmd {\"kind\":\"snapshot\"}",
        ] {
            assert!(!refused(allowed), "{allowed}");
        }
        for push in [
            "release push",
            "release push --repo api",
            "cmd {\"kind\":\"release-push\"}",
            "cmd {\"kind\":\"release-push-sha\"}",
        ] {
            assert!(refused(push), "{push}");
        }
        let why = refusal_for(
            "role:coordinator",
            &["sambl".into(), "release".into(), "push".into()],
        )
        .unwrap();
        assert!(why.contains("only the user's Push answer"), "{why}");
        assert!(why.contains("sambl release propose"), "{why}");
    }
}
