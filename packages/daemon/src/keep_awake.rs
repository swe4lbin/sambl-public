//! Keep-awake roles (ADR-008 amendment of 2026-11-15): a role with
//! `keep_awake` (the Coordinator by default) runs as one live agent pane.
//!
//! **Starts.** Once the daemon serves ([`KeepRuntime::armed`], set by the
//! HTTP server; never inline during startup), the wake pump starts every
//! keep-awake role pane that has no agent, fresh, with the normal wake brief
//! (charter, state file, the user's edits since its last wake, waiting
//! messages): after startup, when a workspace gets its Coordinator, when
//! `keep_awake` is switched on, and after its agent exited or crashed. A
//! restart after an exit waits [`BACKOFF_MS`] (10 s, then 1 min, then
//! 5 min for starts that failed in a row); a start fails when it errs or its
//! agent exits within [`START_GRACE_MS`]. After [`MAX_FAILED_STARTS`]
//! failed starts in a row the `role-wake-failed` item is raised and nothing
//! is retried until the user wakes the pane (`sambl pane wake`) or edits
//! the role. A test daemon (`test_mode`) does not arm on serving unless
//! [`KEEP_AWAKE_TEST_ENV`] is set: its tests count agents and launches. A
//! pane the user put to sleep (`sambl pane sleep`) stays asleep
//! until a message, a wake or switching `keep_awake` on again.
//!
//! A workspace whose plans and sessions are all archived keeps no pane
//! awake (old and test workspaces would cost a pane each); its Coordinator
//! sleeps and wakes for messages as before. Which workspaces have an
//! unarchived one is read again every [`ACTIVE_EVERY_MS`], and at the next
//! look after a plan or session is created or (un)archived, so a new
//! workspace's Coordinator starts within a look of its first plan.
//!
//! **No idle sleep.** `role_idle_minutes` is `None` for it, so neither the
//! role's `idle_minutes` nor the global idle sleep put it to sleep; a
//! message is typed into its live pane through the pane queue at once.
//! Switching `keep_awake` off lets it sleep by the normal idle rule.
//!
//! **Refreshes.** At `refresh_at` (local time) each day, once its
//! conversation reached `refresh_tokens` and after `refresh_turns` turns of
//! unknown size since its start, the pane is replaced by a fresh
//! conversation (its state file read back first, like at a turn end), only
//! while it sits idle at its empty input box with nothing held or queued
//! and no turn running; else at the next idle moment. The size is what the
//! Stop hook (`sambl agent waiting`) read from the Claude Code transcript
//! at the turn's end (`AgentWaiting::context_tokens`); a turn that reports
//! none (omp, an unreadable transcript) counts towards the turn backstop
//! instead (decided 2026-11-21, brief-311854).
//!
//! **Recent conversation.** A refresh or restart that replaces an earlier
//! conversation carries its last exchanges with the user into the new brief
//! (`recent_chat`): the pump asks for the read, the wake pump thread runs it
//! without the daemon lock, and the pane is replaced at a later look with
//! what it read (not before; nothing is added when there was no exchange).
//!
//! **Exits.** An agent that exits runs no Stop hook: its state file is
//! read back when the exit is noticed (like at a turn end), so a decision it
//! wrote mid-turn survives the restart, which writes the file afresh.
//!
//! **Budget.** Every start and refresh is a `RoleWoke` with its reason and
//! counts against `budget_wakes` of its local day. With the day's budget
//! used up a refresh is skipped (the pane stays as it is) and an exit is
//! not restarted until the next day or a user wake, with an item saying so.

use crate::recent_chat::{ChatRead, ChatReadDone, ChatSource, READ_FRESH_MS, READ_WAIT_MS};
use crate::role_panes::role_pane_id;
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};

/// Set in a test daemon's environment to start keep-awake panes once it
/// serves, as a daemon outside test mode does.
pub const KEEP_AWAKE_TEST_ENV: &str = "SAMBL_TEST_KEEP_AWAKE";

/// How often the pump looks at keep-awake roles.
const KEEP_EVERY_MS: u64 = 2_000;

/// How often it looks again which workspaces have an unarchived plan.
const ACTIVE_EVERY_MS: u64 = 30_000;

/// A start whose agent exits sooner than this failed.
pub(crate) const START_GRACE_MS: u64 = 60_000;

/// Wait before a restart, by the failed starts in a row before it.
pub(crate) const BACKOFF_MS: [u64; 3] = [10_000, 60_000, 5 * 60_000];

/// Failed starts in a row after which Sambl stops retrying.
pub(crate) const MAX_FAILED_STARTS: u32 = 3;

/// In-memory keep-awake state (in `RoleRuntime`).
#[derive(Default)]
pub(crate) struct KeepRuntime {
    /// The daemon serves: keep-awake panes may start (never before).
    pub armed: bool,
    last_check: Option<u64>,
    /// Workspaces with an unarchived plan or session, and when that was
    /// looked at: a workspace whose plans are all archived keeps no pane.
    active: Option<(u64, HashSet<String>)>,
    /// Role pane -> its supervision.
    panes: HashMap<String, Keep>,
    /// Role pane -> the read of its old conversation owed (`recent_chat`),
    /// taken by the wake pump thread.
    reads: HashMap<String, ChatRead>,
}

#[derive(Default)]
struct Keep {
    /// The agent of its current conversation, when that started (clock
    /// ms), the turns it completed without reporting its size and the size
    /// its last turn reported (tokens).
    agent: Option<AgentId>,
    started: u64,
    turns: u32,
    tokens: Option<u64>,
    /// Its agent exited: the next start is a restart.
    exited: bool,
    /// Starts in a row that failed.
    failures: u32,
    /// No start before this (clock ms).
    next_try: u64,
    /// Gave up after [`MAX_FAILED_STARTS`]: waits for the user.
    stopped: bool,
    /// The local date whose wake budget ran out (its item raised).
    budget_out: Option<String>,
    /// Start it although the user put it to sleep (`keep_awake` was
    /// switched on since).
    wake_anyway: bool,
    /// The last read of its old conversation, and the read owed (its
    /// conversation key, when asked, clock ms).
    recent: Option<Recent>,
    asked: Option<(String, u64)>,
}

/// A finished read of a pane's old conversation.
struct Recent {
    key: String,
    /// The exchanges with the user; `None`: none.
    text: Option<String>,
    /// When it was read (clock ms).
    at: u64,
}

/// What the pump does for one keep-awake role.
enum Due {
    Start(&'static str),
    Refresh(&'static str),
}

impl Daemon {
    /// Let keep-awake role panes start: the daemon serves.
    pub(crate) fn arm_keep_awake(&mut self) {
        self.sleep.roles.keep.armed = true;
    }

    /// A plan or session was created or (un)archived: the next look reads
    /// again which workspaces keep a pane awake (no journal read here).
    pub(crate) fn keep_awake_runs_changed(&mut self) {
        self.sleep.roles.keep.active = None;
    }

    /// The daemon starts serving: arm keep-awake, unless it is a test
    /// daemon that did not ask for it ([`KEEP_AWAKE_TEST_ENV`]).
    pub(crate) fn arm_keep_awake_on_serve(&mut self) {
        if !crate::test_mode::active() || std::env::var_os(KEEP_AWAKE_TEST_ENV).is_some() {
            self.arm_keep_awake();
        } else {
            tracing::debug!("test mode: keep-awake role panes stay off");
        }
    }

    /// The local time's offset to UTC in minutes (the machine's unless a
    /// test set it).
    pub(crate) fn role_tz_offset(&mut self) -> i32 {
        *self
            .sleep
            .roles
            .duty
            .tz_offset_minutes
            .get_or_insert_with(sambl_natives::local_utc_offset_minutes)
    }

    /// Whether the keep-awake rules hold `role` awake now: the daemon
    /// serves, `keep_awake` is on, its workspace has an unarchived plan or
    /// session, and the user did not put its pane to sleep.
    pub(crate) fn kept_awake(&self, role: &Role) -> bool {
        if !self.sleep.roles.keep.armed || !role.keeps_awake() {
            return false;
        }
        if self
            .sleep
            .roles
            .keep
            .active
            .as_ref()
            .is_some_and(|(_, active)| !active.contains(&role.workspace_id))
        {
            return false;
        }
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        let wake_anyway = self
            .sleep
            .roles
            .keep
            .panes
            .get(&pane_id.0)
            .is_some_and(|keep| keep.wake_anyway);
        wake_anyway || !self.user_slept(&pane_id)
    }

    fn user_slept(&self, pane_id: &PaneId) -> bool {
        self.journal
            .pane(pane_id)
            .ok()
            .flatten()
            .is_some_and(|pane| {
                pane.sleeping
                    .is_some_and(|sleep| sleep.reason == SleepReason::Requested)
            })
    }

    /// Whether keep-awake `role` gave up starting or ran out of wakes:
    /// its `role-wake-failed` item stands until the user acts.
    pub(crate) fn keep_awake_held(&self, role: &Role) -> bool {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        self.sleep
            .roles
            .keep
            .panes
            .get(&pane_id.0)
            .is_some_and(|keep| keep.stopped || keep.budget_out.is_some())
    }

    /// The user woke `role`'s pane: retry from scratch, past the budget.
    pub(crate) fn keep_awake_user_wake(&mut self, role: &Role) {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        if let Some(keep) = self.sleep.roles.keep.panes.get_mut(&pane_id.0) {
            keep.failures = 0;
            keep.stopped = false;
            keep.budget_out = None;
            keep.next_try = 0;
        }
    }

    /// `role` was edited: a keep-awake role that gave up tries again, and
    /// one switched on starts even when the user had put it to sleep.
    pub(crate) fn keep_awake_edited(&mut self, role: &Role) {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        let keep = self.sleep.roles.keep.panes.entry(pane_id.0).or_default();
        keep.failures = 0;
        keep.stopped = false;
        keep.next_try = 0;
        keep.wake_anyway = role.keeps_awake();
    }

    /// A turn of the role in `pane_id` ended (its Stop hook), with its
    /// conversation's size in tokens when its agent reported it; a turn of
    /// unknown size counts towards the turn backstop.
    pub(crate) fn count_role_turn(
        &mut self,
        pane_id: &PaneId,
        agent: &AgentId,
        tokens: Option<u64>,
    ) {
        if let Some(keep) = self.sleep.roles.keep.panes.get_mut(&pane_id.0) {
            if keep.agent.as_ref() == Some(agent) {
                match tokens {
                    Some(tokens) => keep.tokens = Some(tokens),
                    None => keep.turns += 1,
                }
            }
        }
    }

    /// The local date and that day's wakes of `role` so far.
    pub(crate) fn role_wakes_today(&mut self, role: &Role) -> (String, u32) {
        let now = self.now();
        let offset = self.role_tz_offset();
        let (today, _) = crate::role_duties::local_day(now, offset);
        let wakes = role
            .last_wake
            .as_ref()
            .filter(|wake| wake.day == today)
            .map_or(0, |wake| wake.day_wakes);
        (today, wakes)
    }

    /// Start, restart and refresh keep-awake role panes (from the wake
    /// pump, at most every [`KEEP_EVERY_MS`]).
    pub(crate) fn pump_keep_awake(&mut self) -> Result<Vec<u64>, DaemonError> {
        if !self.sleep.roles.keep.armed {
            return Ok(Vec::new());
        }
        let now = self.now();
        let keep = &mut self.sleep.roles.keep;
        if keep
            .last_check
            .is_some_and(|last| now.saturating_sub(last) < KEEP_EVERY_MS)
        {
            return Ok(Vec::new());
        }
        keep.last_check = Some(now);
        if keep
            .active
            .as_ref()
            .is_none_or(|(at, _)| now.saturating_sub(*at) >= ACTIVE_EVERY_MS)
        {
            let active = self
                .journal
                .runs()?
                .into_iter()
                .filter(|run| !run.archived)
                .map(|run| workspace_key(&run.root, &run.id))
                .collect();
            self.sleep.roles.keep.active = Some((now, active));
        }
        let mut seqs = Vec::new();
        for mut role in self.journal.roles()? {
            if !self.kept_awake(&role) {
                continue;
            }
            // Before it starts: an old built-in charter is brought up to date (an
            // edited one is offered the new lines once).
            if role.builtin
                && !crate::roles::same_charter(&role.charter, crate::roles::COORDINATOR_CHARTER)
            {
                seqs.extend(self.ensure_coordinator(&role.workspace_id)?);
                role = self
                    .journal
                    .role(&role.workspace_id, &role.id)?
                    .unwrap_or(role);
            }
            match self.keep_due(&role, now, &mut seqs) {
                Ok(Some(due)) => seqs.extend(self.keep_act(&role, due, now)?),
                Ok(None) => {}
                Err(error) => tracing::warn!(%error, role = %role.id, "keep-awake check failed"),
            }
        }
        if !self.sleep.roles.keep.reads.is_empty() {
            // A replace waits for a read: look again at the next round.
            self.sleep.roles.keep.last_check = None;
        }
        Ok(seqs)
    }

    /// What `role`'s pane needs now, if anything; notes exits (and reads
    /// back the state file of an agent that exited: no Stop hook ran).
    fn keep_due(
        &mut self,
        role: &Role,
        now: u64,
        seqs: &mut Vec<u64>,
    ) -> Result<Option<Due>, DaemonError> {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        let agent = self.pane_agent(&pane_id)?;
        let waking = self.sleep.waking.contains_key(&pane_id.0);
        let entry = self.sleep.roles.keep.panes.entry(pane_id.0.clone());
        let keep = entry.or_default();
        let Some(agent) = agent else {
            if keep.stopped {
                return Ok(None);
            }
            if keep.agent.take().is_some() {
                // Its agent exited or crashed.
                let lived = now.saturating_sub(keep.started);
                if lived < START_GRACE_MS {
                    keep.failures += 1;
                } else {
                    keep.failures = 0;
                }
                keep.exited = true;
                tracing::info!(role = %role.id, lived, failures = keep.failures, "keep-awake role pane exited");
                let failures = keep.failures;
                if failures < MAX_FAILED_STARTS {
                    keep.next_try = now + BACKOFF_MS[(failures as usize).min(2)];
                } else {
                    keep.stopped = true;
                }
                // What it wrote to its state file mid-turn, before the next
                // start writes the file afresh from the last saved version.
                seqs.extend(self.save_role_turn(&pane_id)?);
                if failures >= MAX_FAILED_STARTS {
                    let why = format!(
                        "its agent exited within {} s of starting, {failures} times in a row",
                        START_GRACE_MS / 1000,
                    );
                    seqs.extend(self.keep_gave_up(role, &why)?);
                }
                return Ok(None);
            }
            if now < keep.next_try {
                return Ok(None);
            }
            let reason = if keep.exited {
                ROLE_WAKE_RESTARTED
            } else {
                ROLE_WAKE_STARTED
            };
            // Every Claude account at its limit: it waits for a reset
            // instead of failing its starts (`account_switch`).
            let run_id = crate::role_panes::role_run_id(&role.workspace_id, &role.id);
            if self.start_held(&run_id) {
                return Ok(None);
            }
            return Ok(Some(Due::Start(reason)));
        };
        if keep.agent.as_ref() != Some(&agent) {
            // Woken by a message or the user, or before it was watched.
            keep.started = role
                .last_wake
                .as_ref()
                .filter(|wake| wake.agent_id == agent.0)
                .and_then(|wake| wake.at.parse().ok())
                .unwrap_or(now);
            keep.agent = Some(agent.clone());
            keep.turns = 0;
            keep.tokens = None;
            keep.exited = false;
            keep.wake_anyway = false;
        }
        if now.saturating_sub(keep.started) >= START_GRACE_MS {
            keep.failures = 0;
        }
        let started = keep.started;
        let reason = if keep
            .tokens
            .is_some_and(|tokens| tokens >= role.refresh_tokens)
        {
            ROLE_WAKE_SIZE_REFRESH
        } else if keep.turns >= role.refresh_turns {
            ROLE_WAKE_TURN_REFRESH
        } else if self.role_account_out(role, &pane_id)? {
            ROLE_WAKE_ACCOUNT_REFRESH
        } else {
            let offset = self.role_tz_offset();
            let (_, minute) = crate::role_duties::local_day(now, offset);
            let Some(at) = crate::role_duties::minute_of(&role.refresh_at) else {
                return Ok(None);
            };
            if minute < at {
                return Ok(None);
            }
            // Today's refresh time passed: due when it started before.
            let refresh_ms = now.saturating_sub(u64::from(minute - at) * 60_000 + now % 60_000);
            if started >= refresh_ms {
                return Ok(None);
            }
            ROLE_WAKE_DAILY_REFRESH
        };
        if waking || !self.keep_idle(&pane_id, &agent, now)? {
            return Ok(None);
        }
        Ok(Some(Due::Refresh(reason)))
    }

    /// Whether `agent` sits idle at its empty input box: nothing typed,
    /// held, queued or owed, no turn running, no output for a moment.
    fn keep_idle(&mut self, pane: &PaneId, agent: &AgentId, now: u64) -> Result<bool, DaemonError> {
        if self.pane_busy(pane)? || self.screen_busy(agent) || self.input_hold(agent).is_some() {
            return Ok(false);
        }
        let output = self.last_output(agent).unwrap_or(0);
        Ok(now.saturating_sub(output) >= self.wake_tuning.ready_quiet_ms)
    }

    /// Start or refresh `role`'s pane for `due`, within its wake budget.
    fn keep_act(&mut self, role: &Role, due: Due, now: u64) -> Result<Vec<u64>, DaemonError> {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        let (today, wakes) = self.role_wakes_today(role);
        if wakes >= role.budget_wakes {
            let keep = self
                .sleep
                .roles
                .keep
                .panes
                .entry(pane_id.0.clone())
                .or_default();
            if keep.budget_out.as_deref() == Some(today.as_str()) {
                return Ok(Vec::new());
            }
            keep.budget_out = Some(today);
            let what = match due {
                Due::Start(_) => "does not restart it",
                Due::Refresh(_) => "skipped its refresh (it stays as it is)",
            };
            tracing::info!(role = %role.id, wakes, "keep-awake role out of wakes for today");
            let label = format!(
                "{} used all {} wakes of today, so Sambl {what} until tomorrow or until you wake it (sambl pane wake {}), or raise its budget (sambl role edit --budget-wakes <n>).",
                role.name, role.budget_wakes, pane_id.0
            );
            return self.keep_item(role, label);
        }
        if let Some(keep) = self.sleep.roles.keep.panes.get_mut(&pane_id.0) {
            keep.budget_out = None;
        }
        // The old conversation's last exchanges first: read off the lock.
        let Some(recent) = self.carried_chat(&pane_id, now)? else {
            return Ok(Vec::new());
        };
        let mut seqs = Vec::new();
        let reason = match due {
            Due::Start(reason) => reason,
            Due::Refresh(reason) => {
                let keep = self.sleep.roles.keep.panes.get(&pane_id.0);
                let (turns, tokens) = keep.map_or((0, None), |keep| (keep.turns, keep.tokens));
                tracing::info!(role = %role.id, reason, turns, ?tokens, "refreshing a keep-awake role pane");
                seqs.extend(self.save_role_turn(&pane_id)?);
                seqs.extend(self.sleep_pane(&pane_id, SleepReason::Idle)?);
                reason
            }
        };
        match self.wake_role_with(role, false, Some(reason), recent.as_deref()) {
            Ok(woken) => seqs.extend(woken),
            Err(error) => {
                tracing::warn!(%error, role = %role.id, "keep-awake role did not start");
                let keep = self
                    .sleep
                    .roles
                    .keep
                    .panes
                    .entry(pane_id.0.clone())
                    .or_default();
                keep.failures += 1;
                keep.next_try = now + BACKOFF_MS[(keep.failures as usize).min(2)];
                if keep.failures >= MAX_FAILED_STARTS {
                    keep.stopped = true;
                    seqs.extend(self.keep_gave_up(role, &error.to_string())?);
                }
                return Ok(seqs);
            }
        }
        if let Some(agent) = self.pane_agent(&pane_id)? {
            let keep = self.sleep.roles.keep.panes.entry(pane_id.0).or_default();
            keep.agent = Some(agent);
            keep.started = now;
            keep.turns = 0;
            keep.tokens = None;
            keep.exited = false;
            keep.wake_anyway = false;
            keep.recent = None;
            keep.asked = None;
        }
        Ok(seqs)
    }

    /// The last exchanges with the user of the conversation `pane_id` had
    /// before, for the brief of the one that replaces it: `Some(text)`
    /// once read (`text` is `None` when there were none, or no earlier
    /// conversation), `None` while its read is owed: the read is asked for
    /// here and run by the wake pump thread without the daemon lock
    /// ([`Self::take_chat_reads`]). A read that never comes back is given
    /// up after [`READ_WAIT_MS`].
    fn carried_chat(
        &mut self,
        pane_id: &PaneId,
        now: u64,
    ) -> Result<Option<Option<String>>, DaemonError> {
        let Some(source) = self.old_conversation(pane_id)? else {
            return Ok(Some(None));
        };
        let key = source.key();
        let keep = self
            .sleep
            .roles
            .keep
            .panes
            .entry(pane_id.0.clone())
            .or_default();
        if let Some(recent) = keep
            .recent
            .as_ref()
            .filter(|recent| recent.key == key && now.saturating_sub(recent.at) <= READ_FRESH_MS)
        {
            return Ok(Some(recent.text.clone()));
        }
        if let Some((asked, at)) = &keep.asked {
            if *asked == key {
                if now.saturating_sub(*at) < READ_WAIT_MS {
                    return Ok(None);
                }
                tracing::warn!(pane = %pane_id.0, "the old conversation was not read in time: replaced without it");
                keep.asked = None;
                self.sleep.roles.keep.reads.remove(&pane_id.0);
                return Ok(Some(None));
            }
        }
        keep.asked = Some((key.clone(), now));
        self.sleep.roles.keep.reads.insert(
            pane_id.0.clone(),
            ChatRead {
                pane: pane_id.0.clone(),
                key,
                source,
            },
        );
        Ok(None)
    }

    /// Where the conversation `pane_id` had before is written: its Claude
    /// Code session (from its restart profile) or its omp session folder.
    /// `None` for a pane that never ran.
    fn old_conversation(&self, pane_id: &PaneId) -> Result<Option<ChatSource>, DaemonError> {
        let Some(restart) = self.journal.pane(pane_id)?.and_then(|pane| pane.restart) else {
            return Ok(None);
        };
        if Self::omp_binary(&restart.profile.binary) {
            return Ok(self
                .pane_session_dir(pane_id)?
                .map(|dir| ChatSource::Omp { dir }));
        }
        // Its account's folder: the only one its transcript is in.
        let Some(config) = self.claude_folder_of(&restart.profile) else {
            return Ok(None);
        };
        let Some(native) = restart.profile.native_session else {
            return Ok(None);
        };
        if native.provider != sambl_harness_claude::PROVIDER {
            return Ok(None);
        }
        let path = self.sleep.transcripts.get(&native.value).cloned();
        Ok(Some(ChatSource::Claude {
            config,
            session: native.value,
            path,
        }))
    }

    /// The reads of old conversations owed, to run without the daemon lock
    /// (the wake pump thread, `http::serve_on_shared`).
    pub(crate) fn take_chat_reads(&mut self) -> Vec<ChatRead> {
        self.sleep
            .roles
            .keep
            .reads
            .drain()
            .map(|(_, read)| read)
            .collect()
    }

    /// The results of [`Self::take_chat_reads`]' reads: the next look
    /// replaces the pane with them.
    pub(crate) fn apply_chat_reads(&mut self, done: Vec<ChatReadDone>) {
        let now = self.now();
        for done in done {
            let keep = self.sleep.roles.keep.panes.entry(done.pane).or_default();
            if keep.asked.as_ref().is_some_and(|(key, _)| *key == done.key) {
                keep.asked = None;
            }
            keep.recent = Some(Recent {
                key: done.key,
                text: done.text,
                at: now,
            });
        }
    }

    /// Run the owed reads in place, as the wake pump thread does: for
    /// tests, which drive `pump_wakes` themselves. Whether any ran.
    #[cfg(test)]
    pub(crate) fn run_chat_reads(&mut self) -> bool {
        let done: Vec<_> = self
            .take_chat_reads()
            .into_iter()
            .map(ChatRead::run)
            .collect();
        let ran = !done.is_empty();
        self.apply_chat_reads(done);
        ran
    }

    /// Raise `role-wake-failed` for a keep-awake role that stopped
    /// retrying; waiting messages go to the user as for any role.
    fn keep_gave_up(&mut self, role: &Role, why: &str) -> Result<Vec<u64>, DaemonError> {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        tracing::warn!(role = %role.id, why, "keep-awake role stopped retrying");
        let mut seqs = if self.has_pending_for(&pane_id)? {
            self.escalate_unstartable_role(role, why)?
        } else {
            Vec::new()
        };
        let label = format!(
            "{} could not start {MAX_FAILED_STARTS} times in a row: {why}. Sambl stopped restarting it until you wake it (sambl pane wake {}) or edit the role.",
            role.name, pane_id.0
        );
        seqs.extend(self.keep_item(role, label)?);
        Ok(seqs)
    }

    fn keep_item(&mut self, role: &Role, label: String) -> Result<Vec<u64>, DaemonError> {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        let item = AttentionItem {
            id: format!("role-wake-failed:{}", pane_id.0),
            label,
            pane_id: Some(pane_id),
            kind: Some(ATTENTION_ROLE_WAKE_FAILED.into()),
            ..Default::default()
        };
        Ok(vec![self
            .journal
            .append(&Event::AttentionUpserted { item })?])
    }
}
