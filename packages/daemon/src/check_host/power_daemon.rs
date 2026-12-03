//! The daemon's side of check host power (ADR-007 section 7): power on
//! when a stage of a plan in a workspace that uses the host starts, the idle power-off and
//! state refresh of the maintenance thread, the `check-host-power`
//! attention item while the provider's API fails, the `Ask` brief, and
//! `CheckHostPower`. Decisions are taken under the daemon lock;
//! API calls run off it ([`PowerJob`], [`PowerCall`]).

use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use sambl_wire::*;

use super::power::{power_up_later, PowerEntry, PowerState, PowerTarget, Token};
use super::{probe, HostStates, HostTarget};
use crate::{Daemon, DaemonError};

/// How often the maintenance thread looks at check host power.
pub(crate) const POWER_ROUND: Duration = Duration::from_secs(15);

/// A starting or stopping host's state is asked for this often.
const REFRESH_EVERY: Duration = Duration::from_secs(30);

/// After an API error, the next idle power-off or refresh waits this long.
const ERROR_RETRY: Duration = Duration::from_secs(5 * 60);

/// The machine's check host, with power control.
struct PoweredHost {
    target: HostTarget,
    power: PowerTarget,
    /// Why it must stay on now, if it must.
    kept_on_by: Option<String>,
}

/// An API call the maintenance thread runs off the lock.
pub(crate) struct PowerJob {
    states: Arc<HostStates>,
    target: HostTarget,
    power: PowerTarget,
    /// `Some(uses)`: power it off for being idle, unless used since.
    idle: Option<u64>,
}

impl PowerJob {
    /// An idle power-off (else a state refresh).
    #[cfg(test)]
    pub fn powers_off(&self) -> bool {
        self.idle.is_some()
    }

    pub fn run(self) {
        let host_id = &self.target.host_id;
        let control = self.power.control();
        match self.idle {
            Some(uses) => match self.states.power.power_idle(host_id, &*control, Some(uses)) {
                Some(Ok(PowerState::Stopping)) => {
                    // Gone soon: no check may trust an older probe.
                    self.states.forget(host_id);
                    tracing::info!(host = %self.target.destination, "check host idle: powering it off");
                }
                Some(Err(error)) => {
                    tracing::warn!(host = %self.target.destination, %error, "powering the idle check host off failed")
                }
                _ => {}
            },
            None => {
                let state = self.states.power.refresh(host_id, &*control);
                // Running after a power-on: up once ssh answers.
                if state == Ok(PowerState::Running) && self.states.power.entry(host_id).waiting_ssh
                {
                    if let Ok(probe) = probe(&self.target) {
                        self.states.mark_up(host_id, &probe);
                        self.states.power.ssh_up(host_id);
                    }
                }
            }
        }
    }
}

/// `CheckHostPower`'s API call, run off the lock.
pub(crate) struct PowerCall {
    action: PowerAction,
    states: Arc<HostStates>,
    target: HostTarget,
}

impl PowerCall {
    pub fn run(&self) {
        let Some(power) = &self.target.power else {
            return;
        };
        let host_id = &self.target.host_id;
        let control = power.control();
        let book = &self.states.power;
        let _ = match self.action {
            PowerAction::Status => book.refresh(host_id, &*control),
            PowerAction::On => book.power_up(host_id, &*control),
            PowerAction::Off => {
                let result = book.power_idle(host_id, &*control, None);
                self.states.forget(host_id);
                result.unwrap_or(Ok(PowerState::Stopping))
            }
        };
    }
}

/// `epoch ms` of an instant to come.
fn wall_at(at: Instant) -> String {
    let now = Instant::now();
    let wall = crate::clock::wall_millis();
    let ahead = at.saturating_duration_since(now).as_millis() as u64;
    (wall + ahead).to_string()
}

impl Daemon {
    /// The machine's check host when it is on and has power control (at
    /// most one), with what keeps it on: a remote check queued or running
    /// there, else a running plan (an active attempt) in a workspace that
    /// uses it.
    fn powered_hosts(&self) -> Result<Vec<PoweredHost>, DaemonError> {
        let global = self.journal.global_settings()?;
        let Some(host) = global.check_host.as_ref().filter(|host| host.enabled) else {
            return Ok(Vec::new());
        };
        let target = self.host_target("", host);
        let Some(power) = target.power.clone() else {
            return Ok(Vec::new());
        };
        let settings = self.journal.workspace_settings()?;
        let off: HashSet<&str> = settings
            .iter()
            .filter(|settings| settings.active_check_host(&global).is_none())
            .map(|settings| settings.workspace_id.as_str())
            .collect();
        let runs = self.journal.runs()?;
        let active = self.journal.active_attempts()?;
        let kept_on_by = self.checks.host_user(&target.host_id).or_else(|| {
            active.iter().find_map(|attempt| {
                let run = runs.iter().find(|run| run.id == attempt.run_id)?;
                (!run.archived && !off.contains(workspace_key(&run.root, &run.id).as_str()))
                    .then(|| format!("plan {} is running", run.id.0))
            })
        });
        Ok(vec![PoweredHost {
            target,
            power,
            kept_on_by,
        }])
    }

    /// A stage of `run_id` started: power the check host on, when its
    /// workspace uses it
    /// (`PowerOn::Auto`), off the lock.
    pub(crate) fn power_on_for_run(&self, run_id: &RunId) {
        let Some(run) = self.run_by_id(run_id) else {
            return;
        };
        let settings = self.workspace_settings_of(&run);
        let Some(target) = self.check_host_target(&settings) else {
            return;
        };
        if target.power.as_ref().is_some_and(|power| !power.ask()) {
            self.checks.hosts.power.touch(&target.host_id);
            power_up_later(Arc::clone(&self.checks.hosts), target);
        }
    }

    /// The maintenance thread's look at check host power, at most every
    /// [`POWER_ROUND`]: the API calls to make off the lock, after the
    /// attention items and briefs are brought in step.
    pub(crate) fn power_round(&mut self) -> Vec<PowerJob> {
        if self
            .checks
            .power_round_at
            .is_some_and(|at| at.elapsed() < POWER_ROUND)
        {
            return Vec::new();
        }
        self.checks.power_round_at = Some(Instant::now());
        if let Err(error) = self.sync_power_attention() {
            tracing::warn!(%error, "check host power items failed");
        }
        self.power_jobs_at(Instant::now()).unwrap_or_else(|error| {
            tracing::warn!(%error, "check host power round failed");
            Vec::new()
        })
    }

    /// What to ask the providers now (`now` is a test's clock): power off
    /// a host nothing used for its idle time, and ask for the state of a
    /// host whose state is unknown, changing, or failed a while ago.
    pub(crate) fn power_jobs_at(&mut self, now: Instant) -> Result<Vec<PowerJob>, DaemonError> {
        let mut jobs = Vec::new();
        for host in self.powered_hosts()? {
            let book = &self.checks.hosts.power;
            let host_id = &host.target.host_id;
            if host.kept_on_by.is_some() {
                book.touch(host_id);
            }
            let entry = book.entry(host_id);
            let failed_lately = entry.error.is_some()
                && entry
                    .checked_at
                    .is_some_and(|at| now.saturating_duration_since(at) < ERROR_RETRY);
            if failed_lately {
                continue;
            }
            let idle_due = host.kept_on_by.is_none()
                && host
                    .power
                    .idle()
                    .is_some_and(|idle| now.saturating_duration_since(entry.last_used) >= idle)
                && !matches!(entry.status, Some(PowerStatus::Off | PowerStatus::Stopping));
            let stale = matches!(
                entry.status,
                None | Some(PowerStatus::Starting | PowerStatus::Stopping | PowerStatus::Error)
            ) && entry
                .checked_at
                .is_none_or(|at| now.saturating_duration_since(at) >= REFRESH_EVERY);
            if idle_due || stale {
                jobs.push(PowerJob {
                    states: Arc::clone(&self.checks.hosts),
                    target: host.target.clone(),
                    power: host.power.clone(),
                    idle: idle_due.then_some(entry.uses),
                });
            }
        }
        Ok(jobs)
    }

    /// The `check-host-power` item while the host's API fails (cleared
    /// once a call works), and the `Ask` brief while a check waits for the
    /// user's approval.
    pub(crate) fn sync_power_attention(&mut self) -> Result<Vec<u64>, DaemonError> {
        let hosts = self.powered_hosts()?;
        let mut seqs = Vec::new();
        let open: Vec<String> = self
            .journal
            .attention()?
            .into_iter()
            .map(|item| item.id)
            .collect();
        let id = check_host_power_attention_id();
        let mut asking = false;
        let mut failing = false;
        for host in &hosts {
            let entry = self.checks.hosts.power.entry(&host.target.host_id);
            if let Some(error) = &entry.error {
                failing = true;
                if !open.contains(&id) {
                    seqs.push(self.journal.append(&Event::AttentionUpserted {
                        item: AttentionItem {
                            id: id.clone(),
                            label: format!(
                                "Sambl could not power the check host {} ({}) on or off, so its checks run on this PC: {error}",
                                host.target.destination,
                                host.power.name()
                            ),
                            kind: Some(ATTENTION_CHECK_HOST_POWER.into()),
                            ..AttentionItem::default()
                        },
                    })?);
                }
            }
            if let Some(ask) = entry.asks.first() {
                asking = true;
                seqs.extend(self.raise_power_brief(host, &entry, ask)?);
            }
        }
        if !failing && open.contains(&id) {
            seqs.extend(self.clear_attention(&id)?);
        }
        if !asking {
            for brief in self.open_daemon_briefs(BRIEF_KIND_CHECK_HOST_POWER_ON)? {
                seqs.extend(self.withdraw_daemon_brief(&brief, "no check waits for the host now")?);
            }
        }
        Ok(seqs)
    }

    /// "Power on <host>?" for a check waiting on it (`PowerOn::Ask`), once.
    fn raise_power_brief(
        &mut self,
        host: &PoweredHost,
        entry: &PowerEntry,
        ask: &super::power::PowerAsk,
    ) -> Result<Vec<u64>, DaemonError> {
        if !self
            .open_daemon_briefs(BRIEF_KIND_CHECK_HOST_POWER_ON)?
            .is_empty()
        {
            return Ok(Vec::new());
        }
        let checks: Vec<&str> = entry.asks.iter().map(|ask| ask.check_id.as_str()).collect();
        let plan = self
            .run_by_id(&ask.run_id)
            .map(|run| run.title.trim().to_string())
            .filter(|title| !title.is_empty())
            .unwrap_or_else(|| ask.run_id.0.clone());
        let wait = crate::setup::human(host.target.boot_wait);
        self.raise_daemon_brief(crate::briefs::NewBrief {
            permission: None,
            run_id: ask.run_id.clone(),
            from: BRIEF_FROM_DAEMON.into(),
            attempt_id: None,
            stage_id: None,
            to: Some(BriefTarget::User),
            urgency: BriefUrgency::Blocking,
            title: format!(
                "Power on {} for {} of plan {plan}?",
                host.target.destination,
                checks.join(", ")
            ),
            blocks: vec![BriefBlock::Markdown {
                text: format!(
                    "The check host {} ({}) is off. Powering it on costs while it runs; Sambl powers it off after {} without use. Without an answer within {wait} the check runs on this PC.\n\nTo stop being asked, set power-on to auto: `sambl check-host power --auto`.",
                    host.target.destination,
                    host.power.name(),
                    match host.power.idle() {
                        Some(idle) => crate::setup::human(idle),
                        None => "never (idle power-off is off)".into(),
                    },
                ),
            }],
            answer_spec: Some(BriefAnswerKind::Action),
            default_answer: None,
            timeout_secs: None,
            needs_desk: false,
            kind: Some(BRIEF_KIND_CHECK_HOST_POWER_ON.into()),
            actions: vec![
                BriefAction {
                    id: "power-on".into(),
                    label: "Power on".into(),
                    command: Some(Command::CheckHostPower {
                        action: PowerAction::On,
                    }),
                    recommended: true,
                },
                BriefAction {
                    id: "not-now".into(),
                    label: "Not now (run it here)".into(),
                    command: None,
                    recommended: false,
                },
            ],
        })
    }

    /// `CheckHostPower`: the call to make off the lock. `On`
    /// approves an `Ask` power-on; `Off` is refused while a check uses
    /// the host.
    pub(crate) fn check_host_power_job(
        &mut self,
        action: PowerAction,
    ) -> Result<PowerCall, DaemonError> {
        let target = self.machine_host_target()?;
        if target.power.is_none() && action != PowerAction::Status {
            return Err(DaemonError::Rejected(
                "the check host has no power control: set it with `sambl check-host power --scaleway <zone>/<server id>`".into(),
            ));
        }
        match action {
            PowerAction::On => self.checks.hosts.power.approve(&target.host_id),
            PowerAction::Off => {
                if let Some(user) = self.checks.host_user(&target.host_id) {
                    return Err(DaemonError::Rejected(format!(
                        "{user}: Sambl powers {} off once nothing uses it",
                        target.destination
                    )));
                }
            }
            PowerAction::Status => {}
        }
        Ok(PowerCall {
            action,
            states: Arc::clone(&self.checks.hosts),
            target,
        })
    }

    /// What `call` left, as the user sees it; items and briefs in step.
    pub(crate) fn check_host_power_finish(
        &mut self,
        _call: PowerCall,
    ) -> Result<CheckHostPower, DaemonError> {
        if let Err(error) = self.sync_power_attention() {
            tracing::warn!(%error, "check host power items failed");
        }
        self.check_host_power_view()
    }

    /// `CheckHostPower`, all in one (transports without a lock).
    pub(crate) fn check_host_power(
        &mut self,
        action: PowerAction,
    ) -> Result<CheckHostPower, DaemonError> {
        let call = self.check_host_power_job(action)?;
        call.run();
        self.check_host_power_finish(call)
    }

    /// `CheckHostPower { action: On }` as a journaled command (a brief's
    /// answer): approve and power on, off the lock.
    pub(crate) fn check_host_power_on_later(&mut self) -> Result<Vec<u64>, DaemonError> {
        let target = self.machine_host_target()?;
        if target.power.is_none() {
            return Err(DaemonError::Rejected(
                "the check host has no power control".into(),
            ));
        }
        self.checks.hosts.power.approve(&target.host_id);
        power_up_later(Arc::clone(&self.checks.hosts), target);
        self.sync_power_attention()
    }

    /// The power of the check host, from what the daemon knows (no API
    /// call).
    pub(crate) fn check_host_power_view(&self) -> Result<CheckHostPower, DaemonError> {
        let target = self.machine_host_target()?;
        let mut view = CheckHostPower {
            host_id: target.host_id.clone(),
            destination: target.destination.clone(),
            disk: self.checks.hosts.disk(&target.host_id),
            ..CheckHostPower::default()
        };
        let Some(power) = &target.power else {
            return Ok(view);
        };
        let entry = self.checks.hosts.power.entry(&target.host_id);
        let kept_on_by = self
            .powered_hosts()?
            .into_iter()
            .find(|host| host.target.host_id == target.host_id)
            .and_then(|host| host.kept_on_by);
        view.provider = Some(power.name());
        view.state = entry.status;
        view.detail = entry.detail.clone();
        view.since = entry.status.map(|_| entry.since.to_string());
        view.token_file = Some(power.token_file.to_string_lossy().into_owned());
        view.token_set = Token::present(&power.token_file);
        view.power_on = Some(power.settings.power_on);
        view.idle_minutes = Some(power.settings.idle_minutes());
        view.idle_off_at = match (power.idle(), &kept_on_by, entry.status) {
            (Some(idle), None, Some(PowerStatus::Up | PowerStatus::Starting)) => {
                Some(wall_at(entry.last_used + idle))
            }
            _ => None,
        };
        view.kept_on_by = kept_on_by;
        Ok(view)
    }
}
