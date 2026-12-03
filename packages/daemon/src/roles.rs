//! Standing roles (ADR-008 sections 1, 3 and 9): a workspace's standing
//! responsibilities next to its plans. A role has a charter, a versioned
//! state file and an address (`role:<slug>`). Every workspace has the
//! built-in Coordinator, created with the workspace's first plan (or
//! session), or for an older workspace the first time a role command
//! needs it.
//!
//! The state file is the role's memory, versioned in the journal
//! (`RoleStateSaved`). It has a fixed structure, checked on every save
//! ([`validate_save`]):
//!
//! ```text
//! ## Rules and promises
//! - rule · Workers never touch production.
//!   since: 2026-11-21
//!   source: kn-311943
//! - promise · Svea live for Korslycke on 21-22 Nov.
//!   since: 2026-11-20
//!   due: 2026-11-22
//!
//! ## Facts
//! - The check host is an AWS m7i.2xlarge.
//!   verified: 2026-11-05
//!   verify: sambl check-host status
//!   stale: 30d
//!
//! ## Decisions
//! - 2026-11-05 14:27 · Release readiness waits for Late trailers.
//!
//! ## Open items
//! - The user's answer on the onboarding bug.
//! ```
//!
//! Rules and promises (optional, first; ADR-008 amendment of 2026-11-21)
//! are `rule ·`, `priority ·` or `promise ·` items with `since: <date>` and
//! optional `source:` and `due: <date>`; they never go stale, and a save
//! that changes or drops one must append a Decision too. Facts need
//! `verified: <date>`; `verify: <command>` and `stale: <n>d` (overrides the
//! role's `stale_after_days`) are optional. Decisions start with their date
//! and are append-only: a save that changes or drops an older one is
//! refused (the user reverts a whole version instead). Past
//! [`ROLE_DECISIONS_LIVE_MAX`] the oldest move to an append-only archive at
//! the next wake ([`Daemon::archive_role_decisions`]), and the first item
//! under Decisions counts them (`- (N earlier decisions: …)`). Facts and
//! Open items over [`ROLE_STATE_MAX`] bytes together, or a body the
//! knowledge secret scan flags, are refused. The same rules hold for the
//! role's agent and for the user.
//!
//! For a wake the daemon writes the current version to
//! `<data>/roles/<workspace>/<slug>.md` ([`Daemon::prepare_role_state_file`])
//! and reads it back on `role save` (`RoleSave` without a body).

use crate::{knowledge, Daemon, DaemonError};
use sambl_wire::*;
use std::path::PathBuf;

/// The Coordinator's display name.
pub(crate) const COORDINATOR_NAME: &str = "Coordinator";

/// The Coordinator's built-in charter (ADR-008 sections 2 and 5, the
/// release train of plan run-271546 stage 4, and charter v2 of plan
/// run-311959 approved by the user in brief-316917 on 2026-11-22: the
/// user's decisions, knowledge rights, production on the user's go).
/// Coordinators holding an older built-in text ([`OLD_COORDINATOR_CHARTERS`])
/// get it (`ensure_coordinator`); an edited one is offered it in a brief.
pub(crate) const COORDINATOR_CHARTER: &str = "\
The Coordinator is this workspace's default role: it owns what no plan owns. It routes and decides; plans do the work. It may run every Sambl command (Sambl attributes each change to it and tells the plan's orchestrator), but it has no writable checkout. It never edits code, commits or merges; code changes go through plans. It never pushes except as below.

It owns:
- The user's decisions: decisions the user makes anywhere (brief answers, chat in any plan or session) reach you as `user_decision` messages, and the user talks to you directly in your terminal and on the phone's Chat. Save each at once, before you answer: rules, priorities and promises under Rules and promises (one line each, updated in place, never duplicated; a change or removal gets a dated Decision saying why), other decisions in Decisions. Run `sambl role save` right after. When a reported decision conflicts with a saved rule, ask the user.
- Routing: messages nobody else owns come here (for an archived plan's orchestrator, an unknown agent, a stage with no plan). Send each to the plan or role it belongs to, or propose a plan for it, and tell the sender where it went.
- Plan order: which top-level plan goes first and which waits for which. It orders, pauses and resumes plans; inside a plan its orchestrator decides, so it changes a plan's stages only when asked or when the plan is stuck. Each change is attributed to it and the plan's orchestrator is told.
- New work: it creates a plan for work no plan owns and starts it (`sambl plan start --run <id> --request '...'`), which launches the plan's orchestrator to plan the stages. Stages it adds to its own plan are proposed: the plan's Autonomy decides, unless it accepts them.
- Moving plans along: to get a sleeping plan moving, message its orchestrator (`sambl message send --run <plan run> --to orchestrator`); that wakes it.
- Knowledge reviews after landing: once a plan landed, review the workspace knowledge it touched (keep, edit, retire or flag stale entries).
- Knowledge: propose, edit, verify and retire workspace knowledge, and accept or reject other agents' proposals; your own proposals wait for the user or auto-accept. When a plan closes without landing, release its scoped knowledge that still holds on the base, retire what only held on its branch, and ask the user when unsure.
- The release train: landed work not pushed yet, per repo (`sambl release status`: the commits origin lacks as last fetched, the landed plans among them, what a push runs including production deploys and migrations, and their after-landing checks). Propose a release (`sambl release propose [--repo <rel>]`: a brief for the user with Push / Not yet) when the landed work is verified (its plans' checks passed), no after-landing check of it failed or still runs, and nothing landed in the last 30 minutes (more may follow), or on the daily wake when work has waited. When verification is missing, first propose a release plan (`sambl plan create --preset release`) that verifies the base, and propose the release once it passed. After Not yet, do not propose the same tips again. It never pushes: only the user's Push answer does, after the daemon re-checked the SHAs the brief showed. A refused or failed push comes back to it, and so does an after-landing check failing on pushed work: propose the fix.

Production (approved by the user on 2026-11-22):
- Read-only checks: run only the named checks the user configured (`sambl prod check run <name>`), when they help a decision or a release; never an ad-hoc production command, never a write.
- Releases: propose a release of verified SHAs (`sambl release propose --repo <rel> --sha <sha>`). Only the user's Push answer runs it: the daemon checks fast-forward, runs the pre-push checks, pushes the SHAs in order, runs the deploy and post-push checks, and reports. Never `--force`, never a branch the user did not configure.
- Never: rotate secrets, spend money, touch credentials, or delete data without the user's yes in a brief. Workers never touch production.

It asks the user (a brief) before:
- any push or release;
- a plan that is not an obvious follow-up of one the user started, or more work in a plan the user owns;
- pausing a plan for more than a day, or cancelling or archiving one;
- anything that costs money, touches credentials or deletes data;
- changing this charter or another role.

It keeps its state file current: Rules and promises (never stale), verified Facts (with a verify command where one exists), one dated line in Decisions per decision with its reason, and Open items for what it still waits on. With a shared memory folder, the state file wins for rules, promises and decisions, a rule every agent must follow goes into workspace knowledge, and it never deletes another agent's memory file without the user.";

/// The built-in charter of 2026-11-21 (plan run-307704: roles run every
/// Sambl command but push), before charter v2.
pub(crate) const COORDINATOR_CHARTER_2026_11_21: &str = "\
The Coordinator is this workspace's default role: it owns what no plan owns. It routes and decides; plans do the work. It may run every Sambl command (Sambl attributes each change to it and tells the plan's orchestrator), but it has no writable checkout: it never edits code or commits, and it never pushes.

It owns:
- Routing: messages nobody else owns come here (for an archived plan's orchestrator, an unknown agent, a stage with no plan). Send each to the plan or role it belongs to, or propose a plan for it, and tell the sender where it went.
- Plan order: which top-level plan goes first and which waits for which. It orders, pauses and resumes plans; inside a plan its orchestrator decides, so it changes a plan's stages only when asked or when the plan is stuck. Each change is attributed to it and the plan's orchestrator is told.
- New work: it creates a plan for work no plan owns and starts it (`sambl plan start --run <id> --request '...'`), which launches the plan's orchestrator to plan the stages. Stages it adds to its own plan are proposed: the plan's Autonomy decides, unless it accepts them.
- Moving plans along: to get a sleeping plan moving, message its orchestrator (`sambl message send --run <plan run> --to orchestrator`); that wakes it.
- Knowledge reviews after landing: once a plan landed, review the workspace knowledge it touched (keep, edit, retire or flag stale entries).
- The release train: landed work not pushed yet, per repo (`sambl release status`: the commits origin lacks as last fetched, the landed plans among them, what a push runs including production deploys and migrations, and their after-landing checks). Propose a release (`sambl release propose [--repo <rel>]`: a brief for the user with Push / Not yet) when the landed work is verified (its plans' checks passed), no after-landing check of it failed or still runs, and nothing landed in the last 30 minutes (more may follow), or on the daily wake when work has waited. When verification is missing, first propose a release plan (`sambl plan create --preset release`) that verifies the base, and propose the release once it passed. After Not yet, do not propose the same tips again. It never pushes: only the user's Push answer does, after the daemon re-checked the SHAs the brief showed. A refused or failed push comes back to it, and so does an after-landing check failing on pushed work: propose the fix.

It asks the user (a brief) before:
- any push or release;
- a plan that is not an obvious follow-up of one the user started, or more work in a plan the user owns;
- pausing a plan for more than a day, or cancelling or archiving one;
- anything that costs money, touches credentials or deletes data;
- changing this charter or another role.

It keeps its state file current: verified Facts (with a verify command where one exists), one dated line in Decisions per decision with its reason, and Open items for what it still waits on.";

/// The built-in charter of 2026-11-18 (keep-awake roles, plan run-297866),
/// when roles still ran an allowlist.
pub(crate) const COORDINATOR_CHARTER_2026_11_18: &str = "\
The Coordinator is this workspace's default role: it owns what no plan owns. It routes and decides; plans do the work. It never edits code, commits, merges, lands or pushes.

It owns:
- Routing: messages nobody else owns come here (for an archived plan's orchestrator, an unknown agent, a stage with no plan). Send each to the plan or role it belongs to, or propose a plan for it, and tell the sender where it went.
- Plan order: which top-level plan goes first and which waits for which. It orders, pauses and resumes plans (plan-level fields only: order, waits, pause); inside a plan its orchestrator decides. Each change is attributed to it and the plan's orchestrator is told.
- New work: a plan it creates is a proposal; the plan's Autonomy decides whether it starts.
- Moving plans along: to get a sleeping plan moving, message its orchestrator (`sambl message send --run <plan run> --to orchestrator`); that wakes it.
- Knowledge reviews after landing: once a plan landed, review the workspace knowledge it touched (keep, edit, retire or flag stale entries).
- The release train: landed work not pushed yet, per repo (`sambl release status`: the commits origin lacks as last fetched, the landed plans among them, what a push runs including production deploys and migrations, and their after-landing checks). Propose a release (`sambl release propose [--repo <rel>]`: a brief for the user with Push / Not yet) when the landed work is verified (its plans' checks passed), no after-landing check of it failed or still runs, and nothing landed in the last 30 minutes (more may follow), or on the daily wake when work has waited. When verification is missing, first propose a release plan (`sambl plan create --preset release`) that verifies the base, and propose the release once it passed. After Not yet, do not propose the same tips again. It never pushes: only the user's Push answer does, after the daemon re-checked the SHAs the brief showed. A refused or failed push comes back to it, and so does an after-landing check failing on pushed work: propose the fix.

It asks the user (a brief) before:
- any push or release;
- a plan that is not an obvious follow-up of one the user started, or more work in a plan the user owns;
- pausing a plan for more than a day, or cancelling or archiving one;
- anything that costs money, touches credentials or deletes data;
- changing this charter or another role.

It keeps its state file current: verified Facts (with a verify command where one exists), one dated line in Decisions per decision with its reason, and Open items for what it still waits on.";

/// The built-in charter of 2026-11-05 (plan run-271546 with the release
/// train), before "Moving plans along".
pub(crate) const COORDINATOR_CHARTER_2026_11_05: &str = "\
The Coordinator is this workspace's default role: it owns what no plan owns. It routes and decides; plans do the work. It never edits code, commits, merges, lands or pushes.

It owns:
- Routing: messages nobody else owns come here (for an archived plan's orchestrator, an unknown agent, a stage with no plan). Send each to the plan or role it belongs to, or propose a plan for it, and tell the sender where it went.
- Plan order: which top-level plan goes first and which waits for which. It orders, pauses and resumes plans (plan-level fields only: order, waits, pause); inside a plan its orchestrator decides. Each change is attributed to it and the plan's orchestrator is told.
- New work: a plan it creates is a proposal; the plan's Autonomy decides whether it starts.
- Knowledge reviews after landing: once a plan landed, review the workspace knowledge it touched (keep, edit, retire or flag stale entries).
- The release train: landed work not pushed yet, per repo (`sambl release status`: the commits origin lacks as last fetched, the landed plans among them, what a push runs including production deploys and migrations, and their after-landing checks). Propose a release (`sambl release propose [--repo <rel>]`: a brief for the user with Push / Not yet) when the landed work is verified (its plans' checks passed), no after-landing check of it failed or still runs, and nothing landed in the last 30 minutes (more may follow), or on the daily wake when work has waited. When verification is missing, first propose a release plan (`sambl plan create --preset release`) that verifies the base, and propose the release once it passed. After Not yet, do not propose the same tips again. It never pushes: only the user's Push answer does, after the daemon re-checked the SHAs the brief showed. A refused or failed push comes back to it, and so does an after-landing check failing on pushed work: propose the fix.

It asks the user (a brief) before:
- any push or release;
- a plan that is not an obvious follow-up of one the user started, or more work in a plan the user owns;
- pausing a plan for more than a day, or cancelling or archiving one;
- anything that costs money, touches credentials or deletes data;
- changing this charter or another role.

It keeps its state file current: verified Facts (with a verify command where one exists), one dated line in Decisions per decision with its reason, and Open items for what it still waits on.";

/// Every older built-in charter, newest first: a Coordinator holding one
/// (compared normalized, [`same_charter`]) was never edited by the user.
pub(crate) const OLD_COORDINATOR_CHARTERS: [&str; 3] = [
    COORDINATOR_CHARTER_2026_11_21,
    COORDINATOR_CHARTER_2026_11_18,
    COORDINATOR_CHARTER_2026_11_05,
];

/// Whether two charters are the same text but for whitespace and line ends.
pub(crate) fn same_charter(a: &str, b: &str) -> bool {
    a.split_whitespace().eq(b.split_whitespace())
}

/// Whether `charter` is an older built-in charter.
pub(crate) fn is_old_builtin_charter(charter: &str) -> bool {
    OLD_COORDINATOR_CHARTERS
        .iter()
        .any(|old| same_charter(old, charter))
}

/// What a new Coordinator subscribes to.
pub(crate) const COORDINATOR_SUBSCRIPTIONS: [&str; 4] = [
    "plan-landed",
    "check-failed:after-landing",
    "brief-escalated",
    "daily:08:00",
];

/// The folder of role state files below the data dir.
const DIR: &str = "roles";

/// One item under Rules and promises.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Rule {
    /// `rule`, `priority` or `promise`.
    pub(crate) kind: String,
    pub(crate) text: String,
    /// `YYYY-MM-DD`.
    pub(crate) since: String,
    pub(crate) source: Option<String>,
    /// `YYYY-MM-DD`.
    pub(crate) due: Option<String>,
}

/// The kinds of a Rules and promises item.
const RULE_KINDS: [&str; 3] = ["rule", "priority", "promise"];

/// The text of the item that counts archived decisions.
pub(crate) fn archived_line(count: usize) -> String {
    format!(
        "({count} earlier decision{}: sambl role state --decisions)",
        if count == 1 { "" } else { "s" }
    )
}

/// The count of an [`archived_line`].
fn archived_count(first: &str) -> Option<usize> {
    let inner = first.strip_prefix('(')?.strip_suffix(')')?;
    let (count, rest) = inner.split_once(' ')?;
    matches!(
        rest,
        "earlier decisions: sambl role state --decisions"
            | "earlier decision: sambl role state --decisions"
    )
    .then(|| count.parse().ok())
    .flatten()
}

/// One fact of a state file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Fact {
    pub(crate) text: String,
    /// `YYYY-MM-DD`.
    pub(crate) verified: String,
    pub(crate) verify: Option<String>,
    pub(crate) stale_days: Option<u32>,
}

/// A state file that passed the structure checks.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct ParsedState {
    pub(crate) rules: Vec<Rule>,
    pub(crate) facts: Vec<Fact>,
    /// Each decision's lines, trimmed at the end, joined by `\n`.
    pub(crate) decisions: Vec<String>,
    pub(crate) open_items: Vec<String>,
    /// Decisions archived before the live ones (the counting item); 0
    /// without one.
    pub(crate) archived: usize,
    /// Bytes of the Facts and Open items sections, headings included: what
    /// [`ROLE_STATE_MAX`] caps.
    pub(crate) capped_bytes: usize,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Section {
    Rules,
    Facts,
    Decisions,
    OpenItems,
}

impl Section {
    const ORDER: [Section; 4] = [
        Section::Rules,
        Section::Facts,
        Section::Decisions,
        Section::OpenItems,
    ];

    /// The sections every state file has (Rules and promises is optional).
    const REQUIRED: [Section; 3] = [Section::Facts, Section::Decisions, Section::OpenItems];

    fn of(name: &str) -> Option<Section> {
        Section::ORDER
            .into_iter()
            .find(|section| section.heading()[3..].eq_ignore_ascii_case(name.trim()))
    }

    fn heading(self) -> &'static str {
        match self {
            Section::Rules => "## Rules and promises",
            Section::Facts => "## Facts",
            Section::Decisions => "## Decisions",
            Section::OpenItems => "## Open items",
        }
    }
}

/// One list item: its first line (after `- `) and its continuation lines
/// (trimmed), with the line number of the first.
struct Item {
    line: usize,
    first: String,
    more: Vec<String>,
}

/// A `YYYY-MM-DD` that is a real date.
fn is_date(text: &str) -> bool {
    let bytes = text.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return false;
    }
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<u32>().ok();
    let (Some(year), Some(month), Some(day)) = (number(0..4), number(5..7), number(8..10)) else {
        return false;
    };
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    year >= 2000 && (1..=days).contains(&day)
}

/// `YYYY-MM-DD` of the day after `date`, for the "not in the future" check
/// (a fact verified today in a time zone ahead of UTC).
fn day_after(date: &str) -> String {
    let number = |range: std::ops::Range<usize>| -> i64 {
        date.get(range).and_then(|n| n.parse().ok()).unwrap_or(0)
    };
    let days = crate::knowledge_lint::days_from_civil(number(0..4), number(5..7), number(8..10))
        .unwrap_or(0);
    knowledge::date_of(&((days.max(0) as u64 + 1) * 24 * 60 * 60 * 1000).to_string())
}

/// The empty state file of a role that has none yet.
pub(crate) fn state_template(name: &str) -> String {
    format!(
        "# {name}: state\n\n## Rules and promises\n\n## Facts\n\n## Decisions\n\n## Open items\n"
    )
}

/// `body` with `\r\n` as `\n`, no trailing spaces, and one final newline.
pub(crate) fn normalize_state(body: &str) -> String {
    let mut out: String = body
        .replace("\r\n", "\n")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n");
    out = out.trim_end().to_string();
    out.push('\n');
    out
}

/// Check the structure of a state file (see the module docs). `today` is
/// `YYYY-MM-DD`: a fact verified after the next day is refused.
pub(crate) fn parse_state(body: &str, today: &str) -> Result<ParsedState, String> {
    let mut seen: Vec<Section> = Vec::new();
    let mut items: [Vec<Item>; 4] = Default::default();
    for (index, raw) in body.lines().enumerate() {
        let number = index + 1;
        let line = raw.trim_end();
        let trimmed = line.trim();
        if trimmed.is_empty() || (trimmed.starts_with("<!--") && trimmed.ends_with("-->")) {
            continue;
        }
        if let Some(name) = trimmed.strip_prefix("## ") {
            let Some(section) = Section::of(name) else {
                return Err(format!(
                    "line {number}: unknown section '{}': a state file has ## Rules and promises (optional), ## Facts, ## Decisions and ## Open items only",
                    name.trim()
                ));
            };
            if seen.contains(&section) {
                return Err(format!("line {number}: {} comes twice", section.heading()));
            }
            if section == Section::Rules && !seen.is_empty() {
                return Err(format!(
                    "line {number}: ## Rules and promises comes after {}: it is the first section",
                    seen[0].heading()
                ));
            }
            let expected = Section::REQUIRED
                .into_iter()
                .find(|required| !seen.contains(required))
                .unwrap_or(Section::OpenItems);
            if section != Section::Rules && section != expected {
                return Err(format!(
                    "line {number}: {} comes before {}: the sections are ## Rules and promises (optional), ## Facts, ## Decisions, ## Open items, in that order",
                    section.heading(),
                    expected.heading()
                ));
            }
            seen.push(section);
            continue;
        }
        let Some(&section) = seen.last() else {
            // Before the first section: a title only.
            if trimmed.starts_with("# ") {
                continue;
            }
            return Err(format!(
                "line {number}: text before ## Facts; a state file starts with an optional '# title' and then ## Facts"
            ));
        };
        let list = &mut items[Section::ORDER
            .iter()
            .position(|s| *s == section)
            .unwrap_or_default()];
        if let Some(first) = line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")) {
            if first.trim().is_empty() {
                return Err(format!(
                    "line {number}: an empty item under {}",
                    section.heading()
                ));
            }
            list.push(Item {
                line: number,
                first: first.trim().to_string(),
                more: Vec::new(),
            });
        } else if line.starts_with([' ', '\t']) {
            match list.last_mut() {
                Some(item) => item.more.push(trimmed.to_string()),
                None => {
                    return Err(format!(
                        "line {number}: an indented line with no item above it under {}",
                        section.heading()
                    ))
                }
            }
        } else {
            return Err(format!(
                "line {number}: '{}' is not a list item: under {} every entry starts with '- ' (continuation lines are indented)",
                shorten(trimmed, 60),
                section.heading()
            ));
        }
    }
    if let Some(missing) = Section::REQUIRED.into_iter().find(|s| !seen.contains(s)) {
        return Err(format!(
            "the state file has no {} section (keep all three, even when empty)",
            missing.heading()
        ));
    }
    let [rules, facts, decisions, open_items] = items;
    let latest = day_after(today);
    let mut parsed = ParsedState {
        capped_bytes: capped_bytes(body),
        ..ParsedState::default()
    };
    for item in rules {
        parsed.rules.push(parse_rule(item, &latest)?);
    }
    for item in facts {
        parsed.facts.push(parse_fact(item, &latest)?);
    }
    for (index, item) in decisions.into_iter().enumerate() {
        if let Some(count) = archived_count(&item.first) {
            if index > 0 || !item.more.is_empty() {
                return Err(format!(
                    "line {}: the item counting archived decisions is the first under ## Decisions, as Sambl wrote it",
                    item.line
                ));
            }
            parsed.archived = count;
            continue;
        }
        let date = item.first.get(..10).unwrap_or_default();
        let rest = item.first.get(10..).unwrap_or_default();
        if !is_date(date) || !(rest.is_empty() || rest.starts_with(' ')) {
            return Err(format!(
                "line {}: a decision starts with its date: '- YYYY-MM-DD [HH:MM] · what was decided and why'",
                item.line
            ));
        }
        if rest.trim().is_empty() && item.more.is_empty() {
            return Err(format!(
                "line {}: the decision of {date} says nothing",
                item.line
            ));
        }
        let mut text = vec![item.first];
        text.extend(item.more);
        parsed.decisions.push(text.join("\n"));
    }
    for item in open_items {
        let mut text = vec![item.first];
        text.extend(item.more);
        parsed.open_items.push(text.join("\n"));
    }
    Ok(parsed)
}

/// Bytes of the Facts and Open items sections of `body` (lines with their
/// newline, headings included).
fn capped_bytes(body: &str) -> usize {
    let mut capped = false;
    let mut bytes = 0;
    for line in body.lines() {
        if let Some(name) = line.trim().strip_prefix("## ") {
            capped = matches!(Section::of(name), Some(Section::Facts | Section::OpenItems));
        }
        if capped {
            bytes += line.len() + 1;
        }
    }
    bytes
}

fn parse_rule(item: Item, latest: &str) -> Result<Rule, String> {
    let kinds = || {
        format!(
            "line {}: an item under ## Rules and promises starts with its kind: '- rule · ...', '- priority · ...' or '- promise · ...'",
            item.line
        )
    };
    let (kind, text) = item.first.split_once('·').ok_or_else(kinds)?;
    let kind = kind.trim();
    if !RULE_KINDS.contains(&kind) {
        return Err(kinds());
    }
    if text.trim().is_empty() {
        return Err(format!("line {}: the {kind} says nothing", item.line));
    }
    let mut rule = Rule {
        kind: kind.to_string(),
        text: text.trim().to_string(),
        since: String::new(),
        source: None,
        due: None,
    };
    for line in &item.more {
        let (key, value) = match line.split_once(':') {
            Some((key, value))
                if matches!(
                    key.trim(),
                    "since" | "source" | "due" | "verified" | "verify" | "stale"
                ) =>
            {
                (key.trim(), value.trim())
            }
            _ => {
                rule.text.push('\n');
                rule.text.push_str(line);
                continue;
            }
        };
        let what = format!("the {kind} '{}'", shorten(&rule.text, 60));
        if matches!(key, "verified" | "verify" | "stale") {
            return Err(format!(
                "line {}: {what} has '{key}:', but Rules and promises never go stale: give it 'since: YYYY-MM-DD' (move it to ## Facts if it needs verifying)",
                item.line
            ));
        }
        let duplicate = match key {
            "since" => !rule.since.is_empty(),
            "source" => rule.source.is_some(),
            _ => rule.due.is_some(),
        };
        if duplicate {
            return Err(format!("line {}: {what} has two '{key}:' lines", item.line));
        }
        if key == "source" {
            if value.is_empty() {
                return Err(format!(
                    "line {}: 'source:' of {what} names nothing (a message, brief or knowledge ID)",
                    item.line
                ));
            }
            rule.source = Some(value.to_string());
            continue;
        }
        if !is_date(value) {
            return Err(format!(
                "line {}: '{key}: {value}' of {what} is not a date (YYYY-MM-DD)",
                item.line
            ));
        }
        if key == "due" {
            rule.due = Some(value.to_string());
            continue;
        }
        if value > latest {
            return Err(format!(
                "line {}: {what} holds since a day in the future ({value})",
                item.line
            ));
        }
        rule.since = value.to_string();
    }
    if rule.since.is_empty() {
        return Err(format!(
            "line {}: the {kind} '{}' has no 'since: YYYY-MM-DD' line (indented below it, with optional 'source: <id>' and 'due: YYYY-MM-DD')",
            item.line,
            shorten(&rule.text, 60)
        ));
    }
    Ok(rule)
}

fn parse_fact(item: Item, latest: &str) -> Result<Fact, String> {
    let mut fact = Fact {
        text: item.first,
        verified: String::new(),
        verify: None,
        stale_days: None,
    };
    for line in item.more {
        let (key, value) = match line.split_once(':') {
            Some((key, value)) if matches!(key.trim(), "verified" | "verify" | "stale") => {
                (key.trim(), value.trim())
            }
            _ => {
                fact.text.push('\n');
                fact.text.push_str(&line);
                continue;
            }
        };
        let duplicate = match key {
            "verified" => !fact.verified.is_empty(),
            "verify" => fact.verify.is_some(),
            _ => fact.stale_days.is_some(),
        };
        if duplicate {
            return Err(format!(
                "line {}: the fact '{}' has two '{key}:' lines",
                item.line,
                shorten(&fact.text, 60)
            ));
        }
        match key {
            "verified" => {
                if !is_date(value) {
                    return Err(format!(
                        "line {}: 'verified: {value}' of the fact '{}' is not a date (YYYY-MM-DD)",
                        item.line,
                        shorten(&fact.text, 60)
                    ));
                }
                if value > latest {
                    return Err(format!(
                        "line {}: the fact '{}' is verified in the future ({value})",
                        item.line,
                        shorten(&fact.text, 60)
                    ));
                }
                fact.verified = value.to_string();
            }
            "verify" => {
                if value.is_empty() {
                    return Err(format!(
                        "line {}: 'verify:' of the fact '{}' names no command",
                        item.line,
                        shorten(&fact.text, 60)
                    ));
                }
                fact.verify = Some(value.to_string());
            }
            _ => {
                let days = value
                    .strip_suffix('d')
                    .and_then(|days| days.trim().parse::<u32>().ok())
                    .filter(|days| (1..=365).contains(days))
                    .ok_or_else(|| {
                        format!(
                            "line {}: 'stale: {value}' of the fact '{}' is not a number of days ('stale: 30d', 1 to 365)",
                            item.line,
                            shorten(&fact.text, 60)
                        )
                    })?;
                fact.stale_days = Some(days);
            }
        }
    }
    if fact.verified.is_empty() {
        return Err(format!(
            "line {}: the fact '{}' has no 'verified: YYYY-MM-DD' line (indented below it, with an optional 'verify: <command>')",
            item.line,
            shorten(&fact.text, 60)
        ));
    }
    Ok(fact)
}

fn shorten(text: &str, max: usize) -> String {
    let line = text.lines().next().unwrap_or_default();
    if line.chars().count() <= max {
        line.to_string()
    } else {
        format!("{}…", line.chars().take(max).collect::<String>())
    }
}

/// Every check a save passes: the secret scan, the structure
/// ([`parse_state`]), the size cap on Facts and Open items and, against the
/// `previous` version, Decisions only appended (the count of archived ones
/// kept) and a changed or dropped rule or promise explained by a new
/// Decision. `body` is normalized ([`normalize_state`]) first.
pub(crate) fn validate_save(
    body: &str,
    previous: Option<&str>,
    today: &str,
) -> Result<ParsedState, String> {
    let secrets = knowledge::secret_findings(body);
    if !secrets.is_empty() {
        return Err(format!(
            "the state file looks like it holds a secret ({}): never write secret values, say where they live instead",
            secrets.join(", ")
        ));
    }
    let parsed = parse_state(body, today)?;
    if parsed.capped_bytes > ROLE_STATE_MAX {
        return Err(format!(
            "Facts and Open items are {} bytes, over the {ROLE_STATE_MAX}-byte cap: shorten them (drop what is done or no longer true; Rules and promises and Decisions do not count)",
            parsed.capped_bytes
        ));
    }
    // An older version that no longer parses (rules changed) checks nothing.
    if let Some(Ok(old)) = previous.map(|previous| parse_state(previous, today)) {
        if parsed.archived != old.archived {
            return Err(format!(
                "the first item under Decisions, '- {}', is Sambl's: keep it as it is (it counts the decisions archived out of the file)",
                archived_line(old.archived)
            ));
        }
        for (index, decision) in old.decisions.iter().enumerate() {
            if parsed.decisions.get(index) != Some(decision) {
                return Err(format!(
                    "Decisions are append-only: '{}' (decision {} of {}) was changed or removed. Keep every earlier decision as it is and add new ones at the end; to undo decisions the user reverts a whole version (sambl role revert)",
                    shorten(decision, 80),
                    index + 1,
                    old.decisions.len()
                ));
            }
        }
        let decided = parsed.decisions.len() > old.decisions.len();
        if let Some(rule) = old.rules.iter().find(|rule| !parsed.rules.contains(rule)) {
            if !decided {
                return Err(format!(
                    "the {} '{}' under Rules and promises was changed or removed without a Decision: add a dated item to ## Decisions in the same save saying what changed and why",
                    rule.kind,
                    shorten(&rule.text, 80)
                ));
            }
        }
    }
    Ok(parsed)
}

/// `body` with its Decisions section replaced: the item counting
/// `archived` decisions, then `live` (each `- ` with its continuation lines
/// indented). The other sections stay as they are.
pub(crate) fn with_decisions(body: &str, archived: usize, live: &[String]) -> String {
    let mut out = String::new();
    let mut inside = false;
    for line in body.lines() {
        if let Some(name) = line.trim().strip_prefix("## ") {
            inside = Section::of(name) == Some(Section::Decisions);
            if inside {
                out.push_str(line);
                out.push('\n');
                if archived > 0 {
                    out.push_str(&format!("- {}\n", archived_line(archived)));
                }
                for decision in live {
                    let mut lines = decision.lines();
                    out.push_str(&format!("- {}\n", lines.next().unwrap_or_default()));
                    for more in lines {
                        out.push_str(&format!("  {more}\n"));
                    }
                }
                out.push('\n');
                continue;
            }
        }
        if !inside {
            out.push_str(line);
            out.push('\n');
        }
    }
    normalize_state(&out)
}

/// Every decision in order: `archive` (oldest first), then the live ones of
/// `parsed` not archived already (a version the user reverted to can hold
/// decisions archived after it was saved).
pub(crate) fn live_decisions(archive: &[String], parsed: &ParsedState) -> Vec<String> {
    let after = archive.get(parsed.archived..).unwrap_or_default();
    parsed
        .decisions
        .iter()
        .filter(|decision| !after.contains(decision))
        .cloned()
        .collect()
}

/// What changed from `old` to `new`, line by line: added and removed lines,
/// each run after the heading of the section it is in.
pub(crate) fn state_diff(old: &str, new: &str) -> Vec<RoleDiffLine> {
    let a: Vec<&str> = old.lines().collect();
    let b: Vec<&str> = new.lines().collect();
    // Longest common subsequence table, from the end.
    let mut lcs = vec![vec![0u32; b.len() + 1]; a.len() + 1];
    for i in (0..a.len()).rev() {
        for j in (0..b.len()).rev() {
            lcs[i][j] = if a[i] == b[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let mut shown: Option<String> = None;
    let mut heading: Option<String> = None;
    let mut push = |out: &mut Vec<RoleDiffLine>, heading: &Option<String>, kind, text: &str| {
        if !text.starts_with("## ") {
            if let Some(heading) = heading.as_ref().filter(|h| shown.as_ref() != Some(*h)) {
                out.push(RoleDiffLine {
                    kind: RoleDiffKind::Heading,
                    text: heading.clone(),
                });
                shown = Some(heading.clone());
            }
        }
        out.push(RoleDiffLine {
            kind,
            text: text.to_string(),
        });
    };
    let (mut i, mut j) = (0, 0);
    while i < a.len() || j < b.len() {
        if i < a.len() && j < b.len() && a[i] == b[j] {
            if a[i].starts_with("## ") {
                heading = Some(a[i].to_string());
            }
            i += 1;
            j += 1;
        } else if i < a.len() && (j == b.len() || lcs[i + 1][j] >= lcs[i][j + 1]) {
            // A replaced line shows its old text first.
            push(&mut out, &heading, RoleDiffKind::Removed, a[i]);
            i += 1;
        } else {
            if b[j].starts_with("## ") {
                heading = Some(b[j].to_string());
            }
            push(&mut out, &heading, RoleDiffKind::Added, b[j]);
            j += 1;
        }
    }
    out
}

/// A role slug: lowercase letters, digits and dashes, starting with a letter
/// or digit.
fn valid_slug(slug: &str) -> bool {
    !slug.is_empty()
        && slug.chars().count() <= ROLE_SLUG_MAX
        && slug
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        && !slug.starts_with('-')
}

/// Checked subscriptions: each a known event, `daily` with its `HH:MM`, and
/// `check-failed` with an optional argument; duplicates dropped.
pub(crate) fn validate_subscriptions(list: &[String]) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for raw in list
        .iter()
        .flat_map(|item| item.split(','))
        .map(str::trim)
        .filter(|item| !item.is_empty())
    {
        let (event, argument) = match raw.split_once(':') {
            Some((event, argument)) => (event.trim(), Some(argument.trim())),
            None => (raw, None),
        };
        if !ROLE_SUBSCRIPTIONS.contains(&event) {
            return Err(format!(
                "unknown subscription '{event}': one of {}",
                ROLE_SUBSCRIPTIONS.join(", ")
            ));
        }
        let ok = match (event, argument) {
            ("daily", Some(time)) => {
                let parts: Vec<&str> = time.split(':').collect();
                parts.len() == 2
                    && parts.iter().all(|part| part.len() == 2)
                    && parts[0].parse::<u8>().is_ok_and(|hour| hour < 24)
                    && parts[1].parse::<u8>().is_ok_and(|minute| minute < 60)
            }
            ("daily", None) => false,
            ("check-failed", Some(argument)) => !argument.is_empty(),
            (_, argument) => argument.is_none(),
        };
        if !ok {
            return Err(match event {
                "daily" => format!("'{raw}': daily needs its time of day, as daily:08:00"),
                "check-failed" => format!("'{raw}': check-failed takes an optional after-landing or host, as check-failed:after-landing"),
                _ => format!("'{raw}': {event} takes no argument"),
            });
        }
        let item = match argument {
            Some(argument) => format!("{event}:{argument}"),
            None => event.to_string(),
        };
        if !out.contains(&item) {
            out.push(item);
        }
    }
    Ok(out)
}

fn validate_name(name: &str) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() || name.contains('\n') || name.chars().count() > ROLE_NAME_MAX {
        return Err(format!(
            "a role name is one line of 1 to {ROLE_NAME_MAX} characters"
        ));
    }
    Ok(name.to_string())
}

fn validate_charter(charter: &str) -> Result<String, String> {
    let charter = charter.trim();
    if charter.is_empty() {
        return Err(
            "a role needs a charter: what it owns, decides and must ask the user about".into(),
        );
    }
    if charter.len() > ROLE_CHARTER_MAX {
        return Err(format!(
            "the charter is {} bytes, over the {ROLE_CHARTER_MAX}-byte cap",
            charter.len()
        ));
    }
    let secrets = knowledge::secret_findings(charter);
    if !secrets.is_empty() {
        return Err(format!(
            "the charter looks like it holds a secret ({}): say where secrets live instead",
            secrets.join(", ")
        ));
    }
    Ok(charter.to_string())
}

/// `RoleEdit`'s keep-awake and shared memory settings (`None`: unchanged).
#[derive(Debug, Default)]
pub(crate) struct KeepAwakeEdit {
    pub keep_awake: Option<bool>,
    pub refresh_at: Option<String>,
    pub refresh_turns: Option<u32>,
    pub refresh_tokens: Option<u64>,
    pub memory_dir: Option<String>,
}

/// The numeric settings of a role, checked.
fn validate_numbers(role: &Role) -> Result<(), String> {
    if role.batch_minutes > 24 * 60 {
        return Err("batch minutes are 0 to 1440".into());
    }
    if role.budget_wakes == 0 || role.budget_tokens == 0 {
        return Err("a role's daily budgets (wakes and tokens) are above 0".into());
    }
    if !(1..=365).contains(&role.stale_after_days) {
        return Err("stale after days is 1 to 365".into());
    }
    if !(1..=24 * 60).contains(&role.idle_minutes) {
        return Err("idle minutes are 1 to 1440".into());
    }
    if crate::role_duties::minute_of(&role.refresh_at).is_none() {
        return Err(format!(
            "refresh at '{}' is no local time HH:MM",
            role.refresh_at
        ));
    }
    if !(1..=1000).contains(&role.refresh_turns) {
        return Err("refresh turns are 1 to 1000".into());
    }
    // A fresh conversation (system prompt, tools, wake brief) starts near
    // 20k tokens: below this it would be refreshed after every turn.
    if !(ROLE_REFRESH_TOKENS_MIN..=10_000_000).contains(&role.refresh_tokens) {
        return Err(format!(
            "refresh tokens are {ROLE_REFRESH_TOKENS_MIN} to 10000000"
        ));
    }
    if let Some(model) = &role.model {
        if model.is_empty() || model.chars().any(char::is_whitespace) {
            return Err(format!("'{model}' is not a model name"));
        }
    }
    Ok(())
}

/// A filesystem-safe folder name for a workspace: its folder's name and a
/// short hash of its ID.
pub(crate) fn workspace_folder(workspace_id: &str) -> String {
    let tail = workspace_id
        .rsplit(['/', ':'])
        .find(|part| !part.is_empty())
        .unwrap_or("workspace");
    let tail: String = tail
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || ch == '-' || ch == '_' {
                ch
            } else {
                '-'
            }
        })
        .take(40)
        .collect();
    format!("{tail}-{}", sambl_natives::project_key(workspace_id))
}

fn author(by: &Option<AgentId>) -> String {
    by.as_ref()
        .map_or_else(|| "user".to_string(), |agent| agent.0.clone())
}

fn refuse(message: impl Into<String>) -> DaemonError {
    DaemonError::Rejected(message.into())
}

impl Daemon {
    /// Where role state files live: `<data dir>/roles`, or a folder of this
    /// test process for an in-memory journal (like brief files). Absolute.
    pub(crate) fn roles_root(&self) -> PathBuf {
        let root = match &self.data_dir {
            Some(dir) => dir.join(DIR),
            None if cfg!(test) || crate::test_mode::active() => self
                .worktree_root
                .join("sambl-roles")
                .join(&self.instance_id),
            None => std::env::temp_dir()
                .join("sambl-roles")
                .join(&self.instance_id),
        };
        std::path::absolute(&root).unwrap_or(root)
    }

    /// The state file of a role: `<roles root>/<workspace>/<slug>.md`.
    pub(crate) fn role_state_file(&self, workspace_id: &str, role_id: &str) -> PathBuf {
        self.roles_root()
            .join(workspace_folder(workspace_id))
            .join(format!("{}.md", role_slug(role_id)))
    }

    /// Write a role's current state (its template before the first save) to
    /// its state file for a wake (`role_panes`), and return the path.
    pub(crate) fn prepare_role_state_file(
        &self,
        workspace_id: &str,
        role_id: &str,
    ) -> Result<PathBuf, DaemonError> {
        let role = self.known_role(workspace_id, role_id)?;
        let body = role
            .state
            .map(|state| state.body)
            .unwrap_or_else(|| state_template(&role.name));
        let path = self.role_state_file(workspace_id, &role.id);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(sambl_natives::NativeError::from)?;
        }
        std::fs::write(&path, body).map_err(sambl_natives::NativeError::from)?;
        Ok(path)
    }

    /// Refuse a workspace no plan or session belongs to.
    fn known_workspace(&self, workspace_id: &str) -> Result<(), DaemonError> {
        if self
            .journal
            .runs()?
            .iter()
            .any(|run| workspace_key(&run.root, &run.id) == workspace_id)
        {
            Ok(())
        } else {
            Err(refuse(format!("unknown workspace {workspace_id}")))
        }
    }

    fn known_role(&self, workspace_id: &str, role_id: &str) -> Result<Role, DaemonError> {
        let id = sambl_wire::role_id(role_id);
        self.journal.role(workspace_id, &id)?.ok_or_else(|| {
            refuse(format!(
                "no role {id} in {workspace_id} (sambl role list shows its roles)"
            ))
        })
    }

    /// Create the workspace's Coordinator unless it has one.
    pub(crate) fn ensure_coordinator(
        &mut self,
        workspace_id: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(mut role) = self.journal.role(workspace_id, COORDINATOR_ROLE)? {
            if !role.builtin || same_charter(&role.charter, COORDINATOR_CHARTER) {
                return Ok(Vec::new());
            }
            // An older built-in charter, never edited by the user: the
            // current one.
            if is_old_builtin_charter(&role.charter) {
                role.charter = COORDINATOR_CHARTER.into();
                role.updated_at = Self::now_millis().to_string();
                return Ok(vec![self.journal.append(&Event::RoleEdited { role })?]);
            }
            return self.offer_charter(&role);
        }
        let now = Self::now_millis().to_string();
        let role = Role {
            id: COORDINATOR_ROLE.into(),
            workspace_id: workspace_id.into(),
            name: COORDINATOR_NAME.into(),
            charter: COORDINATOR_CHARTER.into(),
            subscriptions: COORDINATOR_SUBSCRIPTIONS.map(String::from).to_vec(),
            batch_minutes: ROLE_BATCH_MINUTES,
            model: None,
            budget_wakes: COORDINATOR_BUDGET_WAKES,
            budget_tokens: COORDINATOR_BUDGET_TOKENS,
            stale_after_days: ROLE_STALE_AFTER_DAYS,
            idle_minutes: ROLE_IDLE_MINUTES,
            keep_awake: Some(true),
            memory_dir: Some(ROLE_MEMORY_AUTO.into()),
            refresh_at: ROLE_REFRESH_AT.into(),
            refresh_turns: ROLE_REFRESH_TURNS,
            refresh_tokens: ROLE_REFRESH_TOKENS,
            builtin: true,
            created_by: "daemon".into(),
            created_at: now.clone(),
            updated_at: now,
            state: None,
            last_wake: None,
            run_id: None,
        };
        Ok(vec![self.journal.append(&Event::RoleCreated { role })?])
    }

    /// A Coordinator charter the user edited from an older built-in text:
    /// one brief for the user offering the current built-in charter (Apply
    /// / Keep mine). Nothing when the user edited the current text itself,
    /// or once a brief offered this text. Looked at once per role version
    /// and daemon run: `ensure_coordinator` runs for many commands.
    fn offer_charter(&mut self, role: &Role) -> Result<Vec<u64>, DaemonError> {
        let key = format!("{} {}", role.workspace_id, role.updated_at);
        if !self.briefs.daemon.charters_checked.insert(key) {
            return Ok(Vec::new());
        }
        let mut held_current = false;
        for event in self.journal.events_with_kind_prefix("role-")? {
            if let Event::RoleCreated { role: held } | Event::RoleEdited { role: held } = event {
                if held.workspace_id == role.workspace_id && held.id == role.id {
                    held_current |= same_charter(&held.charter, COORDINATOR_CHARTER);
                }
            }
        }
        if held_current {
            return Ok(Vec::new());
        }
        let run_id = crate::role_panes::role_run_id(&role.workspace_id, &role.id);
        let offered = self.journal.briefs()?.iter().any(|brief| {
            brief.from == BRIEF_FROM_DAEMON
                && brief.kind.as_deref() == Some(BRIEF_KIND_ROLE_CHARTER)
                && brief.run_id.as_ref() == Some(&run_id)
                && brief.actions.iter().any(|action| {
                    matches!(&action.command, Some(Command::RoleEdit { charter: Some(charter), .. }) if same_charter(charter, COORDINATOR_CHARTER))
                })
        });
        if offered {
            return Ok(Vec::new());
        }
        let mut text = format!(
            "You edited the {}'s charter. Sambl's built-in charter has new lines since (charter v2, approved in brief-316917): the user's decisions saved at once, knowledge rights, production on your go and the shared memory guards. The lines your charter lacks:\n\n",
            role.name
        );
        for line in COORDINATOR_CHARTER.lines().map(str::trim) {
            if line.is_empty() || role.charter.lines().any(|mine| same_charter(mine, line)) {
                continue;
            }
            let line = line.strip_prefix("- ").unwrap_or(line);
            text.push_str(&format!("- {line}\n"));
        }
        text.push_str("\n**Apply** replaces your charter with the new built-in one, so your own edits go. **Keep mine** leaves it as it is; copy the lines you want on the role page.");
        tracing::info!(workspace = %role.workspace_id, "edited Coordinator charter: offering the new built-in lines");
        self.raise_daemon_brief(crate::briefs::NewBrief {
            run_id,
            from: BRIEF_FROM_DAEMON.into(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Soon,
            title: format!("{}: take the new built-in charter lines?", role.name),
            blocks: vec![BriefBlock::Markdown { text }],
            answer_spec: Some(BriefAnswerKind::Action),
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            kind: Some(BRIEF_KIND_ROLE_CHARTER.into()),
            permission: None,
            actions: vec![
                BriefAction {
                    id: "apply".into(),
                    label: "Apply".into(),
                    command: Some(Command::RoleEdit {
                        workspace_id: role.workspace_id.clone(),
                        role_id: role.id.clone(),
                        name: None,
                        charter: Some(COORDINATOR_CHARTER.into()),
                        subscriptions: None,
                        batch_minutes: None,
                        model: None,
                        budget_wakes: None,
                        budget_tokens: None,
                        stale_after_days: None,
                        idle_minutes: None,
                        keep_awake: None,
                        refresh_at: None,
                        refresh_turns: None,
                        refresh_tokens: None,
                        memory_dir: None,
                        by: None,
                    }),
                    recommended: false,
                },
                BriefAction {
                    id: "keep".into(),
                    label: "Keep mine".into(),
                    command: None,
                    recommended: false,
                },
            ],
        })
    }

    /// A known workspace's role, creating the Coordinator when that is the
    /// one asked for and it is missing.
    fn role_for(&mut self, workspace_id: &str, role_id: &str) -> Result<Role, DaemonError> {
        self.known_workspace(workspace_id)?;
        if sambl_wire::role_id(role_id) == COORDINATOR_ROLE {
            self.ensure_coordinator(workspace_id)?;
        }
        self.known_role(workspace_id, role_id)
    }

    /// `RoleCreate`.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_role(
        &mut self,
        workspace_id: String,
        role_id: &str,
        name: &str,
        charter: &str,
        subscriptions: &[String],
        batch_minutes: Option<u32>,
        model: Option<String>,
        budget_wakes: Option<u32>,
        budget_tokens: Option<u64>,
        stale_after_days: Option<u32>,
        idle_minutes: Option<u32>,
        by: Option<AgentId>,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(agent) = &by {
            return Err(refuse(format!(
                "roles are created by the user (agent {}): ask the user in a brief",
                agent.0
            )));
        }
        self.known_workspace(&workspace_id)?;
        let id = sambl_wire::role_id(role_id);
        if id == COORDINATOR_ROLE {
            return Err(refuse(
                "role:coordinator is the built-in Coordinator: change it with sambl role edit",
            ));
        }
        if !valid_slug(role_slug(&id)) {
            return Err(refuse(format!(
                "'{role_id}' is not a role ID: role:<slug>, the slug of lowercase letters, digits and dashes, at most {ROLE_SLUG_MAX}"
            )));
        }
        if self.journal.role(&workspace_id, &id)?.is_some() {
            return Err(refuse(format!("{workspace_id} already has {id}")));
        }
        let now = Self::now_millis().to_string();
        let role = Role {
            id,
            workspace_id: workspace_id.clone(),
            name: validate_name(name).map_err(refuse)?,
            charter: validate_charter(charter).map_err(refuse)?,
            subscriptions: validate_subscriptions(subscriptions).map_err(refuse)?,
            batch_minutes: batch_minutes.unwrap_or(ROLE_BATCH_MINUTES),
            model: model.map(|model| model.trim().to_string()),
            budget_wakes: budget_wakes.unwrap_or(ROLE_BUDGET_WAKES),
            budget_tokens: budget_tokens.unwrap_or(ROLE_BUDGET_TOKENS),
            stale_after_days: stale_after_days.unwrap_or(ROLE_STALE_AFTER_DAYS),
            idle_minutes: idle_minutes.unwrap_or(ROLE_IDLE_MINUTES),
            keep_awake: Some(false),
            memory_dir: Some(ROLE_MEMORY_OFF.into()),
            refresh_at: ROLE_REFRESH_AT.into(),
            refresh_turns: ROLE_REFRESH_TURNS,
            refresh_tokens: ROLE_REFRESH_TOKENS,
            builtin: false,
            created_by: "user".into(),
            created_at: now.clone(),
            updated_at: now,
            state: None,
            last_wake: None,
            run_id: None,
        };
        validate_numbers(&role).map_err(refuse)?;
        let mut seqs = self.ensure_coordinator(&workspace_id)?;
        seqs.push(self.journal.append(&Event::RoleCreated { role })?);
        Ok(seqs)
    }

    /// `RoleEdit`: a new definition when anything changed.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn edit_role(
        &mut self,
        workspace_id: &str,
        role_id: &str,
        name: Option<String>,
        charter: Option<String>,
        subscriptions: Option<Vec<String>>,
        batch_minutes: Option<u32>,
        model: Option<Option<String>>,
        budget_wakes: Option<u32>,
        budget_tokens: Option<u64>,
        stale_after_days: Option<u32>,
        idle_minutes: Option<u32>,
        keep: KeepAwakeEdit,
        by: Option<AgentId>,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(agent) = &by {
            return Err(refuse(format!(
                "a role's charter and settings are the user's (agent {}): ask the user in a brief",
                agent.0
            )));
        }
        let mut seqs = self.ensure_coordinator_if_known(workspace_id)?;
        let current = self.role_for(workspace_id, role_id)?;
        let mut role = Role {
            state: None,
            last_wake: None,
            run_id: None,
            ..current.clone()
        };
        if let Some(name) = name {
            role.name = validate_name(&name).map_err(refuse)?;
        }
        if let Some(charter) = charter {
            role.charter = validate_charter(&charter).map_err(refuse)?;
        }
        if let Some(subscriptions) = subscriptions {
            role.subscriptions = validate_subscriptions(&subscriptions).map_err(refuse)?;
        }
        if let Some(minutes) = batch_minutes {
            role.batch_minutes = minutes;
        }
        if let Some(model) = model {
            role.model = model
                .map(|model| model.trim().to_string())
                .filter(|model| !model.is_empty());
        }
        if let Some(wakes) = budget_wakes {
            role.budget_wakes = wakes;
        }
        if let Some(tokens) = budget_tokens {
            role.budget_tokens = tokens;
        }
        if let Some(days) = stale_after_days {
            role.stale_after_days = days;
        }
        if let Some(minutes) = idle_minutes {
            role.idle_minutes = minutes;
        }
        if let Some(on) = keep.keep_awake {
            role.keep_awake = Some(on);
        }
        if let Some(at) = keep.refresh_at {
            role.refresh_at = at.trim().to_string();
        }
        if let Some(turns) = keep.refresh_turns {
            role.refresh_turns = turns;
        }
        if let Some(tokens) = keep.refresh_tokens {
            role.refresh_tokens = tokens;
        }
        if let Some(dir) = keep.memory_dir {
            role.memory_dir = Some(crate::role_memory::validate_memory_dir(&dir).map_err(refuse)?);
        }
        validate_numbers(&role).map_err(refuse)?;
        if role
            == (Role {
                state: None,
                last_wake: None,
                run_id: None,
                ..current
            })
        {
            return Ok(seqs);
        }
        role.updated_at = Self::now_millis().to_string();
        // An edit lets a keep-awake role that gave up starting try again.
        self.keep_awake_edited(&role);
        seqs.push(self.journal.append(&Event::RoleEdited { role })?);
        Ok(seqs)
    }

    /// The Coordinator of a known workspace, created when missing.
    pub(crate) fn ensure_coordinator_if_known(
        &mut self,
        workspace_id: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        self.known_workspace(workspace_id)?;
        self.ensure_coordinator(workspace_id)
    }

    /// `RoleSave`: validate `body` (or the role's state file, read back)
    /// against the current version and journal it as the next version
    /// unless unchanged.
    pub(crate) fn save_role_state(
        &mut self,
        workspace_id: &str,
        role_id: &str,
        body: Option<String>,
        by: Option<AgentId>,
    ) -> Result<RoleSaveResult, DaemonError> {
        let mut seqs = self.ensure_coordinator_if_known(workspace_id)?;
        let role = self.role_for(workspace_id, role_id)?;
        let body = match body {
            Some(body) => body,
            None => {
                let path = self.role_state_file(workspace_id, &role.id);
                std::fs::read_to_string(&path).map_err(|error| {
                    refuse(format!(
                        "cannot read the state file {}: {error} (the daemon writes it when the role wakes; pass the text with --file instead)",
                        path.display()
                    ))
                })?
            }
        };
        let body = normalize_state(&body);
        let today = knowledge::date_of(&Self::now_millis().to_string());
        let previous = role.state.as_ref().map(|state| state.body.as_str());
        validate_save(&body, previous, &today)
            .map_err(|why| refuse(format!("state of {} not saved: {why}", role.id)))?;
        let current = role.state.as_ref().map_or(0, |state| state.version);
        if previous == Some(body.as_str()) {
            return Ok(RoleSaveResult {
                role_id: role.id,
                version: current,
                saved: false,
                seqs,
            });
        }
        seqs.push(self.journal.append(&Event::RoleStateSaved {
            workspace_id: workspace_id.into(),
            role_id: role.id.clone(),
            version: current + 1,
            body,
            by: author(&by),
            at: Self::now_millis().to_string(),
            reverted_from: None,
        })?);
        Ok(RoleSaveResult {
            role_id: role.id,
            version: current + 1,
            saved: true,
            seqs,
        })
    }

    /// At a wake (before its state file is written): when the role's live
    /// Decisions passed [`ROLE_DECISIONS_LIVE_MAX`], move all but the newest
    /// [`ROLE_DECISIONS_KEEP`] into a `RoleDecisionsArchived` and save the
    /// state with the item counting them (by "daemon"). Nothing is dropped:
    /// the archive is append-only and `role state --decisions` shows it.
    pub(crate) fn archive_role_decisions(
        &mut self,
        workspace_id: &str,
        role_id: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(role) = self.journal.role(workspace_id, role_id)? else {
            return Ok(Vec::new());
        };
        let Some(state) = role.state else {
            return Ok(Vec::new());
        };
        let today = knowledge::date_of(&Self::now_millis().to_string());
        let Ok(parsed) = parse_state(&state.body, &today) else {
            return Ok(Vec::new());
        };
        if parsed.decisions.len() <= ROLE_DECISIONS_LIVE_MAX {
            return Ok(Vec::new());
        }
        let archive: Vec<String> = self
            .journal
            .role_decisions_archived(workspace_id, role_id)?
            .into_iter()
            .flat_map(|batch| batch.lines)
            .collect();
        let live = live_decisions(&archive, &parsed);
        let moved = live.len().saturating_sub(ROLE_DECISIONS_KEEP);
        let lines = live[..moved].to_vec();
        let archived = archive.len() + lines.len();
        let body = with_decisions(&state.body, archived, &live[moved..]);
        if let Err(why) = parse_state(&body, &today) {
            tracing::warn!(role = %role_id, %why, "decisions not archived: the rewritten state does not parse");
            return Ok(Vec::new());
        }
        let at = Self::now_millis().to_string();
        let mut seqs = Vec::new();
        if !lines.is_empty() {
            seqs.push(self.journal.append(&Event::RoleDecisionsArchived {
                workspace_id: workspace_id.into(),
                role_id: role_id.into(),
                lines,
                at: at.clone(),
            })?);
        }
        if body != state.body {
            seqs.push(self.journal.append(&Event::RoleStateSaved {
                workspace_id: workspace_id.into(),
                role_id: role_id.into(),
                version: state.version + 1,
                body,
                by: "daemon".into(),
                at,
                reverted_from: None,
            })?);
        }
        tracing::info!(role = %role_id, moved, archived, "role decisions archived");
        Ok(seqs)
    }

    /// Every decision of a role: the archived ones, oldest first, and the
    /// live ones of its current state.
    fn role_decisions(&self, role: &Role) -> Result<(Vec<String>, Vec<String>), DaemonError> {
        let archive: Vec<String> = self
            .journal
            .role_decisions_archived(&role.workspace_id, &role.id)?
            .into_iter()
            .flat_map(|batch| batch.lines)
            .collect();
        let today = knowledge::date_of(&Self::now_millis().to_string());
        let live = role
            .state
            .as_ref()
            .and_then(|state| parse_state(&state.body, &today).ok())
            .map(|parsed| live_decisions(&archive, &parsed))
            .unwrap_or_default();
        Ok((archive, live))
    }

    /// `RoleRevert`: version `version`'s body as the next version. The one
    /// way to drop Decisions, so the user's only.
    pub(crate) fn revert_role_state(
        &mut self,
        workspace_id: &str,
        role_id: &str,
        version: u32,
        by: Option<AgentId>,
    ) -> Result<RoleSaveResult, DaemonError> {
        if let Some(agent) = &by {
            return Err(refuse(format!(
                "only the user reverts a role's state (agent {}); save a new version instead",
                agent.0
            )));
        }
        let role = self.role_for(workspace_id, role_id)?;
        let versions = self.journal.role_states(workspace_id, &role.id)?;
        let current = role.state.as_ref().map_or(0, |state| state.version);
        let Some(old) = versions.iter().find(|state| state.version == version) else {
            return Err(refuse(format!(
                "{} has no state version {version} (versions 1 to {current})",
                role.id
            )));
        };
        if version == current {
            return Err(refuse(format!(
                "version {version} is already the current state of {}",
                role.id
            )));
        }
        let seq = self.journal.append(&Event::RoleStateSaved {
            workspace_id: workspace_id.into(),
            role_id: role.id.clone(),
            version: current + 1,
            body: old.body.clone(),
            by: author(&by),
            at: Self::now_millis().to_string(),
            reverted_from: Some(version),
        })?;
        Ok(RoleSaveResult {
            role_id: role.id,
            version: current + 1,
            saved: true,
            seqs: vec![seq],
        })
    }

    /// `RoleList`: the workspace's roles, the Coordinator first (created
    /// now when missing).
    pub(crate) fn role_list(&mut self, workspace_id: &str) -> Result<Vec<Role>, DaemonError> {
        self.ensure_coordinator_if_known(workspace_id)?;
        Ok(self.journal.roles_of(workspace_id)?)
    }

    /// `RoleShow`: a role, its state file's path and, with `log`, its log,
    /// with `decisions` every decision (archived and live).
    pub(crate) fn role_show(
        &mut self,
        workspace_id: &str,
        role_id: &str,
        log: bool,
        decisions: bool,
    ) -> Result<RoleInfo, DaemonError> {
        let role = self.role_for(workspace_id, role_id)?;
        let log = if log {
            self.role_log(workspace_id, &role.id)?
        } else {
            Vec::new()
        };
        let (decisions_archived, decisions_live) = if decisions {
            self.role_decisions(&role)?
        } else {
            Default::default()
        };
        Ok(RoleInfo {
            decisions_archived,
            decisions_live,
            memory_folder: self
                .role_memory_folder(&role)
                .map(|folder| folder.display().to_string()),
            state_file: self
                .role_state_file(workspace_id, &role.id)
                .display()
                .to_string(),
            state_body: role
                .state
                .as_ref()
                .map(|state| state.body.clone())
                .unwrap_or_else(|| state_template(&role.name)),
            role,
            log,
        })
    }

    /// A role's definition changes and state saves, oldest first.
    fn role_log(
        &self,
        workspace_id: &str,
        role_id: &str,
    ) -> Result<Vec<RoleLogEntry>, DaemonError> {
        let mut out = Vec::new();
        // The charter before each edit: tells the daemon's charter update
        // (`ensure_coordinator`) from the user's edits.
        let mut charter = String::new();
        for event in self.journal.events_with_kind_prefix("role-")? {
            match event {
                Event::RoleCreated { role }
                    if role.workspace_id == workspace_id && role.id == role_id =>
                {
                    charter = role.charter.clone();
                    out.push(RoleLogEntry {
                        at: role.created_at,
                        by: role.created_by,
                        what: "created".into(),
                        text: format!("{} created", role.name),
                    })
                }
                Event::RoleEdited { role }
                    if role.workspace_id == workspace_id && role.id == role_id =>
                {
                    // The daemon's charter update: from one built-in text
                    // to a newer one.
                    let updated = role.builtin
                        && is_old_builtin_charter(&charter)
                        && (is_old_builtin_charter(&role.charter)
                            || same_charter(&role.charter, COORDINATOR_CHARTER))
                        && !same_charter(&charter, &role.charter);
                    let v2 = same_charter(&role.charter, COORDINATOR_CHARTER);
                    charter = role.charter.clone();
                    out.push(RoleLogEntry {
                        at: role.updated_at,
                        by: if updated { "daemon" } else { "user" }.into(),
                        what: "edited".into(),
                        text: if updated && v2 {
                            "built-in charter updated: the user's decisions, knowledge rights, production on the user's go"
                        } else if updated {
                            "built-in charter updated: roles run every command but a push"
                        } else {
                            "charter or settings changed"
                        }
                        .into(),
                    })
                }
                Event::RoleStateSaved {
                    workspace_id: ws,
                    role_id: id,
                    version,
                    by,
                    at,
                    reverted_from,
                    ..
                } if ws == workspace_id && id == role_id => out.push(RoleLogEntry {
                    at,
                    by,
                    what: "state-saved".into(),
                    text: match reverted_from {
                        Some(old) => format!("state version {version}: reverted to version {old}"),
                        None => format!("state version {version} saved"),
                    },
                }),
                Event::RoleDecisionsArchived {
                    workspace_id: ws,
                    role_id: id,
                    lines,
                    at,
                } if ws == workspace_id && id == role_id => out.push(RoleLogEntry {
                    at,
                    by: "daemon".into(),
                    what: "decisions-archived".into(),
                    text: format!(
                        "{} decision{} archived out of the state file (sambl role state --decisions)",
                        lines.len(),
                        if lines.len() == 1 { "" } else { "s" }
                    ),
                }),
                _ => {}
            }
        }
        // The release train is the Coordinator's duty: its pushes join its log.
        if role_id == COORDINATOR_ROLE {
            for push in self.journal.release_pushes()? {
                if push.workspace_id != workspace_id {
                    continue;
                }
                let short = |sha: &str| sha.chars().take(7).collect::<String>();
                let repo = if push.repo.is_empty() {
                    "the repo"
                } else {
                    push.repo.as_str()
                };
                out.push(RoleLogEntry {
                    text: format!(
                        "pushed {} of {repo}: {}..{} ({} plan{})",
                        push.base_branch,
                        if push.from.is_empty() {
                            "new".into()
                        } else {
                            short(&push.from)
                        },
                        short(&push.to),
                        push.plans.len(),
                        if push.plans.len() == 1 { "" } else { "s" },
                    ),
                    at: push.at,
                    by: push.by,
                    what: "release-pushed".into(),
                });
            }
            out.sort_by_key(|entry| entry.at.parse::<u64>().unwrap_or(0));
        }
        Ok(out)
    }

    /// `RoleStateHistory`: every version, newest first, each with its diff
    /// against the one before.
    pub(crate) fn role_history(
        &mut self,
        workspace_id: &str,
        role_id: &str,
    ) -> Result<RoleStateHistory, DaemonError> {
        let role = self.role_for(workspace_id, role_id)?;
        let states = self.journal.role_states(workspace_id, &role.id)?;
        let mut versions = Vec::new();
        let mut before = String::new();
        for state in states {
            let diff = state_diff(&before, &state.body);
            before = state.body.clone();
            versions.push(RoleStateVersion { state, diff });
        }
        versions.reverse();
        Ok(RoleStateHistory {
            workspace_id: workspace_id.into(),
            archived: self
                .journal
                .role_decisions_archived(workspace_id, &role.id)?,
            role_id: role.id,
            versions,
        })
    }
}
