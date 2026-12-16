//! Claude usage limits panes hit (docs/daemon-ops.md, "Usage limits").
//!
//! A Claude Code turn refused for the account's usage limit fires the
//! `StopFailure` hook instead of `Stop` (error `rate_limit`), which runs
//! `sambl agent waiting --event limit` with the window and reset it read
//! (`sambl_harness_claude::limit`). The daemon then:
//!
//! - records the hit on the pane (`PaneUsageLimitChanged`,
//!   `Pane.usage_limit`), so it survives a restart and a relaunch into the
//!   same pane;
//! - raises one `usage-limit` attention item per hit, "Claude usage limit
//!   hit (<window>) · resets <local time>". Another report of the same hit
//!   (the pane prompted again before the reset) raises nothing new;
//! - holds the stall watch's nudges for the pane until the reset (an
//!   unknown reset: until the pane works again), since it cannot answer.
//!
//! New Claude work and the pane itself go to another account with room
//! (`account_switch`). The hit clears, with its item, when its reset passes
//! ([`Daemon::check_usage_limits`]), it no longer holds (`usage::hit_holds`,
//! `account_switch`), the pane moves to another account, or the pane works
//! again: a turn that ends normally (`Stop`), or a worker command or message
//! from its agent. Typed input does not count: the turn it starts may hit
//! the same limit.
//!
//! Resets are wall-clock instants (Anthropic's), so they are compared with
//! the daemon clock's reading, not an awake-time span (docs/suspend-timers.md).

use crate::{Daemon, DaemonError};
use sambl_harness_claude::limit;
use sambl_wire::*;
use std::collections::HashMap;

/// How often hits are checked for a passed reset (daemon clock ms).
const CHECK_MS: u64 = 15_000;

#[derive(Default)]
pub(crate) struct UsageLimitState {
    /// Limited panes by pane id, read from the journal once after open and
    /// kept in step from then on.
    panes: Option<HashMap<String, UsageLimit>>,
    last_check: Option<u64>,
}

/// A hit's reset as epoch ms, when known.
fn resets_at(limit: &UsageLimit) -> Option<u64> {
    limit.resets_at.as_deref().and_then(|at| at.parse().ok())
}

/// The attention label of a hit: its window as Claude Code names it and
/// its reset in local time (`5pm`, `Dec 14, 8am`).
pub(crate) fn usage_limit_label(limit: &UsageLimit, now_ms: u64, offset_minutes: i32) -> String {
    let mut label = "Claude usage limit hit".to_string();
    if let Some(name) = limit::window_name(&limit.window) {
        label.push_str(&format!(" ({name})"));
    }
    match resets_at(limit) {
        Some(at) => label.push_str(&format!(
            " · resets {}",
            limit::format_reset(at, now_ms, offset_minutes)
        )),
        None => label.push_str(" · reset time unknown"),
    }
    label
}

impl Daemon {
    fn load_usage_limits(&mut self) -> Result<&mut HashMap<String, UsageLimit>, DaemonError> {
        if self.usage_limits.panes.is_none() {
            let panes = self
                .journal
                .panes()?
                .into_iter()
                .filter_map(|pane| Some((pane.id.0, pane.usage_limit?)))
                .collect();
            self.usage_limits.panes = Some(panes);
        }
        Ok(self.usage_limits.panes.get_or_insert_with(HashMap::new))
    }

    /// `pane_id`'s agent hit a usage limit (`AgentWaiting` event "limit").
    /// A new hit is journaled on the pane and raises its attention item;
    /// the same hit again (same window and reset) does nothing.
    pub(crate) fn note_usage_limit(
        &mut self,
        agent: &AgentId,
        pane_id: &PaneId,
        mut limit: UsageLimit,
    ) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        // A reset already behind us (a clock off, a stale line) says
        // nothing about when this one ends.
        if resets_at(&limit).is_some_and(|at| at <= now) {
            limit.resets_at = None;
        }
        let same = self
            .load_usage_limits()?
            .get(&pane_id.0)
            .is_some_and(|known| {
                known.window == limit.window && known.resets_at == limit.resets_at
            });
        if same {
            return Ok(Vec::new());
        }
        limit.at = now.to_string();
        let pane = self.pane(pane_id)?;
        let attempt = match self.active_worker_pane(&pane)? {
            Some(id) => self.journal.attempt(&id)?,
            None => None,
        };
        let offset = self.role_tz_offset();
        let label = usage_limit_label(&limit, now, offset);
        tracing::warn!(agent = %agent.0, pane = %pane_id.0, window = %limit.window, resets_at = ?limit.resets_at, "agent hit a Claude usage limit");
        let mut seqs = vec![self.journal.append(&Event::PaneUsageLimitChanged {
            pane_id: pane_id.clone(),
            limit: Some(limit.clone()),
        })?];
        // Its account stays hit after the pane moves (`account_switch`).
        self.note_account_hit(pane_id, &limit)?;
        self.load_usage_limits()?.insert(pane_id.0.clone(), limit);
        seqs.push(self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: usage_limit_attention_id(pane_id),
                label,
                run_id: Some(pane.run_id.clone()),
                kind: Some(ATTENTION_USAGE_LIMIT.into()),
                stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
                attempt_id: attempt.map(|attempt| attempt.id),
                agent_id: Some(agent.clone()),
                pane_id: Some(pane_id.clone()),
                ..AttentionItem::default()
            },
        })?);
        Ok(seqs)
    }

    /// The hit on `pane_id` is over (`why`, for the log): the pane record
    /// and the attention item go.
    pub(crate) fn clear_usage_limit(
        &mut self,
        pane_id: &PaneId,
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        if self.load_usage_limits()?.remove(&pane_id.0).is_none() {
            return Ok(Vec::new());
        }
        tracing::info!(pane = %pane_id.0, why, "Claude usage limit over");
        Ok(vec![
            self.journal.append(&Event::PaneUsageLimitChanged {
                pane_id: pane_id.clone(),
                limit: None,
            })?,
            self.journal.append(&Event::AttentionCleared {
                id: usage_limit_attention_id(pane_id),
            })?,
        ])
    }

    /// `agent` works again (a normal turn end, a worker command, a message
    /// it sent): its pane's hit is over.
    pub(crate) fn usage_limit_worked(
        &mut self,
        agent: &AgentId,
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        if self.load_usage_limits()?.is_empty() {
            return Ok(Vec::new());
        }
        match self.live_agent_pane(agent)? {
            Some(pane_id) => self.clear_usage_limit(&pane_id, why),
            None => Ok(Vec::new()),
        }
    }

    /// Whether `agent`'s pane is at a usage limit now: hit, and its reset
    /// (when known) still ahead.
    pub(crate) fn usage_limited(&mut self, agent: &AgentId) -> Result<bool, DaemonError> {
        if self.load_usage_limits()?.is_empty() {
            return Ok(false);
        }
        let Some(pane_id) = self.live_agent_pane(agent)? else {
            return Ok(false);
        };
        let now = self.now();
        Ok(self
            .load_usage_limits()?
            .get(&pane_id.0)
            .is_some_and(|limit| resets_at(limit).is_none_or(|at| now < at)))
    }

    /// Clear hits whose reset has passed, at most every [`CHECK_MS`].
    pub(crate) fn check_usage_limits(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        if self
            .usage_limits
            .last_check
            .is_some_and(|last| now.saturating_sub(last) < CHECK_MS)
        {
            return Ok(Vec::new());
        }
        self.usage_limits.last_check = Some(now);
        let passed: Vec<PaneId> = self
            .load_usage_limits()?
            .iter()
            .filter(|(_, limit)| resets_at(limit).is_some_and(|at| at <= now))
            .map(|(pane, _)| PaneId(pane.clone()))
            .collect();
        let mut seqs = Vec::new();
        for pane_id in passed {
            seqs.extend(self.clear_usage_limit(&pane_id, "its reset passed")?);
        }
        Ok(seqs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-13T08:44:35Z.
    const NOW: u64 = 1_797_151_475_000;

    fn hit(window: &str, resets_at: Option<u64>) -> UsageLimit {
        UsageLimit {
            window: window.into(),
            resets_at: resets_at.map(|at| at.to_string()),
            at: String::new(),
        }
    }

    #[test]
    fn labels_name_the_window_and_the_local_reset() {
        // 15:00Z is 4pm at UTC+1.
        assert_eq!(
            usage_limit_label(&hit("five_hour", Some(1_797_174_000_000)), NOW, 60),
            "Claude usage limit hit (session) · resets 4pm"
        );
        assert_eq!(
            usage_limit_label(&hit("seven_day", Some(1_797_490_800_000)), NOW, 0),
            "Claude usage limit hit (weekly) · resets Dec 17, 7am"
        );
        assert_eq!(
            usage_limit_label(&hit("", None), NOW, 0),
            "Claude usage limit hit · reset time unknown"
        );
    }
}
