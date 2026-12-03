//! What each live agent is doing, for the window: working on a turn, or
//! waiting for input since its turn ended.
//!
//! The window used to guess from output it received itself: a pane was
//! "working" while it had printed in the last 15 s. Panes off screen get
//! no output there, and a tool running quietly for longer looked done, so
//! busy agents showed as waiting and the other way round. The daemon knows
//! the turns:
//!
//! - working from a submitted prompt (Claude Code's `UserPromptSubmit`
//!   hook, `AgentDigest`), a message typed into the pane, the user's Enter
//!   in it, or new output after a turn ended (`waiting::pump_waiting`);
//! - waiting from a turn end: Claude Code's Stop or idle hook, or another
//!   agent CLI going quiet after output (`waiting`).
//!
//! An agent first seen counts as working (it was just launched or resumed
//! with a prompt); a resumed agent left idle turns waiting at Claude Code's
//! idle notice. Plain shells are not tracked. `/stream` sends the whole
//! map as an `event: activity` frame when it opens and on every change.

use crate::Daemon;
use sambl_wire::{AgentId, PaneId};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};

/// A live agent's turn state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Activity {
    Working,
    Waiting,
}

impl Activity {
    fn word(self) -> &'static str {
        match self {
            Activity::Working => "working",
            Activity::Waiting => "waiting",
        }
    }
}

#[derive(Debug, Clone)]
struct Entry {
    pane_id: PaneId,
    activity: Activity,
    /// Epoch ms.
    since: u64,
}

#[derive(Default)]
pub(crate) struct ActivityState {
    /// By agent id.
    agents: HashMap<String, Entry>,
    /// Bumped on every change; a stream sends the map when it differs.
    version: u64,
    /// [`Daemon::activities`] as of the last change, for reads off the
    /// daemon lock (`app_api`).
    mirror: Arc<RwLock<HashMap<String, (&'static str, u64)>>>,
}

impl Daemon {
    /// `agent` (in `pane_id`) is now `activity`; nothing changes when it
    /// already was.
    pub(crate) fn set_activity(&mut self, agent: &AgentId, pane_id: &PaneId, activity: Activity) {
        let state = &mut self.activity;
        if state
            .agents
            .get(&agent.0)
            .is_some_and(|entry| entry.activity == activity && entry.pane_id == *pane_id)
        {
            return;
        }
        state.agents.insert(
            agent.0.clone(),
            Entry {
                pane_id: pane_id.clone(),
                activity,
                since: Self::now_millis(),
            },
        );
        state.version += 1;
        self.publish_activity();
    }

    /// Copy the map to its mirror.
    fn publish_activity(&self) {
        *self
            .activity
            .mirror
            .write()
            .unwrap_or_else(|p| p.into_inner()) = self.activities();
    }

    /// The activity map's mirror, kept current without the daemon lock.
    pub(crate) fn activity_mirror(&self) -> Arc<RwLock<HashMap<String, (&'static str, u64)>>> {
        Arc::clone(&self.activity.mirror)
    }

    /// [`Self::set_activity`] for an agent whose pane is looked up.
    pub(crate) fn note_activity(&mut self, agent: &AgentId, activity: Activity) {
        if let Ok(Some(pane_id)) = self.live_agent_pane(agent) {
            self.set_activity(agent, &pane_id, activity);
        }
    }

    /// `agent` ended: it is no longer shown.
    pub(crate) fn forget_activity(&mut self, agent: &AgentId) {
        if self.activity.agents.remove(&agent.0).is_some() {
            self.activity.version += 1;
            self.publish_activity();
        }
    }

    /// `agent`'s activity, if it is tracked.
    pub(crate) fn activity_of(&self, agent: &AgentId) -> Option<Activity> {
        self.activity
            .agents
            .get(&agent.0)
            .map(|entry| entry.activity)
    }

    /// Every tracked agent's activity word ("working", "waiting") and
    /// since when (epoch ms), by agent id.
    pub(crate) fn activities(&self) -> HashMap<String, (&'static str, u64)> {
        self.activity
            .agents
            .iter()
            .map(|(agent, entry)| (agent.clone(), (entry.activity.word(), entry.since)))
            .collect()
    }

    /// The version of the map and the map by pane:
    /// `{"panes": {"<pane>": {"state": "working", "since": <ms>, "agent_id": ...}}}`.
    pub(crate) fn activity_frame(&self) -> (u64, serde_json::Value) {
        let panes: serde_json::Map<String, serde_json::Value> = self
            .activity
            .agents
            .iter()
            .map(|(agent, entry)| {
                (
                    entry.pane_id.0.clone(),
                    serde_json::json!({
                        "state": entry.activity.word(),
                        "since": entry.since,
                        "agent_id": agent,
                    }),
                )
            })
            .collect();
        (self.activity.version, serde_json::json!({ "panes": panes }))
    }
}
