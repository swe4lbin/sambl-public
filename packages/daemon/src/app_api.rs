//! The app API's phone-sized reads (`GET /app/...`, docs/remote-access.md,
//! "App API"; types in `sambl_wire::app`). The web phone client re-read the
//! whole recent snapshot (39 MB on a long-used journal) after every event
//! (docs/mobile/phone-diagnosis.md, cause 1); these reads carry only what
//! one phone screen shows, each with the journal cursor it was read at, so
//! a client resumes `/stream` from there and refetches only the read a
//! frame's scope names.
//!
//! Every read runs on a journal reader of its own in one read transaction,
//! outside the daemon lock; the agents' activity (memory, not journaled)
//! comes from its mirror ([`OffLock`]). An in-memory journal (tests) is
//! read under the lock.

use crate::{Daemon, DaemonError};
use sambl_journal::{Journal, JournalError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};

/// Chat lines per page unless `limit` says otherwise.
pub(crate) const MESSAGES_PAGE_DEFAULT: u32 = 50;
/// Most chat lines per page.
pub(crate) const MESSAGES_PAGE_MAX: u32 = 200;
/// Most briefs `/app/inbox` lists.
pub(crate) const INBOX_MAX: u32 = 200;
/// Newest checks a plan's detail carries.
pub(crate) const PLAN_CHECKS_MAX: u32 = 10;
/// Finished checks `/app/checks` lists after the running ones.
pub(crate) const CHECKS_MAX: u32 = 30;
/// Most Claude accounts, and plans per account, `/app/plans` carries in
/// its usage.
pub(crate) const USAGE_ACCOUNTS_MAX: usize = 8;
pub(crate) const USAGE_PLANS_MAX: usize = 10;

/// One `/app/` read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum AppRead {
    Capabilities,
    Inbox,
    Conversations,
    Messages(RunId),
    Plans,
    Plan(RunId),
    Agents,
    Checks,
}

/// The read `path` names, if any.
pub(crate) fn route(path: &str) -> Option<AppRead> {
    let rest = path.strip_prefix("/app/")?;
    let parts: Vec<String> = rest.split('/').map(crate::http::percent_decode).collect();
    let run = |id: &str| (!id.is_empty()).then(|| RunId(id.to_owned()));
    match parts.iter().map(String::as_str).collect::<Vec<_>>()[..] {
        ["capabilities"] => Some(AppRead::Capabilities),
        ["inbox"] => Some(AppRead::Inbox),
        ["conversations"] => Some(AppRead::Conversations),
        ["conversations", id, "messages"] => run(id).map(AppRead::Messages),
        ["plans"] => Some(AppRead::Plans),
        ["plans", id] => run(id).map(AppRead::Plan),
        ["agents"] => Some(AppRead::Agents),
        ["checks"] => Some(AppRead::Checks),
        _ => None,
    }
}

/// What this daemon offers an app.
pub(crate) fn capabilities() -> AppCapabilities {
    AppCapabilities {
        protocol_version: PROTOCOL_VERSION,
        app_api_version: APP_API_VERSION,
        daemon: format!("sambld {}", env!("CARGO_PKG_VERSION")),
        features: FEATURES
            .iter()
            .chain(APP_FEATURES)
            .map(|f| f.to_string())
            .collect(),
        limits: AppLimits {
            messages_page_default: MESSAGES_PAGE_DEFAULT,
            messages_page_max: MESSAGES_PAGE_MAX,
            inbox_max: INBOX_MAX,
            plan_checks_max: PLAN_CHECKS_MAX,
            checks_max: CHECKS_MAX,
            stream_heartbeat_secs: crate::http::HEARTBEAT_DEFAULT_SECS,
            stream_heartbeat_min_secs: crate::http::HEARTBEAT_MIN_SECS,
            stream_heartbeat_max_secs: crate::http::HEARTBEAT_MAX_SECS,
            stream_resume_max_gap: crate::http::RESUME_MAX_GAP,
            stream_retry_ms: crate::http::STREAM_RETRY_MS,
            request_replay_keep_secs: crate::replay::DURABLE_KEEP.as_secs(),
        },
    }
}

/// A read's query parameters.
#[derive(Debug, Default)]
pub(crate) struct Params {
    pub(crate) before: Option<String>,
    pub(crate) limit: Option<u32>,
    pub(crate) with: Option<String>,
}

/// Daemon state a read needs besides the journal: agents' activity, the
/// user's contacts not journaled yet, the Claude usage scanner's views and
/// the time.
struct Live {
    activity: HashMap<String, (&'static str, u64)>,
    contacts: HashMap<String, UserContact>,
    usage: crate::usage::UsageSource,
    accounts: crate::claude_setup::AccountsSource,
    now: u64,
}

/// What a read needs from the daemon, kept where the remote listener
/// reaches it without the daemon lock: the journal's file and the
/// activity map's mirror.
pub(crate) struct OffLock {
    pub(crate) journal: Option<PathBuf>,
    pub(crate) activity: Arc<RwLock<HashMap<String, (&'static str, u64)>>>,
    pub(crate) contacts: crate::contact::ContactMirror,
    pub(crate) usage: crate::usage::UsageSource,
    pub(crate) accounts: crate::claude_setup::AccountsSource,
}

impl OffLock {
    pub(crate) fn of(daemon: &Daemon) -> OffLock {
        OffLock {
            journal: daemon.journal_file(),
            activity: daemon.activity_mirror(),
            contacts: daemon.contact_mirror(),
            usage: daemon.usage_source(),
            accounts: daemon.accounts_source(),
        }
    }
}

fn wall_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

/// Serve `read` as JSON, or the error and its HTTP status. With `off_lock`
/// (the remote listener's) a read on a journal file never waits for the
/// daemon lock.
pub(crate) fn read(
    daemon: &Arc<Mutex<Daemon>>,
    off_lock: Option<&OffLock>,
    read: &AppRead,
    params: &Params,
) -> Result<String, (u16, String)> {
    if *read == AppRead::Capabilities {
        return Ok(serde_json::to_string(&capabilities()).unwrap_or_default());
    }
    let (path, live) = match off_lock.filter(|o| o.journal.is_some()) {
        Some(off_lock) => (
            off_lock.journal.clone(),
            Live {
                activity: off_lock
                    .activity
                    .read()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone(),
                contacts: off_lock
                    .contacts
                    .read()
                    .unwrap_or_else(|p| p.into_inner())
                    .clone(),
                usage: off_lock.usage.clone(),
                accounts: off_lock.accounts.clone(),
                now: wall_ms(),
            },
        ),
        None => crate::http::lock(daemon, |d| {
            (
                d.journal_file(),
                Live {
                    activity: d.activities(),
                    contacts: d
                        .contact_mirror()
                        .read()
                        .unwrap_or_else(|p| p.into_inner())
                        .clone(),
                    usage: d.usage_source(),
                    accounts: d.accounts_source(),
                    now: d.now(),
                },
            )
        }),
    };
    let run = |journal: &Journal| -> Result<Result<String, (u16, String)>, JournalError> {
        journal.read_consistent(|journal| answer(journal, &live, read, params))
    };
    let out = match path.and_then(|path| Journal::open_reader(&path).ok()) {
        Some(reader) => run(&reader),
        None => crate::http::lock(daemon, |d| run(&d.journal)),
    };
    out.map_err(|e| (500, DaemonError::from(e).to_string()))?
}

fn json<T: serde::Serialize>(value: &T) -> Result<String, (u16, String)> {
    serde_json::to_string(value).map_err(|e| (500, e.to_string()))
}

fn answer(
    journal: &Journal,
    live: &Live,
    read: &AppRead,
    params: &Params,
) -> Result<Result<String, (u16, String)>, JournalError> {
    let cursor = journal.latest_seq()?;
    Ok(match read {
        AppRead::Capabilities => json(&capabilities()),
        AppRead::Inbox => json(&inbox(journal, cursor)?),
        AppRead::Conversations => json(&conversations(journal, live, cursor)?),
        AppRead::Messages(run_id) => {
            if crate::role_panes::is_conversation(journal, run_id)? {
                json(&messages_page(journal, cursor, run_id, params)?)
            } else {
                Err((404, format!("unknown run {}", run_id.0)))
            }
        }
        AppRead::Plans => json(&plans(journal, live, cursor)?),
        AppRead::Plan(run_id) => match plan_detail(journal, live, cursor, run_id)? {
            None => Err((404, format!("unknown run {}", run_id.0))),
            Some(detail) => json(&detail),
        },
        AppRead::Agents => json(&AppAgents {
            cursor,
            agents: agent_cards(journal, live, None)?,
        }),
        AppRead::Checks => json(&checks(journal, cursor)?),
    })
}

/// Open briefs for the user: briefs for an orchestrator stay with it until
/// it escalates them (`isOpenForUser` in packages/ui).
fn open_for_user(brief: &Brief) -> bool {
    brief.is_open() && brief.to == BriefTarget::User
}

fn urgency_rank(urgency: BriefUrgency) -> u8 {
    match urgency {
        BriefUrgency::Blocking => 0,
        BriefUrgency::Soon => 1,
        BriefUrgency::Fyi => 2,
    }
}

fn millis(at: &str) -> u64 {
    at.trim().parse().unwrap_or(0)
}

fn inbox(journal: &Journal, cursor: u64) -> Result<AppInbox, JournalError> {
    let mut briefs: Vec<Brief> = journal
        .open_briefs()?
        .into_iter()
        .filter(open_for_user)
        .collect();
    briefs.sort_by(|a, b| {
        urgency_rank(a.urgency)
            .cmp(&urgency_rank(b.urgency))
            .then(millis(&b.created_at).cmp(&millis(&a.created_at)))
    });
    let more = briefs.len().saturating_sub(INBOX_MAX as usize) as u64;
    briefs.truncate(INBOX_MAX as usize);
    Ok(AppInbox {
        cursor,
        briefs,
        more,
        attention: journal.attention()?,
    })
}

/// Runs, workspaces and roles as the lists see them.
struct Directory {
    runs: Vec<Run>,
    archived_workspaces: HashSet<String>,
    names: HashMap<String, String>,
    /// Role run ids: a role's conversation, never a plan of the list.
    role_runs: HashSet<String>,
    /// Archived plans: their subplans leave the list with them.
    archived_runs: HashSet<String>,
    roles: Vec<Role>,
}

impl Directory {
    fn read(journal: &Journal) -> Result<Directory, JournalError> {
        // Stored without their run ID: filled as on `/snapshot`
        // (`finish_snapshot_read`), or no Coordinator reached the lists.
        let roles: Vec<Role> = journal
            .roles()?
            .into_iter()
            .map(|mut role| {
                role.run_id = Some(crate::role_panes::role_run_id(&role.workspace_id, &role.id));
                role
            })
            .collect();
        let runs = journal.runs()?;
        Ok(Directory {
            archived_runs: runs
                .iter()
                .filter(|run| run.archived)
                .map(|run| run.id.0.clone())
                .collect(),
            runs,
            archived_workspaces: journal
                .workspaces()?
                .into_iter()
                .filter(|w| w.archived)
                .map(|w| w.id)
                .collect(),
            names: journal
                .workspace_settings()?
                .into_iter()
                .filter_map(|s| s.display_name.map(|name| (s.workspace_id, name)))
                .collect(),
            role_runs: roles
                .iter()
                .filter_map(|role| role.run_id.as_ref().map(|id| id.0.clone()))
                .collect(),
            roles,
        })
    }

    fn workspace(run: &Run) -> String {
        workspace_key(&run.root, &run.id)
    }

    /// Not archived, nor in an archived workspace.
    fn shown(&self, run: &Run) -> bool {
        !run.archived && !self.archived_workspaces.contains(&Self::workspace(run))
    }

    /// Plans of the plan list, in journal order. A subplan of an archived
    /// plan is archived with it, whatever its own flag (as on the desktop).
    fn plans(&self) -> impl Iterator<Item = &Run> {
        self.runs.iter().filter(|run| {
            run.kind == RunKind::Plan
                && self.shown(run)
                && !self.role_runs.contains(&run.id.0)
                && run
                    .parent
                    .as_ref()
                    .is_none_or(|parent| !self.archived_runs.contains(&parent.0))
        })
    }

    /// Open sessions.
    fn sessions(&self) -> impl Iterator<Item = &Run> {
        self.runs.iter().filter(|run| {
            run.kind == RunKind::Session
                && self.shown(run)
                && run
                    .session
                    .as_ref()
                    .is_none_or(|session| session.state == SessionState::Open)
        })
    }

    fn name(&self, workspace: &str) -> Option<String> {
        self.names.get(workspace).cloned()
    }

    /// Whose agent or pane a card shows: a run, or a role (a role's run has
    /// no Run record); None when it is gone, or hidden while `all`.
    fn owner<'a>(
        &'a self,
        runs: &HashMap<&str, &'a Run>,
        run_id: &RunId,
        all: bool,
    ) -> Option<Owner<'a>> {
        if let Some(run) = runs.get(run_id.0.as_str()) {
            return (!all || self.shown(run)).then_some(Owner::Run(run));
        }
        let role = self
            .roles
            .iter()
            .find(|role| role.run_id.as_ref() == Some(run_id))?;
        (!all || !self.archived_workspaces.contains(&role.workspace_id))
            .then_some(Owner::Role(role))
    }
}

enum Owner<'a> {
    Run(&'a Run),
    Role(&'a Role),
}

impl Owner<'_> {
    fn run_id(&self) -> RunId {
        match self {
            Owner::Run(run) => run.id.clone(),
            Owner::Role(role) => role.run_id.clone().unwrap_or_else(|| RunId(String::new())),
        }
    }

    /// The run's title; a role's name and its workspace's ("Coordinator · sambl").
    fn title(&self, dir: &Directory) -> String {
        match self {
            Owner::Run(run) => run.title.clone(),
            Owner::Role(role) => {
                let name = if role.name.is_empty() {
                    "Coordinator"
                } else {
                    role.name.as_str()
                };
                match dir.name(&role.workspace_id) {
                    Some(workspace) => format!("{name} · {workspace}"),
                    None => name.to_string(),
                }
            }
        }
    }
}

/// Whether `who` (a message's `to`) is the conversation's partner:
/// `recipient`, or a role's bare slug (`--to coordinator`), or the plan's
/// orchestrator.
fn partner(who: &str, recipient: Option<&str>) -> bool {
    who == "orchestrator"
        || recipient
            .is_some_and(|r| who == r || r.strip_prefix("role:").is_some_and(|slug| who == slug))
}

/// `message` as a line of the conversation with `with` (any partner when
/// `None`): the user's messages to it, and every message to the user.
fn chat_line(message: OrchestrationMessage, with: Option<&str>) -> Option<AppChatLine> {
    if message.to == "user" {
        return Some(AppChatLine {
            side: ChatSide::Agent,
            delivery: None,
            message,
        });
    }
    let to_partner = match with {
        None => message.from == "user",
        Some(with) => message.from == "user" && partner(&message.to, Some(with)),
    };
    to_partner.then(|| AppChatLine {
        side: ChatSide::User,
        delivery: Some(ChatDelivery::of(&message)),
        message,
    })
}

fn last_line(
    journal: &Journal,
    run_id: &RunId,
    with: Option<&str>,
) -> Result<Option<AppChatLine>, JournalError> {
    let mut last = None;
    journal.visit_user_messages_of_run_newest_first(run_id, |message| {
        last = chat_line(message, with);
        last.is_none()
    })?;
    Ok(last)
}

fn messages_page(
    journal: &Journal,
    cursor: u64,
    run_id: &RunId,
    params: &Params,
) -> Result<AppMessagesPage, JournalError> {
    let limit = params
        .limit
        .unwrap_or(MESSAGES_PAGE_DEFAULT)
        .clamp(1, MESSAGES_PAGE_MAX) as usize;
    let with = params.with.as_deref().filter(|w| !w.is_empty());
    // Newest first: skip to `before`, then take one more than a page to
    // know whether older lines exist.
    let mut before_seen = params.before.is_none();
    let mut lines = Vec::new();
    journal.visit_user_messages_of_run_newest_first(run_id, |message| {
        if !before_seen {
            before_seen = params.before.as_deref() == Some(message.id.as_str());
            return true;
        }
        if let Some(line) = chat_line(message, with) {
            lines.push(line);
        }
        lines.len() <= limit
    })?;
    let more_before = lines.len() > limit;
    lines.truncate(limit);
    lines.reverse();
    Ok(AppMessagesPage {
        cursor,
        run_id: run_id.clone(),
        lines,
        more_before,
    })
}

/// Open briefs to the user, by run id.
fn needs_by_run(journal: &Journal) -> Result<HashMap<String, u32>, JournalError> {
    Ok(open_briefs_by_run(journal)?.0)
}

/// Open briefs by run: how many go to the user, and the newest one's
/// creation (epoch ms), the plan list's brief news.
#[allow(clippy::type_complexity)]
fn open_briefs_by_run(
    journal: &Journal,
) -> Result<(HashMap<String, u32>, HashMap<String, u64>), JournalError> {
    let mut needs: HashMap<String, u32> = HashMap::new();
    let mut news: HashMap<String, u64> = HashMap::new();
    for brief in journal.open_briefs()? {
        let Some(run_id) = &brief.run_id else {
            continue;
        };
        if open_for_user(&brief) {
            *needs.entry(run_id.0.clone()).or_default() += 1;
        }
        if let Some(at) = epoch_ms(Some(&brief.created_at)) {
            let newest = news.entry(run_id.0.clone()).or_default();
            *newest = (*newest).max(at);
        }
    }
    Ok((needs, news))
}

/// A journal time as epoch ms; None when unset or not a number.
fn epoch_ms(at: Option<&str>) -> Option<u64> {
    at.and_then(|at| at.trim().parse().ok())
}

/// Agents of active stage attempts.
fn worker_ids(attempts: &[StageAttempt]) -> HashSet<String> {
    attempts
        .iter()
        .filter_map(|attempt| attempt.agent_id.as_ref().map(|id| id.0.clone()))
        .collect()
}

/// Whether `agent` works a stage: an active attempt's agent, or in a
/// worker's pane (`pane-<attempt id>`, kept after its attempt ended).
fn is_worker(agent: &Agent, workers: &HashSet<String>) -> bool {
    workers.contains(&agent.id.0) || agent.pane_id.0.starts_with("pane-attempt-")
}

fn conversations(
    journal: &Journal,
    live: &Live,
    cursor: u64,
) -> Result<AppConversations, JournalError> {
    let dir = Directory::read(journal)?;
    let needs = needs_by_run(journal)?;
    let agents = journal.agents()?;
    let workers = worker_ids(&journal.active_attempts()?);
    let working = |agent: Option<&AgentId>| {
        agent.is_some_and(|id| {
            live.activity
                .get(&id.0)
                .is_some_and(|(word, _)| *word == "working")
        })
    };
    // The run's agent the user talks to: not a worker.
    let partner_agent = |run_id: &RunId| {
        agents
            .iter()
            .find(|a| a.run_id == *run_id && !is_worker(a, &workers))
            .map(|a| a.id.clone())
    };
    let mut conversations = Vec::new();
    let mut shown_workspaces: Vec<String> = Vec::new();
    for run in dir.plans().chain(dir.sessions()) {
        let key = Directory::workspace(run);
        if !shown_workspaces.contains(&key) {
            shown_workspaces.push(key);
        }
    }
    // Coordinators first, in the order of their workspaces.
    let mut coordinators: Vec<&Role> = dir
        .roles
        .iter()
        .filter(|role| {
            role.id == COORDINATOR_ROLE
                && role.run_id.is_some()
                && shown_workspaces.contains(&role.workspace_id)
        })
        .collect();
    coordinators.sort_by_key(|role| {
        shown_workspaces
            .iter()
            .position(|w| *w == role.workspace_id)
    });
    for role in coordinators {
        let run_id = role.run_id.clone().unwrap_or_else(|| RunId(String::new()));
        let agent = partner_agent(&run_id);
        conversations.push(AppConversation {
            last: last_line(journal, &run_id, Some(&role.id))?,
            needs_you: needs.get(&run_id.0).copied().unwrap_or(0),
            working: working(agent.as_ref()),
            agent_id: agent,
            kind: AppConversationKind::Role,
            title: if role.name.is_empty() {
                "Coordinator".into()
            } else {
                role.name.clone()
            },
            recipient: Some(role.id.clone()),
            workspace_name: dir.name(&role.workspace_id),
            workspace_id: role.workspace_id.clone(),
            run_id,
        });
    }
    for run in dir.plans() {
        let agent = partner_agent(&run.id);
        let workspace = Directory::workspace(run);
        conversations.push(AppConversation {
            last: last_line(journal, &run.id, Some("orchestrator"))?,
            needs_you: needs.get(&run.id.0).copied().unwrap_or(0),
            working: working(agent.as_ref()),
            agent_id: agent,
            kind: AppConversationKind::Plan,
            title: run.title.clone(),
            recipient: Some("orchestrator".into()),
            workspace_name: dir.name(&workspace),
            workspace_id: workspace,
            run_id: run.id.clone(),
        });
    }
    for run in dir.sessions() {
        let agent = partner_agent(&run.id);
        let workspace = Directory::workspace(run);
        let recipient = agent.as_ref().map(|a| a.0.clone());
        conversations.push(AppConversation {
            last: last_line(journal, &run.id, recipient.as_deref())?,
            needs_you: needs.get(&run.id.0).copied().unwrap_or(0),
            working: working(agent.as_ref()),
            agent_id: agent,
            kind: AppConversationKind::Session,
            title: run.title.clone(),
            recipient,
            workspace_name: dir.name(&workspace),
            workspace_id: workspace,
            run_id: run.id.clone(),
        });
    }
    Ok(AppConversations {
        cursor,
        conversations,
    })
}

fn plan_card(
    run: &Run,
    dir: &Directory,
    journal: &Journal,
    needs: u32,
    brief_news: Option<u64>,
) -> Result<AppPlanCard, JournalError> {
    let stages = journal.stages_of_run(&run.id)?;
    let attempts = journal.attempts_of_run(&run.id)?;
    let workspace = Directory::workspace(run);
    let check_failed = journal
        .latest_check(None, Some(&run.id.0))?
        .filter(|check| matches!(check.status, CheckState::Fail | CheckState::Timeout))
        .map(|check| check.failing_command.unwrap_or(check.id));
    // Latest news as the desktop's `newsAt`: messages, attempts starting or
    // finishing, briefs; never heartbeats.
    let message = journal.latest_message_of_run(&run.id)?;
    let news_at = attempts
        .iter()
        .flat_map(|a| {
            [
                epoch_ms(a.started_at.as_deref()),
                epoch_ms(a.finished_at.as_deref()),
            ]
        })
        .chain([
            message.and_then(|m| epoch_ms(Some(&m.created_at))),
            brief_news,
        ])
        .flatten()
        .max();
    Ok(AppPlanCard {
        last_user_contact: run.last_user_contact.clone(),
        contact_recorded: run.contact_recorded,
        kept: run.kept,
        news_at: news_at.map(|at| at.to_string()),
        unlanded: unlanded(run),
        stages_proposed: stages.iter().filter(|s| !s.accepted).count() as u32,
        now: plan_now(run, &stages, &attempts),
        check_failed,
        run_id: run.id.clone(),
        title: run.title.clone(),
        status: run.status,
        kind: run.kind,
        workspace_name: dir.name(&workspace),
        workspace_id: workspace,
        parent: run.parent.clone(),
        paused: run.paused,
        stages_total: stages.len() as u32,
        stages_done: stages
            .iter()
            .filter(|s| matches!(s.status, StageStatus::Done | StageStatus::Skipped))
            .count() as u32,
        attempts_running: attempts
            .iter()
            .filter(|a| matches!(a.status, AttemptStatus::Created | AttemptStatus::Running))
            .count() as u32,
        needs_you: needs,
    })
}

/// The step a plan is on (`AppPlanNow`): the first running accepted
/// stage in pipeline order, else the first blocked, else the first failed,
/// else the first queued.
fn plan_now(run: &Run, stages: &[Stage], attempts: &[StageAttempt]) -> Option<AppPlanNow> {
    let by_id: HashMap<&str, &Stage> = stages.iter().map(|s| (s.id.0.as_str(), s)).collect();
    let ordered: Vec<&Stage> = run
        .pipeline
        .stages
        .iter()
        .filter_map(|id| by_id.get(id.0.as_str()).copied())
        .collect();
    let pick = [
        StageStatus::Running,
        StageStatus::Blocked,
        StageStatus::Failed,
        StageStatus::Queued,
    ]
    .iter()
    .find_map(|status| {
        ordered
            .iter()
            .position(|s| s.accepted && s.status == *status)
            .map(|i| (i, ordered[i]))
    });
    let (index, stage) = pick?;
    let active = attempts.iter().rev().find(|a| {
        a.stage_id == stage.id
            && matches!(a.status, AttemptStatus::Created | AttemptStatus::Running)
    });
    Some(AppPlanNow {
        stage_id: stage.id.clone(),
        title: stage.title.clone(),
        kind: stage.kind,
        status: stage.status,
        number: index as u32 + 1,
        agent_id: active.and_then(|a| a.agent_id.clone()),
        since: active.and_then(|a| a.started_at.clone()),
    })
}

/// Whether a repo the plan changed has not landed, as the desktop's
/// `landPhase` reads the snapshot: with no landing yet any plan branch
/// counts as changed; after one, the unlanded branches still at their
/// fork point (as `mark_unchanged_repos`, ref files only) do not.
fn unlanded(run: &Run) -> bool {
    if run.branches.is_empty() {
        return false;
    }
    if !run.branches.iter().any(|branch| branch.landed.is_some()) {
        return true;
    }
    run.branches.iter().any(|branch| {
        branch.landed.is_none()
            && crate::plan_branch_tip(&run.root, branch).is_none_or(|tip| tip != branch.forked_from)
    })
}

fn plans(journal: &Journal, live: &Live, cursor: u64) -> Result<AppPlans, JournalError> {
    let mut dir = Directory::read(journal)?;
    crate::contact::overlay(&live.contacts, &mut dir.runs);
    let (needs, brief_news) = open_briefs_by_run(journal)?;
    let plans = dir
        .plans()
        .chain(dir.sessions())
        .map(|run| {
            plan_card(
                run,
                &dir,
                journal,
                needs.get(&run.id.0).copied().unwrap_or(0),
                brief_news.get(&run.id.0).copied(),
            )
        })
        .collect::<Result<_, _>>()?;
    Ok(AppPlans {
        cursor,
        plans,
        usage: plans_usage(journal, live, &dir.runs)?,
        claude_accounts: crate::claude_setup::statuses(&live.accounts, &journal.global_settings()?),
    })
}

/// The snapshot's slim usage, bounded for a phone: the first accounts and
/// each one's largest plan shares.
fn plans_usage(
    journal: &Journal,
    live: &Live,
    runs: &[Run],
) -> Result<Option<UsageSnapshot>, JournalError> {
    let panes = journal.panes()?;
    Ok(
        crate::usage::snapshot_of(&live.usage, runs, &panes, live.now).map(|mut usage| {
            usage.accounts.truncate(USAGE_ACCOUNTS_MAX);
            for account in &mut usage.accounts {
                account.plans_five_hour.truncate(USAGE_PLANS_MAX);
            }
            usage
        }),
    )
}

fn plan_detail(
    journal: &Journal,
    live: &Live,
    cursor: u64,
    run_id: &RunId,
) -> Result<Option<AppPlanDetail>, JournalError> {
    let Some(mut run) = journal.run(run_id)? else {
        return Ok(None);
    };
    crate::contact::overlay(&live.contacts, std::slice::from_mut(&mut run));
    let stages = journal.stages_of_run(run_id)?;
    let all_attempts = journal.attempts_of_run(run_id)?;
    // Each stage's newest attempt (by number), and every active one.
    let mut newest: HashMap<&str, u32> = HashMap::new();
    for attempt in &all_attempts {
        let number = newest.entry(attempt.stage_id.0.as_str()).or_default();
        *number = (*number).max(attempt.number);
    }
    let total_attempts = all_attempts.len();
    let attempts: Vec<StageAttempt> = all_attempts
        .iter()
        .filter(|a| {
            matches!(a.status, AttemptStatus::Created | AttemptStatus::Running)
                || newest.get(a.stage_id.0.as_str()) == Some(&a.number)
        })
        .cloned()
        .collect();
    let mut checks = journal.checks_of_run(run_id)?;
    let total_checks = checks.len();
    checks.sort_by_key(|check| std::cmp::Reverse(millis(&check.started_at)));
    checks.truncate(PLAN_CHECKS_MAX as usize);
    let mut briefs: Vec<Brief> = journal
        .open_briefs()?
        .into_iter()
        .filter(|b| open_for_user(b) && b.run_id.as_ref() == Some(run_id))
        .collect();
    briefs.sort_by(|a, b| {
        urgency_rank(a.urgency)
            .cmp(&urgency_rank(b.urgency))
            .then(millis(&b.created_at).cmp(&millis(&a.created_at)))
    });
    let global = journal.global_settings()?;
    let claude_account = if crate::claude_accounts::accounts_shown(&global) {
        let choice = crate::claude_accounts::choice_for_run(journal, run_id)?;
        Some(AppClaudeAccount {
            label: crate::claude_accounts::account_label(&global, &choice.account.reference()),
            id: choice.account.id,
            source: choice.source,
            stay: run.settings.claude_stay_on_account,
        })
    } else {
        None
    };
    Ok(Some(AppPlanDetail {
        claude_account,
        cursor,
        omitted_attempts: (total_attempts - attempts.len()) as u64,
        attempts,
        omitted_checks: (total_checks - checks.len()) as u64,
        checks,
        briefs,
        agents: agent_cards(journal, live, Some(run_id))?,
        stages,
        run,
    }))
}

/// Running checks of shown runs (oldest first), then the newest finished
/// ones, at most [`CHECKS_MAX`].
fn checks(journal: &Journal, cursor: u64) -> Result<AppChecks, JournalError> {
    let dir = Directory::read(journal)?;
    let runs: HashMap<&str, &Run> = dir
        .runs
        .iter()
        .filter(|run| dir.shown(run))
        .map(|run| (run.id.0.as_str(), run))
        .collect();
    let mut stages: HashMap<String, Vec<Stage>> = HashMap::new();
    let mut card = |check: Check| -> Result<Option<AppCheckCard>, JournalError> {
        let Some(run) = runs.get(check.run_id.0.as_str()) else {
            return Ok(None);
        };
        if !stages.contains_key(&run.id.0) {
            stages.insert(run.id.0.clone(), journal.stages_of_run(&run.id)?);
        }
        let stage_title = check.stage_id.as_ref().and_then(|id| {
            stages[&run.id.0]
                .iter()
                .find(|s| s.id == *id)
                .map(|s| s.title.clone())
        });
        Ok(Some(AppCheckCard {
            run_title: run.title.clone(),
            stage_title,
            workspace_name: dir.name(&Directory::workspace(run)),
            check,
        }))
    };
    let mut cards = Vec::new();
    for check in journal.running_checks()? {
        cards.extend(card(check)?);
    }
    let mut finished = Vec::new();
    journal.visit_checks_newest_first(|check| {
        if check.status != CheckState::Running && runs.contains_key(check.run_id.0.as_str()) {
            finished.push(check);
        }
        finished.len() < CHECKS_MAX as usize
    })?;
    for check in finished {
        cards.extend(card(check)?);
    }
    Ok(AppChecks {
        cursor,
        checks: cards,
    })
}

/// An agent CLI's name from the binary a pane launched: its file stem,
/// lowercased ("claude", "omp"), never the folder it lives in.
fn cli_name(binary: &str) -> Option<String> {
    std::path::Path::new(binary.trim())
        .file_stem()
        .and_then(|stem| stem.to_str())
        .filter(|stem| !stem.is_empty())
        .map(str::to_lowercase)
}

/// Live agents of shown plans, sessions and roles (`only`: of that run
/// alone, archived or not), the pane title and the activity of each; then
/// their sleeping panes, which no agent runs in but a message or Wake
/// brings back (`sleeping`, `agent_id` = the pane's id).
fn agent_cards(
    journal: &Journal,
    live: &Live,
    only: Option<&RunId>,
) -> Result<Vec<AppAgentCard>, JournalError> {
    let dir = Directory::read(journal)?;
    let runs: HashMap<&str, &Run> = dir
        .runs
        .iter()
        .map(|run| (run.id.0.as_str(), run))
        .collect();
    let pane_list = journal.panes()?;
    let panes: HashMap<&str, &Pane> = pane_list
        .iter()
        .map(|pane| (pane.id.0.as_str(), pane))
        .collect();
    let workers = worker_ids(&journal.active_attempts()?);
    // The account a Claude pane recorded, named while several are enabled.
    let global = journal.global_settings()?;
    let shown_accounts = crate::claude_accounts::accounts_shown(&global);
    let account_of = |pane: Option<&Pane>| -> Option<String> {
        let profile = &pane?.restart.as_ref()?.profile;
        if !shown_accounts || cli_name(&profile.binary).as_deref() != Some("claude") {
            return None;
        }
        let account = profile
            .claude_account
            .clone()
            .unwrap_or_else(ClaudeAccountRef::main);
        Some(crate::claude_accounts::account_label(&global, &account))
    };
    let mut cards = Vec::new();
    for agent in journal.agents()? {
        if only.is_some_and(|run_id| agent.run_id != *run_id) {
            continue;
        }
        let Some(owner) = dir.owner(&runs, &agent.run_id, only.is_none()) else {
            continue;
        };
        let pane = panes.get(agent.pane_id.0.as_str()).copied();
        let role = if matches!(owner, Owner::Role(_)) || dir.role_runs.contains(&agent.run_id.0) {
            AppAgentRole::Coordinator
        } else if matches!(owner, Owner::Run(run) if run.kind == RunKind::Session) {
            AppAgentRole::Session
        } else if is_worker(&agent, &workers) {
            AppAgentRole::Worker
        } else {
            AppAgentRole::Orchestrator
        };
        let activity = live.activity.get(&agent.id.0);
        cards.push(AppAgentCard {
            title: pane.map_or_else(|| agent.profile.clone(), |p| p.title.clone()),
            sleeping: pane.is_some_and(|p| p.sleeping.is_some()),
            role,
            run_id: owner.run_id(),
            run_title: owner.title(&dir),
            cli: pane
                .and_then(|p| p.restart.as_ref())
                .and_then(|r| cli_name(&r.profile.binary)),
            claude_account: account_of(pane),
            activity: activity.map(|(word, _)| word.to_string()),
            activity_since: activity.map(|(_, since)| *since),
            cols: pane.and_then(|p| p.restart.as_ref()).map(|r| r.cols),
            rows: pane.and_then(|p| p.restart.as_ref()).map(|r| r.rows),
            agent_id: agent.id,
            pane_id: agent.pane_id,
        });
    }
    let shown: HashSet<String> = cards.iter().map(|card| card.pane_id.0.clone()).collect();
    for pane in &pane_list {
        let Some(sleep) = &pane.sleeping else {
            continue;
        };
        if shown.contains(&pane.id.0) || only.is_some_and(|run_id| pane.run_id != *run_id) {
            continue;
        }
        let Some(owner) = dir.owner(&runs, &pane.run_id, only.is_none()) else {
            continue;
        };
        let role = if matches!(owner, Owner::Role(_)) || dir.role_runs.contains(&pane.run_id.0) {
            AppAgentRole::Coordinator
        } else if matches!(owner, Owner::Run(run) if run.kind == RunKind::Session) {
            AppAgentRole::Session
        } else if pane.id.0.starts_with("pane-attempt-") {
            AppAgentRole::Worker
        } else {
            AppAgentRole::Orchestrator
        };
        cards.push(AppAgentCard {
            agent_id: AgentId(pane.id.0.clone()),
            pane_id: pane.id.clone(),
            title: pane.title.clone(),
            role,
            run_id: owner.run_id(),
            run_title: owner.title(&dir),
            cli: pane
                .restart
                .as_ref()
                .and_then(|r| cli_name(&r.profile.binary)),
            claude_account: account_of(Some(pane)),
            activity: None,
            activity_since: sleep.at.parse().ok(),
            sleeping: true,
            cols: pane.restart.as_ref().map(|r| r.cols),
            rows: pane.restart.as_ref().map(|r| r.rows),
        });
    }
    Ok(cards)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routes_name_their_read() {
        assert_eq!(route("/app/inbox"), Some(AppRead::Inbox));
        assert_eq!(route("/app/capabilities"), Some(AppRead::Capabilities));
        assert_eq!(
            route("/app/conversations/run-1/messages"),
            Some(AppRead::Messages(RunId("run-1".into())))
        );
        assert_eq!(
            route("/app/plans/role-coordinator%2Dab"),
            Some(AppRead::Plan(RunId("role-coordinator-ab".into())))
        );
        assert_eq!(route("/app/checks"), Some(AppRead::Checks));
        assert_eq!(route("/app/plans/"), None);
        assert_eq!(route("/app/nope"), None);
        assert_eq!(route("/snapshot"), None);
    }

    #[test]
    fn a_conversation_holds_the_users_lines_to_its_partner_and_every_line_to_the_user() {
        let message = |from: &str, to: &str| -> OrchestrationMessage {
            serde_json::from_value(serde_json::json!({
                "id": "m", "run_id": "run-1", "from": from, "to": to,
                "message_type": "message", "subject": "", "body": "", "stage_id": null,
                "attempt_id": null, "created_at": "1",
            }))
            .unwrap()
        };
        let side = |from: &str, to: &str, with: Option<&str>| {
            chat_line(message(from, to), with).map(|line| line.side)
        };
        assert_eq!(
            side("user", "orchestrator", Some("orchestrator")),
            Some(ChatSide::User)
        );
        assert_eq!(
            side("user", "coordinator", Some("role:coordinator")),
            Some(ChatSide::User)
        );
        assert_eq!(side("user", "agent-7", Some("orchestrator")), None);
        assert_eq!(side("user", "agent-7", None), Some(ChatSide::User));
        assert_eq!(
            side("agent-3", "user", Some("orchestrator")),
            Some(ChatSide::Agent)
        );
        assert_eq!(side("agent-3", "orchestrator", None), None);
    }

    #[test]
    fn an_agent_card_names_its_cli_never_the_folder_of_its_binary() {
        assert_eq!(cli_name("claude").as_deref(), Some("claude"));
        assert_eq!(
            cli_name("C:/work/tools/Claude.exe").as_deref(),
            Some("claude")
        );
        assert_eq!(cli_name("/usr/local/bin/omp").as_deref(), Some("omp"));
        assert_eq!(cli_name("  "), None);
    }
}
