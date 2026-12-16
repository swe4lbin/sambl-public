//! Role panes, routing and the loop guard (ADR-008 sections 2, 4, 5 and 7).
//!
//! A role is no plan, but it needs a pane to run in. Each role of a
//! workspace has one pane, `pane-role-<slug>-<hash>`, whose run ID is the
//! synthetic `role-<slug>-<hash>` ([`role_run_id`]): it is in no run list,
//! so the role shows up in no plan's views, while its pane, its messages
//! and its briefs carry it where they would carry a run. `SAMBL_RUN_ID`
//! holds it in the role's pane, next to `SAMBL_ROLE_ID`,
//! `SAMBL_WORKSPACE_ID` and `SAMBL_WORKSPACE_ROOT`.
//!
//! **Wakes.** A message to a role (`role:<slug>`, `coordinator`) waits in
//! the role pane's queue (the queue every pane has). A sleeping role wakes
//! at most once per `batch_minutes` (counted from its last wake) unless a
//! message is urgent: the sender said so (`--urgent`), it is a brief, a
//! `check-host-down` or a loop-guard hold. Every wake starts a fresh
//! conversation, never a resume, in the role's own working folder (not a
//! worktree), briefed with its charter, its state file (and the user's
//! edits to it since the last wake) and the batch of waiting messages,
//! which count as delivered with it ([`Daemon::wake_role`]). One agent per
//! role: what arrives while it is awake is typed in by the pane queue once
//! it is ready. At each turn end (the Stop hook) and before it sleeps
//! again after `idle_minutes` the daemon reads the state file back like
//! `role save`; a refused save is told to the role once.
//!
//! **Routing.** A message nobody owns goes to the Coordinator rather than
//! being dropped or bounced: one for a sleeping pane of an archived plan,
//! for an agent ID that exists nowhere, for a stage ID of no plan
//! ([`Daemon::message_target`]). Its `route` records where it was meant to
//! go and why, and `message send` tells the sender. `role:<slug>@<workspace>`
//! (or `<slug>@<workspace>`) names a role of another workspace from any
//! pane: the message goes in that role's own run, signed by a role sender
//! as `role:<slug>@<its workspace>` ([`Daemon::role_sender`]), the address
//! a reply takes.
//!
//! **Loop guard.** A message forwarded or routed more than
//! [`ROLE_MAX_HOPS`] times, or one more than [`ROLE_PAIR_MAX_PER_HOUR`]
//! between the same two roles within an hour, is held: archived as
//! undeliverable, with a `role-loop` attention item for the user.
//!
//! **Permissions** (amended 2026-11-21). A role pane runs every command but
//! a push ([`role_command_refusal`]), checked for its agent (named by the
//! CLI's agent header or by the command itself), so a role cannot bypass
//! the CLI's own check. It still has no writable checkout: code changes go
//! through plans. Every change it makes is attributed to the role and told
//! to the affected plan's orchestrator ([`Daemon::role_command_done`]).

use crate::{AgentCli, Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};

/// Message types that wake a role at once (besides `--urgent`).
const URGENT_TYPES: [&str; 4] = [
    "brief",
    "brief_escalated",
    "check_host_down",
    "loop_guard_hold",
];

/// Most characters of one message body in a wake brief.
const BRIEF_BODY_CHARS: usize = 1500;

/// Most messages a wake brief shows in full; the rest get a line each.
const BRIEF_FULL_MESSAGES: usize = 12;

/// The loop guard's window for messages between two roles.
const PAIR_WINDOW_MS: u64 = 60 * 60 * 1000;

/// In-memory role state of the daemon (kept in `SleepState`).
#[derive(Default)]
pub(crate) struct RoleRuntime {
    /// Role pane -> when it wakes for the messages its batch collected.
    pub scheduled: HashMap<String, u64>,
    /// (from workspace, from role, to workspace, to role) -> send times
    /// within the window.
    pub pairs: HashMap<(String, String, String, String), VecDeque<u64>>,
    /// Role pane -> the state file text whose save was refused and told.
    pub refused: HashMap<String, String>,
    /// Waiting role messages were looked at since this daemon opened.
    pub recovered: bool,
    /// Escalations and daily subscriptions (`role_duties`).
    pub duty: crate::role_duties::DutyRuntime,
    /// Keep-awake roles (`keep_awake`).
    pub keep: crate::keep_awake::KeepRuntime,
}

/// A role's run ID in workspace `workspace_id`: `role-<slug>-<hash>`.
pub(crate) fn role_run_id(workspace_id: &str, role_id: &str) -> RunId {
    RunId(format!(
        "{ROLE_RUN_PREFIX}{}-{}",
        role_slug(role_id),
        sambl_natives::project_key(workspace_id)
    ))
}

/// The role whose run ID is `run_id`, if it is one. A role run has no Run
/// record: only the roles name it.
pub(crate) fn role_with_run(
    journal: &sambl_journal::Journal,
    run_id: &RunId,
) -> Result<Option<Role>, sambl_journal::JournalError> {
    if !run_id.0.starts_with(ROLE_RUN_PREFIX) {
        return Ok(None);
    }
    Ok(journal
        .roles()?
        .into_iter()
        .find(|role| role_run_id(&role.workspace_id, &role.id) == *run_id))
}

/// Whether `run_id` names a conversation: a plan or session (its Run
/// record) or a role ([`role_with_run`]). Anything keyed by a chat's run
/// (its messages, the files sent with them) asks this, not
/// `journal.run(..)` alone, or a Coordinator's chat is "unknown".
pub(crate) fn is_conversation(
    journal: &sambl_journal::Journal,
    run_id: &RunId,
) -> Result<bool, sambl_journal::JournalError> {
    Ok(journal.run(run_id)?.is_some() || role_with_run(journal, run_id)?.is_some())
}

/// A role's pane ID: `pane-role-<slug>-<hash>`.
pub(crate) fn role_pane_id(workspace_id: &str, role_id: &str) -> PaneId {
    PaneId(format!("pane-{}", role_run_id(workspace_id, role_id).0))
}

/// Whether `to` addresses a role: `role:<slug>` or `coordinator`, or a
/// role of a named workspace (`role:<slug>@<workspace>`, `<slug>@<workspace>`).
pub(crate) fn addresses_role(to: &str) -> bool {
    to.starts_with(ROLE_PREFIX) || to.eq_ignore_ascii_case("coordinator") || to.contains('@')
}

/// A role address split at its `@`: the role and the workspace it names,
/// if any. Role slugs have no `@`, so the first one splits.
fn split_role_address(to: &str) -> (&str, Option<&str>) {
    match to.trim().split_once('@') {
        Some((role, workspace)) => (role.trim(), Some(workspace.trim())),
        None => (to.trim(), None),
    }
}

/// The names a workspace answers to in a role address besides its ID: its
/// display name and its root folder's name.
fn workspace_aliases(settings: &[WorkspaceSettings], workspace_id: &str) -> Vec<String> {
    let mut aliases: Vec<String> = settings
        .iter()
        .filter(|settings| settings.workspace_id == workspace_id)
        .filter_map(|settings| settings.display_name.as_deref())
        .map(|name| name.trim().to_string())
        .filter(|name| !name.is_empty())
        .collect();
    if let Some(root) = workspace_id.strip_prefix("root:") {
        if let Some(folder) = root.rsplit('/').next().filter(|name| !name.is_empty()) {
            aliases.push(folder.to_string());
        }
    }
    aliases
}

/// Whether `message` wakes a role at once.
pub(crate) fn urgent(message: &OrchestrationMessage) -> bool {
    message.urgent() || URGENT_TYPES.contains(&message.message_type.as_str())
}

/// Where `MessageSend` sends a message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Target {
    /// An agent, stage, "orchestrator" or "user" of the run, as before.
    Plain(String),
    /// A role of the run's workspace.
    Role(String),
    /// A role of another workspace (`role:<slug>@<workspace>`): the message
    /// goes in that role's own run, so it is delivered and woken there.
    RoleOf { workspace: String, role: String },
    /// Nobody owns the recipient: the Coordinator, for this reason.
    Routed(String),
}

/// Why a role pane may not run `command` (ADR-008 section 5, amended
/// 2026-11-21), or `None` when it may: every command but a push. A push
/// runs production deploys and migrations, so only the user's Push answer
/// to a release brief pushes (a role proposes one: `release propose`).
/// What every agent is refused (answering a release brief, creating
/// roles, ...) stays refused by the command itself.
pub(crate) fn role_command_refusal(role: &Role, command: &Command) -> Option<String> {
    match command {
        Command::ReleasePush { .. } | Command::ReleasePushSha { .. } => Some(format!(
            "{} is a role: a push runs production deploys and migrations, so only the user's Push answer to a release brief pushes. Propose a release instead (sambl release propose): the user answers Push or Not yet",
            role.id
        )),
        _ => None,
    }
}

/// Whether `command` changes the production config (the user's only).
pub(crate) fn is_prod_config(command: &Command) -> bool {
    matches!(
        command,
        Command::WorkspaceProdSet { .. }
            | Command::WorkspaceProdCheckAdd { .. }
            | Command::WorkspaceProdCheckRemove { .. }
    )
}

/// A string field of a command (`run_id`, `attempt_id`), read generically
/// from its JSON form.
fn command_field(command: &Command, key: &str) -> Option<String> {
    let serde_json::Value::Object(fields) = serde_json::to_value(command).ok()? else {
        return None;
    };
    fields
        .get(key)?
        .as_str()
        .filter(|value| !value.is_empty())
        .map(str::to_string)
}

/// What a role's `command` did to a plan, as its orchestrator is told it
/// ([`Daemon::role_command_done`]), or `None` for reads and for commands
/// that tell or attribute on their own.
pub(crate) fn role_change_text(command: &Command) -> Option<String> {
    use Command as C;
    let stage = |id: &StageId| format!("stage {}", id.0);
    Some(match command {
        // Reads.
        C::Snapshot
        | C::SnapshotLean { .. }
        | C::WorktreeList { .. }
        | C::SessionTail { .. }
        | C::RepoBranches { .. }
        | C::MessageShow { .. }
        | C::MessageList { .. }
        | C::RunLandPreview { .. }
        | C::RunBranchTips { .. }
        | C::CheckStatus { .. }
        | C::CheckLog { .. }
        | C::BriefWait { .. }
        | C::PlanArchiveSuggestions { .. }
        // Told or attributed by the command itself.
        | C::RunCreate { .. }
        | C::RunStart { .. }
        | C::RunEdit { .. }
        | C::RunSetPaused { .. }
        | C::RunSetNotes { .. }
        | C::PlanSetHandover { .. }
        | C::RoleClaimPlan { .. }
        | C::MessageSend { .. }
        | C::BriefCreate { .. }
        | C::BriefAnswer { .. }
        | C::BriefDismiss { .. }
        | C::BriefEscalate { .. }
        | C::BriefWithdraw { .. }
        | C::KnowledgePropose { .. }
        | C::KnowledgeProposeRiskyMiss { .. }
        | C::KnowledgeReview { .. }
        | C::KnowledgeMark { .. }
        | C::KnowledgeRelease { .. }
        | C::KnowledgeShow { .. }
        | C::KnowledgeSearch { .. }
        | C::KnowledgePreview { .. }
        | C::DecisionRecord { .. }
        | C::DecisionList { .. }
        | C::AgentWaiting { .. }
        | C::AgentDigest { .. } => return None,
        C::PlanAddStage {
            title, as_proposed, ..
        } => {
            let how = if *as_proposed { "proposed" } else { "added" };
            format!("{how} the stage \"{title}\"")
        }
        C::PlanEditStage { stage_id, .. } => format!("edited {}", stage(stage_id)),
        C::PlanUpdateStage {
            stage_id, status, ..
        } => {
            let status = serde_json::to_value(status).unwrap_or_default();
            format!("set {} to {}", stage(stage_id), status.as_str().unwrap_or("?"))
        }
        C::PlanRemoveStage { stage_id, .. } => format!("removed {}", stage(stage_id)),
        C::PlanMoveStage { stage_id, .. } => format!("moved {}", stage(stage_id)),
        C::PlanAcceptProposed { stage_id, .. } => format!("accepted {}", stage(stage_id)),
        C::RunLand { .. } => "landed this plan".into(),
        C::RunSetArchived { archived: true, .. } => "archived this plan".into(),
        C::RunSetArchived { .. } => "restored this plan".into(),
        C::RunSetKept { kept: true, .. } => "pinned this plan to keep it".into(),
        C::RunSetKept { .. } => "took the keep pin off this plan".into(),
        C::RunSetSettings { .. } => "changed this plan's settings".into(),
        C::RunSetBaseBranch { .. } => "changed this plan's base branch".into(),
        C::AgentSpawn { .. } => "started an agent in this plan".into(),
        command => format!("ran `{}`", crate::remote::command_kind(command)),
    })
}

/// The agent IDs a command names as its issuer (`by`, `by_id`, `from`,
/// `agent_id`), read generically from its JSON form. Commands that act on
/// an agent's session name no issuer: their `agent_id` is the agent typed
/// into, resized, tailed or killed (the user typing into the
/// Coordinator's terminal on its role page), so only the CLI's agent
/// header makes them a role's.
fn command_agents(command: &Command) -> Vec<String> {
    if matches!(
        command,
        Command::SessionSend { .. }
            | Command::SessionTail { .. }
            | Command::SessionResize { .. }
            | Command::AgentKill { .. }
            | Command::InputTypeAnyway { .. }
    ) {
        return Vec::new();
    }
    let Ok(serde_json::Value::Object(fields)) = serde_json::to_value(command) else {
        return Vec::new();
    };
    ["by", "by_id", "from", "agent_id"]
        .iter()
        .filter_map(|key| fields.get(*key)?.as_str().map(str::to_string))
        .filter(|id| id.starts_with("agent-"))
        .collect()
}

/// `text` cut to `max` characters, with where to read the rest.
fn cut(text: &str, max: usize, id: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max).collect();
    out.push_str(&format!(
        "… [cut; read it all with `sambl message show {id}`]"
    ));
    out
}

/// What a wake brief is made of.
pub(crate) struct WakeBrief<'a> {
    pub role: &'a Role,
    pub workspace_root: &'a str,
    pub state_file: &'a Path,
    pub state_body: &'a str,
    pub state_version: u32,
    /// The user's edits since the last wake: (from version, to version,
    /// diff).
    pub user_edits: Option<(u32, u32, Vec<RoleDiffLine>)>,
    pub messages: &'a [OrchestrationMessage],
    /// Plan titles by run ID, for the messages' senders.
    pub plans: &'a HashMap<RunId, String>,
    pub own_run: &'a RunId,
    /// Why it woke (`ROLE_WAKE_*`); `None`: for messages.
    pub reason: Option<&'a str>,
    /// Give the one-time note on the new Rules and promises section.
    pub rules_note: bool,
    /// The last exchanges with the user of the conversation this one
    /// replaces (`recent_chat`); `None`: none.
    pub recent_chat: Option<&'a str>,
    /// The shared memory folder's section (`role_memory::memory_brief`);
    /// `None`: it shares none.
    pub memory: Option<&'a str>,
}

/// The one-time note of the first wake after the upgrade of 2026-11-21 to
/// a state file without Rules and promises.
pub(crate) const RULES_NOTE: &str = "Your state file has a new section Rules and promises: move standing rules, priorities and promises there from Facts.";

/// The first prompt of a role's fresh conversation.
pub(crate) fn wake_brief(brief: &WakeBrief) -> String {
    let role = brief.role;
    let mut out = format!(
        "[Sambl] You are {} ({}), a standing role of the workspace at {}. This is a fresh conversation: what you know is your charter, your state file and the messages below, not earlier conversations.\n\n## Charter\n{}\n",
        role.name,
        role.id,
        brief.workspace_root,
        role.charter.trim()
    );
    if role.keeps_awake() {
        out.push_str(KEEP_AWAKE_NOTE);
    }
    out.push_str(&format!(
        "\n## Your state file (version {})\n{}\nEdit that file in place before you end your turn: ## Rules and promises (first; `- rule|priority|promise · ...` with an indented `since: YYYY-MM-DD`, optionally `source: <id>`, `due: YYYY-MM-DD`; never stale; a change or removal needs a new Decision), ## Facts (each with an indented `verified: YYYY-MM-DD`, optionally `verify: <command>`), ## Decisions (append only, each starting with its date), ## Open items. Sambl reads it back when your turn ends; `sambl role save` does it at once and shows a refusal. Current text:\n```markdown\n{}\n```\n",
        brief.state_version,
        brief.state_file.display(),
        brief.state_body.trim_end()
    ));
    if brief.rules_note {
        out.push_str(&format!("\n{RULES_NOTE}\n"));
    }
    if let Some(memory) = brief.memory {
        out.push_str(memory);
    }
    if let Some((from, to, diff)) = &brief.user_edits {
        out.push_str(&format!(
            "\nThe user edited your state file since your last wake (version {from} to {to}); their changes stand:\n```diff\n"
        ));
        for line in diff {
            let mark = match line.kind {
                RoleDiffKind::Heading => " ",
                RoleDiffKind::Added => "+",
                RoleDiffKind::Removed => "-",
            };
            out.push_str(&format!("{mark}{}\n", line.text));
        }
        out.push_str("```\n");
    }
    if let Some(recent) = brief.recent_chat.filter(|recent| !recent.trim().is_empty()) {
        out.push_str(&format!(
            "\n{}\nThe last exchanges of your previous conversation, oldest first. Save any decision, rule, priority or promise in it that your state file lacks, then run `sambl role save`.\n{}\n",
            crate::recent_chat::RECENT_CHAT_HEADING,
            recent.trim_end()
        ));
    }
    if brief.messages.is_empty() {
        let why = match brief.reason {
            None | Some(ROLE_WAKE_USER) => "you were woken by hand".to_string(),
            Some(reason) => format!("you were started ({reason})"),
        };
        out.push_str(&format!("\n## Messages\nNone waiting: {why}. Check your Open items and stale Facts, then end your turn.\n"));
    } else {
        out.push_str(&format!(
            "\n## Messages ({}), oldest first\n",
            brief.messages.len()
        ));
        for (index, message) in brief.messages.iter().enumerate() {
            let plan = brief
                .plans
                .get(&message.run_id)
                .map(|title| format!(" of plan \"{title}\" ({})", message.run_id.0))
                .unwrap_or_default();
            let mut flags = vec![format!("type {}", message.message_type)];
            if urgent(message) {
                flags.push("urgent".into());
            }
            if message.hops() > 0 {
                flags.push(format!("hops {}", message.hops()));
            }
            out.push_str(&format!(
                "\n### {} from {}{plan} ({})\n",
                message.id,
                message.from,
                flags.join(", ")
            ));
            if index >= BRIEF_FULL_MESSAGES {
                out.push_str(&format!(
                    "Subject: {} (read it with `sambl message show {}`)\n",
                    message.subject.trim(),
                    message.id
                ));
                continue;
            }
            if let Some(route) = &message.route {
                if let Some(meant) = &route.routed_from {
                    out.push_str(&format!(
                        "Routed to you: it was for {meant} ({}). Send it where it belongs, or handle it, and tell the sender.\n",
                        route.reason.as_deref().unwrap_or("nobody owns it")
                    ));
                }
            }
            if !message.subject.trim().is_empty() {
                out.push_str(&format!("Subject: {}\n", message.subject.trim()));
            }
            out.push_str(&cut(&message.body, BRIEF_BODY_CHARS, &message.id));
            out.push('\n');
            // A role of another workspace (`role:x@<ws>`) is reached from
            // any run: the reply needs no plan of either.
            let reply_run = if message.run_id == *brief.own_run || message.from.contains('@') {
                String::new()
            } else {
                format!("--run {} ", message.run_id.0)
            };
            if message.from != "daemon" && message.from != role.id {
                out.push_str(&format!(
                    "Reply: `sambl message send {reply_run}--to \"{}\" --body '...'`\n",
                    message.from
                ));
            }
        }
        out.push_str("\nHandle each message: answer the sender, pass it on with `sambl message send --run <plan run> --to orchestrator --forward <message id> ...` (a role: `--to role:<slug>`, of another workspace `role:<slug>@<workspace>`), propose a plan, or ask the user in a brief. Then update your state file and end your turn.\n");
    }
    out
}

/// What a keep-awake role's brief and context add (keep it short:
/// `cmdline_tests`).
const KEEP_AWAKE_NOTE: &str = "\nYour pane stays awake: messages are typed in as they arrive. Sambl replaces it with a fresh conversation daily and once the conversation grows large, so keep your state file current at every turn end.\n";

/// The Coordinator's duties of charter v2 in its context, one short
/// sentence each (`cmdline_tests`).
pub(crate) const COORDINATOR_DUTIES: &str = " Save each decision the user makes (a `user_decision` message, or what they tell you here) in your state file at once, before you answer, then run `sambl role save`. You may propose, edit, verify and retire workspace knowledge, and release or retire a closed plan's scoped knowledge. Production: run only the user's named checks (`sambl prod check run <name>`); a release by SHA (`sambl release propose --sha`) runs only on the user's Push.";

/// The system context of a role's pane: what it may and may not do.
pub(crate) fn role_context_prompt(role: &Role, workspace_root: &str) -> String {
    let wakes = if role.keeps_awake() {
        "Your pane stays awake and is refreshed into a fresh conversation daily and once the conversation grows large, briefed with your charter, your state file and the waiting messages; your memory is your state file, so keep it current at every turn end."
    } else {
        "Every wake is a fresh conversation, briefed with your charter, your state file and the waiting messages; your memory is your state file, so keep it current before you end each turn."
    };
    // The Coordinator saves what the user tells it in its own state file
    // and has charter v2's duties; other roles record it for the
    // Coordinator.
    let decisions = if role.id == COORDINATOR_ROLE {
        COORDINATOR_DUTIES.to_string()
    } else {
        format!(" {}", crate::DECISION_RECORDING)
    };
    format!(
        "You are a Sambl standing role ({id}, \"{name}\") of the workspace at {workspace_root}: a standing responsibility that routes and decides, while plans do the work. {wakes}\n\
Rules, enforced by Sambl: you have no writable checkout. Your working folder is your own; read code in the workspace root ({workspace_root}) and never edit files there or commit: code changes go through plans. Every Sambl command is allowed: plans (create, start, add, edit, accept, update, pause, archive, land, settings), stages, workers, sessions, settings, knowledge, checks and releases. Sambl attributes each change to you and tells the plan's orchestrator; tell it why yourself when that is not obvious. Never push: only the user's Push answer to a release brief pushes (`sambl release propose` raises one), since a push runs production deploys and migrations. A plan you create with no stages starts with `sambl plan start --run <id> --request '...'`, which launches its orchestrator to plan them.\n\
Messages: `sambl message send --to coordinator|role:<slug>` reaches a role of this workspace; a plan's orchestrator or agent needs its run: `--run <plan run> --to orchestrator` (this wakes it when it sleeps). When you pass a message on, add `--forward <message id>`; a message passed on more than {hops} times, or more than {pair} messages between two roles in an hour, is held for the user. `--urgent` wakes a role at once. Decisions the user must make go to them as a brief (`sambl brief ask`), never only as chat text. The SAMBL_ROLE_ID, SAMBL_WORKSPACE_ID and SAMBL_RUN_ID of your pane identify you; do not pass --from.{decisions}",
        id = role.id,
        name = role.name,
        hops = ROLE_MAX_HOPS,
        pair = ROLE_PAIR_MAX_PER_HOUR,
    )
}

impl Daemon {
    /// The role whose run ID is `run_id`, if it is one.
    pub(crate) fn role_of_run(&self, run_id: &RunId) -> Option<Role> {
        role_with_run(&self.journal, run_id).ok().flatten()
    }

    /// The role whose pane `pane_id` is, if it is one.
    pub(crate) fn role_of_pane(&self, pane_id: &PaneId) -> Option<Role> {
        let run = pane_id.0.strip_prefix("pane-")?;
        self.role_of_run(&RunId(run.to_string()))
    }

    /// The role whose pane live `agent` runs in, if any (the small agents
    /// table only: this runs for every agent's command).
    pub(crate) fn role_of_agent(&self, agent: &str) -> Option<Role> {
        if !agent.starts_with("agent-") {
            return None;
        }
        let pane = self
            .live_agent_pane(&AgentId(agent.to_string()))
            .ok()
            .flatten()?;
        self.role_of_pane(&pane)
    }

    /// The workspace of a run or role run.
    pub(crate) fn workspace_of_run(&self, run_id: &RunId) -> Option<String> {
        if let Some(role) = self.role_of_run(run_id) {
            return Some(role.workspace_id);
        }
        self.run_by_id(run_id)
            .map(|run| workspace_key(&run.root, &run.id))
    }

    /// Who `role` is as the sender of a message in `run_id`: its bare ID
    /// in its own workspace, `role:<slug>@<workspace>` in another one,
    /// where the bare ID would name that workspace's own role. That is the
    /// address a reply from there takes ([`Daemon::message_target`]).
    pub(crate) fn role_sender(&self, role: &Role, run_id: &RunId) -> String {
        match self.workspace_of_run(run_id) {
            Some(workspace) if workspace != role.workspace_id => {
                format!("{}@{}", role.id, self.workspace_address(&role.workspace_id))
            }
            _ => role.id.clone(),
        }
    }

    /// The role `from` is in `run_id`, if it is one: a role's agent, or a
    /// role ID of the run's workspace.
    pub(crate) fn sender_role(&self, run_id: &RunId, from: &str) -> Option<Role> {
        if let Some(role) = self.role_of_agent(from) {
            return Some(role);
        }
        if !from.starts_with(ROLE_PREFIX) || from.contains('@') {
            return None;
        }
        let workspace = self.workspace_of_run(run_id)?;
        self.journal.role(&workspace, from).ok().flatten()
    }

    /// Every workspace the daemon knows (of a plan, a session or a role).
    fn known_workspaces(&self) -> Result<Vec<String>, DaemonError> {
        let mut known: std::collections::BTreeSet<String> = self
            .journal
            .runs()?
            .iter()
            .map(|run| workspace_key(&run.root, &run.id))
            .collect();
        known.extend(
            self.journal
                .roles()?
                .into_iter()
                .map(|role| role.workspace_id),
        );
        Ok(known.into_iter().collect())
    }

    /// The known workspaces `name` names: the one with that ID, else those
    /// with that display name or root folder name, case-insensitively.
    fn matching_workspaces(&self, name: &str) -> Result<Vec<String>, DaemonError> {
        let known = self.known_workspaces()?;
        if let Some(id) = known.iter().find(|id| id.eq_ignore_ascii_case(name)) {
            return Ok(vec![id.clone()]);
        }
        let settings = self.journal.workspace_settings()?;
        Ok(known
            .into_iter()
            .filter(|id| {
                workspace_aliases(&settings, id)
                    .iter()
                    .any(|alias| alias.eq_ignore_ascii_case(name))
            })
            .collect())
    }

    /// The workspace the `@<workspace>` of a role address names. Refuses an
    /// unknown name (listing the known ones) and one that several
    /// workspaces share (listing their IDs).
    pub(crate) fn addressed_workspace(&self, name: &str) -> Result<String, DaemonError> {
        let matches = self.matching_workspaces(name)?;
        match matches.as_slice() {
            [one] => Ok(one.clone()),
            [] => {
                let known: Vec<String> = self
                    .known_workspaces()?
                    .iter()
                    .map(|id| self.workspace_address(id))
                    .collect();
                Err(DaemonError::Rejected(format!(
                    "unknown workspace '{name}' in a role address (known workspaces: {})",
                    known.join(", ")
                )))
            }
            several => Err(DaemonError::Rejected(format!(
                "workspace name '{name}' is ambiguous: {} workspaces have it; name one by its ID instead (role:<slug>@<ID>): {}",
                several.len(),
                several.join(", ")
            ))),
        }
    }

    /// What names `workspace_id` in a role address: its name
    /// ([`Self::workspace_name`]) when that names only it, else its ID.
    pub(crate) fn workspace_address(&self, workspace_id: &str) -> String {
        let name = self.workspace_name(workspace_id);
        match self.matching_workspaces(&name) {
            Ok(matches) if matches == [workspace_id] => name,
            _ => workspace_id.to_string(),
        }
    }

    /// The workspace and role a role address names, seen from a message
    /// in `workspace`: the loop guard counts `role:x` and `role:x@<ws>` of
    /// the same role as one.
    fn role_endpoint(&self, address: &str, workspace: &str) -> (String, String) {
        let (role, named) = split_role_address(address);
        let workspace = match named {
            None => workspace.to_string(),
            Some(name) => match self.matching_workspaces(name).ok().as_deref() {
                Some([one]) => one.clone(),
                _ => name.to_lowercase(),
            },
        };
        (workspace, role_id(role))
    }

    /// A workspace's display name, else its root folder's name, else its ID.
    fn workspace_name(&self, workspace_id: &str) -> String {
        self.journal
            .workspace_settings()
            .unwrap_or_default()
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .and_then(|settings| settings.display_name)
            .map(|name| name.trim().to_string())
            .filter(|name| !name.is_empty())
            .or_else(|| {
                let root = self.workspace_root(workspace_id).replace('\\', "/");
                root.trim_end_matches('/')
                    .rsplit('/')
                    .next()
                    .filter(|name| !name.is_empty())
                    .map(str::to_string)
            })
            .unwrap_or_else(|| workspace_id.to_string())
    }

    /// A workspace's root folder: that of its newest plan or session.
    pub(crate) fn workspace_root(&self, workspace_id: &str) -> String {
        self.journal
            .runs()
            .unwrap_or_default()
            .into_iter()
            .rev()
            .find(|run| workspace_key(&run.root, &run.id) == workspace_id)
            .map(|run| run.root)
            .unwrap_or_default()
    }

    /// A stand-in run for a role's run ID, for what needs one (a brief):
    /// the role's name as title, its workspace's root, no stages.
    pub(crate) fn role_pseudo_run(&self, run_id: &RunId) -> Option<Run> {
        let role = self.role_of_run(run_id)?;
        let base = self
            .journal
            .runs()
            .ok()?
            .into_iter()
            .rev()
            .find(|run| workspace_key(&run.root, &run.id) == role.workspace_id)?;
        Some(Run {
            id: run_id.clone(),
            title: role.name,
            kind: RunKind::Plan,
            session: None,
            archived: false,
            paused: false,
            paused_at: None,
            paused_by: None,
            branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            notes: String::new(),
            slider_suggestions: Vec::new(),
            forked_from: None,
            ownership: Default::default(),
            pipeline: Pipeline { stages: Vec::new() },
            ..base
        })
    }

    /// Where `MessageSend` from `from` in `run_id` sends a message to `to`
    /// (see the module docs). Refuses what no one could ever receive.
    pub(crate) fn message_target(
        &mut self,
        run_id: &RunId,
        from: &str,
        to: &str,
    ) -> Result<Target, DaemonError> {
        let reject = DaemonError::Rejected;
        if addresses_role(to) {
            let run_workspace = self
                .workspace_of_run(run_id)
                .ok_or_else(|| reject(format!("unknown run {}", run_id.0)))?;
            let (role, named) = split_role_address(to);
            let workspace = match named {
                Some(name) => self.addressed_workspace(name)?,
                None => run_workspace.clone(),
            };
            let id = role_id(role);
            if id == COORDINATOR_ROLE {
                self.ensure_coordinator(&workspace)?;
            }
            if self.journal.role(&workspace, &id)?.is_none() {
                let roles = self.journal.roles_of(&workspace)?.into_iter();
                if named.is_none() {
                    let known: Vec<String> = roles.map(|role| role.id).collect();
                    return Err(reject(format!(
                        "unknown role {id} in this workspace (its roles: {})",
                        known.join(", ")
                    )));
                }
                let address = self.workspace_address(&workspace);
                let known: Vec<String> =
                    roles.map(|role| format!("{}@{address}", role.id)).collect();
                return Err(reject(format!(
                    "unknown role {id} in workspace {address} (its roles: {})",
                    known.join(", ")
                )));
            }
            if workspace != run_workspace {
                return Ok(Target::RoleOf {
                    workspace,
                    role: id,
                });
            }
            return Ok(Target::Role(id));
        }
        if let Some(role) = self.role_of_run(run_id) {
            if to == "user" || to == role.id {
                return Ok(Target::Plain(to.to_string()));
            }
            return Err(reject(format!(
                "'{to}' from {}: a plan's orchestrator, agents and stages need their run: pass --run <plan run ID> (sambl plan list shows them)",
                role.id
            )));
        }
        let unknown = match self.check_recipient(run_id, to) {
            Ok(()) => return Ok(Target::Plain(to.to_string())),
            Err(error) => error,
        };
        // A role is the router: it hears about its mistakes.
        if from.starts_with(ROLE_PREFIX) {
            return Err(unknown);
        }
        if to.starts_with("agent-") && !self.agent_known_anywhere(to)? {
            return Ok(Target::Routed(format!("no agent {to} exists in any plan")));
        }
        if to.starts_with("stage-") && !self.journal.stages()?.iter().any(|stage| stage.id.0 == to)
        {
            return Ok(Target::Routed(format!("stage {to} belongs to no plan")));
        }
        Err(unknown)
    }

    fn agent_known_anywhere(&self, agent: &str) -> Result<bool, DaemonError> {
        let agent = AgentId(agent.to_string());
        Ok(self.journal.spawned_agent(&agent)?.is_some()
            || self
                .journal
                .attempts()?
                .iter()
                .any(|attempt| attempt.agent_id.as_ref() == Some(&agent)))
    }

    /// Why the loop guard holds `message` (ADR-008 section 7), if it does:
    /// too many hops, or too many messages between the same two roles in
    /// the last hour. Counts the message when it passes.
    pub(crate) fn loop_guard(&mut self, message: &OrchestrationMessage) -> Option<String> {
        if message.hops() > ROLE_MAX_HOPS {
            return Some(format!(
                "it was passed on {} times (more than {ROLE_MAX_HOPS})",
                message.hops()
            ));
        }
        if !(message.from.starts_with(ROLE_PREFIX) && message.to.starts_with(ROLE_PREFIX)) {
            return None;
        }
        let workspace = self.workspace_of_run(&message.run_id).unwrap_or_default();
        let now = self.now();
        let (from_workspace, from) = self.role_endpoint(&message.from, &workspace);
        let (to_workspace, to) = self.role_endpoint(&message.to, &workspace);
        let key = (from_workspace, from, to_workspace, to);
        let sent = self.sleep.roles.pairs.entry(key).or_default();
        while sent
            .front()
            .is_some_and(|at| now.saturating_sub(*at) >= PAIR_WINDOW_MS)
        {
            sent.pop_front();
        }
        if sent.len() >= ROLE_PAIR_MAX_PER_HOUR {
            return Some(format!(
                "{} sent {} more than {ROLE_PAIR_MAX_PER_HOUR} messages within an hour",
                message.from, message.to
            ));
        }
        sent.push_back(now);
        None
    }

    /// Hold `message` (journaled already) for the loop guard: archived as
    /// undeliverable, with a `role-loop` item for the user naming it.
    pub(crate) fn hold_for_loop(
        &mut self,
        message: &OrchestrationMessage,
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        tracing::warn!(message = %message.id, from = %message.from, to = %message.to, why, "loop guard held a message");
        let pane = match self.workspace_of_run(&message.run_id) {
            Some(workspace) if message.to.starts_with(ROLE_PREFIX) => {
                role_pane_id(&workspace, &message.to)
            }
            _ => PaneId(String::new()),
        };
        let mut seqs = vec![self.journal.append(&Event::MessageDiscarded {
            message_id: message.id.clone(),
            pane_id: pane,
            at: self.now().to_string(),
            reason: Some(format!("{HELD_PREFIX}: {why}")),
        })?];
        let item = AttentionItem {
            id: format!("role-loop:{}", message.id),
            label: format!(
                "Loop guard held a message from {} to {}: {why}. Read it with `sambl message show {}` and send it on yourself if it matters.",
                message.from, message.to, message.id
            ),
            run_id: Some(message.run_id.clone()),
            kind: Some(ATTENTION_ROLE_LOOP.into()),
            ..Default::default()
        };
        seqs.push(self.journal.append(&Event::AttentionUpserted { item })?);
        Ok(seqs)
    }

    /// Deliver `message` to its role: queued in the role pane, which is
    /// woken now when it sleeps and the message is urgent or the role's
    /// batch window has passed, else at the end of the window. An awake
    /// role gets it typed in once it is ready.
    pub(crate) fn deliver_to_role(
        &mut self,
        message: &OrchestrationMessage,
    ) -> Result<Vec<u64>, DaemonError> {
        // `MessageSend` refuses these; the daemon's own messages only log.
        let Some(workspace) = self.workspace_of_run(&message.run_id) else {
            tracing::warn!(message = %message.id, run = %message.run_id.0, "role message not delivered: its run has no workspace");
            return Ok(Vec::new());
        };
        let Some(role) = self.journal.role(&workspace, &message.to)? else {
            tracing::warn!(message = %message.id, to = %message.to, %workspace, "role message not delivered: no such role in the workspace");
            return Ok(Vec::new());
        };
        // The same role of another workspace sends as `<id>@<workspace>`
        // (`role_sender`): only the bare ID is this role itself.
        if message.from == role.id {
            tracing::warn!(message = %message.id, role = %role.id, "role message not delivered: sent to itself");
            return Ok(Vec::new());
        }
        let pane_id = role_pane_id(&workspace, &role.id);
        let pane = match self.journal.pane(&pane_id)? {
            Some(pane) => pane,
            // Its first wake creates it.
            None => Pane {
                id: pane_id.clone(),
                run_id: role_run_id(&workspace, &role.id),
                title: role_pane_title(&role),
                restart: None,
                sleeping: None,
                trust_accepted: None,
                usage_limit: None,
                account_move: None,
            },
        };
        let mut seqs = self.queue_message(message, &pane)?;
        // A keep-awake role is started by the keep-awake pump, with this
        // message in its brief; one that gave up waits for the user.
        let kept = self.kept_awake(&role);
        if self.pane_agent(&pane_id)?.is_none() && !kept {
            self.schedule_role_wake(&role, urgent(message));
        }
        if !(kept && self.keep_awake_held(&role)) {
            seqs.extend(self.clear_attention(&format!("role-wake-failed:{}", pane_id.0))?);
        }
        Ok(seqs)
    }

    /// Wake `role` now (`urgent`) or at the end of its batch window.
    pub(crate) fn schedule_role_wake(&mut self, role: &Role, urgent: bool) {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        let now = self.now();
        let due = role
            .last_wake
            .as_ref()
            .and_then(|wake| wake.at.parse::<u64>().ok())
            .map_or(now, |at| {
                at.saturating_add(u64::from(role.batch_minutes) * 60_000)
            });
        let at = if urgent { now } else { due.max(now) };
        let entry = self.sleep.roles.scheduled.entry(pane_id.0).or_insert(at);
        *entry = (*entry).min(at);
        tracing::debug!(role = %role.id, at, urgent, "role wake scheduled");
    }

    /// Start the role wakes that are due (from `pump_wakes`). The first
    /// call after open schedules roles whose messages waited across a
    /// restart.
    pub(crate) fn pump_role_wakes(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = self.pump_role_duties()?;
        seqs.extend(self.pump_keep_awake()?);
        seqs.extend(self.pump_due_role_wakes()?);
        Ok(seqs)
    }

    fn pump_due_role_wakes(&mut self) -> Result<Vec<u64>, DaemonError> {
        if !self.sleep.roles.recovered {
            self.sleep.roles.recovered = true;
            let panes: Vec<PaneId> = self
                .pending()?
                .iter()
                .filter(|(_, pane)| pane.0.starts_with(ROLE_PANE_PREFIX))
                .map(|(_, pane)| pane.clone())
                .collect();
            for pane in panes {
                if self.pane_agent(&pane)?.is_none() {
                    if let Some(role) = self.role_of_pane(&pane) {
                        if !self.kept_awake(&role) {
                            self.schedule_role_wake(&role, false);
                        }
                    }
                }
            }
        }
        if self.sleep.roles.scheduled.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.now();
        let due: Vec<String> = self
            .sleep
            .roles
            .scheduled
            .iter()
            .filter(|(_, at)| **at <= now)
            .map(|(pane, _)| pane.clone())
            .collect();
        let mut seqs = Vec::new();
        for pane in due {
            self.sleep.roles.scheduled.remove(&pane);
            let pane_id = PaneId(pane);
            let Some(role) = self.role_of_pane(&pane_id) else {
                continue;
            };
            match self.wake_role(&role, true) {
                Ok(woken) => seqs.extend(woken),
                Err(error) => {
                    tracing::warn!(%error, role = %role.id, "role did not wake");
                    seqs.extend(self.role_wake_failed(&role, &error.to_string())?);
                }
            }
        }
        Ok(seqs)
    }

    pub(crate) fn role_wake_failed(
        &mut self,
        role: &Role,
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        let waiting = self
            .pending()?
            .iter()
            .filter(|(_, pane)| *pane == pane_id)
            .count();
        if waiting == 0 {
            return Ok(Vec::new());
        }
        let mut seqs = self.escalate_unstartable_role(role, why)?;
        let item = AttentionItem {
            id: format!("role-wake-failed:{}", pane_id.0),
            label: format!(
                "{} could not wake for {waiting} waiting message{}: {why}. They stay queued for its next wake.",
                role.name,
                if waiting == 1 { "" } else { "s" }
            ),
            pane_id: Some(pane_id),
            kind: Some(ATTENTION_ROLE_WAKE_FAILED.into()),
            ..Default::default()
        };
        seqs.push(self.journal.append(&Event::AttentionUpserted { item })?);
        Ok(seqs)
    }

    /// A role's own working folder (its pane's cwd): beside its state file,
    /// never a checkout.
    pub(crate) fn role_work_dir(&self, workspace_id: &str, role_id: &str) -> PathBuf {
        self.roles_root()
            .join(crate::roles::workspace_folder(workspace_id))
            .join(role_slug(role_id))
    }

    /// The agent CLI and its arguments for a role's pane: the workspace's
    /// agent CLI (the global default), the role's model, else for a role
    /// other than the Coordinator a smaller one (ADR-008 section 6); for
    /// Claude Code, `--settings` with its settings file: the push guard's
    /// deny rules and the memory folder it shares (`role_memory`). omp has
    /// no such setting: there the guard is the prompt.
    pub(crate) fn role_launch(&self, role: &Role) -> Result<(AgentCli, Vec<String>), DaemonError> {
        let cli = self.journal.global_settings()?.default_cli;
        let model = role
            .model
            .clone()
            .or_else(|| (!role.builtin && cli == AgentCli::Claude).then(|| "sonnet".into()));
        let mut args = match (cli, model) {
            (_, Some(model)) => vec!["--model".into(), model],
            (AgentCli::Omp, None) => vec!["--model".into(), "default".into()],
            (AgentCli::Claude, None) => Vec::new(),
        };
        if cli == AgentCli::Claude {
            let settings = self.role_claude_settings(role)?;
            args.push(sambl_harness_claude::SETTINGS_FLAG.into());
            args.push(settings.to_string_lossy().into_owned());
        }
        Ok((cli, args))
    }

    /// Wake `role` into a fresh conversation with its batch of waiting
    /// messages (see the module docs). Nothing when it is awake already, or
    /// (`needs_messages`) when nothing waits for it.
    pub(crate) fn wake_role(
        &mut self,
        role: &Role,
        needs_messages: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        self.wake_role_as(role, needs_messages, None)
    }

    /// The user woke `role`'s pane (`PaneWake`): a fresh conversation now,
    /// past a keep-awake role's backoff, give-up and wake budget.
    pub(crate) fn user_wake_role(&mut self, role: &Role) -> Result<Vec<u64>, DaemonError> {
        self.keep_awake_user_wake(role);
        self.wake_role_as(role, false, Some(ROLE_WAKE_USER))
    }

    /// [`Self::wake_role`], journaled with why it woke (`ROLE_WAKE_*`;
    /// `None`: for messages).
    pub(crate) fn wake_role_as(
        &mut self,
        role: &Role,
        needs_messages: bool,
        reason: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        self.wake_role_with(role, needs_messages, reason, None)
    }

    /// [`Self::wake_role_as`], its brief carrying `recent_chat`: the last
    /// exchanges with the user of the conversation it replaces.
    pub(crate) fn wake_role_with(
        &mut self,
        role: &Role,
        needs_messages: bool,
        reason: Option<&str>,
        recent_chat: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        let workspace = role.workspace_id.clone();
        let pane_id = role_pane_id(&workspace, &role.id);
        let run_id = role_run_id(&workspace, &role.id);
        if self.pane_agent(&pane_id)?.is_some() {
            return Ok(Vec::new());
        }
        self.sleep.roles.scheduled.remove(&pane_id.0);
        let ids: Vec<String> = self
            .pending()?
            .iter()
            .filter(|(_, pane)| *pane == pane_id)
            .map(|(id, _)| id.clone())
            .collect();
        let mut messages = Vec::new();
        for id in &ids {
            match self.journal.message(id)? {
                Some(message) if message.delivered_at.is_none() => messages.push(message),
                _ => self.pending()?.retain(|(pending, _)| pending != id),
            }
        }
        if needs_messages && messages.is_empty() {
            return Ok(Vec::new());
        }
        // Decisions past the live window move to the archive first, so the
        // file the role edits holds the window only.
        let archived = self.archive_role_decisions(&workspace, &role.id)?;
        let role = self
            .journal
            .role(&workspace, &role.id)?
            .unwrap_or_else(|| role.clone());
        let state_file = self.prepare_role_state_file(&workspace, &role.id)?;
        let state_body = std::fs::read_to_string(&state_file).unwrap_or_default();
        let state_version = role.state.as_ref().map_or(0, |state| state.version);
        let user_edits = self.user_edits_since_wake(&role)?;
        let told = role.last_wake.as_ref().is_some_and(|wake| wake.rules_note);
        let has_rules = state_body
            .lines()
            .any(|line| line.trim().eq_ignore_ascii_case("## Rules and promises"));
        let rules_note = !told && !has_rules;
        let workspace_root = self.workspace_root(&workspace);
        let (cli, args) = self.role_launch(&role)?;
        let memory = self
            .role_memory_folder(&role)
            .map(|folder| crate::role_memory::memory_brief(&folder, cli));
        let plans: HashMap<RunId, String> = self
            .journal
            .runs()?
            .into_iter()
            .map(|run| (run.id, run.title))
            .collect();
        let prompt = wake_brief(&WakeBrief {
            role: &role,
            workspace_root: &workspace_root,
            state_file: &state_file,
            state_body: &state_body,
            state_version,
            user_edits,
            messages: &messages,
            plans: &plans,
            own_run: &run_id,
            reason,
            rules_note,
            recent_chat,
            memory: memory.as_deref(),
        });
        let cwd = self.role_work_dir(&workspace, &role.id);
        std::fs::create_dir_all(&cwd).map_err(sambl_natives::NativeError::from)?;
        // The brief beside the conversation, for the user and for tests.
        if let Err(error) = std::fs::write(cwd.join("wake-brief.md"), &prompt) {
            tracing::debug!(%error, "role wake brief not written");
        }
        let profile = AgentProfile {
            name: role_pane_title(&role),
            binary: cli.binary().into(),
            args: args.clone(),
            profile: String::new(),
            native_session: None,
            skip_permissions: None,
            permission_mode: None,
            allowed_tools: Vec::new(),
            claude_account: None,
            claude_fork_from: None,
        };
        // A new conversation: an omp pane's old sessions move aside.
        if let Some(pane) = self.journal.pane(&pane_id)? {
            self.retire_omp_sessions(&pane, &profile);
        }
        let (cols, rows) = self
            .journal
            .pane(&pane_id)?
            .and_then(|pane| pane.restart)
            .map_or((100, 30), |restart| (restart.cols, restart.rows));
        let binary = profile.binary.clone();
        self.spawn_session(
            run_id,
            pane_id.clone(),
            role_pane_title(&role),
            profile,
            binary,
            args.into_iter().chain([prompt]).collect(),
            cwd.to_string_lossy().into_owned(),
            cols,
            rows,
            false,
            None,
        )?;
        let mut seqs = archived;
        seqs.extend(self.woken(&pane_id, true)?);
        let Some(agent) = self.pane_agent(&pane_id)? else {
            return Ok(seqs);
        };
        // The batch is in the brief: delivered with it.
        for message in &messages {
            seqs.extend(self.journal_delivered(message, &pane_id, &agent)?);
        }
        self.pending()?.retain(|(id, _)| !ids.contains(id));
        self.sleep.roles.refused.remove(&pane_id.0);
        let (day, day_wakes) = self.role_wakes_today(&role);
        let wake = RoleWake {
            at: self.now().to_string(),
            pane_id: pane_id.0.clone(),
            agent_id: agent.0.clone(),
            messages: messages.iter().map(|message| message.id.clone()).collect(),
            state_version,
            urgent: messages.iter().any(urgent),
            reason: reason.map(str::to_string),
            day,
            day_wakes: day_wakes + 1,
            rules_note: told || has_rules || rules_note,
        };
        tracing::info!(role = %role.id, agent = %agent.0, messages = wake.messages.len(), reason, "role woke");
        seqs.push(self.journal.append(&Event::RoleWoke {
            workspace_id: workspace.clone(),
            role_id: role.id.clone(),
            wake,
        })?);
        seqs.extend(self.clear_attention(&format!("role-wake-failed:{}", pane_id.0))?);
        Ok(seqs)
    }

    /// The user's edits to `role`'s state since its last wake: the diff
    /// from the version that wake showed to the current one, when the user
    /// saved any version after it.
    fn user_edits_since_wake(
        &self,
        role: &Role,
    ) -> Result<Option<(u32, u32, Vec<RoleDiffLine>)>, DaemonError> {
        let Some(current) = &role.state else {
            return Ok(None);
        };
        let versions = self.journal.role_states(&role.workspace_id, &role.id)?;
        // What the role saw: its last wake's version, or a newer one it
        // saved itself (not the daemon's archive saves: the user's edits
        // before one still show).
        let mut seen = role.last_wake.as_ref().map_or(0, |wake| wake.state_version);
        for state in &versions {
            if state.version > seen && state.by != "user" && state.by != "daemon" {
                seen = state.version;
            }
        }
        if current.version <= seen {
            return Ok(None);
        }
        if !versions
            .iter()
            .any(|state| state.version > seen && state.by == "user")
        {
            return Ok(None);
        }
        let before = versions
            .iter()
            .find(|state| state.version == seen)
            .map(|state| state.body.clone())
            .unwrap_or_else(|| crate::roles::state_template(&role.name));
        Ok(Some((
            seen,
            current.version,
            crate::roles::state_diff(&before, &current.body),
        )))
    }

    /// The state file of the role in `pane_id`, read back like `role save`
    /// (at its turn end, and before it sleeps). A refused save is typed
    /// into the pane once per text, so the role can fix it.
    pub(crate) fn save_role_turn(&mut self, pane_id: &PaneId) -> Result<Vec<u64>, DaemonError> {
        let Some(role) = self.role_of_pane(pane_id) else {
            return Ok(Vec::new());
        };
        let path = self.role_state_file(&role.workspace_id, &role.id);
        let Ok(text) = std::fs::read_to_string(&path) else {
            return Ok(Vec::new());
        };
        // The untouched template of a role without state is no version.
        if role.state.is_none()
            && crate::roles::normalize_state(&text)
                == crate::roles::normalize_state(&crate::roles::state_template(&role.name))
        {
            return Ok(Vec::new());
        }
        let by = Some(AgentId(role.id.clone()));
        match self.save_role_state(&role.workspace_id, &role.id, Some(text.clone()), by) {
            Ok(result) => {
                self.sleep.roles.refused.remove(&pane_id.0);
                if result.saved {
                    tracing::info!(role = %role.id, version = result.version, "role state saved at turn end");
                }
                Ok(result.seqs)
            }
            Err(error) => {
                if self.sleep.roles.refused.get(&pane_id.0) == Some(&text) {
                    return Ok(Vec::new());
                }
                self.sleep.roles.refused.insert(pane_id.0.clone(), text);
                tracing::info!(role = %role.id, %error, "role state refused at turn end");
                let notice = OrchestrationMessage {
                    id: self.fresh_id("message"),
                    run_id: role_run_id(&role.workspace_id, &role.id),
                    from: "daemon".into(),
                    to: role.id.clone(),
                    message_type: "role_state_refused".into(),
                    subject: "Your state file was not saved".into(),
                    body: format!("{error}. Fix {} and run `sambl role save`.", path.display()),
                    stage_id: None,
                    attempt_id: None,
                    created_at: Self::now_millis().to_string(),
                    attention_id: None,
                    queued_for: None,
                    delivered_at: None,
                    undeliverable: None,
                    route: None,
                };
                let mut seqs = vec![self.journal.append(&Event::MessageCreated {
                    message: notice.clone(),
                })?];
                seqs.extend(self.deliver_to_role(&notice)?);
                Ok(seqs)
            }
        }
    }

    /// Idle minutes after which the role pane `pane` sleeps, if it is one.
    /// Never for a role kept awake.
    pub(crate) fn role_idle_minutes(&self, pane: &Pane) -> Option<u32> {
        if !pane.id.0.starts_with(ROLE_PANE_PREFIX) {
            return None;
        }
        self.role_of_pane(&pane.id)
            .filter(|role| !self.kept_awake(role))
            .map(|role| role.idle_minutes)
    }

    /// Put role pane `pane` to sleep once it was idle `minutes`, its state
    /// file read back first. Messages still queued for it wake it again
    /// (fresh) when its batch window allows.
    pub(crate) fn sleep_idle_role(
        &mut self,
        pane: &Pane,
        minutes: u32,
        now: u64,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(agent) = self.pane_agent(&pane.id)? else {
            return Ok(Vec::new());
        };
        let output = self.last_output(&agent).unwrap_or(0);
        let last = output.max(self.sleep.activity.get(&pane.id.0).copied().unwrap_or(0));
        if self.elapsed_since(now, last) < u64::from(minutes) * 60_000 {
            return Ok(Vec::new());
        }
        tracing::info!(pane = %pane.id.0, minutes, "role pane idle; putting it to sleep");
        let mut seqs = self.save_role_turn(&pane.id)?;
        seqs.extend(self.sleep_pane(&pane.id, SleepReason::Idle)?);
        if self.has_pending_for(&pane.id)? {
            if let Some(role) = self.role_of_pane(&pane.id) {
                self.schedule_role_wake(&role, false);
            }
        }
        Ok(seqs)
    }

    /// Who issues `command` from a role pane: the role, when the CLI's
    /// agent header or an issuer field of the command names an agent of a
    /// role pane. `Err` with the refusal when the role may not run it.
    pub(crate) fn check_role_caller(
        &self,
        header_agent: Option<&str>,
        command: &Command,
    ) -> Result<(), DaemonError> {
        let mut agents = command_agents(command);
        agents.extend(header_agent.map(str::to_string));
        // The production config is the user's only (as `role revert`).
        if let (Some(agent), true) = (agents.first(), is_prod_config(command)) {
            return Err(DaemonError::Rejected(
                crate::prod::config_refusal(Some(agent)).unwrap_or_default(),
            ));
        }
        // No agent answers a release brief: only the user's Push pushes.
        if let (false, Command::BriefAnswer { brief_id, .. }) = (agents.is_empty(), command) {
            if self.is_release_brief(brief_id) {
                return Err(DaemonError::Rejected(format!(
                    "brief {brief_id} is a release: only the user answers it"
                )));
            }
        }
        for agent in agents {
            if let Some(role) = self.role_of_agent(&agent) {
                if let Some(why) = role_command_refusal(&role, command) {
                    tracing::info!(role = %role.id, agent, why, "role pane command refused");
                    return Err(DaemonError::Rejected(why));
                }
                // Plan-level fields of plans it owns only.
                let ordered = match command {
                    Command::RunSetPaused { run_id, .. } => Some(run_id),
                    Command::RunEdit {
                        run_id,
                        parent,
                        waits,
                        ..
                    } if parent.is_some() || waits.is_some() => Some(run_id),
                    _ => None,
                };
                if let Some(run) = ordered.and_then(|run_id| self.run_by_id(run_id)) {
                    self.check_plan_owner(&role, &run)?;
                }
            }
        }
        Ok(())
    }

    /// Name a role pane's agent (`header_agent`) as the issuer of a command
    /// that takes one but left it out, so the daemon attributes the change
    /// to the role and applies the role's rules even when the CLI was
    /// bypassed.
    pub(crate) fn stamp_role_caller(&self, header_agent: Option<&str>, command: &mut Command) {
        // Production work is allowed or refused by who asks: any agent.
        if let Some(agent) = header_agent.filter(|agent| !agent.trim().is_empty()) {
            if let Command::ProdCheckRun { by, .. }
            | Command::ReleaseProposeSha { by, .. }
            | Command::RunLand { by, .. }
            | Command::PlanRemoveStage { by, .. } = command
            {
                if by.as_deref().is_none_or(|by| by.trim().is_empty()) {
                    *by = Some(agent.to_string());
                }
            }
        }
        let Some(agent) = header_agent.filter(|agent| self.role_of_agent(agent).is_some()) else {
            return;
        };
        let by = match command {
            Command::RunSetPaused { by, .. }
            | Command::RunEdit { by, .. }
            | Command::RunCreate { by, .. }
            | Command::RunStart { by, .. }
            | Command::RunFork { by, .. }
            | Command::RunSetNotes { by, .. }
            | Command::PlanSetHandover { by, .. }
            | Command::RoleClaimPlan { by, .. }
            | Command::ReleasePropose { by, .. }
            | Command::ReleaseStatus { by, .. }
            | Command::DecisionRecord { by, .. }
            | Command::CheckCancel { by, .. } => by,
            Command::PlanAddStage { by, .. } | Command::PlanEditStage { by, .. } => {
                if by.is_none() {
                    *by = Some(AgentId(agent.to_string()));
                }
                return;
            }
            _ => return,
        };
        if by.as_deref().is_none_or(|by| by.trim().is_empty()) {
            *by = Some(agent.to_string());
        }
    }

    /// The role a command from `header_agent` runs as: the role of the
    /// header's agent or of an issuer the command names.
    pub(crate) fn role_caller(
        &self,
        header_agent: Option<&str>,
        command: &Command,
    ) -> Option<Role> {
        header_agent
            .map(str::to_string)
            .into_iter()
            .chain(command_agents(command))
            .find_map(|agent| self.role_of_agent(&agent))
    }

    /// After a role pane's `command` succeeded: tell the affected plan's
    /// orchestrator that the role did it (ADR-008 section 5, amended
    /// 2026-11-21), so no change from a role pane passes as an anonymous
    /// agent's or the user's. Commands that tell (or attribute) on their
    /// own, reads, messages, briefs, knowledge, roles and releases are
    /// left alone, and so is a change to no plan (a session, global
    /// settings), which is only logged.
    pub(crate) fn role_command_done(
        &mut self,
        role: &Role,
        command: &Command,
    ) -> Result<Vec<u64>, DaemonError> {
        // A batch archive is told to each plan, as one by one.
        if let Command::RunsSetArchived { run_ids, archived } = command {
            let mut seqs = Vec::new();
            for run_id in run_ids {
                let one = Command::RunSetArchived {
                    run_id: run_id.clone(),
                    archived: *archived,
                };
                seqs.extend(self.role_command_done(role, &one)?);
            }
            return Ok(seqs);
        }
        let Some(what) = role_change_text(command) else {
            return Ok(Vec::new());
        };
        let kind = crate::remote::command_kind(command);
        let run_id = match command_field(command, "run_id") {
            Some(run_id) => Some(RunId(run_id)),
            None => command_field(command, "attempt_id").and_then(|attempt| {
                let attempts = self.journal.attempts().ok()?;
                let found = attempts.into_iter().find(|known| known.id == attempt)?;
                Some(found.run_id)
            }),
        };
        let run = run_id.and_then(|run_id| self.run_by_id(&run_id));
        let Some(run) = run.filter(|run| !run.is_session()) else {
            tracing::info!(role = %role.id, kind, "role pane changed what no plan owns");
            return Ok(Vec::new());
        };
        tracing::info!(role = %role.id, kind, run = %run.id.0, "role pane changed a plan");
        Ok(vec![self.tell_plan_changed(&run.id, &role.id, &what)?])
    }

    /// Route `message`, journaled for sleeping `pane` of an archived plan,
    /// to the Coordinator of its workspace (replacing the old bounce): a
    /// copy goes there with where it was meant to go, the original is
    /// archived as routed. `None`: no workspace to route in.
    pub(crate) fn route_from_archived(
        &mut self,
        message: &OrchestrationMessage,
        pane: &Pane,
    ) -> Result<Option<Vec<u64>>, DaemonError> {
        let Some(workspace) = self.workspace_of_run(&message.run_id) else {
            return Ok(None);
        };
        let plan = self
            .run_by_id(&pane.run_id)
            .map(|run| run.title)
            .unwrap_or_default();
        let reason = format!(
            "plan \"{plan}\" ({}) is archived, so its {} sleeps and reads no messages",
            pane.run_id.0,
            if pane.title.trim().is_empty() {
                pane.id.0.as_str()
            } else {
                pane.title.trim()
            }
        );
        let mut seqs = self.ensure_coordinator(&workspace)?;
        let routed = self.route_to_coordinator(message, reason)?;
        seqs.extend(routed);
        Ok(Some(seqs))
    }

    /// Send a copy of journaled `message` to the Coordinator, one hop
    /// more, and archive the original as routed.
    pub(crate) fn route_to_coordinator(
        &mut self,
        message: &OrchestrationMessage,
        reason: String,
    ) -> Result<Vec<u64>, DaemonError> {
        let route = MessageRoute {
            urgent: message.urgent(),
            hops: message.hops() + 1,
            original: Some(message.id.clone()),
            routed_from: Some(message.to.clone()),
            reason: Some(reason.clone()),
        };
        let copy = OrchestrationMessage {
            id: self.fresh_id("message"),
            to: COORDINATOR_ROLE.into(),
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: Some(route),
            ..message.clone()
        };
        let mut seqs = vec![self.journal.append(&Event::MessageCreated {
            message: copy.clone(),
        })?];
        seqs.push(
            self.journal.append(&Event::MessageDiscarded {
                message_id: message.id.clone(),
                pane_id: message
                    .queued_for
                    .clone()
                    .unwrap_or_else(|| PaneId(String::new())),
                at: self.now().to_string(),
                reason: Some(format!("{ROUTED_PREFIX} as {}: {reason}", copy.id)),
            })?,
        );
        self.pending()?.retain(|(id, _)| *id != message.id);
        tracing::info!(message = %message.id, copy = %copy.id, "message nobody owns routed to the Coordinator");
        match self.loop_guard(&copy) {
            Some(why) => seqs.extend(self.hold_for_loop(&copy, &why)?),
            None => seqs.extend(self.deliver_to_role(&copy)?),
        }
        Ok(seqs)
    }
}

/// `undeliverable` of a message the daemon routed on: "routed to
/// role:coordinator as <copy>".
pub(crate) const ROUTED_PREFIX: &str = "routed to role:coordinator";

/// `undeliverable` of a message the loop guard held.
pub(crate) const HELD_PREFIX: &str = "held by the loop guard";

/// A role pane's title.
pub(crate) fn role_pane_title(role: &Role) -> String {
    format!("role · {}", role.name)
}
