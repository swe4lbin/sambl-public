//! Switching Claude accounts at a limit
//! (docs/investigations/2026-12-multi-account.md, "Switching"; the user's
//! dec-470561: every agent keeps working on the new account).
//!
//! An account **has room** when it is enabled, set up, has no hit that
//! still holds (`usage::hit_holds`: its reset ahead, recorded under the
//! folder's current login, no lower reading since) and its 5-hour and
//! weekly readings are below the switch thresholds
//! (`GlobalSettings::claude_switch_at_*`, 97 % unless set). Readings that
//! reset or are unknown count as room, ranked after known ones.
//!
//! **Pick**, at every fresh Claude start (worker, orchestrator, `--fresh`
//! wake, keep-awake start or refresh, pane replacement): the preferred
//! account (`claude_accounts::choice_for_run`) when it has room (one that
//! is not set up keeps the start, held by its readiness gate), else the
//! first enabled account with room in registry order, else, when some are
//! only past a threshold (not hit), the one with the lowest 5-hour reading.
//! With every usable account hit the start is **held** ("Waiting for a
//! Claude account with room") and tried again by the 15 s tick once a
//! reset passed. Never extra usage.
//!
//! **Moves**: the tick gives each Claude pane on an account that is hit or
//! past a threshold an automatic `Pane.account_move` to the picked account;
//! `account_move` carries it out at the pane's next safe point (idle and
//! limit-stopped panes at once, busy ones at their turn end, sleeping ones
//! at their wake). A move whose target has no room by then is picked again,
//! or called off (the pane stays and waits for the reset) when nothing has
//! room or its own account has room again. Plans with "Stay on this
//! account" never move. Role panes switch at a keep-awake refresh.
//!
//! **Items**: one `claude-account-switched` per account and episode
//! (counts and names updated in place, cleared once that account has room
//! again; moving back is not automatic), and `claude-accounts-all-limited`
//! while every usable account is hit.

use crate::usage::{self, View};
use crate::{Daemon, DaemonError};
use sambl_harness_claude::limit::format_reset;
use sambl_wire::*;
use std::collections::{HashMap, HashSet};

/// How often the tick looks (daemon clock ms).
const CHECK_MS: u64 = 15_000;

/// How long a hit without a known reset keeps an account out of picks:
/// a 5-hour window at most.
const UNKNOWN_RESET_MS: u64 = usage::FIVE_HOURS_MS;

/// Wait reason of a start held because every account is at its limit.
/// Not under `claude_setup::ACCOUNT_WAIT`: no login brief for it.
pub(crate) const LIMIT_WAIT: &str = "Waiting for a Claude account with room";

/// Most panes an item names.
const NAMES_SHOWN: usize = 6;

/// How much room an account has now.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Room {
    /// Disabled or not set up: never picked.
    Unusable,
    /// A hit that still holds, until `until` (its reset, or when a hit of
    /// unknown reset stops counting); `resets_at` when known.
    Hit {
        window: String,
        until: u64,
        resets_at: Option<u64>,
    },
    /// A reading at or past its switch threshold, not hit.
    Past {
        window: &'static str,
        pct: f64,
        resets_at: u64,
        /// Its 5-hour reading (0 when unknown): the fallback picks the
        /// lowest.
        five_hour: f64,
    },
    /// Room; `known` when a current reading says so.
    Free { known: bool },
}

impl Room {
    /// At its limit or past a switch threshold.
    pub(crate) fn out(&self) -> bool {
        matches!(self, Room::Hit { .. } | Room::Past { .. })
    }
}

/// One registered account and its room.
#[derive(Debug, Clone)]
pub(crate) struct AccountRoom {
    pub account: ClaudeAccount,
    pub room: Room,
}

/// Where a fresh start goes.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Pick {
    On(ClaudeAccountRef),
    /// Every usable account is hit: wait until `until` (the first reset).
    Held {
        until: Option<u64>,
    },
}

/// "5-hour", "weekly" for a usage window name.
fn window_words(window: &str) -> &'static str {
    match window {
        "five_hour" => "5-hour",
        "seven_day" => "weekly",
        _ => "usage",
    }
}

/// The room of `account` from its readiness, its usage view and the
/// usage-limit hits recorded on its panes, at the switch thresholds
/// `(five_hour, seven_day)` in percent.
pub(crate) fn room_of(
    account: &ClaudeAccount,
    ready: bool,
    view: Option<&View>,
    hits: &[&UsageLimit],
    thresholds: (f64, f64),
    now: u64,
) -> Room {
    if !account.enabled || !ready {
        return Room::Unusable;
    }
    let hit = hits
        .iter()
        .filter(|limit| usage::hit_holds(limit, view, now))
        .filter_map(|limit| {
            let resets_at = limit
                .resets_at
                .as_deref()
                .and_then(|at| at.parse::<u64>().ok());
            let at: u64 = limit.at.parse().unwrap_or_default();
            let until = resets_at.unwrap_or(at.saturating_add(UNKNOWN_RESET_MS));
            (until > now).then(|| (limit.window.clone(), until, resets_at))
        })
        .max_by_key(|(_, until, _)| *until);
    if let Some((window, until, resets_at)) = hit {
        return Room::Hit {
            window,
            until,
            resets_at,
        };
    }
    let current = |reading: Option<&usage::Reading>| {
        reading
            .filter(|reading| {
                reading.resets_at_ms > now
                    && view.is_some_and(|view| reading.observed_at_ms >= view.fresh_since)
            })
            .cloned()
    };
    let five_hour = current(view.and_then(|view| view.limits.five_hour.as_ref()));
    let seven_day = current(view.and_then(|view| view.limits.seven_day.as_ref()));
    let five_hour_pct = five_hour
        .as_ref()
        .map_or(0.0, |reading| reading.used_percentage);
    for (reading, threshold, window) in [
        (&five_hour, thresholds.0, "five_hour"),
        (&seven_day, thresholds.1, "seven_day"),
    ] {
        if let Some(reading) = reading.as_ref().filter(|r| r.used_percentage >= threshold) {
            return Room::Past {
                window,
                pct: reading.used_percentage,
                resets_at: reading.resets_at_ms,
                five_hour: five_hour_pct,
            };
        }
    }
    Room::Free {
        known: five_hour.is_some() || seven_day.is_some(),
    }
}

/// The pick among `rooms` (registry order) for a start whose preferred
/// account is `preferred`; `stay`: its plan stays on that account (held
/// while it is hit, never elsewhere).
pub(crate) fn pick(rooms: &[AccountRoom], preferred: &ClaudeAccount, stay: bool) -> Pick {
    let own = rooms.iter().find(|room| room.account.id == preferred.id);
    if stay {
        return match own.map(|room| &room.room) {
            Some(Room::Hit { until, .. }) => Pick::Held {
                until: Some(*until),
            },
            _ => Pick::On(preferred.reference()),
        };
    }
    if let Some(own) = own.filter(|own| matches!(own.room, Room::Free { .. })) {
        return Pick::On(own.account.reference());
    }
    // Switching is for limits: a preferred account that is enabled but not
    // set up keeps the start, which waits on its readiness gate (with its
    // login brief) as before.
    if own.is_some_and(|own| own.account.enabled && own.room == Room::Unusable) {
        return Pick::On(preferred.reference());
    }
    for known in [true, false] {
        if let Some(room) = rooms.iter().find(|room| room.room == Room::Free { known }) {
            return Pick::On(room.account.reference());
        }
    }
    let lowest = rooms
        .iter()
        .filter_map(|room| match room.room {
            Room::Past { five_hour, .. } => Some((room, five_hour)),
            _ => None,
        })
        .fold(
            None,
            |best: Option<(&AccountRoom, f64)>, (room, pct)| match best {
                Some((_, best_pct)) if best_pct <= pct => best,
                _ => Some((room, pct)),
            },
        );
    if let Some((room, _)) = lowest {
        return Pick::On(room.account.reference());
    }
    let hits: Vec<u64> = rooms
        .iter()
        .filter_map(|room| match room.room {
            Room::Hit { until, .. } => Some(until),
            _ => None,
        })
        .collect();
    if !hits.is_empty() {
        return Pick::Held {
            until: hits.into_iter().min(),
        };
    }
    // Nothing usable at all: the readiness gate says why.
    Pick::On(preferred.reference())
}

/// Where a cloud session starts (`cloud_pick`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CloudPick {
    On(ClaudeAccountRef),
    /// Every usable cloud-ready account is hit: wait until `until`.
    Held {
        until: Option<u64>,
    },
    /// No cloud-ready account can take it (none marked, or none with room
    /// when one with room is required).
    Nothing,
}

/// The pick for a cloud session among `rooms` (registry order): the rule
/// of [`pick`] over the accounts marked cloud ready
/// ([`ClaudeAccount::is_cloud_ready`]) only. `leaving`: a restart away
/// from that account, which then needs one with room (never one only past
/// a threshold, nor the one it leaves while that one is out).
pub(crate) fn cloud_pick(
    rooms: &[AccountRoom],
    preferred: &ClaudeAccount,
    stay: bool,
    leaving: Option<&str>,
) -> CloudPick {
    let usable: Vec<&AccountRoom> = rooms
        .iter()
        .filter(|room| {
            room.account.is_cloud_ready()
                && room.room != Room::Unusable
                && (Some(room.account.id.as_str()) != leaving || !room.room.out())
        })
        .collect();
    let own = usable
        .iter()
        .find(|room| room.account.id == preferred.id)
        .copied();
    if stay {
        if let Some(own) = own {
            return match own.room {
                Room::Hit { until, .. } => CloudPick::Held { until: Some(until) },
                _ => CloudPick::On(own.account.reference()),
            };
        }
    }
    if let Some(own) = own.filter(|own| matches!(own.room, Room::Free { .. })) {
        return CloudPick::On(own.account.reference());
    }
    for known in [true, false] {
        if let Some(room) = usable.iter().find(|room| room.room == Room::Free { known }) {
            return CloudPick::On(room.account.reference());
        }
    }
    if leaving.is_some() {
        return CloudPick::Nothing;
    }
    let lowest = usable
        .iter()
        .filter_map(|room| match room.room {
            Room::Past { five_hour, .. } => Some((*room, five_hour)),
            _ => None,
        })
        .fold(
            None,
            |best: Option<(&AccountRoom, f64)>, (room, pct)| match best {
                Some((_, best_pct)) if best_pct <= pct => best,
                _ => Some((room, pct)),
            },
        );
    if let Some((room, _)) = lowest {
        return CloudPick::On(room.account.reference());
    }
    let hits: Vec<u64> = usable
        .iter()
        .filter_map(|room| match room.room {
            Room::Hit { until, .. } => Some(until),
            _ => None,
        })
        .collect();
    if hits.is_empty() {
        CloudPick::Nothing
    } else {
        CloudPick::Held {
            until: hits.into_iter().min(),
        }
    }
}

/// "2 agents", "1 new worker".
fn counted(n: usize, noun: &str) -> String {
    if n == 1 {
        format!("1 {noun}")
    } else {
        format!("{n} {noun}s")
    }
}

/// "A, B and C".
fn listed(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// One moved or started pane of an episode.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Switched {
    pub pane_id: String,
    /// "worker (Plan A)".
    pub name: String,
    pub to: String,
    pub worker: bool,
}

/// The `claude-account-switched` label: `from` (label) `what` ("is at its
/// 5-hour limit (resets 4pm)"), then what moved and what started where,
/// naming the panes.
pub(crate) fn switched_label(
    from: &str,
    what: &str,
    moved: &[Switched],
    started: &[Switched],
) -> String {
    let targets = |items: &[Switched]| {
        let mut to: Vec<String> = Vec::new();
        for item in items {
            if !to.contains(&item.to) {
                to.push(item.to.clone());
            }
        }
        to
    };
    let noun = |items: &[Switched], worker: &str, other: &str| {
        if items.iter().all(|item| item.worker) {
            worker.to_string()
        } else {
            other.to_string()
        }
    };
    let mut parts = Vec::new();
    let moved_to = targets(moved);
    if !moved.is_empty() {
        parts.push(format!(
            "{} moved to {}",
            counted(moved.len(), &noun(moved, "worker", "agent")),
            listed(&moved_to)
        ));
    }
    if !started.is_empty() {
        let started_to = targets(started);
        let place = if !moved.is_empty() && started_to == moved_to {
            "there".to_string()
        } else {
            format!("on {}", listed(&started_to))
        };
        parts.push(format!(
            "{} started {place}",
            counted(started.len(), &noun(started, "new worker", "new agent"))
        ));
    }
    let mut label = format!("{from} {what}: {}", parts.join(", "));
    let names: Vec<String> = moved
        .iter()
        .chain(started)
        .map(|item| item.name.clone())
        .collect();
    if !names.is_empty() {
        let shown: Vec<String> = names.iter().take(NAMES_SHOWN).cloned().collect();
        let more = names.len().saturating_sub(NAMES_SHOWN);
        let mut list = shown.join(", ");
        if more > 0 {
            list.push_str(&format!(" and {more} more"));
        }
        label.push_str(&format!(" ({list})"));
    }
    label
}

/// The `claude-accounts-all-limited` label: `waiting` panes and starts
/// (`workers`: all of them workers) wait until `until`; `first`: the
/// account that resets first, when there are several.
pub(crate) fn all_limited_label(
    waiting: usize,
    workers: bool,
    until: Option<&str>,
    first: Option<&str>,
) -> String {
    let mut label = "Every Claude account is at its limit".to_string();
    let until = until.map(|at| format!(" until {at}"));
    if waiting == 0 {
        label.push_str(&format!(
            ": new Claude work waits{}",
            until.as_deref().unwrap_or(" for a reset")
        ));
    } else {
        let noun = if workers { "worker" } else { "agent" };
        let verb = if waiting == 1 { "waits" } else { "wait" };
        label.push_str(&format!(
            ": {} {verb}{}",
            counted(waiting, noun),
            until.as_deref().unwrap_or(" for a reset")
        ));
    }
    if let Some(first) = first {
        label.push_str(&format!(" ({first} resets first)"));
    }
    label
}

/// An account's switch episode: why its work went elsewhere and what went.
#[derive(Debug, Clone, Default)]
struct Episode {
    what: String,
    moved: Vec<Switched>,
    started: Vec<Switched>,
    /// The item's label now (`None`: not raised yet).
    label: Option<String>,
}

#[derive(Default)]
pub(crate) struct AccountSwitchState {
    last_check: Option<u64>,
    /// By the id of the account that ran out.
    episodes: HashMap<String, Episode>,
    /// The switched items and the all-limited item were read back from the
    /// journal (once after open).
    loaded: bool,
    all_limited: Option<String>,
    /// The rooms the last tick saw (keep-awake roles read them).
    rooms: Option<Vec<AccountRoom>>,
    /// By account id: the newest usage-limit hit a pane on it reported.
    /// A pane's own record leaves it when it moves; the account stays hit
    /// until this no longer holds (`usage::hit_holds`).
    hits: HashMap<String, UsageLimit>,
}

/// The switched item's id of account `id`.
pub(crate) fn switched_id(id: &str) -> String {
    format!("{ATTENTION_CLAUDE_ACCOUNT_SWITCHED}-{id}")
}

/// The account a launch record runs under (the default one for older
/// panes).
fn account_id_of(profile: &AgentProfile) -> String {
    profile.claude_account.as_ref().map_or_else(
        || MAIN_CLAUDE_ACCOUNT.to_string(),
        |account| account.id.clone(),
    )
}

fn is_claude(profile: &AgentProfile) -> bool {
    AgentCli::from_binary(&profile.binary) == Some(AgentCli::Claude)
}

impl Daemon {
    /// The usage view of `account`, matched by its usage name.
    fn view_of<'a>(&self, views: &'a [View], account: &ClaudeAccountRef) -> Option<&'a View> {
        let key = usage::account_key(&self.usage_account_of(Some(account)));
        views
            .iter()
            .find(|view| usage::account_key(&view.account) == key)
    }

    /// Every registered account and its room now, in registry order.
    pub(crate) fn account_rooms(&mut self) -> Result<Vec<AccountRoom>, DaemonError> {
        let global = self.journal.global_settings()?;
        let panes = self.journal.panes()?;
        self.account_rooms_with(&global, &panes)
    }

    fn account_rooms_with(
        &mut self,
        global: &GlobalSettings,
        panes: &[Pane],
    ) -> Result<Vec<AccountRoom>, DaemonError> {
        let views = self.usage_views();
        let views: &[View] = views.as_deref().map_or(&[], Vec::as_slice);
        let thresholds = global.claude_switch_at();
        let now = self.now();
        let mut rooms = Vec::new();
        for account in global.claude_account_registry() {
            let reference = account.reference();
            let ready = account.enabled
                && !matches!(
                    self.account_readiness(Some(&reference)),
                    crate::claude_setup::Readiness::NeedsSetup(_)
                );
            let hits: Vec<&UsageLimit> = panes
                .iter()
                .filter(|pane| {
                    pane.restart
                        .as_ref()
                        .is_some_and(|restart| account_id_of(&restart.profile) == account.id)
                })
                .filter_map(|pane| pane.usage_limit.as_ref())
                .chain(self.account_switch.hits.get(&account.id))
                .collect();
            let room = room_of(
                &account,
                ready,
                self.view_of(views, &reference),
                &hits,
                thresholds,
                now,
            );
            rooms.push(AccountRoom { account, room });
        }
        Ok(rooms)
    }

    /// Whether `run_id`'s plan stays on its account: the plan, or the
    /// parent plan its account comes from, has "Stay on this account".
    pub(crate) fn stays_on_account(&self, run_id: &RunId) -> Result<bool, DaemonError> {
        let mut seen: HashSet<RunId> = HashSet::new();
        let mut next = Some(run_id.clone());
        while let Some(id) = next.filter(|id| seen.insert(id.clone())) {
            let Some(run) = self.journal.run(&id)? else {
                break;
            };
            if run.settings.claude_stay_on_account {
                return Ok(true);
            }
            if run.settings.claude_account.is_some() {
                break;
            }
            next = run.parent;
        }
        Ok(false)
    }

    /// Where a fresh Claude start of `run_id` goes now, with its preferred
    /// account.
    pub(crate) fn account_pick(
        &mut self,
        run_id: &RunId,
        rooms: &[AccountRoom],
    ) -> Result<(Pick, ClaudeAccount), DaemonError> {
        let preferred = self.claude_account_choice(run_id)?.account;
        let stay = self.role_of_run(run_id).is_none() && self.stays_on_account(run_id)?;
        Ok((pick(rooms, &preferred, stay), preferred))
    }

    /// Where a cloud session of `run_id` starts now (`cloud_pick`), leaving
    /// `leaving` for a restart: the account, or why it waits (after
    /// `cloud::CLOUD_ACCOUNT_WAIT`).
    pub(crate) fn cloud_account_pick(
        &mut self,
        run_id: &RunId,
        leaving: Option<&str>,
    ) -> Result<Result<ClaudeAccountRef, String>, DaemonError> {
        let rooms = self.account_rooms()?;
        let preferred = self.claude_account_choice(run_id)?.account;
        let stay = leaving.is_none() && self.stays_on_account(run_id)?;
        let now = self.now();
        let offset = self.role_tz_offset();
        Ok(match cloud_pick(&rooms, &preferred, stay, leaving) {
            CloudPick::On(account) => Ok(account),
            CloudPick::Held { until } => Err(match until {
                Some(at) => format!(
                    "every cloud-ready Claude account is at its usage limit; it starts by itself when the first resets ({})",
                    format_reset(at, now, offset)
                ),
                None => "every cloud-ready Claude account is at its usage limit; it starts by itself when one has room again".into(),
            }),
            CloudPick::Nothing => Err(match leaving {
                Some(_) => "no other cloud-ready Claude account has room".into(),
                None => "no Claude account is cloud ready and set up: run /web-setup on one in its setup terminal, then mark it with sambl claude-account cloud-ready <id> on (Settings > Claude accounts), or run the step locally".into(),
            }),
        })
    }

    /// Whether a cloud start that waits for an account could start now: a
    /// cloud-ready account has room by the rooms the last switch tick saw
    /// (`None`: not looked yet).
    pub(crate) fn cloud_account_free(&self) -> Option<bool> {
        let rooms = self.account_switch.rooms.as_ref()?;
        // Only room lifts it: a start held while one is merely past a
        // threshold (a restart, which needs room) would be held again.
        Some(
            rooms.iter().any(|room| {
                room.account.is_cloud_ready() && matches!(room.room, Room::Free { .. })
            }),
        )
    }

    /// The next tick looks at the accounts at once (a setting changed).
    pub(crate) fn account_switch_looks_again(&mut self) {
        self.account_switch.last_check = None;
    }

    /// An account a cloud session runs on hit its usage limit (a follow-up
    /// refused for it): it counts as hit, as a pane's hit would.
    pub(crate) fn note_cloud_account_hit(&mut self, account: &ClaudeAccountRef, limit: UsageLimit) {
        self.account_switch.hits.insert(account.id.clone(), limit);
        self.account_switch.last_check = None;
    }

    /// Why a start held by every account's limit waits, in local time.
    fn held_reason(&mut self, until: Option<u64>) -> String {
        let now = self.now();
        let offset = self.role_tz_offset();
        match until {
            Some(at) => format!(
                "{LIMIT_WAIT}: every Claude account is at its usage limit; it starts by itself when the first resets ({})",
                format_reset(at, now, offset)
            ),
            None => format!(
                "{LIMIT_WAIT}: every Claude account is at its usage limit; it starts by itself when one has room again"
            ),
        }
    }

    /// The account a fresh Claude start in `pane_id` of `run_id` launches
    /// under (`spawn_session`): the pick, noted on the preferred account's
    /// switch item when it went elsewhere. `Err` when every account is at
    /// its limit: the start is held.
    pub(crate) fn launch_account_pick(
        &mut self,
        run_id: &RunId,
        pane_id: &PaneId,
        pane_title: &str,
        worker: bool,
    ) -> Result<ClaudeAccountRef, DaemonError> {
        let rooms = match self.account_rooms() {
            Ok(rooms) => rooms,
            Err(error) => {
                tracing::warn!(run = %run_id.0, %error, "Claude account rooms unread; the plan's account");
                return Ok(self.claude_account_for_launch(run_id));
            }
        };
        let (pick, preferred) = self.account_pick(run_id, &rooms)?;
        match pick {
            Pick::Held { until } => {
                let reason = self.held_reason(until);
                tracing::info!(run = %run_id.0, pane = %pane_id.0, %reason, "Claude start held");
                Err(DaemonError::Rejected(reason))
            }
            Pick::On(account) => {
                if account.id != preferred.id {
                    tracing::info!(run = %run_id.0, pane = %pane_id.0, preferred = %preferred.id, account = %account.id, "fresh Claude start switched to an account with room");
                    let name = self.pane_name(run_id, pane_title);
                    let global = self.journal.global_settings()?;
                    let to = crate::claude_accounts::account_label(&global, &account);
                    let item = Switched {
                        pane_id: pane_id.0.clone(),
                        name,
                        to,
                        worker,
                    };
                    if let Some(room) = rooms.iter().find(|room| room.account.id == preferred.id) {
                        if room.room.out() {
                            let room = room.clone();
                            self.note_switched(&room, None, Some(item))?;
                        }
                    }
                }
                Ok(account)
            }
        }
    }

    /// The account the next worker of `run` starts on (dispatch), or
    /// `Err` with the wait reason when every account is at its limit.
    pub(crate) fn account_for_start(
        &mut self,
        run: &Run,
    ) -> Result<Result<ClaudeAccountRef, String>, DaemonError> {
        let rooms = self.account_rooms()?;
        Ok(match self.account_pick(&run.id, &rooms)?.0 {
            Pick::Held { until } => Err(self.held_reason(until)),
            Pick::On(account) => Ok(account),
        })
    }

    /// "worker (Plan A)": a pane as the switch items name it.
    fn pane_name(&self, run_id: &RunId, title: &str) -> String {
        let plan = self
            .run_by_id(run_id)
            .map(|run| run.title)
            .unwrap_or_else(|| run_id.0.clone());
        let title = title.trim();
        if title.is_empty() {
            plan
        } else {
            format!("{title} ({plan})")
        }
    }

    /// Why `room`'s account is out, for its item: "is at its 5-hour limit
    /// (resets 4pm)".
    pub(crate) fn out_words(&mut self, room: &Room) -> String {
        let now = self.now();
        let offset = self.role_tz_offset();
        match room {
            Room::Hit {
                window, resets_at, ..
            } => match resets_at {
                Some(at) => format!(
                    "is at its {} limit (resets {})",
                    window_words(window),
                    format_reset(*at, now, offset)
                ),
                None => format!("is at its {} limit", window_words(window)),
            },
            Room::Past {
                window,
                pct,
                resets_at,
                ..
            } => format!(
                "is at {:.0}% of its {} limit (resets {})",
                pct.floor(),
                window_words(window),
                format_reset(*resets_at, now, offset)
            ),
            _ => "has no room".to_string(),
        }
    }

    /// Note a pane that `moved` or `started` elsewhere because `room`'s
    /// account is out, and raise or update its switch item.
    fn note_switched(
        &mut self,
        room: &AccountRoom,
        moved: Option<Switched>,
        started: Option<Switched>,
    ) -> Result<Vec<u64>, DaemonError> {
        self.load_switch_items()?;
        let what = self.out_words(&room.room);
        let episode = self
            .account_switch
            .episodes
            .entry(room.account.id.clone())
            .or_default();
        if episode.what.is_empty() || (episode.moved.is_empty() && episode.started.is_empty()) {
            episode.what = what;
        }
        for (list, item) in [(&mut episode.moved, moved), (&mut episode.started, started)] {
            if let Some(item) = item {
                list.retain(|known| known.pane_id != item.pane_id);
                list.push(item);
            }
        }
        let from = room.account.label.trim();
        let from = if from.is_empty() {
            room.account.id.as_str()
        } else {
            from
        };
        let label = switched_label(from, &episode.what, &episode.moved, &episode.started);
        if episode.label.as_deref() == Some(label.as_str()) {
            return Ok(Vec::new());
        }
        episode.label = Some(label.clone());
        tracing::info!(account = %room.account.id, %label, "Claude work switched accounts");
        Ok(vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: switched_id(&room.account.id),
                label,
                kind: Some(ATTENTION_CLAUDE_ACCOUNT_SWITCHED.into()),
                ..AttentionItem::default()
            },
        })?])
    }

    /// An automatic move of `pane` from `from` to `to` happened
    /// (`account_move::account_moved`): count it on `from`'s item.
    pub(crate) fn note_switched_move(
        &mut self,
        pane: &Pane,
        from: &ClaudeAccountRef,
        to: &ClaudeAccountRef,
    ) -> Result<Vec<u64>, DaemonError> {
        let rooms = self.account_rooms()?;
        let Some(room) = rooms.into_iter().find(|room| room.account.id == from.id) else {
            return Ok(Vec::new());
        };
        let global = self.journal.global_settings()?;
        let worker = self.active_worker_pane(pane)?.is_some();
        let item = Switched {
            pane_id: pane.id.0.clone(),
            name: self.pane_name(&pane.run_id, &pane.title),
            to: crate::claude_accounts::account_label(&global, to),
            worker,
        };
        self.note_switched(&room, Some(item), None)
    }

    /// Read the switch items up after open: their episodes go on (with
    /// fresh counts) until their account has room.
    fn load_switch_items(&mut self) -> Result<(), DaemonError> {
        if self.account_switch.loaded {
            return Ok(());
        }
        self.account_switch.loaded = true;
        let prefix = format!("{ATTENTION_CLAUDE_ACCOUNT_SWITCHED}-");
        for item in self.journal.attention()? {
            if item.kind.as_deref() == Some(ATTENTION_CLAUDE_ACCOUNT_SWITCHED) {
                if let Some(id) = item.id.strip_prefix(&prefix) {
                    self.account_switch
                        .episodes
                        .entry(id.to_string())
                        .or_insert_with(|| Episode {
                            label: Some(item.label.clone()),
                            ..Episode::default()
                        });
                }
            }
            if item.id == ATTENTION_CLAUDE_ACCOUNTS_ALL_LIMITED {
                self.account_switch.all_limited = Some(item.label);
            }
        }
        Ok(())
    }

    /// The automatic move `pane` should wait for now, given the rooms:
    /// `Some(to)` while its account is out and the pick for its plan is
    /// another account; `None` when it stays (its account has room, its
    /// plan stays on it, or nothing has room).
    fn auto_move_target(
        &mut self,
        pane: &Pane,
        rooms: &[AccountRoom],
    ) -> Result<Option<ClaudeAccountRef>, DaemonError> {
        let Some(restart) = &pane.restart else {
            return Ok(None);
        };
        let current = account_id_of(&restart.profile);
        let out = rooms
            .iter()
            .find(|room| room.account.id == current)
            .is_some_and(|room| room.room.out());
        if !out || self.stays_on_account(&pane.run_id)? {
            return Ok(None);
        }
        Ok(match self.account_pick(&pane.run_id, rooms)?.0 {
            Pick::On(to) if to.id != current => Some(to),
            _ => None,
        })
    }

    /// Set, change or call off `pane`'s automatic move to match
    /// [`Self::auto_move_target`]. A move the user asked for is left as it
    /// is. Returns the pane's move afterwards.
    pub(crate) fn settle_auto_move(
        &mut self,
        pane: &Pane,
        rooms: &[AccountRoom],
    ) -> Result<(Option<PaneAccountMove>, Vec<u64>), DaemonError> {
        if pane
            .account_move
            .as_ref()
            .is_some_and(|pending| !pending.auto)
        {
            return Ok((pane.account_move.clone(), Vec::new()));
        }
        let target = match self.auto_move_target(pane, rooms) {
            Ok(target) => target,
            Err(error) => {
                tracing::warn!(pane = %pane.id.0, %error, "automatic account move not looked at");
                return Ok((pane.account_move.clone(), Vec::new()));
            }
        };
        let now_to = pane.account_move.as_ref().map(|pending| &pending.to);
        if target.as_ref() == now_to {
            return Ok((pane.account_move.clone(), Vec::new()));
        }
        // Nothing to carry over: it starts on the picked account at its
        // next fresh start anyway.
        if let (Some(to), Some(restart)) = (&target, &pane.restart) {
            if self.moved_profile(&restart.profile, to).is_err() {
                return Ok((pane.account_move.clone(), Vec::new()));
            }
        }
        let pending = target.map(|to| PaneAccountMove {
            to,
            at: self.now().to_string(),
            auto: true,
            waits: None,
        });
        match &pending {
            Some(pending) => {
                tracing::info!(pane = %pane.id.0, account = %pending.to.id, "pane moves to another Claude account at its next safe point")
            }
            None => {
                tracing::info!(pane = %pane.id.0, "automatic account move called off: the pane stays")
            }
        }
        let seqs = self.set_account_move(&pane.id, pending.clone())?;
        Ok((pending, seqs))
    }

    /// The panes the switch looks after: Claude panes with a launch record,
    /// no standing role (roles switch at a refresh), in a plan that is not
    /// archived.
    fn switch_panes(&self, panes: Vec<Pane>) -> Result<Vec<Pane>, DaemonError> {
        let archived: HashSet<RunId> = self
            .journal
            .runs()?
            .into_iter()
            .filter(|run| run.archived)
            .map(|run| run.id)
            .collect();
        Ok(panes
            .into_iter()
            .filter(|pane| {
                pane.restart
                    .as_ref()
                    .is_some_and(|restart| is_claude(&restart.profile))
                    && !archived.contains(&pane.run_id)
                    && self.role_of_pane(&pane.id).is_none()
            })
            .collect())
    }

    /// `pane_id` reported `limit`: its account is hit, also after the pane
    /// moved away (`usage_limit::note_usage_limit`).
    pub(crate) fn note_account_hit(
        &mut self,
        pane_id: &PaneId,
        limit: &UsageLimit,
    ) -> Result<(), DaemonError> {
        let Some(profile) = self
            .journal
            .pane(pane_id)?
            .and_then(|pane| pane.restart)
            .map(|restart| restart.profile)
        else {
            return Ok(());
        };
        self.account_switch
            .hits
            .insert(account_id_of(&profile), limit.clone());
        // Looked at by the next tick at once.
        self.account_switch.last_check = None;
        Ok(())
    }

    /// Clear each pane's recorded usage limit that no longer holds
    /// (`usage::hit_holds`: a lower reading of its window since, its
    /// reset passed, or another login in its folder).
    fn clear_stale_hits(&mut self, panes: &[Pane]) -> Result<Vec<u64>, DaemonError> {
        let views = self.usage_views();
        let views: &[View] = views.as_deref().map_or(&[], Vec::as_slice);
        let now = self.now();
        let stale: Vec<PaneId> = panes
            .iter()
            .filter_map(|pane| {
                let limit = pane.usage_limit.as_ref()?;
                let account = pane
                    .restart
                    .as_ref()
                    .and_then(|restart| restart.profile.claude_account.clone())
                    .unwrap_or_else(ClaudeAccountRef::main);
                (!usage::hit_holds(limit, self.view_of(views, &account), now))
                    .then(|| pane.id.clone())
            })
            .collect();
        let mut seqs = Vec::new();
        for pane_id in stale {
            seqs.extend(self.clear_usage_limit(&pane_id, "its hit no longer holds")?);
        }
        let global = self.journal.global_settings()?;
        let registry = global.claude_account_registry();
        let gone: Vec<String> = self
            .account_switch
            .hits
            .iter()
            .filter(|(id, limit)| {
                let view = registry
                    .iter()
                    .find(|account| account.id == **id)
                    .and_then(|account| self.view_of(views, &account.reference()));
                let unknown_over = limit.resets_at.is_none()
                    && limit
                        .at
                        .parse::<u64>()
                        .is_ok_and(|at| at.saturating_add(UNKNOWN_RESET_MS) <= now);
                !usage::hit_holds(limit, view, now) || unknown_over
            })
            .map(|(id, _)| id.clone())
            .collect();
        for id in gone {
            self.account_switch.hits.remove(&id);
        }
        Ok(seqs)
    }

    /// The tick's part (at most every [`CHECK_MS`]): drop hits that no
    /// longer hold, give panes on accounts that are out their automatic
    /// moves (or call them off), start held work once an account has room,
    /// and keep the switch items up to date.
    pub(crate) fn check_account_switch(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        if self
            .account_switch
            .last_check
            .is_some_and(|last| now.saturating_sub(last) < CHECK_MS)
        {
            return Ok(Vec::new());
        }
        self.account_switch.last_check = Some(now);
        self.load_switch_items()?;
        let mut seqs = self.clear_stale_hits(&self.journal.panes()?)?;
        let global = self.journal.global_settings()?;
        let panes = self.journal.panes()?;
        let rooms = self.account_rooms_with(&global, &panes)?;
        for pane in self.switch_panes(panes)? {
            seqs.extend(self.settle_auto_move(&pane, &rooms)?.1);
        }
        // Episodes end once their account has room again.
        let ended: Vec<String> = self
            .account_switch
            .episodes
            .keys()
            .filter(|id| {
                rooms
                    .iter()
                    .find(|room| room.account.id == **id)
                    .is_none_or(|room| matches!(room.room, Room::Free { .. }))
            })
            .cloned()
            .collect();
        for id in ended {
            let episode = self.account_switch.episodes.remove(&id);
            if episode.is_some_and(|episode| episode.label.is_some()) {
                tracing::info!(account = %id, "Claude account has room again; its switch item ends");
                seqs.push(self.journal.append(&Event::AttentionCleared {
                    id: switched_id(&id),
                })?);
            }
        }
        seqs.extend(self.update_all_limited(&rooms)?);
        self.account_switch.rooms = Some(rooms);
        seqs.extend(self.retry_account_waits()?);
        Ok(seqs)
    }

    /// Raise, update or clear `claude-accounts-all-limited`.
    fn update_all_limited(&mut self, rooms: &[AccountRoom]) -> Result<Vec<u64>, DaemonError> {
        let usable: Vec<&AccountRoom> = rooms
            .iter()
            .filter(|room| room.room != Room::Unusable)
            .collect();
        let all_hit = !usable.is_empty()
            && usable
                .iter()
                .all(|room| matches!(room.room, Room::Hit { .. }));
        let label = if all_hit {
            let first = usable
                .iter()
                .filter_map(|room| match room.room {
                    Room::Hit { until, .. } => Some((until, *room)),
                    _ => None,
                })
                .min_by_key(|(until, _)| *until);
            let (waiting, workers) = self.limit_waiting()?;
            let now = self.now();
            let offset = self.role_tz_offset();
            let until = first.map(|(until, _)| format_reset(until, now, offset));
            let first_name = first.filter(|_| usable.len() > 1).map(|(_, room)| {
                let label = room.account.label.trim();
                if label.is_empty() {
                    room.account.id.clone()
                } else {
                    label.to_string()
                }
            });
            Some(all_limited_label(
                waiting,
                workers,
                until.as_deref(),
                first_name.as_deref(),
            ))
        } else {
            None
        };
        if label == self.account_switch.all_limited {
            return Ok(Vec::new());
        }
        let was_up = self.account_switch.all_limited.is_some();
        self.account_switch.all_limited = label.clone();
        let event = match label {
            Some(label) => {
                tracing::warn!(%label, "every Claude account is at its limit");
                Event::AttentionUpserted {
                    item: AttentionItem {
                        id: ATTENTION_CLAUDE_ACCOUNTS_ALL_LIMITED.into(),
                        label,
                        kind: Some(ATTENTION_CLAUDE_ACCOUNTS_ALL_LIMITED.into()),
                        ..AttentionItem::default()
                    },
                }
            }
            None if was_up => Event::AttentionCleared {
                id: ATTENTION_CLAUDE_ACCOUNTS_ALL_LIMITED.into(),
            },
            None => return Ok(Vec::new()),
        };
        Ok(vec![self.journal.append(&event)?])
    }

    /// What waits for a reset: held worker starts and live panes stopped
    /// on a limit; whether all of them are workers.
    fn limit_waiting(&mut self) -> Result<(usize, bool), DaemonError> {
        let held = self
            .journal
            .active_attempts()?
            .into_iter()
            .filter(|attempt| {
                attempt.agent_id.is_none()
                    && attempt
                        .exit_reason
                        .as_deref()
                        .is_some_and(|reason| reason.starts_with(LIMIT_WAIT))
            })
            .count();
        let mut waiting = held;
        let mut workers = true;
        for pane in self.journal.panes()? {
            if pane.usage_limit.is_none() || pane.sleeping.is_some() {
                continue;
            }
            if self.pane_agent(&pane.id)?.is_none() {
                continue;
            }
            waiting += 1;
            if self.active_worker_pane(&pane)?.is_none() {
                workers = false;
            }
        }
        Ok((waiting, workers))
    }

    /// Before `pane` wakes: its automatic move is picked again (or called
    /// off) for the rooms now; a move the user asked for whose account
    /// cannot take it now stays waiting with its reason, and the wake goes
    /// on where the pane is. Returns the pane as the wake should see it.
    pub(crate) fn settle_wake_move(
        &mut self,
        pane: &Pane,
    ) -> Result<(Pane, Vec<u64>), DaemonError> {
        let mut pane = pane.clone();
        if pane.account_move.is_none() {
            return Ok((pane, Vec::new()));
        }
        let rooms = self.account_rooms()?;
        let mut seqs = Vec::new();
        if pane
            .account_move
            .as_ref()
            .is_some_and(|pending| pending.auto)
        {
            let (pending, settled) = self.settle_auto_move(&pane, &rooms)?;
            seqs.extend(settled);
            pane.account_move = pending;
        }
        if let Some(pending) = pane.account_move.clone().filter(|pending| !pending.auto) {
            if let Some(why) = self.move_target_blocked(&pending.to, &rooms) {
                tracing::info!(pane = %pane.id.0, account = %pending.to.id, %why, "account move keeps waiting; the pane wakes where it is");
                seqs.extend(self.note_move_waits(&pane, Some(why))?);
                // This wake stays on the old account.
                pane.account_move = None;
            }
        }
        Ok((pane, seqs))
    }

    /// Why a move to `to` cannot happen now: it is disabled, not set up,
    /// or at its limit. `None`: it can.
    pub(crate) fn move_target_blocked(
        &mut self,
        to: &ClaudeAccountRef,
        rooms: &[AccountRoom],
    ) -> Option<String> {
        if let Some(reason) = self.claude_launch_blocked(Some(to)) {
            return Some(reason);
        }
        match rooms.iter().find(|room| room.account.id == to.id) {
            None => Some(format!("Claude account {} is no longer registered", to.id)),
            Some(room) if !room.account.enabled => {
                Some(format!("Claude account {} is disabled", to.id))
            }
            Some(AccountRoom {
                room: Room::Hit { resets_at, .. },
                account,
            }) => {
                let now = self.now();
                let offset = self.role_tz_offset();
                Some(match resets_at {
                    Some(at) => format!(
                        "Claude account {} is at its usage limit until {}",
                        account.id,
                        format_reset(*at, now, offset)
                    ),
                    None => format!("Claude account {} is at its usage limit", account.id),
                })
            }
            Some(_) => None,
        }
    }

    /// Record why `pane`'s move waits (`None`: only for a safe point).
    pub(crate) fn note_move_waits(
        &mut self,
        pane: &Pane,
        why: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(mut pending) = self
            .journal
            .pane(&pane.id)?
            .and_then(|pane| pane.account_move)
        else {
            return Ok(Vec::new());
        };
        if pending.waits == why {
            return Ok(Vec::new());
        }
        pending.waits = why;
        self.set_account_move(&pane.id, Some(pending))
    }

    /// Whether keep-awake `role`'s pane should refresh onto another
    /// account: the account it runs on is out (as of the last tick) and
    /// the pick for its role is another one.
    pub(crate) fn role_account_out(
        &mut self,
        role: &Role,
        pane_id: &PaneId,
    ) -> Result<bool, DaemonError> {
        let Some(rooms) = self.account_switch.rooms.clone() else {
            return Ok(false);
        };
        let Some(profile) = self
            .journal
            .pane(pane_id)?
            .and_then(|pane| pane.restart)
            .map(|restart| restart.profile)
            .filter(is_claude)
        else {
            return Ok(false);
        };
        let current = account_id_of(&profile);
        let out = rooms
            .iter()
            .find(|room| room.account.id == current)
            .is_some_and(|room| room.room.out());
        if !out {
            return Ok(false);
        }
        let run_id = crate::role_panes::role_run_id(&role.workspace_id, &role.id);
        Ok(matches!(
            self.account_pick(&run_id, &rooms)?.0,
            Pick::On(to) if to.id != current
        ))
    }

    /// Whether a fresh start of `run_id` is held now (every account at its
    /// limit): a keep-awake role then waits instead of failing its start.
    pub(crate) fn start_held(&mut self, run_id: &RunId) -> bool {
        let Ok(rooms) = self.account_rooms() else {
            return false;
        };
        matches!(
            self.account_pick(run_id, &rooms),
            Ok((Pick::Held { .. }, _))
        )
    }
}

#[cfg(test)]
#[path = "account_switch_tests.rs"]
mod tests;
