//! `sambl claude-account`: the Claude accounts Claude Code panes may run
//! under, each its own config folder with its own login
//! (docs/investigations/2026-12-multi-account.md). The daemon makes the
//! folder and watches it; the login is the user's, in the setup terminal.

use super::{fail, has_flag, parse_common, rpc_result, take_flag, Common};
use sambl_wire::{ClaudeAccountState, ClaudeAccountStatus, UsageSnapshot};

pub(crate) const CLAUDE_ACCOUNT_USAGE: [&str; 9] = [
    "  sambl claude-account [list] [--json] [common]  (every registered Claude account: id, label, state (ready, needs setup and why, duplicate of another, disabled), its folder, the signed-in email and its 5-hour and weekly usage; the default account runs without CLAUDE_CONFIG_DIR)",
    "  sambl claude-account add [--id <id>] [--label <text>] [--no-copy-settings] [common]  (makes the folder %USERPROFILE%\\.claude-<id> (an existing one is taken as it is) and registers it, off until it is set up; copies the default account's settings.json without env and auth helpers, CLAUDE.md, skills, agents, commands, output styles and keybindings unless --no-copy-settings, never a login; a login brief tells you the steps: run claude in its setup terminal, finish onboarding and sign in as the other claude.ai account. The id defaults to the label made a slug, else account-<n>)",
    "  sambl claude-account label <id> <text> [common]  (renames it; an account added without a label gets its email once signed in)",
    "  sambl claude-account enable <id> [common]  (turns it on, or on once it is set up; refused for a folder signed in to the same Claude account as another; also ends a needs-setup mark a login screen or failed sign-in set, once you fixed it)",
    "  sambl claude-account disable <id> [common]  (turns it off; the default account stays on)",
    "  sambl claude-account cloud-ready <id> on|off [common]  (marks whether cloud sessions may start on it: turn it on once you ran /web-setup (or connected GitHub on claude.ai/code) in its setup terminal; the default account is cloud ready unless turned off. A cloud step starts on a cloud-ready account with room and moves to another one near its limit)",
    "  sambl claude-account remove <id> [common]  (unregisters it; its folder, with its login and transcripts, stays where it is)",
    "  sambl claude-account setup <id> [--run <id>] [common]  (opens its setup terminal in a plan (default: the one account briefs go to): a shell with CLAUDE_CONFIG_DIR set to its folder and no SAMBL_* variables; run claude there to onboard and sign in. Sambl never signs in or reads a login)",
    "  sambl claude-account settings [--switch-at-5h <pct>|default] [--switch-at-7d <pct>|default] [--json] [common]  (shows or sets where Claude work switches to another account with room: at this percent of an account's 5-hour or weekly window (default 97 for both) its new starts go to the next account with room and its agents move there with their conversations; separate from the usage-near-limit warnings)",
];

/// `sambl claude-account <verb> ...`.
pub(crate) fn cmd_claude_account(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let verb = rest
        .first()
        .filter(|arg| !arg.starts_with("--"))
        .map(String::as_str)
        .unwrap_or("list");
    let words: Vec<&str> = rest
        .iter()
        .skip(1)
        .map(String::as_str)
        .filter(|arg| !arg.starts_with("--"))
        .collect();
    let id = || {
        words
            .first()
            .map(|id| id.to_string())
            .unwrap_or_else(|| fail(&format!("claude-account {verb} needs the account id")))
    };
    let edit = |label: Option<String>, enabled: Option<bool>, cloud_ready: Option<bool>| {
        serde_json::json!({
            "kind": "claude-account-edit",
            "account_id": id(),
            "label": label,
            "enabled": enabled,
            "cloud_ready": cloud_ready,
        })
    };
    let request = match verb {
        "list" => list(&common),
        "settings" => {
            let settings = super::settings::set_global(
                &common,
                super::settings::CLAUDE_ACCOUNT_FIELDS,
                &rest,
            );
            if common.json {
                let (five_hour, seven_day) =
                    serde_json::from_value::<sambl_wire::GlobalSettings>(settings.clone())
                        .unwrap_or_default()
                        .claude_switch_at();
                println!(
                    "{}",
                    serde_json::json!({
                        "switch_at_five_hour_pct": five_hour,
                        "switch_at_seven_day_pct": seven_day,
                    })
                );
            } else {
                print!("{}", super::settings::format_switch_at(&settings));
            }
            std::process::exit(0);
        }
        "add" => {
            let before = statuses(&common).0;
            rpc_result(
                &common,
                serde_json::json!({
                    "kind": "claude-account-add",
                    "id": take_flag(&rest, "--id", false),
                    "label": take_flag(&rest, "--label", false),
                    "copy_settings": !has_flag(&rest, "--no-copy-settings"),
                }),
            );
            let (after, usage) = statuses(&common);
            let Some(added) = after
                .iter()
                .find(|status| before.iter().all(|old| old.id != status.id))
            else {
                done(&common, "added");
            };
            if common.json {
                println!("{}", serde_json::to_string(added).unwrap_or_default());
            } else {
                println!("{}", line(added, usage.as_ref()));
                if added.state != ClaudeAccountState::Ready {
                    println!(
                        "Sign in there: a login brief has the steps; open its setup terminal with sambl claude-account setup {}",
                        added.id
                    );
                }
            }
            std::process::exit(0);
        }
        "label" => {
            let text = words.get(1..).unwrap_or_default().join(" ");
            if text.trim().is_empty() {
                fail("claude-account label needs <id> <text>");
            }
            edit(Some(text), None, None)
        }
        "enable" => edit(None, Some(true), None),
        "disable" => edit(None, Some(false), None),
        "cloud-ready" => {
            let on = match words.get(1).map(|word| word.to_ascii_lowercase()) {
                Some(word) if word == "on" => true,
                Some(word) if word == "off" => false,
                _ => fail("claude-account cloud-ready needs <id> on|off"),
            };
            edit(None, None, Some(on))
        }
        "remove" => serde_json::json!({
            "kind": "claude-account-remove",
            "account_id": id(),
        }),
        "setup" => serde_json::json!({
            "kind": "claude-account-setup",
            "account_id": id(),
            "run_id": take_flag(&rest, "--run", false),
        }),
        other => fail(&format!(
            "unknown claude-account verb '{other}' (list, add, label, enable, disable, cloud-ready, remove, setup, settings)"
        )),
    };
    rpc_result(&common, request);
    if verb == "setup" {
        println!(
            "Opened the setup terminal of {} (pane {}): run claude there, finish onboarding and sign in.",
            id(),
            sambl_wire::claude_setup_pane_id(&id()).0
        );
        std::process::exit(0);
    }
    let (after, usage) = statuses(&common);
    match after.iter().find(|status| status.id == id()) {
        Some(status) if common.json => {
            println!("{}", serde_json::to_string(status).unwrap_or_default())
        }
        Some(status) => println!("{}", line(status, usage.as_ref())),
        None => done(&common, "removed"),
    }
    std::process::exit(0);
}

fn done(common: &Common, what: &str) -> ! {
    if common.json {
        println!("{}", serde_json::json!({ "ok": what }));
    } else {
        println!("{what}");
    }
    std::process::exit(0);
}

/// The accounts and the usage the daemon serves in its snapshot.
fn statuses(common: &Common) -> (Vec<ClaudeAccountStatus>, Option<UsageSnapshot>) {
    let snapshot = super::lean_snapshot(common, false);
    let accounts = serde_json::from_value(snapshot["claude_accounts"].clone()).unwrap_or_default();
    let usage = serde_json::from_value(snapshot["usage"].clone()).ok();
    (accounts, usage)
}

fn list(common: &Common) -> ! {
    let (accounts, usage) = statuses(common);
    if common.json {
        println!("{}", serde_json::to_string(&accounts).unwrap_or_default());
        std::process::exit(0);
    }
    if accounts.is_empty() {
        println!("no Claude accounts known (an older daemon?)");
    }
    for account in &accounts {
        println!("{}", line(account, usage.as_ref()));
    }
    std::process::exit(0);
}

/// One account: `work  Work  ready  C:\…\.claude-work  work@x.y  5h 42% · 7d 61%`.
pub(crate) fn line(status: &ClaudeAccountStatus, usage: Option<&UsageSnapshot>) -> String {
    let state = match status.state {
        ClaudeAccountState::Ready => "ready".to_string(),
        ClaudeAccountState::Disabled => "disabled".to_string(),
        ClaudeAccountState::Duplicate => format!(
            "duplicate of {}",
            status.duplicate_of.as_deref().unwrap_or("another account")
        ),
        ClaudeAccountState::NeedsSetup => match &status.reason {
            Some(reason) => format!("needs setup: {reason}"),
            None => "needs setup".to_string(),
        },
    };
    let mut line = format!("{}  {}  {state}", status.id, status.label);
    if status.enable_when_ready {
        line.push_str(" (turns on once set up)");
    }
    if status.cloud_ready {
        line.push_str(", cloud ready");
    }
    if status.default {
        line.push_str(&format!(
            "  {} (default, no CLAUDE_CONFIG_DIR)",
            status.folder
        ));
    } else {
        line.push_str(&format!("  {}", status.folder));
    }
    if let Some(email) = &status.email {
        line.push_str(&format!("  {email}"));
    }
    if let Some(limits) = usage.and_then(|usage| {
        usage
            .accounts
            .iter()
            .find(|account| account.account == status.usage_account)
            .map(|account| &account.limits)
    }) {
        let reading = |reading: Option<&sambl_wire::UsageReading>| {
            reading.map_or("?".to_string(), |reading| {
                format!("{:.0}%", reading.used_percentage)
            })
        };
        line.push_str(&format!(
            "  5h {} · 7d {}",
            reading(limits.five_hour.as_ref()),
            reading(limits.seven_day.as_ref())
        ));
    }
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(state: ClaudeAccountState) -> ClaudeAccountStatus {
        ClaudeAccountStatus {
            id: "work".into(),
            label: "Work".into(),
            folder: r"C:\Users\u\.claude-work".into(),
            default: false,
            enabled: true,
            state,
            reason: None,
            email: Some("w@example.test".into()),
            organization: None,
            duplicate_of: None,
            enable_when_ready: false,
            cloud_ready: false,
            usage_account: r"C:\Users\u\.claude-work".into(),
        }
    }

    #[test]
    fn a_line_names_state_folder_email_and_usage() {
        let usage: UsageSnapshot = serde_json::from_value(serde_json::json!({"accounts": [{
            "account": r"C:\Users\u\.claude-work",
            "limits": {"five_hour": {"used_percentage": 42.0, "resets_at": "1", "observed_at": "1"}}
        }]}))
        .unwrap();
        assert_eq!(
            line(&status(ClaudeAccountState::Ready), Some(&usage)),
            r"work  Work  ready  C:\Users\u\.claude-work  w@example.test  5h 42% · 7d ?"
        );
        let mut setup = status(ClaudeAccountState::NeedsSetup);
        setup.reason = Some("not signed in".into());
        setup.enable_when_ready = true;
        assert!(line(&setup, None).contains("needs setup: not signed in (turns on once set up)"));
        let mut duplicate = status(ClaudeAccountState::Duplicate);
        duplicate.duplicate_of = Some("main".into());
        assert!(line(&duplicate, None).contains("duplicate of main"));
        let mut cloud = status(ClaudeAccountState::Ready);
        cloud.cloud_ready = true;
        assert!(line(&cloud, None).starts_with("work  Work  ready, cloud ready  "));
    }
}
