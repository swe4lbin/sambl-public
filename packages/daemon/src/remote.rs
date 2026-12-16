//! Remote access (docs/remote-access.md): paired devices, one-time pairing
//! codes and the scope each device's token grants on `/cmd`. The opt-in
//! remote listener that uses them lives in `http.rs`.
//!
//! The journal records settings, devices (token SHA-256 only) and an audit
//! event per remote write; the daemon replays them at open. Pairing codes
//! and last-seen times are memory only: a restart cancels an open code, and
//! last-seen restarts from the newest pairing or journaled write.
use crate::{Daemon, DaemonError};
use sambl_wire::{
    BriefResponder, Command, Event, RemoteDevice, RemoteDeviceInfo, RemotePairing, RemoteSettings,
    RemoteStatusInfo, TailscaleReport,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock};

/// How long a pairing code stays valid.
pub(crate) const PAIRING_TTL_MS: u64 = 5 * 60 * 1000;
/// Wrong guesses after which an open pairing code is dropped.
const PAIRING_MAX_FAILURES: u32 = 5;
/// The cookie `POST /pair` sets, for the PWA's fetches and its event stream.
pub(crate) const DEVICE_COOKIE: &str = "sambl_device";
/// Pairing code symbols: no 0/O, 1/I/L.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";

struct Pairing {
    code: String,
    expires_at: u64,
    failures: u32,
}

#[derive(Default)]
pub(crate) struct RemoteState {
    pub(crate) settings: RemoteSettings,
    /// Paired, unrevoked devices in pairing order.
    devices: Vec<RemoteDevice>,
    /// Their grants and last-seen times, for the remote listener.
    pub(crate) directory: Arc<DeviceDirectory>,
    pairing: Option<Pairing>,
    /// The remote listener's bound address, set by its thread.
    pub(crate) listening: Option<String>,
    /// Why it could not bind, set by its thread.
    pub(crate) error: Option<String>,
}

/// Paired devices' grants (by token SHA-256), their last-seen times and
/// the remote settings, shared with the remote listener: it checks a
/// device token and follows the settings without the daemon lock, which a
/// long command may hold for seconds (docs/mobile/phone-diagnosis.md,
/// cause 4). [`RemoteState`] publishes every change here.
#[derive(Default)]
pub(crate) struct DeviceDirectory {
    grants: RwLock<HashMap<String, Grant>>,
    last_seen: Mutex<HashMap<String, u64>>,
    settings: RwLock<RemoteSettings>,
}

impl DeviceDirectory {
    /// The grant of `token`'s device, if it is paired and not revoked;
    /// counts as the device being seen at `now`.
    pub(crate) fn authenticate(&self, token: &str, now: u64) -> Option<Grant> {
        let hash = token_sha256(token);
        let grant = self
            .grants
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(&hash)
            .cloned()?;
        self.seen(&grant.device_id, now);
        Some(grant)
    }

    pub(crate) fn is_active(&self, device_id: &str) -> bool {
        self.grants
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .values()
            .any(|grant| grant.device_id == device_id)
    }

    pub(crate) fn settings(&self) -> RemoteSettings {
        self.settings
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn seen(&self, device_id: &str, at: u64) {
        let mut seen = self.last_seen.lock().unwrap_or_else(|p| p.into_inner());
        let last = seen.entry(device_id.to_owned()).or_default();
        *last = (*last).max(at);
    }

    fn last_seen(&self, device_id: &str) -> Option<u64> {
        self.last_seen
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(device_id)
            .copied()
    }
}

/// What an authenticated device may do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Grant {
    pub(crate) device_id: String,
    pub(crate) allow_terminal_input: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PairError {
    NoCode,
    Expired,
    Wrong,
}

impl std::fmt::Display for PairError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            PairError::NoCode => "no pairing code is open; start pairing on the computer again",
            PairError::Expired => "the pairing code expired; start pairing on the computer again",
            PairError::Wrong => "wrong pairing code",
        })
    }
}

/// Lowercase hex SHA-256 of a device token.
pub(crate) fn token_sha256(token: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(token.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn random_bytes<const N: usize>() -> Result<[u8; N], DaemonError> {
    let mut bytes = [0u8; N];
    getrandom::fill(&mut bytes)
        .map_err(|e| DaemonError::Rejected(format!("no system randomness: {e}")))?;
    Ok(bytes)
}

impl RemoteState {
    /// The state `events` leave, published to `directory` (the one the
    /// remote listener already holds).
    pub(crate) fn replay(directory: Arc<DeviceDirectory>, events: &[Event]) -> Self {
        directory
            .last_seen
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
        let mut state = Self {
            directory,
            ..Self::default()
        };
        for event in events {
            state.apply(event);
        }
        state.publish();
        state
    }

    /// Hand the devices' grants and the settings to the directory.
    fn publish(&self) {
        let grants = self
            .devices
            .iter()
            .map(|d| {
                (
                    d.token_sha256.clone(),
                    Grant {
                        device_id: d.id.clone(),
                        allow_terminal_input: d.allow_terminal_input,
                    },
                )
            })
            .collect();
        *self
            .directory
            .grants
            .write()
            .unwrap_or_else(|p| p.into_inner()) = grants;
        *self
            .directory
            .settings
            .write()
            .unwrap_or_else(|p| p.into_inner()) = self.settings.clone();
    }

    pub(crate) fn apply(&mut self, event: &Event) {
        let millis = |at: &str| at.parse::<u64>().unwrap_or(0);
        match event {
            Event::RemoteSettingsChanged { settings } => self.settings = settings.clone(),
            Event::RemoteDevicePaired { device } => {
                self.devices.retain(|d| d.id != device.id);
                self.devices.push(device.clone());
                self.seen(&device.id, millis(&device.paired_at));
            }
            Event::RemoteDeviceChanged {
                device_id,
                allow_terminal_input,
            } => {
                if let Some(device) = self.devices.iter_mut().find(|d| d.id == *device_id) {
                    device.allow_terminal_input = *allow_terminal_input;
                }
            }
            Event::RemoteDeviceRevoked { device_id, .. } => {
                self.devices.retain(|d| d.id != *device_id);
                self.directory
                    .last_seen
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .remove(device_id);
            }
            Event::RemoteWrite { device_id, at, .. } if self.is_active(device_id) => {
                self.seen(device_id, millis(at));
                return;
            }
            _ => return,
        }
        self.publish();
    }

    fn seen(&mut self, device_id: &str, at: u64) {
        self.directory.seen(device_id, at);
    }

    /// Open a code, replacing any earlier one. Returns when it expires.
    pub(crate) fn start_pairing(&mut self, code: String, now: u64) -> u64 {
        let expires_at = now + PAIRING_TTL_MS;
        self.pairing = Some(Pairing {
            code,
            expires_at,
            failures: 0,
        });
        expires_at
    }

    /// Use up the open code. A code works once; an expired one, or one
    /// guessed wrong too often, is dropped.
    pub(crate) fn redeem(&mut self, code: &str, now: u64) -> Result<(), PairError> {
        let pairing = self.pairing.as_mut().ok_or(PairError::NoCode)?;
        if now > pairing.expires_at {
            self.pairing = None;
            return Err(PairError::Expired);
        }
        if !code.trim().eq_ignore_ascii_case(&pairing.code) {
            pairing.failures += 1;
            if pairing.failures >= PAIRING_MAX_FAILURES {
                self.pairing = None;
            }
            return Err(PairError::Wrong);
        }
        self.pairing = None;
        Ok(())
    }

    pub(crate) fn is_active(&self, device_id: &str) -> bool {
        self.devices.iter().any(|d| d.id == device_id)
    }

    fn infos(&self, push_enabled: impl Fn(&str) -> Option<bool>) -> Vec<RemoteDeviceInfo> {
        self.devices
            .iter()
            .map(|d| RemoteDeviceInfo {
                id: d.id.clone(),
                name: d.name.clone(),
                paired_at: d.paired_at.clone(),
                last_seen: self.directory.last_seen(&d.id).map(|at| at.to_string()),
                allow_terminal_input: d.allow_terminal_input,
                push_enabled: push_enabled(&d.id),
            })
            .collect()
    }
}

/// A paired device answers briefs as itself: whatever the request claims,
/// `by` becomes the device and `by_id` its id, so the inbox, the desktop and
/// "already answered by" name it. Its push commands are about itself only.
pub(crate) fn stamp_device(grant: &Grant, cmd: &mut Command) {
    match cmd {
        Command::BriefAnswer { by, by_id, .. } | Command::BriefDismiss { by, by_id, .. } => {
            *by = Some(BriefResponder::Device);
            *by_id = Some(grant.device_id.clone());
        }
        Command::BriefEscalate { by, .. } => *by = Some(grant.device_id.clone()),
        Command::PushSubscribe { device_id, .. }
        | Command::PushSetEnabled { device_id, .. }
        | Command::PushPresence { device_id, .. }
        | Command::PushTest { device_id } => *device_id = Some(grant.device_id.clone()),
        _ => {}
    }
}

/// Leading characters that make a line a Claude Code command rather than
/// text: `/` runs a slash command (`/model` can change the machine's real
/// Claude Code defaults) and `!` a shell command without a permission prompt.
const COMMAND_PREFIXES: [char; 2] = ['/', '!'];

/// Why a phone-role device may not send a line starting with a command
/// prefix; the phone chat shows it.
pub(crate) const COMMAND_LINE_REFUSED: &str = "a line from this device cannot start with / (Claude Code slash command) or ! (shell mode); turn on \"Allow terminal input\" for this device on the computer to send one";

/// Whether `text` starts like a Claude Code command (`COMMAND_PREFIXES`).
pub(crate) fn starts_as_command(text: &str) -> bool {
    text.trim_start().starts_with(COMMAND_PREFIXES)
}

/// A phone-role line for the orchestrator: plain text the harness types and
/// submits, so no control characters (Enter, Esc, Ctrl+C would answer
/// dialogs or interrupt) and no leading command prefix.
pub(crate) fn phone_line_ok(text: &str) -> bool {
    !text.chars().any(char::is_control) && !starts_as_command(text)
}

/// What a remote device needs for a command.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Access {
    /// Any paired device; not journaled.
    Read,
    /// Any paired device (the phone role); journaled.
    Phone,
    /// A device with "Allow terminal input". Some of these are phone-role
    /// in narrow cases (`Daemon::remote_permits`).
    Terminal,
    /// Never over the remote listener.
    Desktop,
}

/// The access each command needs. Exhaustive on purpose: a new command
/// cannot reach a phone before someone decides it may.
pub(crate) fn access(cmd: &Command) -> Access {
    use Command as C;
    match cmd {
        C::Snapshot
        | C::SnapshotLean { .. }
        | C::SessionTail { .. }
        | C::RunLandPreview { .. }
        | C::KnowledgePreview { .. }
        | C::KnowledgeLint { .. }
        | C::KnowledgeShow { .. }
        | C::KnowledgeSearch { .. }
        // Creates the workspace's Coordinator when missing, nothing else.
        | C::RoleList { .. }
        | C::RoleShow { .. }
        | C::RoleStateHistory { .. }
        | C::MessageShow { .. }
        | C::MessageList { .. }
        | C::RunBranchTips { .. }
        | C::RepoBranches { .. }
        | C::ScratchList { .. }
        | C::Usage { .. }
        | C::CheckStatus { .. }
        | C::CheckLog { .. }
        // A fetch (`fetch`) changes only remote-tracking refs.
        | C::ReleaseStatus { .. }
        | C::ReleaseLast { .. }
        | C::PlanArchiveSuggestions { .. }
        | C::DecisionList { .. }
        // Names, commands and logs' paths; never output.
        | C::WorkspaceProdShow { .. }
        | C::ProdLog { .. }
        // Its own foreground state, memory only.
        | C::PushPresence { .. } => Access::Read,
        // Run land needs the preview's SHAs, message send `from: user`.
        C::PlanAcceptProposed { .. }
        | C::AttentionDismiss { .. }
        | C::MessageSend { .. }
        | C::RunLand { .. }
        // A release brief for the user; its Push is the brief's answer.
        | C::ReleasePropose { .. }
        | C::ReleasePush { .. }
        // Refused unless it is the answer to its push approval brief.
        | C::CloudPushApprove { .. }
        // A cloud step's item actions: run it here, start it again.
        | C::StageRunLocally { .. }
        | C::PlanVerifyLocally { .. }
        | C::CloudStartRetry { .. }
        | C::CloudRetryUnconfirmed { .. }
        | C::ReleaseProposeSha { .. }
        | C::ReleasePushSha { .. }
        // The user's rule or promise for the Coordinator.
        | C::DecisionRecord { .. }
        | C::RunSetBaseBranch { .. }
        | C::WorkspaceSetBaseBranch { .. }
        // Answering a daemon item's brief also needs what its action does.
        | C::BriefAnswer { .. }
        | C::BriefWithdraw { .. }
        | C::BriefDismiss { .. }
        | C::BriefRestore { .. }
        | C::BriefEscalate { .. }
        | C::BriefSetNeedsDesk { .. }
        // Powering the check host on or off: an Ask brief's answer.
        | C::CheckHostPower { .. }
        | C::WorkspaceCheckHostPower { .. }
        // Its own push subscription (`stamp_device`).
        | C::PushSubscribe { .. }
        | C::PushSetEnabled { .. }
        | C::PushTest { .. }
        // A pin: archives and deletes nothing.
        | C::RunSetKept { .. } => Access::Phone,
        C::SessionSend { .. }
        | C::PlanEditStage { .. }
        | C::PlanRemoveStage { .. }
        | C::SessionResize { .. }
        | C::AgentSpawn { .. }
        | C::AgentKill { .. }
        | C::PaneClose { .. }
        | C::PaneSleep { .. }
        | C::PaneWake { .. }
        | C::PaneMoveAccount { .. }
        | C::PanesWakePrevious
        | C::SessionCreate { .. }
        | C::SessionLand { .. }
        | C::SessionDiscard { .. }
        | C::SessionPromote { .. }
        | C::WorktreeCreate { .. }
        | C::WorktreeList { .. }
        | C::WorktreeMerge { .. }
        | C::WorktreePrune { .. }
        | C::PlanAddStage { .. }
        | C::PlanMoveStage { .. }
        | C::RunCreate { .. }
        | C::RunFork { .. }
        | C::RunEdit { .. }
        | C::RunStart { .. }
        | C::RunSetArchived { .. }
        | C::RunsSetArchived { .. }
        | C::WorkspaceSetArchived { .. }
        | C::RunSetSettings { .. }
        | C::RunSetPaused { .. }
        | C::WorkspaceRename { .. }
        | C::KnowledgeResolve { .. }
        | C::KnowledgeWrite { .. }
        | C::RoleCreate { .. }
        | C::RoleEdit { .. }
        | C::RoleSave { .. }
        | C::RoleRevert { .. }
        | C::RoleClaimPlan { .. }
        | C::KnowledgeMark { .. }
        | C::KnowledgeRelease { .. }
        | C::KnowledgePin { .. }
        | C::WorkspaceSetDiskSettings { .. }
        | C::WorkspaceSetArchiveSuggest { .. }
        | C::WorkspaceSetSetupCommand { .. }
        | C::SetCheckHost { .. }
        | C::WorkspaceSetCheckHost { .. }
        // Claude accounts: read-only on the phone.
        | C::ClaudeAccountAdd { .. }
        | C::ClaudeAccountEdit { .. }
        | C::ClaudeAccountRemove { .. }
        | C::ClaudeAccountSetup { .. }
        | C::CheckHostTest { .. }
        | C::CheckHostKey { .. }
        | C::WorkspaceSetClaudeTrust { .. }
        | C::WorkspaceSetClaudeUsageStatusLine { .. }
        | C::WorkspaceSetClaudeAccount { .. }
        | C::WorkspaceSetCloudWorkers { .. }
        | C::WorkspaceSetCloudDenyPaths { .. }
        | C::WorkspaceSetCloudAllowPaths { .. }
        | C::WorkspaceSetCloudDefaults { .. }
        | C::CloudPushAskAgain { .. }
        | C::AttemptNudge { .. }
        | C::AttemptRestart { .. }
        | C::RunAddResolutionStage { .. }
        | C::RunAttachArtifact { .. }
        | C::RunSetNotes { .. }
        | C::PlanSetHandover { .. }
        | C::RunResolveSliderSuggestion { .. }
        | C::AttemptRiskyResolve { .. }
        | C::WorkspaceSetTesting { .. }
        | C::WorkspaceSetPlanSliderDefaults { .. }
        | C::CheckCancel { .. }
        | C::CheckRerun { .. }
        | C::CheckProposeFix { .. }
        // A named read check the user added.
        | C::ProdCheckRun { .. }
        // Types the held text into the pane regardless of its screen.
        | C::InputTypeAnyway { .. } => Access::Terminal,
        // Agents' own callbacks, global settings and remote access itself.
        C::PlanUpdateStage { .. }
        // The production config: the user at the desk only.
        | C::WorkspaceProdSet { .. }
        | C::WorkspaceProdCheckAdd { .. }
        | C::WorkspaceProdCheckRemove { .. }
        | C::WorkerHeartbeat { .. }
        | C::WorkerDone { .. }
        | C::WorkerProgress { .. }
        | C::WorkerRepoAdd { .. }
        | C::AgentWaiting { .. }
        | C::AgentDigest { .. }
        | C::BriefCreate { .. }
        | C::RunSuggestSlider { .. }
        // The asking CLI's long poll: it takes delivery of the answer and
        // holds back typing it into the session, so not a read.
        | C::BriefWait { .. }
        | C::LeaseGrant { .. }
        | C::LeaseRelease { .. }
        | C::KnowledgePropose { .. }
        | C::KnowledgeProposeRiskyMiss { .. }
        | C::KnowledgeReview { .. }
        | C::CheckStart { .. }
        | C::SettingsSet { .. }
        | C::RemoteSetSettings { .. }
        | C::RemoteStatus
        | C::RemoteTailscale
        | C::RemoteSetupTailscale { .. }
        | C::RemoteCheck
        | C::RemotePairStart
        | C::RemoteDeviceSet { .. }
        | C::RemoteDeviceRevoke { .. }
        // Opens files and folders on the computer itself.
        | C::PathOpen { .. } => Access::Desktop,
    }
}

/// The command's wire `kind`, for the audit.
pub(crate) fn command_kind(cmd: &Command) -> String {
    serde_json::to_value(cmd)
        .ok()
        .and_then(|v| v["kind"].as_str().map(str::to_owned))
        .unwrap_or_else(|| "unknown".into())
}

/// Hosts the remote listener answers to: the public URL's host and a
/// specific listen address. Loopback is accepted too, for a local proxy
/// that rewrites `Host`; tokens are required either way.
pub(crate) fn remote_hosts(settings: &RemoteSettings) -> Vec<String> {
    let mut hosts = Vec::new();
    if let Some(host) = url_host(&settings.public_url) {
        hosts.push(host);
    }
    if let Ok(addr) = settings.listen.trim().parse::<std::net::SocketAddr>() {
        if !addr.ip().is_unspecified() && !addr.ip().is_loopback() {
            hosts.push(addr.ip().to_string());
        }
    }
    hosts
}

/// Lowercase host of `scheme://host[:port][/...]`.
pub(crate) fn url_host(url: &str) -> Option<String> {
    let rest = url.trim().split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = crate::http::authority_host(authority);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

impl Daemon {
    pub(crate) fn load_remote(&mut self) -> Result<(), DaemonError> {
        let directory = Arc::clone(&self.remote.directory);
        let events = self.journal.events_with_kind_prefix("remote-")?;
        self.remote = RemoteState::replay(directory, &events);
        Ok(())
    }

    fn append_remote(&mut self, event: Event) -> Result<u64, DaemonError> {
        let seq = self.journal.append(&event)?;
        self.remote.apply(&event);
        Ok(seq)
    }

    pub(crate) fn remote_settings(&self) -> RemoteSettings {
        self.remote.settings.clone()
    }

    pub(crate) fn set_remote_listener(&mut self, listening: Option<String>, error: Option<String>) {
        self.remote.listening = listening;
        self.remote.error = error;
    }

    pub(crate) fn remote_status(&mut self) -> RemoteStatusInfo {
        let push: HashMap<String, bool> = self
            .remote
            .devices
            .iter()
            .map(|d| d.id.clone())
            .collect::<Vec<_>>()
            .into_iter()
            .filter_map(|id| self.push_enabled(&id).map(|on| (id, on)))
            .collect();
        RemoteStatusInfo {
            settings: self.remote.settings.clone(),
            listening: self.remote.listening.clone(),
            error: self.remote.error.clone(),
            devices: self.remote.infos(|id| push.get(id).copied()),
            pair_problem: self.pair_problem(),
        }
    }

    /// Why a phone can't open a pairing link (`tailscale::phone_unreachable`
    /// of the public URL).
    fn pair_problem(&self) -> Option<String> {
        crate::tailscale::phone_unreachable(&self.remote.settings.public_url).map(|why| {
            format!("Your phone can't reach this address. {why} Set up Tailscale first.")
        })
    }

    /// The settings and the listener's bound address, for work done
    /// outside the daemon lock.
    pub(crate) fn remote_listener_view(&self) -> (RemoteSettings, Option<String>) {
        (self.remote.settings.clone(), self.remote.listening.clone())
    }

    /// `RemoteTailscale` under the daemon lock (the pipe transport).
    pub(crate) fn remote_tailscale_report(&self) -> TailscaleReport {
        let (settings, listening) = self.remote_listener_view();
        let status = crate::tailscale::status_now(&settings.listen);
        crate::tailscale::report(&settings, listening.as_deref(), status)
    }

    /// After `tailscale::setup_now`: on success save the public URL and turn
    /// remote access on; then report.
    pub(crate) fn remote_finish_tailscale(
        &mut self,
        (status, result, ran): crate::tailscale::Setup,
    ) -> Result<TailscaleReport, DaemonError> {
        use crate::tailscale::SetupStop;
        let mut stop = None;
        match &result {
            Ok(url) => {
                let mut settings = self.remote.settings.clone();
                settings.enabled = true;
                settings.public_url = url.clone();
                if settings.listen.trim().is_empty() {
                    settings.listen = sambl_wire::DEFAULT_REMOTE_LISTEN.into();
                }
                if settings != self.remote.settings {
                    self.execute(Command::RemoteSetSettings { settings })?;
                }
            }
            Err(e) => stop = Some(e.clone()),
        }
        let (settings, listening) = self.remote_listener_view();
        // The listener thread binds within a second of a change: a fresh
        // setup counts it as listening on its address.
        let listening = listening.or_else(|| result.is_ok().then(|| settings.listen.clone()));
        let mut report = crate::tailscale::report(&settings, listening.as_deref(), status);
        report.ran = ran;
        report.set_up = result.is_ok();
        match stop {
            Some(SetupStop::Conflict(what)) => {
                report.error = Some(format!(
                    "tailscale serve already uses port 443 ({what}); replace it only if you no longer need it"
                ));
                report.conflict = Some(what);
            }
            Some(SetupStop::NotReady) => {
                report.error = Some("Tailscale is not ready for phone access yet".into())
            }
            Some(SetupStop::Failed) => {
                report.error = Some("tailscale serve failed; see its output".into())
            }
            None => {}
        }
        Ok(report)
    }

    pub(crate) fn remote_pair_start(&mut self) -> Result<RemotePairing, DaemonError> {
        let settings = &self.remote.settings;
        if !settings.enabled {
            return Err(DaemonError::Rejected(
                "remote access is off; turn it on first".into(),
            ));
        }
        // A code for a link no phone can open would only invite a QR scan
        // that fails: set up Tailscale (or a reachable public URL) first.
        if let Some(problem) = self.pair_problem() {
            return Err(DaemonError::Rejected(problem));
        }
        let base = settings.public_url.trim().trim_end_matches('/').to_owned();
        let code: String = random_bytes::<8>()?
            .iter()
            .map(|b| CODE_ALPHABET[*b as usize % CODE_ALPHABET.len()] as char)
            .collect();
        let expires_at = self.remote.start_pairing(code.clone(), Self::now_millis());
        Ok(RemotePairing {
            url: format!("{base}/?pair={code}"),
            code,
            expires_at: expires_at.to_string(),
        })
    }

    /// Exchange a pairing code for a new device; returns its id and token.
    pub(crate) fn remote_pair(
        &mut self,
        code: &str,
        name: &str,
    ) -> Result<(String, String), DaemonError> {
        self.remote
            .redeem(code, Self::now_millis())
            .map_err(|e| DaemonError::Rejected(e.to_string()))?;
        let token = format!(
            "sd_{}",
            random_bytes::<32>()?
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect::<String>()
        );
        let name: String = name.trim().chars().take(60).collect();
        let device = RemoteDevice {
            id: self.fresh_id("device"),
            name: if name.is_empty() {
                "Phone".into()
            } else {
                name
            },
            token_sha256: token_sha256(&token),
            paired_at: Self::now_millis().to_string(),
            allow_terminal_input: false,
        };
        let id = device.id.clone();
        self.append_remote(Event::RemoteDevicePaired { device })?;
        Ok((id, token))
    }

    /// The device a token belongs to; counts as seen now.
    /// The paired devices, for the remote listener's checks off the lock.
    pub(crate) fn device_directory(&self) -> Arc<DeviceDirectory> {
        Arc::clone(&self.remote.directory)
    }

    pub(crate) fn remote_device_active(&self, device_id: &str) -> bool {
        self.remote.is_active(device_id)
    }

    /// Whether `grant` may run `cmd`; the error says why not.
    pub(crate) fn remote_permits(&self, grant: &Grant, cmd: &Command) -> Result<(), String> {
        let denied = |why: &str| Err(format!("not allowed from this device: {why}"));
        match access(cmd) {
            Access::Read => Ok(()),
            Access::Desktop => denied("only the computer running Sambl can do this"),
            Access::Phone => match cmd {
                Command::RunLand { expect, .. } if expect.is_empty() => {
                    denied("land from the landing preview")
                }
                Command::MessageSend { from, .. }
                    if from != "user" && !grant.allow_terminal_input =>
                {
                    denied("messages are sent as the user")
                }
                Command::MessageSend { body, .. }
                    if starts_as_command(body) && !grant.allow_terminal_input =>
                {
                    denied(COMMAND_LINE_REFUSED)
                }
                // A brief answer's body is typed into the session as it is,
                // without the message header: terminal input, in effect.
                Command::MessageSend { message_type, .. }
                    if message_type == crate::briefs::BRIEF_ANSWER_MESSAGE
                        && !grant.allow_terminal_input =>
                {
                    denied("brief answers go through the brief")
                }
                Command::BriefAnswer {
                    brief_id, answer, ..
                } if !grant.allow_terminal_input
                    && self.extends_allowlist(brief_id, answer) =>
                {
                    denied("\"Always allow\" needs \"Allow terminal input\" for this device; answer Allow once or Deny")
                }
                // Every effect, not just the first: a daemon brief may run
                // several commands.
                Command::BriefAnswer {
                    brief_id, answer, ..
                } => self
                    .brief_answer_effects(brief_id, answer)
                    .iter()
                    .try_for_each(|effect| self.remote_permits(grant, effect)),
                _ => Ok(()),
            },
            Access::Terminal if grant.allow_terminal_input => Ok(()),
            Access::Terminal if self.phone_may(cmd) => match cmd {
                Command::SessionSend { text, .. } if starts_as_command(text) => {
                    denied(COMMAND_LINE_REFUSED)
                }
                Command::SessionSend { text, .. } if !phone_line_ok(text) => {
                    denied("a line from this device is plain text: no control keys")
                }
                _ => Ok(()),
            },
            Access::Terminal => denied("turn on \"Allow terminal input\" for this device"),
        }
    }

    /// The phone-role cases of terminal-access commands: a message line to a
    /// plan's live orchestrator, and editing or rejecting proposed stages.
    fn phone_may(&self, cmd: &Command) -> bool {
        let proposed = |run_id, stage_id| matches!(self.journal.stage(run_id, stage_id), Ok(Some(stage)) if !stage.accepted);
        match cmd {
            Command::SessionSend {
                agent_id, raw: false, ..
            } => self
                .journal
                .agents()
                .ok()
                .and_then(|agents| agents.into_iter().find(|a| a.id == *agent_id))
                .is_some_and(|agent| {
                    matches!(self.live_orchestrator(&agent.run_id), Ok(Some(id)) if id == *agent_id)
                }),
            Command::PlanEditStage {
                run_id, stage_id, ..
            }
            | Command::PlanRemoveStage {
                run_id, stage_id, ..
            } => proposed(run_id, stage_id),
            _ => false,
        }
    }

    /// Journal one remote write (or refusal) with its device.
    pub(crate) fn remote_audit(
        &mut self,
        grant: &Grant,
        cmd: &Command,
        allowed: bool,
        error: Option<String>,
        trace_id: Option<String>,
    ) {
        let event = Event::RemoteWrite {
            device_id: grant.device_id.clone(),
            command: command_kind(cmd),
            allowed,
            error,
            trace_id,
            at: Self::now_millis().to_string(),
        };
        if let Err(error) = self.append_remote(event) {
            tracing::warn!(%error, "journaling a remote write failed");
        }
    }

    pub(crate) fn execute_remote(&mut self, cmd: Command) -> Result<Vec<u64>, DaemonError> {
        let known = |state: &RemoteState, id: &str| {
            if state.is_active(id) {
                Ok(())
            } else {
                Err(DaemonError::Rejected(format!("unknown device {id}")))
            }
        };
        let event = match cmd {
            Command::RemoteSetSettings { settings } => {
                if settings.enabled {
                    settings
                        .listen
                        .trim()
                        .parse::<std::net::SocketAddr>()
                        .map_err(|_| {
                            DaemonError::Rejected(format!(
                                "listen address '{}' is not ip:port",
                                settings.listen
                            ))
                        })?;
                }
                let public = settings.public_url.trim();
                if !public.is_empty()
                    && (!(public.starts_with("https://") || public.starts_with("http://"))
                        || url_host(public).is_none())
                {
                    return Err(DaemonError::Rejected(format!(
                        "public URL '{public}' must be http(s)://host"
                    )));
                }
                Event::RemoteSettingsChanged { settings }
            }
            Command::RemoteDeviceSet {
                device_id,
                allow_terminal_input,
            } => {
                known(&self.remote, &device_id)?;
                Event::RemoteDeviceChanged {
                    device_id,
                    allow_terminal_input,
                }
            }
            Command::RemoteDeviceRevoke { device_id } => {
                known(&self.remote, &device_id)?;
                Event::RemoteDeviceRevoked {
                    device_id,
                    at: Self::now_millis().to_string(),
                }
            }
            other => {
                return Err(DaemonError::Rejected(format!(
                    "{} is served by the HTTP daemon",
                    command_kind(&other)
                )))
            }
        };
        let revoked = match &event {
            Event::RemoteDeviceRevoked { device_id, .. } => Some(device_id.clone()),
            _ => None,
        };
        let seq = self.append_remote(event)?;
        if let Some(device_id) = revoked {
            self.push_forget(&device_id);
        }
        Ok(vec![seq])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_device_answers_briefs_as_itself_whatever_it_claims() {
        let grant = Grant {
            device_id: "dev-7".into(),
            allow_terminal_input: false,
        };
        let mut answer = Command::BriefAnswer {
            brief_id: "brief-1".into(),
            answer: Default::default(),
            by: Some(BriefResponder::Orchestrator),
            by_id: Some("agent-1".into()),
        };
        stamp_device(&grant, &mut answer);
        let Command::BriefAnswer { by, by_id, .. } = answer else {
            unreachable!()
        };
        assert_eq!(by, Some(BriefResponder::Device));
        assert_eq!(by_id.as_deref(), Some("dev-7"));

        let mut escalate = Command::BriefEscalate {
            brief_id: "brief-1".into(),
            by: Some("daemon".into()),
            note: None,
        };
        stamp_device(&grant, &mut escalate);
        let Command::BriefEscalate { by, .. } = escalate else {
            unreachable!()
        };
        assert_eq!(by.as_deref(), Some("dev-7"));
    }

    #[test]
    fn a_phone_cannot_type_through_messages_brief_waits_or_control_keys() {
        let daemon = Daemon::in_memory().unwrap();
        let phone = Grant {
            device_id: "dev-1".into(),
            allow_terminal_input: false,
        };
        let terminal = Grant {
            allow_terminal_input: true,
            ..phone.clone()
        };
        let message = |message_type: &str| Command::MessageSend {
            run_id: sambl_wire::RunId("run-1".into()),
            from: "user".into(),
            to: "agent-2".into(),
            message_type: message_type.into(),
            subject: String::new(),
            body: "ship it".into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        };
        assert!(daemon
            .remote_permits(&phone, &message("user_request"))
            .is_ok());
        let spoofed = message(crate::briefs::BRIEF_ANSWER_MESSAGE);
        assert!(daemon.remote_permits(&phone, &spoofed).is_err());
        assert!(daemon.remote_permits(&terminal, &spoofed).is_ok());
        let wait = Command::BriefWait {
            brief_id: "brief-1".into(),
            timeout_ms: 0,
        };
        assert_eq!(access(&wait), Access::Desktop);

        assert!(phone_line_ok("ship it, then run the tests"));
        assert!(!phone_line_ok("y\r"));
        assert!(!phone_line_ok("\u{1b}"));
        assert!(!phone_line_ok("  !del /q *"));
        assert!(!phone_line_ok("/model"));
    }

    /// The phone app's New plan sheet: create a plan, start it with the
    /// request, pause and resume it, or open a session. Terminal-level, as
    /// at the desk: a device with "Allow terminal input" may, the phone role
    /// is told which switch to turn on.
    #[test]
    fn a_device_creates_and_starts_plans_only_with_terminal_input() {
        let daemon = Daemon::in_memory().unwrap();
        let phone = Grant {
            device_id: "dev-1".into(),
            allow_terminal_input: false,
        };
        let terminal = Grant {
            allow_terminal_input: true,
            ..phone.clone()
        };
        let run_id = || sambl_wire::RunId("run-1".into());
        let commands = [
            Command::RunCreate {
                name: "Retry policy".into(),
                root: "C:/work/acme-web".into(),
                base_branches: Vec::new(),
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                by: None,
            },
            Command::RunStart {
                run_id: run_id(),
                request: Some("Make the retries configurable".into()),
                by: None,
            },
            Command::RunSetNotes {
                run_id: run_id(),
                notes: "Make the retries configurable".into(),
                by: None,
            },
            Command::RunSetPaused {
                run_id: run_id(),
                paused: true,
                stop_workers: false,
                by: None,
            },
            Command::SessionCreate {
                root: "C:/work/acme-web".into(),
                title: "Look around".into(),
                agent_cli: None,
                mode: Default::default(),
                panes: 1,
                claude_skip_permissions: None,
                claude_account: None,
            },
        ];
        for cmd in &commands {
            let kind = command_kind(cmd);
            assert_eq!(access(cmd), Access::Terminal, "{kind}");
            assert!(daemon.remote_permits(&terminal, cmd).is_ok(), "{kind}");
            let refused = daemon.remote_permits(&phone, cmd).unwrap_err();
            assert!(
                refused.contains("Allow terminal input"),
                "{kind}: {refused}"
            );
        }
    }

    /// Claude Code runs a line starting with `/` (slash commands: `/model`
    /// changes the machine's real defaults) or `!` (shell mode): a phone
    /// without terminal input sends neither, as a chat message or a line.
    #[test]
    fn a_phone_without_terminal_input_sends_no_slash_or_shell_lines() {
        let daemon = Daemon::in_memory().unwrap();
        let phone = Grant {
            device_id: "dev-1".into(),
            allow_terminal_input: false,
        };
        let terminal = Grant {
            allow_terminal_input: true,
            ..phone.clone()
        };
        let chat = |body: &str| Command::MessageSend {
            run_id: sambl_wire::RunId("run-1".into()),
            from: "user".into(),
            to: "agent-2".into(),
            message_type: "message".into(),
            subject: String::new(),
            body: body.into(),
            stage_id: None,
            attempt_id: None,
            urgent: false,
            forward_of: None,
        };
        for line in ["/model", "  /config", "!rm -rf .", "\n/model opus"] {
            let refused = daemon.remote_permits(&phone, &chat(line)).unwrap_err();
            assert!(refused.contains("cannot start with /"), "{line}: {refused}");
            assert!(daemon.remote_permits(&terminal, &chat(line)).is_ok());
        }
        assert!(daemon
            .remote_permits(&phone, &chat("use /tmp, not !important"))
            .is_ok());
        // A line typed into the orchestrator (a phone-role session-send).
        let line = Command::SessionSend {
            agent_id: sambl_wire::AgentId("agent-2".into()),
            text: "/model".into(),
            trace_id: String::new(),
            raw: false,
        };
        assert!(daemon.remote_permits(&phone, &line).is_err());
        assert!(daemon.remote_permits(&terminal, &line).is_ok());
    }

    #[test]
    fn no_pairing_code_for_an_address_a_phone_cannot_open() {
        let mut daemon = Daemon::in_memory().unwrap();
        let set = |daemon: &mut Daemon, public_url: &str| {
            daemon
                .execute_remote(Command::RemoteSetSettings {
                    settings: RemoteSettings {
                        enabled: true,
                        public_url: public_url.into(),
                        ..Default::default()
                    },
                })
                .unwrap();
        };
        for url in [
            "",
            "http://127.0.0.1:4500",
            "http://localhost:4500",
            "http://[::1]:4500",
        ] {
            set(&mut daemon, url);
            let refused = daemon.remote_pair_start().unwrap_err().to_string();
            assert!(refused.contains("can't reach"), "{url}: {refused}");
            assert!(daemon.remote_status().pair_problem.is_some(), "{url}");
        }
        set(&mut daemon, "https://desk.tail1234.ts.net/");
        assert_eq!(daemon.remote_status().pair_problem, None);
        let pairing = daemon.remote_pair_start().unwrap();
        assert_eq!(
            pairing.url,
            format!("https://desk.tail1234.ts.net/?pair={}", pairing.code)
        );
    }

    #[test]
    fn a_pairing_code_works_once_and_only_before_it_expires() {
        let mut state = RemoteState::default();
        assert_eq!(state.redeem("ABCD", 0), Err(PairError::NoCode));
        let expires = state.start_pairing("ABCD2345".into(), 1_000);
        assert_eq!(state.redeem("WRONG", 1_001), Err(PairError::Wrong));
        assert_eq!(state.redeem("abcd2345", 1_002), Ok(()), "case-insensitive");
        assert_eq!(
            state.redeem("ABCD2345", 1_003),
            Err(PairError::NoCode),
            "reused"
        );

        state.start_pairing("EFGH6789".into(), 1_000);
        assert_eq!(
            state.redeem("EFGH6789", expires + 1),
            Err(PairError::Expired)
        );
        assert_eq!(state.redeem("EFGH6789", 1_000), Err(PairError::NoCode));

        state.start_pairing("JKMN2345".into(), 0);
        for _ in 0..PAIRING_MAX_FAILURES {
            assert_eq!(state.redeem("NOPE", 1), Err(PairError::Wrong));
        }
        assert_eq!(
            state.redeem("JKMN2345", 1),
            Err(PairError::NoCode),
            "guessing drops it"
        );
    }

    #[test]
    fn scope_keeps_terminals_agents_and_settings_from_the_phone_role() {
        use sambl_wire::{AgentId, RunId};
        let read = Command::SessionTail {
            agent_id: AgentId("a".into()),
            max_bytes: 10,
            after: None,
        };
        let raw = Command::SessionSend {
            agent_id: AgentId("a".into()),
            text: "x".into(),
            trace_id: String::new(),
            raw: true,
        };
        let land = Command::RunLand {
            run_id: RunId("run-1".into()),
            repos: None,
            expect: Vec::new(),
            skip_verify: None,
            allow_failed: None,
            by: None,
        };
        assert_eq!(access(&read), Access::Read);
        assert_eq!(access(&land), Access::Phone);
        assert_eq!(access(&raw), Access::Terminal);
        assert_eq!(
            access(&Command::AgentKill {
                agent_id: AgentId("a".into())
            }),
            Access::Terminal
        );
        assert_eq!(
            access(&Command::WorktreeList { repo: ".".into() }),
            Access::Terminal
        );
        assert_eq!(access(&Command::RemotePairStart), Access::Desktop);
        assert_eq!(command_kind(&raw), "session-send");
    }

    /// A clicked path opens on the computer: no phone, whatever it may do.
    #[test]
    fn a_remote_device_cannot_open_paths_on_the_computer() {
        let daemon = Daemon::in_memory().unwrap();
        let open = Command::PathOpen {
            path: "C:/Windows/notepad.exe".into(),
            base: None,
            reveal: true,
        };
        assert_eq!(access(&open), Access::Desktop);
        assert_eq!(command_kind(&open), "path-open");
        for allow_terminal_input in [false, true] {
            let grant = Grant {
                device_id: "dev-1".into(),
                allow_terminal_input,
            };
            let refused = daemon.remote_permits(&grant, &open).unwrap_err();
            assert!(refused.contains("only the computer"), "{refused}");
        }
    }

    #[test]
    fn a_phone_answers_daemon_briefs_only_with_what_their_action_needs() {
        let mut daemon = Daemon::in_memory().unwrap();
        daemon
            .journal
            .append(&Event::AttentionUpserted {
                item: sambl_wire::AttentionItem {
                    id: sambl_wire::STALE_WORKTREES_ATTENTION_ID.into(),
                    label: "Stale worktrees".into(),
                    kind: Some(sambl_wire::ATTENTION_STALE_WORKTREES.into()),
                    worktrees: vec![sambl_wire::WorktreeEntry {
                        path: "C:/w/old".into(),
                        reason: "unmerged commits".into(),
                        ..Default::default()
                    }],
                    ..Default::default()
                },
            })
            .unwrap();
        let prune = Command::BriefAnswer {
            brief_id: sambl_wire::STALE_WORKTREES_ATTENTION_ID.into(),
            answer: sambl_wire::BriefAnswer {
                action: Some("prune-all".into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        };
        let grant = |allow_terminal_input| Grant {
            device_id: "dev-1".into(),
            allow_terminal_input,
        };
        // Pruning is terminal-level, through its brief too.
        assert!(daemon.remote_permits(&grant(false), &prune).is_err());
        assert!(daemon.remote_permits(&grant(true), &prune).is_ok());
        assert_eq!(
            access(&Command::BriefCreate {
                run_id: sambl_wire::RunId("run-1".into()),
                from: "agent-1".into(),
                attempt_id: None,
                stage_id: None,
                to: Default::default(),
                urgency: Default::default(),
                title: "?".into(),
                blocks: Vec::new(),
                answer_spec: None,
                default_answer: None,
                timeout_secs: None,
                needs_desk: false,
                brief_kind: None,
                permission: None,
            }),
            Access::Desktop
        );
    }
}
