//! Briefs (`sambl_wire::Brief`): structured "needs you" requests.
//!
//! - `BriefCreate` journals a brief. A blocking brief from a live attempt
//!   whose stage runs shows the stage as Blocked; once no blocking brief
//!   holds it any more, the stage gets its earlier status back.
//! - The first `BriefAnswer` wins; later ones are refused with who answered.
//! - Delivery: while a CLI waits (`BriefWait`, `sambl brief ask --wait`),
//!   the answer is left to it. Otherwise it is typed into the asking agent's
//!   session as a "brief-answer" message, through the message path, which
//!   queues it while the pane sleeps (and wakes it) or a Claude Code dialog
//!   is open, and types it in once the pane is live and free.
//! - A brief whose asker is gone expires: its plan or session was archived
//!   (landed and discarded sessions are archived), or the user closed its
//!   pane ([`Daemon::close_orphaned_briefs`]).
//! - A brief of an attempt that ended expires. A due timeout takes the
//!   default answer (`answered_by: timeout`); without one the brief stays
//!   open. A paused plan's timeouts don't run.
//! - `sambl worker ask` is a "question" brief. The existing clearing rules
//!   resolve it: a message to the worker or typed input into its session
//!   answers it, its attempt ending expires it, a newer question withdraws
//!   it. Its `question-<attempt>` attention item stays as a compatibility
//!   view for older clients and clears with it.
//! - `sambl brief permission` (a Claude Code PermissionRequest hook) opens
//!   a "permission" brief and waits for it. Only a person answers it (the
//!   user or a paired device). Its answer is never typed into the session:
//!   the waiting hook prints the decision. "Always allow" adds its rules to
//!   the pane's own allowlist (`PaneToolsAllowed`), passed again on every
//!   resume. It expires when its timeout passes ([`PERMISSION_TIMED_OUT`])
//!   or its hook stops waiting ([`PERMISSION_HOOK_GONE`]): the prompt is
//!   then answered in the terminal, where the daemon's Claude Code dialog
//!   item shows it (linked to the brief in snapshots).
//! - `BriefDismiss` puts a brief away without an answer, on every device.
//!   An agent's brief takes its default answer (`dismissed-default`) when it
//!   has one; otherwise it is `dismissed`, its stage is unblocked and the
//!   agent is told through the answer path (`dismissed_prompt`). A dismissed
//!   permission brief leaves the prompt to the terminal. Daemon briefs: land
//!   is "Not yet", a done report "OK", proposal lists stay away until they
//!   change. Daemon items are marked dismissed (hidden until they change, a
//!   waiting agent's until its next turn end); fyi items with a Dismiss
//!   action clear. `BriefRestore` reopens one while its asker is there.

use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};

/// How long after a `BriefWait` call its CLI still counts as waiting.
pub(crate) const WAIT_LEASE_MS: u64 = 15_000;
/// Longest one `BriefWait` call holds its request.
pub(crate) const MAX_WAIT_MS: u64 = 30_000;
/// Message type of an answer typed into the asker's session.
pub(crate) const BRIEF_ANSWER_MESSAGE: &str = "brief-answer";
/// Why a permission brief expired: nobody answered within its timeout.
pub(crate) const PERMISSION_TIMED_OUT: &str = "no answer in time: answer in terminal";
/// Why a permission brief expired: its hook stopped waiting (the prompt was
/// answered in the terminal, or the session ended).
pub(crate) const PERMISSION_HOOK_GONE: &str =
    "its hook stopped waiting: answered in terminal, or the session ended";

/// Why a brief of a closed pane expired.
pub(crate) const PANE_CLOSED: &str = "its pane was closed";
/// Daemon items of an archived plan that clear with it: what the plan or
/// its agents wait on. Messages waiting for its sleeping panes and a failed
/// check after landing stay.
const ASKER_GONE_ITEMS: [&str; 8] = [
    ATTENTION_BASE_BRANCH,
    ATTENTION_WAITING,
    ATTENTION_LANDING_CONFLICT,
    ATTENTION_LOW_DISK,
    ATTENTION_NO_REPOS,
    ATTENTION_DISCOVERY_CUT_SHORT,
    ATTENTION_WORKER_STALLED,
    ATTENTION_OVER_BUDGET,
];

/// Why the briefs of an archived run expire.
fn gone_reason(run: &Run) -> &'static str {
    if run.kind != RunKind::Session {
        return if run.archived {
            "the plan was archived"
        } else {
            "its parent plan was archived"
        };
    }
    match run.session.as_ref().map(|session| session.state) {
        Some(SessionState::Landed) => "the session was landed",
        Some(SessionState::Discarded) => "the session was discarded",
        _ => "the session was archived",
    }
}

#[derive(Default)]
pub(crate) struct BriefState {
    /// Brief id -> until when (daemon clock ms) a waiting CLI holds it.
    waits: HashMap<String, u64>,
    /// Answered briefs not delivered yet; read from the journal on first use.
    undelivered: Option<HashSet<String>>,
    /// Open permission briefs given a first wait lease by this daemon: once
    /// that lapses with no waiting hook, the brief expires.
    permission_seen: HashSet<String>,
    /// The daemon's own briefs (`brief_daemon`).
    pub(crate) daemon: crate::brief_daemon::DaemonBriefs,
    /// The commands of the answer being recorded that a serving daemon
    /// carried out already, stepwise (`Daemon::brief_answer_outside_lock`).
    ran_ahead: Vec<Command>,
    /// The parts of the running `tick_briefs`, and of the last one.
    tick: Option<TickLaps>,
    pub(crate) last_tick: Vec<(&'static str, u64)>,
}

/// Where one `tick_briefs` spent its time (microseconds per part): logged
/// when the tick was slow, so a part that grew shows by name.
pub(crate) struct TickLaps {
    started: std::time::Instant,
    last: std::time::Instant,
    parts: Vec<(&'static str, u64)>,
}

impl TickLaps {
    fn new() -> Self {
        let now = std::time::Instant::now();
        Self {
            started: now,
            last: now,
            parts: Vec::new(),
        }
    }

    fn lap(&mut self, part: &'static str) {
        let now = std::time::Instant::now();
        let us = u64::try_from(now.duration_since(self.last).as_micros()).unwrap_or(u64::MAX);
        self.last = now;
        match self.parts.iter_mut().find(|(name, _)| *name == part) {
            Some((_, total)) => *total = total.saturating_add(us),
            None => self.parts.push((part, us)),
        }
    }
}

/// `name=12.3ms` per part.
pub(crate) fn laps_text(parts: &[(&'static str, u64)]) -> String {
    parts
        .iter()
        .map(|(name, us)| format!("{name}={:.1}ms", *us as f64 / 1000.0))
        .collect::<Vec<_>>()
        .join(" ")
}

/// `BriefCreate`'s fields.
pub(crate) struct NewBrief {
    pub run_id: RunId,
    pub from: String,
    pub attempt_id: Option<String>,
    pub stage_id: Option<StageId>,
    pub to: Option<BriefTarget>,
    pub urgency: BriefUrgency,
    pub title: String,
    pub blocks: Vec<BriefBlock>,
    pub answer_spec: Option<BriefAnswerKind>,
    pub default_answer: Option<BriefAnswer>,
    pub timeout_secs: Option<u64>,
    pub needs_desk: bool,
    pub kind: Option<String>,
    pub permission: Option<BriefPermission>,
    /// Typed actions (briefs the daemon raises).
    pub actions: Vec<BriefAction>,
}

impl NewBrief {
    pub(crate) fn from_command(cmd: Command) -> Option<Self> {
        let Command::BriefCreate {
            run_id,
            from,
            attempt_id,
            stage_id,
            to,
            urgency,
            title,
            blocks,
            answer_spec,
            default_answer,
            timeout_secs,
            needs_desk,
            brief_kind,
            permission,
        } = cmd
        else {
            return None;
        };
        Some(Self {
            run_id,
            from,
            attempt_id,
            stage_id,
            to,
            urgency,
            title,
            blocks,
            answer_spec,
            default_answer,
            timeout_secs,
            needs_desk,
            kind: brief_kind,
            permission,
            actions: Vec::new(),
        })
    }
}

fn rejected(message: impl Into<String>) -> DaemonError {
    DaemonError::Rejected(message.into())
}

/// [`Daemon::has_orchestrator`] with the panes read already.
pub(crate) fn has_orchestrator_in(run: &Run, panes: &[Pane]) -> bool {
    run.kind != RunKind::Session
        && panes.iter().any(|pane| {
            pane.run_id == run.id && pane.title.to_ascii_lowercase().contains("orchestrator")
        })
}

fn is_permission(brief: &Brief) -> bool {
    brief.kind.as_deref() == Some(BRIEF_KIND_PERMISSION)
}

/// Whether `command` is one of `ran`, the commands of an answer carried
/// out already (by their wire form: `Command` has no equality).
pub(crate) fn ran_already(ran: &[Command], command: &Command) -> bool {
    let wire = serde_json::to_value(command).ok();
    wire.is_some()
        && ran
            .iter()
            .any(|done| serde_json::to_value(done).ok() == wire)
}

/// An answer (or a dismissal) its asker is to hear about.
fn to_deliver(brief: &Brief) -> bool {
    matches!(brief.status, BriefStatus::Answered | BriefStatus::Dismissed)
}

fn live(attempt: &StageAttempt) -> bool {
    matches!(
        attempt.status,
        AttemptStatus::Created | AttemptStatus::Running
    )
}

/// `text` cut to at most `max` characters, marked when cut.
fn clip(text: &str, max: usize) -> String {
    match text.char_indices().nth(max) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text.to_string(),
    }
}

/// What the orchestrator reads about a brief routed to it: the question,
/// what it holds, and the exact commands that answer or escalate it.
pub(crate) fn orchestrator_brief_text(brief: &Brief, minutes: u32) -> String {
    let mut out = format!(
        "Brief {} from {}: {}",
        brief.id,
        brief.from,
        brief.title.trim()
    );
    for block in &brief.blocks {
        let line = match block {
            BriefBlock::Markdown { text } => clip(text.trim(), 1500),
            BriefBlock::Choice {
                options,
                recommended,
            } => {
                let listed: Vec<String> = options
                    .iter()
                    .map(|option| {
                        if option.label == option.id {
                            option.id.clone()
                        } else {
                            format!("{} ({})", option.id, option.label)
                        }
                    })
                    .collect();
                let recommended = recommended
                    .as_deref()
                    .map(|id| format!("; recommended: {id}"))
                    .unwrap_or_default();
                format!("Options: {}{recommended}", listed.join(" | "))
            }
            BriefBlock::Checklist { items } => format!(
                "Checklist: {}",
                items
                    .iter()
                    .map(|item| format!("{} ({})", item.id, item.label))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            BriefBlock::Diff { path, .. } => format!(
                "(a diff{} is attached)",
                path.as_deref()
                    .map(|path| format!(" of {path}"))
                    .unwrap_or_default()
            ),
            BriefBlock::Image { artifact, .. } => format!("(image: {artifact})"),
            BriefBlock::Mermaid { .. } => "(a diagram is attached)".into(),
            BriefBlock::Table { .. } => "(a table is attached)".into(),
            BriefBlock::Html { .. } => "(an HTML block is attached)".into(),
            BriefBlock::TextInput { .. } => continue,
        };
        out.push('\n');
        out.push_str(&line);
    }
    let id = &brief.id;
    let answer = match brief.answer_spec {
        BriefAnswerKind::Choice => format!("sambl brief answer {id} --choice '<option>'"),
        BriefAnswerKind::Checklist => format!("sambl brief answer {id} --check '<item>'"),
        BriefAnswerKind::Action => format!("sambl brief answer {id} --action '<action>'"),
        BriefAnswerKind::Text | BriefAnswerKind::Ack => {
            format!("sambl brief answer {id} --text '...'")
        }
    };
    out.push_str(&format!(
        "\nAnswer it yourself when the plan, the repository or what the user already said decides it: {answer}\nIf only the user can decide, escalate it with a short note or summary for them: sambl brief escalate {id} --note '...'\nIf you do neither, it goes to the user by itself in {minutes} min."
    ));
    out
}

/// The `question-<attempt>` compatibility item of a question brief.
fn question_item(brief: &Brief, agent: AgentId) -> AttentionItem {
    AttentionItem {
        id: question_attention_id(brief.attempt_id.as_deref().unwrap_or_default()),
        label: brief.title.clone(),
        run_id: brief.run_id.clone(),
        kind: Some(ATTENTION_QUESTION.into()),
        stage_id: brief.stage_id.clone(),
        attempt_id: brief.attempt_id.clone(),
        agent_id: Some(agent),
        ..Default::default()
    }
}

/// The answer kind a brief without an explicit one expects.
fn implied_answer_spec(blocks: &[BriefBlock]) -> BriefAnswerKind {
    let has = |pick: fn(&BriefBlock) -> bool| blocks.iter().any(pick);
    if has(|block| matches!(block, BriefBlock::Choice { .. })) {
        BriefAnswerKind::Choice
    } else if has(|block| matches!(block, BriefBlock::TextInput { .. })) {
        BriefAnswerKind::Text
    } else if has(|block| matches!(block, BriefBlock::Checklist { .. })) {
        BriefAnswerKind::Checklist
    } else {
        BriefAnswerKind::Ack
    }
}

impl Daemon {
    /// `BriefCreate`. `message` is the worker question that already went to
    /// the orchestrator (`MessageSend`); without it a question brief sends
    /// one itself.
    pub(crate) fn create_brief(
        &mut self,
        new: NewBrief,
        message: Option<&OrchestrationMessage>,
    ) -> Result<(String, Vec<u64>), DaemonError> {
        // A role's brief carries its role run (ADR-008): to the user.
        let run = match self.journal.run(&new.run_id)? {
            Some(run) => run,
            None => self
                .role_pseudo_run(&new.run_id)
                .ok_or_else(|| rejected(format!("unknown run {}", new.run_id.0)))?,
        };
        let from = new.from.trim().to_string();
        if from.is_empty() {
            return Err(rejected("a brief needs `from`, the asking agent"));
        }
        let title = new.title.trim().to_string();
        if title.is_empty() {
            return Err(rejected("a brief needs a title"));
        }
        if new.blocks.iter().any(|block| {
            matches!(block, BriefBlock::Choice { options, recommended }
                if options.is_empty()
                    || recommended.as_ref().is_some_and(|r| !options.iter().any(|o| o.id == *r)))
        }) {
            return Err(rejected(
                "a choice block needs options, and its recommended option must be one of them",
            ));
        }
        let permission_kind = new.kind.as_deref() == Some(BRIEF_KIND_PERMISSION);
        if permission_kind != new.permission.is_some() {
            return Err(rejected(
                "a permission brief (kind \"permission\") needs its permission, and only it has one",
            ));
        }
        if let Some(permission) = &new.permission {
            if let Some(rule) = permission
                .rules
                .iter()
                .find(|rule| !sambl_harness_claude::permission::valid_rule(rule))
            {
                return Err(rejected(format!(
                    "not a Claude Code permission rule: {rule:?}"
                )));
            }
        }
        let attempt = match new.attempt_id.as_deref().map(str::trim) {
            Some(id) if !id.is_empty() => {
                let attempt = self
                    .journal
                    .attempt(id)?
                    .filter(|attempt| attempt.run_id == run.id)
                    .ok_or_else(|| rejected(format!("unknown attempt {id}")))?;
                if !live(&attempt) {
                    return Err(rejected(format!("attempt {id} already ended")));
                }
                // A question already sent as a message (MessageSend) keeps
                // the looser rules messages always had.
                if message.is_none()
                    && attempt
                        .agent_id
                        .as_ref()
                        .is_some_and(|agent| agent.0 != from)
                {
                    return Err(rejected("worker identity does not own this attempt"));
                }
                Some(attempt)
            }
            _ => None,
        };
        let stage_id = attempt
            .as_ref()
            .map(|attempt| attempt.stage_id.clone())
            .or(new.stage_id.filter(|stage| !stage.0.trim().is_empty()));
        let kind = new.kind.filter(|kind| !kind.trim().is_empty());
        let to = self.route_brief(
            &run,
            &from,
            attempt.is_some(),
            new.to,
            kind.as_deref(),
            new.needs_desk,
        )?;
        let now = self.now();
        let at = Self::now_millis().to_string();
        let agent = AgentId(from.clone());
        let pane_id = match self.live_agent_pane(&agent)? {
            Some(pane) => Some(pane),
            None => self.journal.agent_pane(&agent)?,
        };
        let mut brief = Brief {
            id: self.fresh_id("brief"),
            run_id: Some(run.id.clone()),
            session_id: (run.kind == RunKind::Session).then(|| run.id.clone()),
            stage_id: stage_id.clone(),
            attempt_id: attempt.as_ref().map(|attempt| attempt.id.clone()),
            from: from.clone(),
            pane_id,
            to,
            urgency: new.urgency,
            title,
            answer_spec: new
                .answer_spec
                .unwrap_or_else(|| implied_answer_spec(&new.blocks)),
            blocks: new.blocks,
            default_answer: None,
            timeout_secs: new.timeout_secs.filter(|secs| *secs > 0),
            due_at: None,
            needs_desk: new.needs_desk,
            status: BriefStatus::Open,
            created_at: at.clone(),
            updated_at: at,
            kind,
            actions: new.actions,
            permission: new.permission.map(Box::new),
            ..Default::default()
        };
        if let Some(mut default) = new.default_answer {
            brief
                .check_answer(&mut default)
                .map_err(|error| rejected(format!("default answer: {error}")))?;
            brief.default_answer = Some(default);
        }
        brief.due_at = brief
            .timeout_secs
            .map(|secs| now.saturating_add(secs.saturating_mul(1000)).to_string());
        if brief.to == BriefTarget::Orchestrator {
            brief.escalate_at = Some(now.saturating_add(self.escalation_ms()?).to_string());
        }

        let mut seqs = Vec::new();
        let question = brief.kind.as_deref() == Some(BRIEF_KIND_QUESTION);
        // The newest question of an attempt replaces the previous one.
        if question {
            if let Some(attempt) = &attempt {
                for older in self.journal.open_briefs()?.into_iter().filter(|older| {
                    older.kind.as_deref() == Some(BRIEF_KIND_QUESTION)
                        && older.attempt_id.as_deref() == Some(attempt.id.as_str())
                }) {
                    seqs.extend(self.withdraw(&older, Some(format!("replaced by {}", brief.id)))?);
                }
            }
        }
        // A blocking brief of a running stage shows it as Blocked.
        let mut block_stage = None;
        if let (BriefUrgency::Blocking, Some(stage_id), Some(_)) =
            (brief.urgency, &stage_id, &attempt)
        {
            let stage = self.stage_for_run(&run.id, stage_id)?;
            match stage.status {
                StageStatus::Running => {
                    brief.stage_prior_status = Some(StageStatus::Running);
                    block_stage = Some(stage);
                }
                StageStatus::Blocked => {
                    brief.stage_prior_status = self.stage_hold(&run.id, stage_id, None)?;
                }
                _ => {}
            }
        }
        let id = brief.id.clone();
        // Local images are copied next to the daemon's state: the asker's
        // scratch folder goes with its pane (`brief_files`).
        self.keep_brief_images(&id, &mut brief.blocks);
        seqs.push(self.journal.append(&Event::BriefCreated {
            brief: Box::new(brief.clone()),
        })?);
        if let Some(stage) = block_stage {
            seqs.push(self.journal.append(&Event::StageUpdated {
                run_id: run.id.clone(),
                stage_id: stage.id,
                status: StageStatus::Blocked,
                progress: stage.progress,
                done_items: stage.done_items,
                total_items: stage.total_items,
            })?);
        }
        // A brief for the orchestrator is typed into its session with the
        // commands that answer or escalate it. A question that came as a
        // message (`MessageSend`) reached it already.
        let question_attempt = attempt.as_ref().filter(|_| question);
        if brief.to == BriefTarget::Orchestrator && message.is_none() {
            let message = OrchestrationMessage {
                id: self.fresh_id("message"),
                run_id: run.id.clone(),
                from: from.clone(),
                to: "orchestrator".into(),
                message_type: if question { "question" } else { "brief" }.into(),
                subject: if question {
                    "Worker question".into()
                } else {
                    format!("Brief: {}", brief.title)
                },
                body: orchestrator_brief_text(&brief, self.escalation_minutes()?),
                stage_id: stage_id.clone(),
                attempt_id: attempt.as_ref().map(|attempt| attempt.id.clone()),
                created_at: Self::now_millis().to_string(),
                attention_id: question_attempt.map(|attempt| question_attention_id(&attempt.id)),
                queued_for: None,
                delivered_at: None,
                undeliverable: None,
                route: None,
            };
            seqs.push(self.journal.append(&Event::MessageCreated {
                message: message.clone(),
            })?);
            seqs.extend(self.deliver_message(&message));
        }
        // The question item (a compatibility view) shows once the question
        // is with the user.
        if let (Some(attempt), BriefTarget::User) = (question_attempt, brief.to) {
            seqs.push(self.journal.append(&Event::AttentionUpserted {
                item: question_item(&brief, attempt.agent_id.clone().unwrap_or(agent)),
            })?);
        }
        // A worker that asks is not stalled.
        seqs.extend(self.note_worker_progress(&from)?);
        Ok((id, seqs))
    }

    /// Who a new brief is with. A worker's brief (one with an attempt) goes
    /// to its plan's orchestrator unless `to` says otherwise; anyone else's
    /// to the user. Kinds a person must decide and desk briefs always go to
    /// the user, and so does every brief when the plan has no orchestrator,
    /// the orchestrator asks itself, or triage is off.
    pub(crate) fn route_brief(
        &self,
        run: &Run,
        from: &str,
        worker: bool,
        to: Option<BriefTarget>,
        kind: Option<&str>,
        needs_desk: bool,
    ) -> Result<BriefTarget, DaemonError> {
        let wanted = to.unwrap_or(if worker {
            BriefTarget::Orchestrator
        } else {
            BriefTarget::User
        });
        if wanted == BriefTarget::User
            || brief_needs_user(kind, needs_desk)
            || self.escalation_minutes()? == 0
            || !self.has_orchestrator(run)?
            || self.is_orchestrator(&run.id, from)?
        {
            return Ok(BriefTarget::User);
        }
        Ok(BriefTarget::Orchestrator)
    }

    /// The `brief_escalation_minutes` setting.
    pub(crate) fn escalation_minutes(&self) -> Result<u32, DaemonError> {
        Ok(self.journal.global_settings()?.brief_escalation_minutes)
    }

    pub(crate) fn escalation_ms(&self) -> Result<u64, DaemonError> {
        Ok(u64::from(self.escalation_minutes()?) * 60_000)
    }

    /// Whether `agent` is (or was) an orchestrator of `run_id`.
    pub(crate) fn is_orchestrator(&self, run_id: &RunId, agent: &str) -> Result<bool, DaemonError> {
        let panes = self.journal.panes()?;
        Ok(self.journal.agents()?.iter().any(|candidate| {
            candidate.id.0 == agent
                && candidate.run_id == *run_id
                && (candidate
                    .profile
                    .to_ascii_lowercase()
                    .contains("orchestrator")
                    || panes.iter().any(|pane| {
                        pane.id == candidate.pane_id
                            && pane.title.to_ascii_lowercase().contains("orchestrator")
                    }))
        }))
    }

    /// Whether the run has an orchestrator pane (live or asleep).
    pub(crate) fn has_orchestrator(&self, run: &Run) -> Result<bool, DaemonError> {
        if run.kind == RunKind::Session {
            return Ok(false);
        }
        Ok(has_orchestrator_in(run, &self.journal.panes()?))
    }

    /// The status the stage returns to once no open blocking brief other
    /// than `except` holds it, if one does.
    fn stage_hold(
        &self,
        run_id: &RunId,
        stage_id: &StageId,
        except: Option<&str>,
    ) -> Result<Option<StageStatus>, DaemonError> {
        Ok(self
            .journal
            .open_briefs()?
            .into_iter()
            .filter(|brief| {
                brief.run_id.as_ref() == Some(run_id)
                    && brief.stage_id.as_ref() == Some(stage_id)
                    && Some(brief.id.as_str()) != except
            })
            .find_map(|brief| brief.stage_prior_status))
    }

    /// The stage's status as far as its own work goes: a stage Blocked only
    /// by briefs counts as the status it had before.
    pub(crate) fn unbriefed_status(&self, stage: &Stage) -> Result<StageStatus, DaemonError> {
        if stage.status != StageStatus::Blocked {
            return Ok(stage.status);
        }
        let Some(run_id) = self.journal.stage_owners(&stage.id)?.pop() else {
            return Ok(stage.status);
        };
        Ok(self
            .stage_hold(&run_id, &stage.id, None)?
            .unwrap_or(stage.status))
    }

    /// A brief stopped being open: its question item clears and a stage it
    /// held gets its earlier status back once nothing else holds it.
    fn after_resolve(&mut self, brief: &Brief) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        if brief.kind.as_deref() == Some(BRIEF_KIND_QUESTION) {
            if let Some(attempt) = &brief.attempt_id {
                seqs.extend(self.clear_attention(&question_attention_id(attempt))?);
            }
        }
        if let (Some(prior), Some(run_id), Some(stage_id)) =
            (brief.stage_prior_status, &brief.run_id, &brief.stage_id)
        {
            if self
                .stage_hold(run_id, stage_id, Some(&brief.id))?
                .is_none()
            {
                if let Some(stage) = self.journal.stage(run_id, stage_id)? {
                    if stage.status == StageStatus::Blocked {
                        seqs.push(self.journal.append(&Event::StageUpdated {
                            run_id: run_id.clone(),
                            stage_id: stage_id.clone(),
                            status: prior,
                            progress: stage.progress,
                            done_items: stage.done_items,
                            total_items: stage.total_items,
                        })?);
                    }
                }
            }
        }
        Ok(seqs)
    }

    fn open_brief(&self, brief_id: &str) -> Result<Brief, DaemonError> {
        let brief = self
            .journal
            .brief(brief_id)?
            .ok_or_else(|| rejected(format!("unknown brief {brief_id}")))?;
        if !brief.is_open() {
            // Says who answered (or why it closed) for a refused late call.
            let closed = brief.clone().check_answer(&mut BriefAnswer::default());
            return Err(rejected(closed.err().unwrap_or_default()));
        }
        Ok(brief)
    }

    /// Who an answer is from: `by` when given, else the orchestrator when
    /// `by_id` is the run's orchestrator, another agent, or the user.
    fn responder(
        &self,
        brief: &Brief,
        by: Option<BriefResponder>,
        by_id: Option<&str>,
    ) -> Result<BriefResponder, DaemonError> {
        if let Some(by) = by {
            return Ok(by);
        }
        let Some(id) = by_id.filter(|id| id.starts_with("agent-")) else {
            return Ok(BriefResponder::User);
        };
        let orchestrator = match &brief.run_id {
            Some(run_id) => self.live_orchestrator(run_id)?,
            None => None,
        };
        Ok(if orchestrator.is_some_and(|agent| agent.0 == id) {
            BriefResponder::Orchestrator
        } else {
            BriefResponder::Agent
        })
    }

    /// `BriefAnswer`.
    pub(crate) fn answer_brief(
        &mut self,
        brief_id: &str,
        answer: BriefAnswer,
        by: Option<BriefResponder>,
        by_id: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let ran = std::mem::take(&mut self.briefs.ran_ahead);
        self.answer_brief_after(brief_id, answer, by, by_id, &ran)
    }

    /// The next `BriefAnswer`'s commands that were carried out already
    /// (empty to clear them).
    pub(crate) fn set_brief_ran_ahead(&mut self, ran: Vec<Command>) {
        self.briefs.ran_ahead = ran;
    }

    /// The commands answering `brief_id` with `answer` carries out that a
    /// serving daemon runs stepwise, with their Git outside the lock
    /// (`landing::runs_outside_lock`: landing, forking, closing a session).
    /// They run before the answer is recorded ([`Self::answer_brief_after`]),
    /// so a refused landing leaves the brief open. Refused like the answer
    /// itself would be (an unknown or closed brief, the asker answering).
    pub(crate) fn brief_answer_outside_lock(
        &self,
        brief_id: &str,
        answer: &BriefAnswer,
        by_id: Option<&str>,
    ) -> Result<Vec<Command>, DaemonError> {
        let mut checked = answer.clone();
        match self.journal.brief(brief_id)? {
            Some(brief) => {
                brief.check_answer(&mut checked).map_err(rejected)?;
                if by_id.filter(|id| !id.trim().is_empty()) == Some(brief.from.as_str()) {
                    return Err(rejected(format!(
                        "{} asked brief {brief_id}; withdraw it instead of answering it",
                        brief.from
                    )));
                }
                if is_permission(&brief) {
                    return Ok(Vec::new());
                }
                crate::release::check_release_answerer(&brief, None, by_id)?;
            }
            None => {
                let items = self.journal.attention()?;
                let brief = attention_briefs(&items)
                    .into_iter()
                    .find(|brief| brief.id == brief_id)
                    .ok_or_else(|| {
                        rejected(format!("unknown brief {brief_id}, or it was resolved"))
                    })?;
                brief.check_answer(&mut checked).map_err(rejected)?;
            }
        }
        Ok(self
            .brief_answer_effects(brief_id, &checked)
            .into_iter()
            .filter(crate::landing::runs_outside_lock)
            .collect())
    }

    /// [`Self::answer_brief`] once the commands in `ran` were carried out
    /// (stepwise, [`Self::brief_answer_outside_lock`]): they don't run
    /// again, the rest of the answer does and it is recorded. A brief that
    /// closed meanwhile (the poll withdrew it: the plan was landed) is
    /// left as it is.
    fn answer_brief_after(
        &mut self,
        brief_id: &str,
        mut answer: BriefAnswer,
        by: Option<BriefResponder>,
        by_id: Option<String>,
        ran: &[Command],
    ) -> Result<Vec<u64>, DaemonError> {
        let by_id = by_id.filter(|id| !id.trim().is_empty());
        let Some(brief) = self.journal.brief(brief_id)? else {
            return self.answer_attention_brief(brief_id, answer, ran);
        };
        if !ran.is_empty() && !brief.is_open() {
            tracing::info!(brief = %brief_id, status = ?brief.status, "brief closed while its answer was carried out");
            return Ok(Vec::new());
        }
        brief.check_answer(&mut answer).map_err(rejected)?;
        if by_id.as_deref() == Some(brief.from.as_str()) {
            return Err(rejected(format!(
                "{} asked brief {brief_id}; withdraw it instead of answering it",
                brief.from
            )));
        }
        let by = self.responder(&brief, by, by_id.as_deref())?;
        crate::release::check_release_answerer(&brief, Some(by), by_id.as_deref())?;
        if is_permission(&brief) {
            return self.answer_permission(brief, answer, by, by_id);
        }
        // A brief the daemon raised does what it asks first; when that is
        // refused the brief stays open.
        let mut seqs = Vec::new();
        if brief.from == BRIEF_FROM_DAEMON {
            seqs.extend(self.apply_daemon_brief(&brief, &answer, ran)?);
        }
        seqs.extend(self.record_answer(brief, answer, by, by_id, false)?);
        Ok(seqs)
    }

    /// A permission brief's answer, left for its waiting hook. "Always
    /// allow" adds its rules to the asking pane's own allowlist.
    fn answer_permission(
        &mut self,
        brief: Brief,
        answer: BriefAnswer,
        by: BriefResponder,
        by_id: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        if !matches!(by, BriefResponder::User | BriefResponder::Device) {
            return Err(rejected(format!(
                "brief {} is a permission prompt: only the user answers it",
                brief.id
            )));
        }
        let always = answer.choice.as_deref() == Some(PERMISSION_ALWAYS);
        let (pane_id, rules) = (
            brief.pane_id.clone(),
            brief
                .permission
                .as_ref()
                .map(|permission| permission.rules.clone())
                .unwrap_or_default(),
        );
        let mut seqs = self.record_answer(brief, answer, by, by_id, true)?;
        if let (true, Some(pane_id), false) = (always, pane_id, rules.is_empty()) {
            tracing::info!(pane = %pane_id.0, ?rules, "session allowlist extended");
            seqs.push(
                self.journal
                    .append(&Event::PaneToolsAllowed { pane_id, rules })?,
            );
        }
        Ok(seqs)
    }

    /// Journal the first answer, release what the brief held, and deliver
    /// it unless it was given in the asker's session already (`in_session`).
    fn record_answer(
        &mut self,
        brief: Brief,
        answer: BriefAnswer,
        by: BriefResponder,
        by_id: Option<String>,
        in_session: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let at = Self::now_millis().to_string();
        let decided = (answer.clone(), by_id.clone());
        let mut seqs = vec![self.journal.append(&Event::BriefAnswered {
            brief_id: brief.id.clone(),
            answer,
            by,
            by_id,
            at: at.clone(),
        })?];
        seqs.extend(self.note_brief_answer(brief.run_id.as_ref(), by)?);
        // The user's answer is a decision for the Coordinator.
        seqs.extend(self.record_brief_decision(&brief, &decided.0, by, decided.1.as_deref())?);
        seqs.extend(self.after_resolve(&brief)?);
        if is_permission(&brief) {
            // Its hook picks the answer up (`BriefWait`); never typed in.
        } else if in_session {
            seqs.push(self.journal.append(&Event::BriefDelivered {
                brief_id: brief.id.clone(),
                via: BriefDelivery::Session,
                at,
            })?);
        } else {
            self.undelivered()?.insert(brief.id.clone());
            seqs.extend(self.deliver_answers()?);
        }
        Ok(seqs)
    }

    /// A daemon attention item answered through its brief: run the chosen
    /// action's command, or type a waiting agent's reply into its session.
    fn answer_attention_brief(
        &mut self,
        brief_id: &str,
        mut answer: BriefAnswer,
        ran: &[Command],
    ) -> Result<Vec<u64>, DaemonError> {
        let items = self.journal.attention()?;
        let Some(brief) = attention_briefs(&items)
            .into_iter()
            .find(|brief| brief.id == brief_id)
        else {
            // Carried out already, which may have resolved the item.
            if !ran.is_empty() {
                return Ok(Vec::new());
            }
            return Err(rejected(format!(
                "unknown brief {brief_id}, or it was resolved"
            )));
        };
        brief.check_answer(&mut answer).map_err(rejected)?;
        if let Some(agent) = waiting_reply_target(&brief) {
            if let Some(text) = answer
                .text
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
            {
                let message = OrchestrationMessage {
                    id: self.fresh_id("message"),
                    run_id: brief
                        .run_id
                        .clone()
                        .ok_or_else(|| rejected("the waiting agent has no run"))?,
                    from: "user".into(),
                    to: agent.0.clone(),
                    message_type: BRIEF_ANSWER_MESSAGE.into(),
                    subject: brief.title.clone(),
                    body: text.to_string(),
                    stage_id: brief.stage_id.clone(),
                    attempt_id: brief.attempt_id.clone(),
                    created_at: Self::now_millis().to_string(),
                    attention_id: Some(brief.id.clone()),
                    queued_for: None,
                    delivered_at: None,
                    undeliverable: None,
                    route: None,
                };
                let mut seqs = vec![self.journal.append(&Event::MessageCreated {
                    message: message.clone(),
                })?];
                seqs.extend(self.deliver_message(&message));
                seqs.extend(self.clear_waiting(&agent, "answered through its brief")?);
                return Ok(seqs);
            }
        }
        let action = answer
            .action
            .as_deref()
            .and_then(|id| brief.actions.iter().find(|action| action.id == id).cloned());
        match action.and_then(|action| action.command) {
            // `ran` is this answer's command, carried out already: the item
            // it changed may resolve the action to another command now (a
            // prune leaves fewer paths), which must not run as well.
            Some(command) if ran.is_empty() => self.execute(command),
            // Carried out already, client-side (open the terminal) or an
            // acknowledgement.
            _ => Ok(Vec::new()),
        }
    }

    /// Whether `answer` is a permission brief's "Always allow", which extends
    /// the asking pane's allowlist for every resume. Remote devices need
    /// terminal input for it (`remote_permits`).
    pub(crate) fn extends_allowlist(&self, brief_id: &str, answer: &BriefAnswer) -> bool {
        answer.choice.as_deref() == Some(PERMISSION_ALWAYS)
            && matches!(self.journal.brief(brief_id), Ok(Some(brief)) if is_permission(&brief))
    }

    /// What answering a daemon item's brief does, as the commands it runs:
    /// its action's command (or, for a daemon brief, every effect), or for a
    /// waiting agent's reply, typing it into the agent's session. Empty for
    /// agents' briefs and client-side actions. Remote devices are checked
    /// against each (`remote_permits`).
    pub(crate) fn brief_answer_effects(
        &self,
        brief_id: &str,
        answer: &BriefAnswer,
    ) -> Vec<Command> {
        if let Ok(Some(brief)) = self.journal.brief(brief_id) {
            if brief.from != BRIEF_FROM_DAEMON {
                return Vec::new();
            }
            return self
                .daemon_brief_effects(&brief, answer)
                .unwrap_or_default();
        }
        let Ok(items) = self.journal.attention() else {
            return Vec::new();
        };
        let Some(brief) = attention_briefs(&items)
            .into_iter()
            .find(|brief| brief.id == brief_id)
        else {
            return Vec::new();
        };
        if let (Some(agent), Some(text)) = (waiting_reply_target(&brief), &answer.text) {
            return vec![Command::SessionSend {
                agent_id: agent,
                text: text.clone(),
                trace_id: String::new(),
                raw: false,
            }];
        }
        let Some(action) = answer.action.as_deref() else {
            return Vec::new();
        };
        brief
            .actions
            .into_iter()
            .find(|candidate| candidate.id == action)
            .and_then(|candidate| candidate.command)
            .into_iter()
            .collect()
    }

    /// `BriefWithdraw`.
    pub(crate) fn withdraw_brief(
        &mut self,
        brief_id: &str,
        reason: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        if self.journal.brief(brief_id)?.is_none()
            && self
                .journal
                .attention()?
                .iter()
                .any(|item| item.id == brief_id)
        {
            return Err(rejected(format!(
                "{brief_id} is a daemon item: it clears once its cause is resolved"
            )));
        }
        let brief = self.open_brief(brief_id)?;
        self.withdraw(&brief, reason.filter(|r| !r.trim().is_empty()))
    }

    fn withdraw(&mut self, brief: &Brief, reason: Option<String>) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = vec![self.journal.append(&Event::BriefWithdrawn {
            brief_id: brief.id.clone(),
            reason,
            at: Self::now_millis().to_string(),
        })?];
        seqs.extend(self.after_resolve(brief)?);
        Ok(seqs)
    }

    /// `BriefDismiss`: put an open brief away without answering it.
    pub(crate) fn dismiss_brief(
        &mut self,
        brief_id: &str,
        by: Option<BriefResponder>,
        by_id: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let by = by.unwrap_or(BriefResponder::User);
        let by_id = by_id.filter(|id| !id.trim().is_empty());
        if self.journal.brief(brief_id)?.is_none() {
            return self.dismiss_attention_brief(brief_id, by, by_id);
        }
        let brief = self.open_brief(brief_id)?;
        let agent = brief.from != BRIEF_FROM_DAEMON && !is_permission(&brief);
        if agent {
            if let Some(default) = brief.default_answer.clone() {
                return self.record_answer(
                    brief,
                    default,
                    BriefResponder::DismissedDefault,
                    by_id,
                    false,
                );
            }
        }
        let mut seqs = vec![self.journal.append(&Event::BriefDismissed {
            brief_id: brief.id.clone(),
            by,
            by_id,
            at: Self::now_millis().to_string(),
        })?];
        seqs.extend(self.after_resolve(&brief)?);
        // The agent hears it was dismissed the way it hears answers; a
        // permission hook sees the status and leaves the prompt to the
        // terminal. Daemon briefs need nothing done: land is "Not yet", a
        // done report "OK", a proposal list waits until it changes.
        if agent {
            self.undelivered()?.insert(brief.id.clone());
            seqs.extend(self.deliver_answers()?);
        }
        Ok(seqs)
    }

    /// Dismiss a daemon item's brief: an fyi item with a Dismiss action
    /// clears; any other is marked dismissed until it changes. A waiting
    /// agent whose turn ended with a question is told.
    fn dismiss_attention_brief(
        &mut self,
        id: &str,
        by: BriefResponder,
        by_id: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let items = self.journal.attention()?;
        let brief = attention_briefs(&items)
            .into_iter()
            .find(|brief| brief.id == id)
            .ok_or_else(|| rejected(format!("unknown brief {id}, or it was resolved")))?;
        if !brief.is_open() {
            let closed = brief.clone().check_answer(&mut BriefAnswer::default());
            return Err(rejected(closed.err().unwrap_or_default()));
        }
        if let Some(command) = brief
            .actions
            .iter()
            .find(|action| action.id == "dismiss")
            .and_then(|action| action.command.clone())
        {
            return self.execute(command);
        }
        let mut seqs = vec![self.journal.append(&Event::BriefDismissed {
            brief_id: id.to_string(),
            by,
            by_id,
            at: Self::now_millis().to_string(),
        })?];
        let item = items.iter().find(|item| item.id == id);
        let asked = item.is_some_and(|item| item.waiting == Some(WaitingTone::Question));
        if let (Some(agent), Some(item), true) = (waiting_reply_target(&brief), item, asked) {
            if let Some(run_id) = brief.run_id.clone() {
                let message = OrchestrationMessage {
                    id: self.fresh_id("message"),
                    run_id,
                    from: "user".into(),
                    to: agent.0.clone(),
                    message_type: BRIEF_ANSWER_MESSAGE.into(),
                    subject: brief.title.clone(),
                    body: dismissed_prompt(&clip(item.label.trim(), 120)),
                    stage_id: brief.stage_id.clone(),
                    attempt_id: brief.attempt_id.clone(),
                    created_at: Self::now_millis().to_string(),
                    attention_id: Some(brief.id.clone()),
                    queued_for: None,
                    delivered_at: None,
                    undeliverable: None,
                    route: None,
                };
                seqs.push(self.journal.append(&Event::MessageCreated {
                    message: message.clone(),
                })?);
                seqs.extend(self.deliver_message(&message));
            }
        }
        Ok(seqs)
    }

    /// `BriefRestore`: reopen a dismissed brief while someone is left to
    /// hear its answer.
    pub(crate) fn restore_brief(&mut self, brief_id: &str) -> Result<Vec<u64>, DaemonError> {
        let Some(brief) = self.journal.brief(brief_id)? else {
            let item = self
                .journal
                .attention()?
                .into_iter()
                .find(|item| item.id == brief_id)
                .ok_or_else(|| rejected(format!("unknown brief {brief_id}, or it was resolved")))?;
            if item.dismissed.is_none() {
                return Err(rejected(format!("brief {brief_id} is not dismissed")));
            }
            return Ok(vec![self.journal.append(&Event::BriefRestored {
                brief_id: brief_id.to_string(),
                at: Self::now_millis().to_string(),
            })?]);
        };
        if brief.status != BriefStatus::Dismissed {
            let status = serde_json::to_value(brief.status).unwrap_or_default();
            return Err(rejected(format!(
                "brief {brief_id} is {}, not dismissed",
                status.as_str().unwrap_or_default()
            )));
        }
        if is_permission(&brief) {
            return Err(rejected(format!(
                "brief {brief_id} was a permission prompt: once dismissed it is answered in the terminal"
            )));
        }
        let mut attempt = None;
        if let Some(attempt_id) = &brief.attempt_id {
            let live_attempt = self.journal.attempt(attempt_id)?.filter(live);
            if live_attempt.is_none() {
                return Err(rejected(format!(
                    "attempt {attempt_id} ended: nobody is left to answer brief {brief_id}"
                )));
            }
            attempt = live_attempt;
        } else if brief.from != BRIEF_FROM_DAEMON
            && self
                .live_agent_pane(&AgentId(brief.from.clone()))?
                .is_none()
        {
            return Err(rejected(format!(
                "{} is gone: nobody is left to answer brief {brief_id}",
                brief.from
            )));
        }
        let mut seqs = vec![self.journal.append(&Event::BriefRestored {
            brief_id: brief.id.clone(),
            at: Self::now_millis().to_string(),
        })?];
        self.undelivered()?.remove(&brief.id);
        // A blocking brief holds its running stage again.
        if let (Some(_), Some(run_id), Some(stage_id), Some(_)) = (
            brief.stage_prior_status,
            &brief.run_id,
            &brief.stage_id,
            &attempt,
        ) {
            if let Some(stage) = self.journal.stage(run_id, stage_id)? {
                if stage.status == StageStatus::Running {
                    seqs.push(self.journal.append(&Event::StageUpdated {
                        run_id: run_id.clone(),
                        stage_id: stage_id.clone(),
                        status: StageStatus::Blocked,
                        progress: stage.progress,
                        done_items: stage.done_items,
                        total_items: stage.total_items,
                    })?);
                }
            }
        }
        // A restored question with the user shows its item again.
        if brief.kind.as_deref() == Some(BRIEF_KIND_QUESTION) && brief.to == BriefTarget::User {
            if let Some(attempt) = &attempt {
                let agent = attempt
                    .agent_id
                    .clone()
                    .unwrap_or_else(|| AgentId(brief.from.clone()));
                seqs.push(self.journal.append(&Event::AttentionUpserted {
                    item: question_item(&brief, agent),
                })?);
            }
        }
        Ok(seqs)
    }

    /// `BriefEscalate`: a brief with the orchestrator goes to the user, with
    /// the orchestrator's note. Daemon items routed to it (a waiting worker,
    /// a landing conflict) too.
    pub(crate) fn escalate_brief(
        &mut self,
        brief_id: &str,
        by: Option<String>,
        note: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let by = by
            .map(|by| by.trim().to_string())
            .filter(|by| !by.is_empty());
        let note = note
            .map(|note| note.trim().to_string())
            .filter(|note| !note.is_empty());
        if self.journal.brief(brief_id)?.is_none() {
            return self.escalate_attention(brief_id, by, note);
        }
        let brief = self.open_brief(brief_id)?;
        if brief.to == BriefTarget::User {
            return Err(rejected(format!(
                "brief {brief_id} is with the user already"
            )));
        }
        self.escalate(&brief, by, note)
    }

    fn escalate(
        &mut self,
        brief: &Brief,
        by: Option<String>,
        note: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = vec![self.journal.append(&Event::BriefEscalated {
            brief_id: brief.id.clone(),
            by,
            note,
            at: Self::now_millis().to_string(),
        })?];
        if brief.kind.as_deref() == Some(BRIEF_KIND_QUESTION) {
            if let Some(attempt_id) = &brief.attempt_id {
                let agent = self
                    .journal
                    .attempt(attempt_id)?
                    .and_then(|attempt| attempt.agent_id)
                    .unwrap_or_else(|| AgentId(brief.from.clone()));
                seqs.push(self.journal.append(&Event::AttentionUpserted {
                    item: question_item(brief, agent),
                })?);
            }
        }
        Ok(seqs)
    }

    /// Escalate a daemon item routed to the orchestrator.
    fn escalate_attention(
        &mut self,
        id: &str,
        by: Option<String>,
        note: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut item = self
            .journal
            .attention()?
            .into_iter()
            .find(|item| item.id == id)
            .ok_or_else(|| rejected(format!("unknown brief {id}, or it was resolved")))?;
        if item
            .route
            .as_ref()
            .is_none_or(|route| route.to == BriefTarget::User)
        {
            return Err(rejected(format!("brief {id} is with the user already")));
        }
        item.route = Some(BriefRoute {
            to: BriefTarget::User,
            escalate_at: None,
            escalated_at: Some(Self::now_millis().to_string()),
            escalated_by: by,
            note,
        });
        Ok(vec![self
            .journal
            .append(&Event::AttentionUpserted { item })?])
    }

    /// Route a daemon item about to be raised: a waiting worker's item and a
    /// landing conflict go to the plan's orchestrator first. A refresh of an
    /// item that is up keeps its route; a new route returns the message to
    /// send the orchestrator (`orchestrator_text` gets the item's brief).
    pub(crate) fn route_attention(
        &mut self,
        item: &mut AttentionItem,
        orchestrator_text: impl FnOnce(&Brief, u32) -> String,
        notify: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(current) = self
            .journal
            .attention()?
            .into_iter()
            .find(|current| current.id == item.id)
        {
            item.route = current.route;
            return Ok(Vec::new());
        }
        let Some(run) = item
            .run_id
            .as_ref()
            .map(|run_id| self.journal.run(run_id))
            .transpose()?
            .flatten()
        else {
            return Ok(Vec::new());
        };
        let from = item.agent_id.as_ref().map(|agent| agent.0.clone());
        let to = self.route_brief(
            &run,
            from.as_deref().unwrap_or(BRIEF_FROM_DAEMON),
            true,
            None,
            item.kind.as_deref(),
            false,
        )?;
        if to == BriefTarget::User {
            return Ok(Vec::new());
        }
        let minutes = self.escalation_minutes()?;
        item.route = Some(BriefRoute {
            to,
            escalate_at: Some(
                self.now()
                    .saturating_add(u64::from(minutes) * 60_000)
                    .to_string(),
            ),
            ..Default::default()
        });
        let Some(brief) = attention_briefs(std::slice::from_ref(item))
            .pop()
            .filter(|_| notify)
        else {
            return Ok(Vec::new());
        };
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: run.id.clone(),
            from: from.unwrap_or_else(|| BRIEF_FROM_DAEMON.into()),
            to: "orchestrator".into(),
            message_type: "brief".into(),
            subject: format!("Brief: {}", clip(&brief.title, 80)),
            body: orchestrator_text(&brief, minutes),
            stage_id: item.stage_id.clone(),
            attempt_id: item.attempt_id.clone(),
            created_at: Self::now_millis().to_string(),
            attention_id: Some(item.id.clone()),
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        let mut seqs = vec![self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?];
        seqs.extend(self.deliver_message(&message));
        Ok(seqs)
    }

    /// A plan resumed: items routed to its orchestrator that fell due while
    /// it was paused get a fresh escalation window.
    pub(crate) fn resume_routes(&mut self, run_id: &RunId) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let window = self.escalation_ms()?;
        let mut seqs = Vec::new();
        for mut item in self.journal.attention()? {
            let due = item.run_id.as_ref() == Some(run_id)
                && item.route.as_ref().is_some_and(|route| {
                    route.to == BriefTarget::Orchestrator
                        && route
                            .escalate_at
                            .as_deref()
                            .and_then(|at| at.parse::<u64>().ok())
                            .is_some_and(|at| at <= now)
                });
            if due {
                if let Some(route) = item.route.as_mut() {
                    route.escalate_at = Some(now.saturating_add(window).to_string());
                }
                seqs.push(self.journal.append(&Event::AttentionUpserted { item })?);
            }
        }
        Ok(seqs)
    }

    /// `BriefSetNeedsDesk`. Daemon items keep their own mark (they are not
    /// journaled briefs).
    pub(crate) fn set_brief_needs_desk(
        &mut self,
        brief_id: &str,
        needs_desk: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let brief = self.open_brief(brief_id)?;
        if brief.needs_desk == needs_desk {
            return Ok(Vec::new());
        }
        Ok(vec![self.journal.append(&Event::BriefNeedsDesk {
            brief_id: brief.id,
            needs_desk,
            at: Self::now_millis().to_string(),
        })?])
    }

    /// One `BriefWait` look: the brief as it is now. The caller counts as
    /// waiting for [`WAIT_LEASE_MS`]; an answer not delivered yet is its.
    pub(crate) fn poll_brief_wait(&mut self, brief_id: &str) -> Result<Brief, DaemonError> {
        let brief = self
            .journal
            .brief(brief_id)?
            .ok_or_else(|| rejected(format!("unknown brief {brief_id}")))?;
        let now = self.now();
        if brief.is_open() {
            self.briefs
                .waits
                .insert(brief.id.clone(), now.saturating_add(WAIT_LEASE_MS));
            return Ok(brief);
        }
        self.briefs.waits.remove(&brief.id);
        if to_deliver(&brief) && brief.delivered_at.is_none() {
            self.journal.append(&Event::BriefDelivered {
                brief_id: brief.id.clone(),
                via: BriefDelivery::Wait,
                at: Self::now_millis().to_string(),
            })?;
            self.undelivered()?.remove(&brief.id);
            return Ok(self.journal.brief(brief_id)?.unwrap_or(brief));
        }
        Ok(brief)
    }

    fn undelivered(&mut self) -> Result<&mut HashSet<String>, DaemonError> {
        if self.briefs.undelivered.is_none() {
            let briefs = self.journal.briefs()?;
            self.seed_undelivered(&briefs);
        }
        Ok(self.briefs.undelivered.get_or_insert_with(HashSet::new))
    }

    /// The undelivered answers among `briefs` (every journaled brief),
    /// unless read already.
    pub(crate) fn seed_undelivered(&mut self, briefs: &[Brief]) {
        if self.briefs.undelivered.is_some() {
            return;
        }
        let ids = briefs
            .iter()
            // A permission answer goes to its hook only, never typed in.
            .filter(|brief| {
                to_deliver(brief) && brief.delivered_at.is_none() && !is_permission(brief)
            })
            .map(|brief| brief.id.clone())
            .collect();
        self.briefs.undelivered = Some(ids);
    }

    /// Type answers nobody waits for into their askers' sessions.
    fn deliver_answers(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let leases = std::mem::take(&mut self.briefs.waits);
        self.briefs.waits = leases
            .into_iter()
            .filter(|(_, until)| !self.lease_over(now, *until))
            .collect();
        self.undelivered()?;
        let due: Vec<String> = match &self.briefs.undelivered {
            Some(ids) => ids
                .iter()
                .filter(|id| !self.briefs.waits.contains_key(*id))
                .cloned()
                .collect(),
            None => Vec::new(),
        };
        let mut seqs = Vec::new();
        for id in due {
            self.undelivered()?.remove(&id);
            let Some(brief) = self.journal.brief(&id)? else {
                continue;
            };
            if brief.delivered_at.is_some() || !to_deliver(&brief) {
                continue;
            }
            seqs.extend(self.type_answer(&brief)?);
        }
        Ok(seqs)
    }

    fn type_answer(&mut self, brief: &Brief) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        // The daemon acted on its own brief's answer already.
        let session = brief.from != BRIEF_FROM_DAEMON;
        if let Some(run_id) = brief.run_id.clone().filter(|_| session) {
            let message = OrchestrationMessage {
                id: self.fresh_id("message"),
                run_id,
                from: brief
                    .answered_by_id
                    .clone()
                    .or_else(|| brief.dismissed_by_id.clone())
                    .unwrap_or_else(|| match brief.answered_by {
                        Some(BriefResponder::Timeout) => "daemon".into(),
                        Some(BriefResponder::Orchestrator) => "orchestrator".into(),
                        _ => "user".into(),
                    }),
                to: brief.from.clone(),
                message_type: BRIEF_ANSWER_MESSAGE.into(),
                subject: brief.title.clone(),
                body: brief.answer_prompt(),
                stage_id: brief.stage_id.clone(),
                attempt_id: brief.attempt_id.clone(),
                created_at: Self::now_millis().to_string(),
                attention_id: Some(brief.id.clone()),
                queued_for: None,
                delivered_at: None,
                undeliverable: None,
                route: None,
            };
            seqs.push(self.journal.append(&Event::MessageCreated {
                message: message.clone(),
            })?);
            seqs.extend(self.deliver_message(&message));
        }
        seqs.push(self.journal.append(&Event::BriefDelivered {
            brief_id: brief.id.clone(),
            via: BriefDelivery::Session,
            at: Self::now_millis().to_string(),
        })?);
        Ok(seqs)
    }

    /// Questions from `agent` answered in its own session: by a message to
    /// it from `by_id` (`Some`), or by input typed into it (`None`). Also
    /// clears question items of older journals that have no brief.
    pub(crate) fn answer_questions_from(
        &mut self,
        agent: &str,
        by_id: Option<&str>,
        text: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        // The worker of an attempt may ask under another name than its
        // agent id (a message from it): its question item names the agent.
        let items = self.journal.attention()?;
        let asked_by_agent: HashSet<&str> = items
            .iter()
            .filter(|item| {
                item.kind.as_deref() == Some(ATTENTION_QUESTION)
                    && item.agent_id.as_ref().is_some_and(|id| id.0 == agent)
            })
            .filter_map(|item| item.attempt_id.as_deref())
            .collect();
        let open: Vec<Brief> = self
            .journal
            .open_briefs()?
            .into_iter()
            .filter(|brief| {
                brief.kind.as_deref() == Some(BRIEF_KIND_QUESTION)
                    && (brief.from == agent
                        || brief
                            .attempt_id
                            .as_deref()
                            .is_some_and(|id| asked_by_agent.contains(id)))
            })
            .collect();
        for brief in open {
            let by = match by_id {
                None => BriefResponder::User,
                Some(id) => self.responder(&brief, None, Some(id))?,
            };
            let answer = BriefAnswer {
                text: text.map(str::to_string),
                ..Default::default()
            };
            seqs.extend(self.record_answer(brief, answer, by, by_id.map(str::to_string), true)?);
        }
        let legacy: Vec<String> = self
            .journal
            .attention()?
            .into_iter()
            .filter(|item| {
                item.kind.as_deref() == Some(ATTENTION_QUESTION)
                    && item.agent_id.as_ref().is_some_and(|id| id.0 == agent)
            })
            .map(|item| item.id)
            .collect();
        for id in legacy {
            seqs.extend(self.clear_attention(&id)?);
        }
        Ok(seqs)
    }

    /// Expire every open brief `why` picks, with the reason it gives.
    fn expire_briefs(
        &mut self,
        why: impl Fn(&Brief) -> Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        for brief in self.journal.open_briefs()? {
            // A knowledge brief is its workspace's, not its run's.
            if brief.kind.as_deref() == Some(BRIEF_KIND_KNOWLEDGE) {
                continue;
            }
            let Some(reason) = why(&brief) else { continue };
            tracing::info!(brief = %brief.id, %reason, "brief closed: its asker is gone");
            seqs.push(self.journal.append(&Event::BriefExpired {
                brief_id: brief.id.clone(),
                reason,
                at: Self::now_millis().to_string(),
            })?);
            seqs.extend(self.after_resolve(&brief)?);
        }
        Ok(seqs)
    }

    /// The briefs of `run_id`, whose session lands or is discarded: its
    /// panes close next.
    pub(crate) fn close_run_briefs(
        &mut self,
        run_id: &RunId,
        reason: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        self.expire_briefs(|brief| (brief.run_id.as_ref() == Some(run_id)).then(|| reason.into()))
    }

    /// The briefs asked from `pane_id`, which the user closed.
    pub(crate) fn close_pane_briefs(&mut self, pane_id: &PaneId) -> Result<Vec<u64>, DaemonError> {
        self.expire_briefs(|brief| {
            (brief.pane_id.as_ref() == Some(pane_id)).then(|| PANE_CLOSED.into())
        })
    }

    /// Close what nobody is left to hear: open briefs of archived plans and
    /// sessions (landed and discarded sessions are archived too) and of
    /// panes that were closed, and the daemon items of archived plans
    /// ([`ASKER_GONE_ITEMS`]). Run when a plan or session is archived and
    /// on daemon start. A crash or a restart closes no pane: panes asleep
    /// after a restart keep their briefs. Restoring a plan reopens nothing.
    pub(crate) fn close_orphaned_briefs(&mut self) -> Result<Vec<u64>, DaemonError> {
        let runs = self.journal.runs()?;
        let gone: HashMap<RunId, &'static str> = runs
            .iter()
            .filter(|run| crate::family::effectively_archived(&runs, run))
            .map(|run| (run.id.clone(), gone_reason(run)))
            .collect();
        let panes: HashSet<PaneId> = self
            .journal
            .panes()?
            .into_iter()
            .map(|pane| pane.id)
            .collect();
        let mut seqs = self.expire_briefs(|brief| {
            if let Some(why) = brief.run_id.as_ref().and_then(|run| gone.get(run)) {
                return Some((*why).into());
            }
            brief
                .pane_id
                .as_ref()
                .is_some_and(|pane| !panes.contains(pane))
                .then(|| PANE_CLOSED.into())
        })?;
        let items: Vec<String> = self
            .journal
            .attention()?
            .into_iter()
            .filter(|item| {
                item.run_id
                    .as_ref()
                    .is_some_and(|run| gone.contains_key(run))
                    && item
                        .kind
                        .as_deref()
                        .is_some_and(|kind| ASKER_GONE_ITEMS.contains(&kind))
            })
            .map(|item| item.id)
            .collect();
        for id in items {
            tracing::info!(item = %id, "daemon item cleared: its plan is archived");
            seqs.extend(self.clear_attention(&id)?);
        }
        Ok(seqs)
    }

    /// Attempts with an open brief: their workers wait, they don't stall.
    pub(crate) fn asking_attempts(&self) -> Result<HashSet<String>, DaemonError> {
        Ok(self
            .journal
            .open_briefs()?
            .into_iter()
            .filter_map(|brief| brief.attempt_id)
            .collect())
    }

    /// Why an open permission brief is over, if it is: its timeout passed,
    /// or no hook has waited for it for [`WAIT_LEASE_MS`]. One this daemon
    /// sees for the first time (after a restart) gets one lease to wait.
    fn permission_lapse(&mut self, brief: &Brief, now: u64) -> Option<&'static str> {
        if self.brief_due(brief, now) {
            return Some(PERMISSION_TIMED_OUT);
        }
        if self.briefs.permission_seen.insert(brief.id.clone()) {
            self.briefs
                .waits
                .entry(brief.id.clone())
                .or_insert(now.saturating_add(WAIT_LEASE_MS));
            return None;
        }
        match self.briefs.waits.get(&brief.id) {
            Some(until) if !self.lease_over(now, *until) => None,
            _ => Some(PERMISSION_HOOK_GONE),
        }
    }

    /// Whether `brief`'s timeout passed. Its span counts awake time only
    /// (`deadline_passed`): nobody can answer while the PC sleeps (phones
    /// reach the brief through this daemon), so a sleep through the timeout
    /// does not apply the default answer or drop a permission prompt to the
    /// terminal the moment the PC wakes.
    fn brief_due(&self, brief: &Brief, now: u64) -> bool {
        let Some(due) = brief
            .due_at
            .as_deref()
            .and_then(|due| due.parse::<u64>().ok())
        else {
            return false;
        };
        let span = brief.timeout_secs.unwrap_or(0).saturating_mul(1000);
        self.deadline_passed(now, due.saturating_sub(span), due)
    }

    /// Whether an orchestrator's window to answer, ending at `at`
    /// (`escalate_at`, `window` long), passed. Awake time only
    /// (`deadline_passed`): the orchestrator's pane slept with the PC, so a
    /// sleep through the window does not hand everything routed to it to
    /// the user the moment the PC wakes.
    fn escalation_due(&self, now: u64, at: Option<&str>, window: u64) -> bool {
        at.and_then(|at| at.parse::<u64>().ok())
            .is_some_and(|at| self.deadline_passed(now, at.saturating_sub(window), at))
    }

    /// Whether a waiting CLI's lease, held `until`, lapsed. A CLI that
    /// waited while the PC slept slept too: after the wake it gets a whole
    /// lease to ask again before its brief counts as unwatched.
    fn lease_over(&self, now: u64, until: u64) -> bool {
        self.deadline_passed(now, until.saturating_sub(WAIT_LEASE_MS), until)
    }

    /// Time-based brief work, from the poll: briefs of ended attempts
    /// expire, due timeouts take their default answer, and answers nobody
    /// waits for any more are typed into their askers' sessions.
    pub(crate) fn tick_briefs(&mut self) -> Result<Vec<u64>, DaemonError> {
        self.briefs.tick = Some(TickLaps::new());
        let out = self.tick_briefs_laps();
        if let Some(laps) = self.briefs.tick.take() {
            let ms = laps.started.elapsed().as_millis();
            if ms >= crate::SLOW_POLL_STEP.as_millis() {
                tracing::warn!(ms, parts = %laps_text(&laps.parts), "tick_briefs was slow");
            }
            self.briefs.last_tick = laps.parts;
        }
        out
    }

    /// Ends the part `part` of the running `tick_briefs`, if one runs.
    pub(crate) fn brief_lap(&mut self, part: &'static str) {
        if let Some(laps) = self.briefs.tick.as_mut() {
            laps.lap(part);
        }
    }

    fn tick_briefs_laps(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        let open = self.journal.open_briefs()?;
        self.brief_lap("open_briefs");
        if !open.is_empty() {
            let now = self.now();
            // Only the runs of open briefs: reading every run was about
            // 20 ms of each tick (305 runs, 2026-11-24).
            let mut paused: HashSet<String> = HashSet::new();
            let mut asked: HashSet<&RunId> = HashSet::new();
            for run_id in open.iter().filter_map(|brief| brief.run_id.as_ref()) {
                if asked.insert(run_id) && self.journal.run(run_id)?.is_some_and(|run| run.paused) {
                    paused.insert(run_id.0.clone());
                }
            }
            // The live attempts, read once for every brief (through an
            // index), not one attempt per brief.
            let live_attempts: HashSet<String> = if open.iter().any(|b| b.attempt_id.is_some()) {
                self.journal
                    .active_attempts()?
                    .into_iter()
                    .filter(live)
                    .map(|attempt| attempt.id)
                    .collect()
            } else {
                HashSet::new()
            };
            self.briefs
                .permission_seen
                .retain(|id| open.iter().any(|brief| brief.id == *id));
            let window = self.escalation_ms()?;
            self.brief_lap("runs_settings");
            for brief in open {
                self.brief_lap("briefs");
                if is_permission(&brief) {
                    if let Some(reason) = self.permission_lapse(&brief, now) {
                        seqs.push(self.journal.append(&Event::BriefExpired {
                            brief_id: brief.id.clone(),
                            reason: reason.into(),
                            at: Self::now_millis().to_string(),
                        })?);
                        seqs.extend(self.after_resolve(&brief)?);
                        continue;
                    }
                }
                self.brief_lap("permission");
                if let Some(attempt_id) = &brief.attempt_id {
                    if !live_attempts.contains(attempt_id) {
                        seqs.push(self.journal.append(&Event::BriefExpired {
                            brief_id: brief.id.clone(),
                            reason: format!("attempt {attempt_id} ended"),
                            at: Self::now_millis().to_string(),
                        })?);
                        seqs.extend(self.after_resolve(&brief)?);
                        continue;
                    }
                }
                let held = brief
                    .run_id
                    .as_ref()
                    .is_some_and(|run| paused.contains(&run.0));
                if held {
                    continue;
                }
                if self.brief_due(&brief, now) {
                    if let Some(default) = brief.default_answer.clone() {
                        seqs.extend(self.record_answer(
                            brief,
                            default,
                            BriefResponder::Timeout,
                            None,
                            false,
                        )?);
                        continue;
                    }
                }
                // Neither answered nor escalated in time: the user gets it.
                // An escalate_at from before the setting shrank counts from
                // its creation.
                let created = brief.created_at.parse::<u64>().ok();
                let overdue = brief.to == BriefTarget::Orchestrator
                    && (self.escalation_due(now, brief.escalate_at.as_deref(), window)
                        || created.is_some_and(|at| {
                            self.deadline_passed(now, at, at.saturating_add(window))
                        }) && brief.escalate_at.is_none());
                if overdue {
                    seqs.extend(self.escalate(&brief, Some(BRIEF_FROM_DAEMON.into()), None)?);
                    seqs.extend(self.notify_brief_escalated(&brief)?);
                }
            }
            self.brief_lap("briefs");
        }
        seqs.extend(self.escalate_due_items()?);
        self.brief_lap("due_items");
        seqs.extend(self.sync_daemon_briefs()?);
        self.brief_lap("daemon_briefs");
        seqs.extend(self.deliver_answers()?);
        self.brief_lap("deliver");
        Ok(seqs)
    }

    /// Daemon items routed to the orchestrator whose escalation time passed
    /// go to the user, except in paused plans.
    fn escalate_due_items(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let window = self.escalation_ms()?;
        let due: Vec<AttentionItem> = self
            .journal
            .attention()?
            .into_iter()
            .filter(|item| {
                item.route.as_ref().is_some_and(|route| {
                    route.to == BriefTarget::Orchestrator
                        && self.escalation_due(now, route.escalate_at.as_deref(), window)
                })
            })
            .collect();
        let mut seqs = Vec::new();
        for item in due {
            if let Some(run_id) = &item.run_id {
                if self.run_paused(run_id)? {
                    continue;
                }
            }
            seqs.extend(self.escalate_attention(&item.id, Some(BRIEF_FROM_DAEMON.into()), None)?);
        }
        Ok(seqs)
    }
}
