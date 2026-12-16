//! Moving a pane's Claude conversation to another account
//! (docs/investigations/2026-12-multi-account.md, section 3 and build
//! stage 5; the user's dec-470561: agents keep working after a switch).
//!
//! `--resume` finds a session only in its own config folder, but it also
//! takes a transcript's absolute path, and with `--fork-session` continues
//! that conversation as a new session in the launch's folder. So a move
//! relaunches the pane's agent on the new account as
//! `--session-id <new> --fork-session --resume <old .jsonl>`: the old
//! transcript stays untouched in the old account's folder, the new session
//! is recorded on the pane (`AgentProfile::claude_account`,
//! `native_session`, and `claude_fork_from` until the new session has a
//! transcript of its own, so a restart in between forks again), and
//! transcript lookups, usage and recovery follow that record.
//!
//! A move happens only at a safe point, never mid-turn:
//! - an idle pane (its turn ended, a turn cut off by a usage limit too)
//!   moves at once, a few seconds after its turn end;
//! - a busy pane's move waits (`Pane.account_move`) until its turn ends;
//! - a sleeping pane's move waits for its wake, which resumes it on the
//!   new account instead of the old one.
//!
//! The pane stays the same pane (same id, role, attempt and queued
//! messages), relaunched like a wake; `PaneAccountMoved` records it. Then
//! it gets one short message to continue where it stopped.

use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// A turn end this recent may still be finishing (its Stop hook runs inside
/// the turn): the move waits until it is this old (daemon clock ms).
pub(crate) const MOVE_SETTLE_MS: u64 = 3_000;

/// A move that failed is tried again after this long (daemon clock ms).
const RETRY_MS: u64 = 60_000;

/// Message type of the note a moved pane gets.
pub(crate) const ACCOUNT_MOVED_MESSAGE: &str = "account_moved";

#[derive(Default)]
pub(crate) struct AccountMoveState {
    /// Panes with a move waiting, read from the journal once after open
    /// and kept in step from then on.
    panes: Option<HashSet<String>>,
    /// By pane id: when its last move failed (daemon clock ms).
    failed: HashMap<String, u64>,
}

/// The resume argv of a session carried over from another account that has
/// no transcript of its own yet: fork its old transcript again. `None`
/// when there is none to fork (nothing to lose: it starts fresh), the old
/// file is gone, or the session was claimed already.
pub(crate) fn fork_argv(profile: &AgentProfile, used: &mut HashSet<String>) -> Option<Vec<String>> {
    let native = profile.native_session.as_ref()?;
    let from = profile.claude_fork_from.as_deref()?;
    if !sambl_harness_claude::fork_source_ok(from) || !std::path::Path::new(from).is_file() {
        return None;
    }
    if !used.insert(format!("{}:{}", native.provider, native.value)) {
        return None;
    }
    Some(sambl_harness_claude::launch_argv(
        sambl_harness_claude::Session::Fork {
            id: &native.value,
            from,
        },
        false,
    ))
}

impl Daemon {
    fn pending_account_moves(&mut self) -> Result<&mut HashSet<String>, DaemonError> {
        if self.account_moves.panes.is_none() {
            let panes = self
                .journal
                .panes()?
                .into_iter()
                .filter(|pane| pane.account_move.is_some())
                .map(|pane| pane.id.0)
                .collect();
            self.account_moves.panes = Some(panes);
        }
        Ok(self.account_moves.panes.get_or_insert_with(HashSet::new))
    }

    /// Whether `pane_id`'s move waits only for its next safe point: its
    /// messages stay queued until the relaunched agent is ready. One typed
    /// into the agent it leaves starts another turn on the old account, and
    /// at a usage limit every such turn ends refused, so the pane never
    /// settled long enough to move (seen in the real two-account check,
    /// 2026-12-15).
    pub(crate) fn account_move_holds_messages(
        &mut self,
        pane_id: &PaneId,
    ) -> Result<bool, DaemonError> {
        if !self.pending_account_moves()?.contains(&pane_id.0) {
            return Ok(false);
        }
        Ok(self
            .journal
            .pane(pane_id)?
            .and_then(|pane| pane.account_move)
            .is_some_and(|pending| pending.waits.is_none()))
    }

    /// The transcript the conversation of `profile` is in now: its own in
    /// its account's folder, else the one it was carried over from and has
    /// not written past yet. `None`: it has no conversation to carry.
    pub(crate) fn conversation_file(&self, profile: &AgentProfile) -> Option<PathBuf> {
        let native = profile
            .native_session
            .as_ref()
            .filter(|native| native.provider == sambl_harness_claude::PROVIDER)?;
        let own = self
            .claude_folder_of(profile)
            .and_then(|dir| sambl_harness_claude::transcript_path(&dir, &native.value));
        own.or_else(|| {
            profile
                .claude_fork_from
                .as_deref()
                .filter(|from| sambl_harness_claude::fork_source_ok(from))
                .map(PathBuf::from)
                .filter(|from| from.is_file())
        })
    }

    /// `profile` moved to account `to`: a new session there, carried over
    /// from its conversation's transcript. `Err` says why it cannot move.
    pub(crate) fn moved_profile(
        &self,
        profile: &AgentProfile,
        to: &ClaudeAccountRef,
    ) -> Result<AgentProfile, String> {
        let from = self.conversation_file(profile).ok_or(
            "it has no Claude conversation yet (nothing to carry over); it starts on its plan's account when it starts fresh",
        )?;
        let mut moved = profile.clone();
        moved.claude_account = Some(to.clone());
        moved.native_session = Some(NativeSessionRef {
            version: 1,
            provider: sambl_harness_claude::PROVIDER.into(),
            value: sambl_harness_claude::new_session_id(),
        });
        moved.claude_fork_from = Some(from.to_string_lossy().into_owned());
        Ok(moved)
    }

    /// The account `profile` runs under (the default one for older panes).
    fn account_of(profile: &AgentProfile) -> ClaudeAccountRef {
        profile
            .claude_account
            .clone()
            .unwrap_or_else(ClaudeAccountRef::main)
    }

    /// `PaneMoveAccount`: move `pane_id`'s conversation to `account_id` now
    /// when the pane is idle, else at the end of its turn or at its wake.
    pub(crate) fn request_account_move(
        &mut self,
        pane_id: &PaneId,
        account_id: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let pane = self.pane(pane_id)?;
        let profile = pane
            .restart
            .as_ref()
            .map(|restart| restart.profile.clone())
            .ok_or_else(|| {
                DaemonError::Rejected(format!("pane {} has no launch record", pane_id.0))
            })?;
        if AgentCli::from_binary(&profile.binary) != Some(AgentCli::Claude) {
            return Err(DaemonError::Rejected(format!(
                "pane {} is not a Claude Code pane",
                pane_id.0
            )));
        }
        if self.role_of_pane(pane_id).is_some() {
            return Err(DaemonError::Rejected(format!(
                "pane {} is a standing role: it starts a new conversation on its workspace's account at its next refresh",
                pane_id.0
            )));
        }
        let account_id = account_id.trim();
        let registry = self.journal.global_settings()?.claude_account_registry();
        let Some(account) = registry.iter().find(|account| account.id == account_id) else {
            return Err(DaemonError::Rejected(format!(
                "unknown Claude account {account_id}: one of {} (sambl claude-account list)",
                registry
                    .iter()
                    .map(|account| account.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        };
        let to = account.reference();
        let current = Self::account_of(&profile);
        if current == to {
            // Its own account: a waiting move is called off.
            if pane.account_move.is_none() {
                return Err(DaemonError::Rejected(format!(
                    "pane {} is on Claude account {account_id} already",
                    pane_id.0
                )));
            }
            tracing::info!(pane = %pane_id.0, "account move called off");
            return self.set_account_move(pane_id, None);
        }
        if !account.enabled {
            return Err(DaemonError::Rejected(format!(
                "Claude account {account_id} is disabled: enable it first (sambl claude-account enable {account_id})"
            )));
        }
        let rooms = self.account_rooms()?;
        if let Some(reason) = self.move_target_blocked(&to, &rooms) {
            return Err(DaemonError::Rejected(reason));
        }
        if let Err(reason) = self.moved_profile(&profile, &to) {
            return Err(DaemonError::Rejected(format!(
                "pane {} cannot move: {reason}",
                pane_id.0
            )));
        }
        let mut seqs = self.set_account_move(
            pane_id,
            Some(PaneAccountMove {
                to,
                at: self.now().to_string(),
                auto: false,
                waits: None,
            }),
        )?;
        self.account_moves.failed.remove(&pane_id.0);
        if self.pane_at_safe_point(pane_id)? {
            match self.move_live_pane(pane_id) {
                Ok(moved) => seqs.extend(moved),
                Err(error) => {
                    // Asked now and refused now: nothing is left waiting.
                    self.set_account_move(pane_id, None)?;
                    return Err(error);
                }
            }
        } else {
            tracing::info!(pane = %pane_id.0, account = %account_id, "account move waits for the pane's turn end or wake");
        }
        Ok(seqs)
    }

    pub(crate) fn set_account_move(
        &mut self,
        pane_id: &PaneId,
        pending: Option<PaneAccountMove>,
    ) -> Result<Vec<u64>, DaemonError> {
        let waiting = pending.is_some();
        let seq = self.journal.append(&Event::PaneAccountMoveChanged {
            pane_id: pane_id.clone(),
            pending,
        })?;
        let panes = self.pending_account_moves()?;
        if waiting {
            panes.insert(pane_id.0.clone());
        } else {
            panes.remove(&pane_id.0);
        }
        Ok(vec![seq])
    }

    /// Whether `pane_id` has a live agent between turns: its turn ended
    /// (or a resumed agent went idle) at least [`MOVE_SETTLE_MS`] ago, and
    /// nothing is being typed into it or waking it.
    fn pane_at_safe_point(&mut self, pane_id: &PaneId) -> Result<bool, DaemonError> {
        let Some(agent) = self.pane_agent(pane_id)? else {
            return Ok(false);
        };
        if self.live_pty(&agent).is_none()
            || self.activity_of(&agent) != Some(crate::activity::Activity::Waiting)
            || self.sleep.waking.contains_key(&pane_id.0)
            || self.sleep.notices.contains_key(&pane_id.0)
            || self.sleep.confirm.contains_key(&pane_id.0)
        {
            return Ok(false);
        }
        let now = self.now();
        Ok(self
            .sleep
            .turn_ends
            .get(&agent.0)
            .is_none_or(|ended| now.saturating_sub(*ended) >= MOVE_SETTLE_MS))
    }

    /// Move each waiting pane whose agent is between turns now. Sleeping
    /// panes move at their wake. Cheap with nothing waiting; called on
    /// every wake pump.
    pub(crate) fn pump_account_moves(&mut self) -> Result<Vec<u64>, DaemonError> {
        if self.pending_account_moves()?.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.now();
        let waiting: Vec<String> = self.pending_account_moves()?.iter().cloned().collect();
        let mut seqs = Vec::new();
        for key in waiting {
            if self
                .account_moves
                .failed
                .get(&key)
                .is_some_and(|at| now.saturating_sub(*at) < RETRY_MS)
            {
                continue;
            }
            let pane_id = PaneId(key.clone());
            let Some(pane) = self.journal.pane(&pane_id)? else {
                self.pending_account_moves()?.remove(&key);
                continue;
            };
            if pane.account_move.is_none() {
                self.pending_account_moves()?.remove(&key);
                continue;
            }
            if pane.sleeping.is_some() || !self.pane_at_safe_point(&pane_id)? {
                continue;
            }
            // An automatic move goes where there is room now (or is called
            // off); one the user asked for waits while its account cannot
            // take it (`account_switch`).
            let rooms = self.account_rooms()?;
            let mut pane = pane;
            if pane
                .account_move
                .as_ref()
                .is_some_and(|pending| pending.auto)
            {
                let (pending, settled) = self.settle_auto_move(&pane, &rooms)?;
                seqs.extend(settled);
                let Some(pending) = pending else {
                    continue;
                };
                pane.account_move = Some(pending);
            }
            let to = pane
                .account_move
                .as_ref()
                .map(|pending| pending.to.clone())
                .unwrap_or_else(ClaudeAccountRef::main);
            if let Some(why) = self.move_target_blocked(&to, &rooms) {
                tracing::info!(pane = %key, account = %to.id, %why, "account move waits for its account");
                seqs.extend(self.note_move_waits(&pane, Some(why))?);
                self.account_moves.failed.insert(key, now);
                continue;
            }
            match self.move_live_pane(&pane_id) {
                Ok(moved) => seqs.extend(moved),
                Err(error) => {
                    tracing::warn!(pane = %key, %error, "account move failed; trying again later");
                    self.account_moves.failed.insert(key, now);
                }
            }
        }
        Ok(seqs)
    }

    /// Move live, idle `pane_id` to the account its move waits for: stop
    /// its agent and relaunch it there, forked from its conversation.
    /// When the new launch fails, it resumes on its old account and the
    /// move keeps waiting.
    fn move_live_pane(&mut self, pane_id: &PaneId) -> Result<Vec<u64>, DaemonError> {
        let pane = self.pane(pane_id)?;
        let Some(pending) = pane.account_move.clone() else {
            return Ok(Vec::new());
        };
        let Some(restart) = pane.restart.clone() else {
            return Err(DaemonError::Rejected(format!(
                "pane {} has no launch record",
                pane_id.0
            )));
        };
        let from = restart.profile.clone();
        let moved = match self.moved_profile(&from, &pending.to) {
            Ok(moved) => moved,
            Err(reason) => {
                // It never can: the move is called off.
                tracing::warn!(pane = %pane_id.0, %reason, "account move called off");
                return self.set_account_move(pane_id, None);
            }
        };
        if let Some(reason) = self.claude_launch_blocked(Some(&pending.to)) {
            return Err(DaemonError::Rejected(reason));
        }
        let attempt = self.active_worker_pane(&pane)?;
        let mut seqs = self.stop_pane_agents(pane_id)?;
        self.forget_pane(pane_id);
        match self.relaunch_on(&pane, &restart, moved.clone(), attempt.clone()) {
            Ok(spawned) => {
                seqs.extend(spawned);
                seqs.extend(self.account_moved(&pane, &from, &moved)?);
                Ok(seqs)
            }
            Err(error) => {
                tracing::warn!(pane = %pane_id.0, %error, "launch on the new account failed; resuming on the old one");
                if let Err(back) = self.relaunch_on(&pane, &restart, from, attempt) {
                    tracing::warn!(pane = %pane_id.0, error = %back, "resume on the old account failed too");
                }
                Err(error)
            }
        }
    }

    /// Stop every agent of `pane_id` (the pane stays), recording their
    /// exits.
    fn stop_pane_agents(&mut self, pane_id: &PaneId) -> Result<Vec<u64>, DaemonError> {
        let agents: Vec<AgentId> = self
            .journal
            .agents()?
            .into_iter()
            .filter(|agent| agent.pane_id == *pane_id)
            .map(|agent| agent.id)
            .collect();
        let mut seqs = Vec::new();
        for agent_id in agents {
            let code = match self.ptys.remove(&agent_id.0) {
                Some(pty) => {
                    self.rings.remove(&agent_id.0);
                    self.stop_tree(&agent_id, &pty)
                }
                None => 999,
            };
            seqs.push(
                self.journal
                    .append(&Event::AgentExited { agent_id, code })?,
            );
        }
        Ok(seqs)
    }

    /// Launch `profile` into `pane` as a resume (of its own session, or a
    /// fork of the transcript it was carried over from), for the worker
    /// of `attempt` when set. It is ready once its input box shows, like a
    /// woken pane: queued messages wait until then.
    fn relaunch_on(
        &mut self,
        pane: &Pane,
        restart: &PaneRestart,
        profile: AgentProfile,
        attempt: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let argv = self
            .recovery_argv(&pane.id, &restart.cwd, &profile, &mut HashSet::new())?
            .ok_or_else(|| {
                DaemonError::Rejected(format!("pane {} has no conversation to resume", pane.id.0))
            })?;
        let seq = self.spawn_session(
            pane.run_id.clone(),
            pane.id.clone(),
            pane.title.clone(),
            profile.clone(),
            profile.binary.clone(),
            argv,
            restart.cwd.clone(),
            restart.cols,
            restart.rows,
            true,
            attempt.clone(),
        )?;
        if let Some(agent_id) = self.pane_agent(&pane.id)? {
            let now = self.now();
            if let Some(attempt) = attempt {
                self.sleep
                    .resumed_workers
                    .insert(agent_id.0.clone(), attempt);
            }
            self.sleep.waking.insert(
                pane.id.0.clone(),
                crate::sleep::Waking {
                    agent_id,
                    started: now,
                    box_since: None,
                },
            );
        }
        Ok(vec![seq])
    }

    /// `pane` (as it was before) now runs `to` (just launched): record the
    /// move, drop the old account's usage limit from the pane and tell the
    /// agent to go on.
    pub(crate) fn account_moved(
        &mut self,
        pane: &Pane,
        from: &AgentProfile,
        to: &AgentProfile,
    ) -> Result<Vec<u64>, DaemonError> {
        let from_account = Self::account_of(from);
        let to_account = Self::account_of(to);
        let session = |profile: &AgentProfile| {
            profile
                .native_session
                .as_ref()
                .map(|native| native.value.clone())
                .unwrap_or_default()
        };
        let mut seqs = vec![self.journal.append(&Event::PaneAccountMoved {
            pane_id: pane.id.clone(),
            from: from_account.clone(),
            to: to_account.clone(),
            from_session: session(from),
            to_session: session(to),
            at: self.now().to_string(),
        })?];
        self.pending_account_moves()?.remove(&pane.id.0);
        self.account_moves.failed.remove(&pane.id.0);
        tracing::info!(pane = %pane.id.0, from = %from_account.id, to = %to_account.id, session = %session(to), "pane moved to another Claude account");
        if pane
            .account_move
            .as_ref()
            .is_some_and(|pending| pending.auto)
        {
            seqs.extend(self.note_switched_move(pane, &from_account, &to_account)?);
        }
        let limited = pane.usage_limit.is_some();
        seqs.extend(self.clear_usage_limit(&pane.id, "moved to another Claude account")?);
        let Some(agent) = self.pane_agent(&pane.id)? else {
            return Ok(seqs);
        };
        let global = self.journal.global_settings()?;
        let from_label = crate::claude_accounts::account_label(&global, &from_account);
        let to_label = crate::claude_accounts::account_label(&global, &to_account);
        let body = account_moved_text(&from_label, &to_label, limited);
        let attempt = match self.active_worker_pane(pane)? {
            Some(id) => self.journal.attempt(&id)?,
            None => None,
        };
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: pane.run_id.clone(),
            from: "daemon".into(),
            to: agent.0,
            message_type: ACCOUNT_MOVED_MESSAGE.into(),
            subject: format!("Moved to Claude account {to_label}"),
            body,
            stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
            attempt_id: attempt.map(|attempt| attempt.id),
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        seqs.push(self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?);
        seqs.extend(self.deliver_message(&message));
        Ok(seqs)
    }

    /// For a wake of `pane`: the profile it resumes with when a move waits
    /// for that wake (`Ok(None)`: none waits). `Err`: the move can never
    /// happen (no conversation to carry), so the wake goes on where it is.
    pub(crate) fn wake_move(
        &self,
        pane: &Pane,
        profile: &AgentProfile,
    ) -> Result<Option<AgentProfile>, String> {
        let Some(pending) = &pane.account_move else {
            return Ok(None);
        };
        if Self::account_of(profile) == pending.to {
            return Ok(None);
        }
        self.moved_profile(profile, &pending.to).map(Some)
    }

    /// A wake of `pane` resumed `launched` (from `before`): when that was
    /// the move it waited for, record it; a move that could not happen is
    /// called off.
    pub(crate) fn after_wake_move(
        &mut self,
        pane: &Pane,
        before: &AgentProfile,
        launched: &AgentProfile,
    ) -> Result<Vec<u64>, DaemonError> {
        if pane.account_move.is_none() {
            return Ok(Vec::new());
        }
        if Self::account_of(before) != Self::account_of(launched) {
            return self.account_moved(pane, before, launched);
        }
        tracing::warn!(pane = %pane.id.0, "account move called off at wake: a fresh start or nothing to carry over");
        self.set_account_move(&pane.id, None)
    }
}

/// The note a moved pane gets, so it goes on where it stopped.
pub(crate) fn account_moved_text(from: &str, to: &str, limited: bool) -> String {
    let mut text = format!(
        "Sambl moved this conversation from Claude account {from} to {to}: same conversation, new session."
    );
    if limited {
        text.push_str(&format!(
            " Your last turn was cut off by {from}'s usage limit: continue the interrupted task where you stopped."
        ));
    } else {
        text.push_str(
            " Continue where you stopped; if you were waiting for a reply or a brief, keep waiting.",
        );
    }
    text
}

#[cfg(test)]
#[path = "account_move_tests.rs"]
mod tests;
