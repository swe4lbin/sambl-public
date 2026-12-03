//! Checks on a remote Linux or macOS host over SSH (docs/adr/007-remote-check-host.md).
//!
//! The machine has one check host (`GlobalSettings::check_host`), which
//! every workspace uses unless its override turns it off
//! (`WorkspaceSettings::check_host`). A check places its commands there,
//! except those in the workspace's `WorkspaceCheckHost::local_commands` and
//! the Verify step's merge. Before its first
//! remote command the check's thread makes sure the host is up (a probe at
//! most a minute old), then syncs the checkout: each repo's work tree as a
//! commit (`sync::snapshot_commit`, uncommitted and untracked files
//! included, the local checkout untouched), pushed into the host's bare
//! mirror and checked out in the remote checkout of the local one. Remote
//! commands run through the runner (`runner.sh`) in a memory-capped
//! systemd scope (on macOS a process group under a soft RSS cap, ADR-007
//! section 10); their output streams into the check log. A host that
//! cannot be used makes the check run here, and say so (`Check::remote`).
//!
//! Remote checks of all workspaces take turns on the host's own slots
//! (`CheckHost::slots`), never on the local heavy-job slot (`checks`).

mod out;
pub(crate) mod power;
mod power_daemon;
mod scaleway;
pub(crate) mod ssh;
pub(crate) mod sync;
pub(crate) mod trim;
pub(crate) mod watch;

use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sambl_wire::*;

use crate::awake::{AwakeClock, Deadline};
use crate::{setup, Daemon, DaemonError};

use power::{PowerAsk, PowerControl};
use ssh::{HostKeys, Ssh};
pub(crate) use watch::StepLimits;

/// The runner, installed on the host by its content hash.
const RUNNER: &str = include_str!("runner.sh");

/// The runner as it goes to the host: LF only, whatever the checkout did.
fn runner_text() -> String {
    RUNNER.replace("\r\n", "\n")
}

/// How long a host that failed stays down before a check tries it again.
const DOWN_FOR: Duration = Duration::from_secs(120);

/// How often a check waiting for its host (`CheckHostFallback::Wait`)
/// probes it.
pub(crate) const WAIT_POLL: Duration = Duration::from_secs(120);

/// A probe younger than this is trusted.
const PROBE_FRESH: Duration = Duration::from_secs(60);

/// How often a booting host is probed.
const BOOT_POLL: Duration = Duration::from_secs(10);

/// Free space the host must keep under its base folder.
const MIN_FREE_MB: u64 = 5 * 1024;

fn sha256_hex(text: &str) -> String {
    use sha2::Digest;
    sha2::Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// A short hash of `text`, for names.
pub(crate) fn short_hash(text: &str) -> u64 {
    u64::from_str_radix(&sha256_hex(text)[..16], 16).unwrap_or(0)
}

/// The host's id: the first 12 hex of SHA-256 over destination, port and
/// base folder. Workspaces naming the same host share its slots.
pub(crate) fn host_id(host: &CheckHost) -> String {
    sha256_hex(&format!(
        "{}\n{}\n{}",
        host.destination.trim(),
        host.port(),
        host.base_dir.trim()
    ))[..12]
        .to_string()
}

/// Letters, digits, `.`, `_` and `-` of `text` (others as `_`), at most
/// `max` of them.
fn tidy(text: &str, max: usize) -> String {
    text.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .take(max)
        .collect::<String>()
        .trim_matches('.')
        .to_string()
}

/// The workspace's folder on the host: its root's name plus 8 hex of its id.
pub(crate) fn workspace_slug(workspace_id: &str) -> String {
    let name = workspace_id
        .trim_end_matches('/')
        .rsplit(['/', ':'])
        .next()
        .unwrap_or_default();
    let name = tidy(name, 24);
    let hash = format!("{:08x}", short_hash(workspace_id) as u32);
    if name.is_empty() {
        hash
    } else {
        format!("{name}-{hash}")
    }
}

/// The remote checkout of a local one: its folder name plus 8 hex of its
/// path, so a worker's checks reuse one remote checkout.
pub(crate) fn checkout_key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/").to_lowercase();
    let name = tidy(
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default()
            .as_str(),
        40,
    );
    format!("{name}-{:08x}", short_hash(&text) as u32)
}

/// Whether `pattern` (exact, or with `*` for any text) matches `text`.
fn glob_match(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let mut rest = text;
    for (index, part) in parts.iter().enumerate() {
        if index == 0 {
            let Some(after) = rest.strip_prefix(part) else {
                return false;
            };
            rest = after;
        } else if index == parts.len() - 1 {
            return rest.ends_with(part);
        } else {
            match rest.find(part) {
                Some(at) => rest = &rest[at + part.len()..],
                None => return false,
            }
        }
    }
    true
}

/// Whether `command` always runs on this PC
/// (`WorkspaceCheckHost::local_commands`).
pub(crate) fn runs_locally(local_commands: &[String], command: &str) -> bool {
    let command = command.trim();
    local_commands
        .iter()
        .map(|pattern| pattern.trim())
        .filter(|pattern| !pattern.is_empty())
        .any(|pattern| glob_match(pattern, command))
}

/// `check-12` and friends: what may go on a remote command line.
fn safe_id(id: &str) -> String {
    tidy(id, 64)
}

/// Everything a check needs to reach a host. Built under the daemon lock,
/// used on the check's thread.
#[derive(Clone, Debug)]
pub(crate) struct HostTarget {
    pub host_id: String,
    pub destination: String,
    pub port: u16,
    pub base_dir: String,
    /// The workspace's folder on the host (`workspace_slug`).
    pub ws: String,
    /// The daemon's journal id: units and refs of its checks carry it.
    pub instance: String,
    pub ssh_program: Result<PathBuf, String>,
    pub known_hosts: PathBuf,
    pub identity: PathBuf,
    pub host_key: Option<String>,
    pub memory_limit_mb: Option<u64>,
    pub slots: u32,
    pub boot_wait: Duration,
    /// How often a host that does not answer is probed while it boots.
    pub boot_poll: Duration,
    /// Who powers it on and off; `None` = nobody.
    pub power: Option<power::PowerTarget>,
    /// What a check does while the host cannot be used, and the highest
    /// level that still runs here meanwhile (`CheckHost::fallback`,
    /// `CheckHost::local_up_to`, default applied).
    pub fallback: CheckHostFallback,
    pub local_up_to: TestLevel,
    /// How often a check waiting for the host probes it (`WAIT_POLL`).
    pub wait_poll: Duration,
    /// Temporary index files of the snapshots.
    pub scratch: PathBuf,
}

impl HostTarget {
    pub fn ssh(&self) -> Result<Ssh, String> {
        Ok(Ssh {
            program: self.ssh_program.clone()?,
            destination: self.destination.clone(),
            port: self.port,
            alias: format!("sambl-{}", self.host_id),
            known_hosts: self.known_hosts.clone(),
            identity: self.identity.clone(),
        })
    }

    /// The remote command that runs the runner's `verb`.
    pub fn runner(&self, verb: &str) -> String {
        format!("sh {} {verb}", self.runner_path())
    }

    fn runner_path(&self) -> String {
        format!(
            "{}/bin/sambl-remote-{}.sh",
            self.base_dir,
            &sha256_hex(&runner_text())[..8]
        )
    }

    /// Whether a check at `level` waits for the host while it cannot be
    /// used (`CheckHost::waits_for`).
    pub fn waits_for(&self, level: Option<TestLevel>) -> bool {
        self.fallback == CheckHostFallback::Wait
            && level.is_none_or(|level| level > self.local_up_to)
    }

    /// A remote command's memory cap in MiB (0 = none).
    pub fn memory_mb(&self, probe: &Probe) -> u64 {
        match self.memory_limit_mb {
            Some(mb) => mb,
            None => probe
                .memory_mb
                .map(|total| total.saturating_sub(1024) / u64::from(self.slots.max(1)))
                .unwrap_or(0),
        }
    }
}

/// What a probe found on a host.
#[derive(Clone, Debug, Default)]
pub(crate) struct Probe {
    pub git: Option<String>,
    pub systemd: Option<String>,
    pub memory_mb: Option<u64>,
    pub disk_free_mb: Option<u64>,
    /// `darwin` on macOS; `None` on Linux (its probe names no OS).
    pub os: Option<String>,
    /// macOS: `ok` when `ps -A -o pgid=,rss=` works, else what it said.
    pub ps: Option<String>,
    /// macOS: how a command gets a process group of its own (`setsid`,
    /// `job-control`), or `none (...)`.
    pub group: Option<String>,
    /// macOS: whether the base folder's volume tells `a` from `A`.
    pub case_sensitive: Option<bool>,
}

impl Probe {
    pub(crate) fn parse(text: &str) -> Self {
        let mut probe = Probe::default();
        for line in text.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim();
            match key {
                "git" if !value.is_empty() => probe.git = Some(value.to_string()),
                "systemd" => probe.systemd = Some(value.to_string()),
                "mem_mb" => probe.memory_mb = value.parse().ok(),
                "free_mb" => probe.disk_free_mb = value.parse().ok(),
                "os" if !value.is_empty() => probe.os = Some(value.to_string()),
                "ps" => probe.ps = Some(value.to_string()),
                "group" => probe.group = Some(value.to_string()),
                "case_sensitive" => probe.case_sensitive = Some(value == "yes"),
                _ => {}
            }
        }
        probe
    }

    /// A macOS host: process groups instead of systemd scopes.
    pub fn is_darwin(&self) -> bool {
        self.os.as_deref() == Some("darwin")
    }

    /// What a macOS host lacks to run checks, each with its fix.
    pub fn missing(&self) -> Vec<String> {
        if !self.is_darwin() {
            return Vec::new();
        }
        let mut missing = Vec::new();
        if self.git.is_none() {
            missing.push("git (brew install git, or xcode-select --install)".to_string());
        }
        if self.ps.as_deref() != Some("ok") {
            missing.push(format!(
                "a ps that lists process groups and their RSS (`ps -A -o pgid=,rss=` said: {}; /bin/ps of macOS does)",
                self.ps.as_deref().filter(|ps| !ps.is_empty()).unwrap_or("nothing")
            ));
        }
        if !matches!(self.group.as_deref(), Some("setsid" | "job-control")) {
            missing.push(format!(
                "a way to start a process group of its own ({}): perl with POSIX (macOS ships /usr/bin/perl) or a sh with job control",
                self.group.as_deref().unwrap_or("no answer")
            ));
        }
        missing
    }

    /// Why checks cannot run there, if they cannot.
    pub(crate) fn problem(&self, destination: &str) -> Option<String> {
        if self.is_darwin() {
            let missing = self.missing();
            if !missing.is_empty() {
                return Some(format!(
                    "{destination} (macOS) lacks {}",
                    missing.join("; and ")
                ));
            }
        } else if self.git.is_none() {
            return Some(format!("{destination} has no git"));
        }
        match self.systemd.as_deref() {
            _ if self.is_darwin() => {}
            Some("ok") => {}
            other => {
                return Some(format!(
                    "systemd's user manager on {destination} cannot cap memory ({}); run `loginctl enable-linger <user>` there",
                    other.unwrap_or("no answer")
                ))
            }
        }
        if self.disk_free_mb.is_some_and(|free| free < MIN_FREE_MB) {
            return Some(format!(
                "the remote disk has under 5 GiB free on {destination}"
            ));
        }
        None
    }
}

/// Why a probe failed.
#[derive(Clone, Debug)]
pub(crate) struct ProbeError {
    pub reason: String,
    /// The connection failed (as opposed to a host that answered wrong).
    pub unreachable: bool,
    /// The host offered a key other than the pinned one.
    pub key_changed: bool,
    /// What the runner's probe found, when it answered.
    pub found: Option<Box<Probe>>,
}

/// An ssh failure, read from its stderr.
fn ssh_failure(destination: &str, reply: &ssh::Reply) -> ProbeError {
    let stderr = reply.stderr.to_lowercase();
    let key_changed = stderr.contains("host identification has changed")
        || stderr.contains("host key verification failed");
    let login = stderr.contains("permission denied");
    let reason = if key_changed {
        format!("{destination} offers a host key other than the pinned one")
    } else if login {
        format!(
            "{destination} refused the login ({}); add the key's public half to its authorized_keys",
            reply.ssh_error()
        )
    } else {
        format!("{destination} cannot be reached ({})", reply.ssh_error())
    };
    ProbeError {
        reason,
        unreachable: !key_changed && !login,
        key_changed,
        found: None,
    }
}

/// Install the runner on the host.
fn install_runner(target: &HostTarget, ssh: &Ssh) -> Result<(), ProbeError> {
    let path = target.runner_path();
    let remote = format!(
        "mkdir -p {base}/bin && cat > {path}.$$ && mv -f {path}.$$ {path}",
        base = target.base_dir
    );
    let reply = ssh::call(
        ssh.command(HostKeys::Pinned, &ssh.known_hosts, &remote),
        runner_text().as_bytes(),
        Duration::from_secs(60),
    )
    .map_err(|reason| ProbeError {
        reason,
        unreachable: false,
        key_changed: false,
        found: None,
    })?;
    if reply.code == Some(ssh::SSH_ERROR) || reply.code.is_none() {
        return Err(ssh_failure(&target.destination, &reply));
    }
    if !reply.ok() {
        return Err(ProbeError {
            reason: format!(
                "could not install the runner in {}/bin on {}: {}",
                target.base_dir,
                target.destination,
                reply.ssh_error()
            ),
            unreachable: false,
            key_changed: false,
            found: None,
        });
    }
    Ok(())
}

/// Probe the host: the runner (installed when missing), git, systemd (on
/// macOS ps and process groups), RAM and free disk.
pub(crate) fn probe(target: &HostTarget) -> Result<Probe, ProbeError> {
    let fail = |reason: String| ProbeError {
        reason,
        unreachable: false,
        key_changed: false,
        found: None,
    };
    if target.host_key.is_none() {
        return Err(fail(format!(
            "no host key of {} is pinned: run `sambl check-host test`, then pin it",
            target.destination
        )));
    }
    let ssh = target.ssh().map_err(fail)?;
    let mut installed = false;
    loop {
        let reply = ssh::call(
            ssh.command(HostKeys::Pinned, &ssh.known_hosts, &target.runner("probe")),
            &ssh::header(&[]),
            Duration::from_secs(30),
        )
        .map_err(fail)?;
        if reply.code == Some(ssh::SSH_ERROR) || reply.code.is_none() {
            return Err(ssh_failure(&target.destination, &reply));
        }
        let text = reply.text();
        if text.lines().any(|line| line == "runner=ok") {
            let probe = Probe::parse(&text);
            return match probe.problem(&target.destination) {
                Some(problem) => Err(ProbeError {
                    found: Some(Box::new(probe)),
                    ..fail(problem)
                }),
                None => Ok(probe),
            };
        }
        if installed {
            return Err(fail(format!(
                "the runner does not start on {}: {}",
                target.destination,
                reply.ssh_error()
            )));
        }
        install_runner(target, &ssh)?;
        installed = true;
    }
}

/// What the daemon knows about a host.
enum HostState {
    Up {
        probe: Probe,
        at: Instant,
    },
    Down {
        reason: String,
        until: Instant,
        /// Epoch ms it was first found down (kept while it stays down).
        since_ms: u64,
    },
}

/// The hosts' states and the remote checkouts in use, shared with the
/// check threads.
#[derive(Default)]
pub(crate) struct HostStates {
    states: Mutex<HashMap<String, HostState>>,
    /// `<host id>/<ws>/<checkout key>` of checks syncing or running there,
    /// and of remote checkouts a trim may remove.
    busy: Mutex<HashSet<String>>,
    /// Each host's disk, as its last probe or trim saw it.
    disk: Mutex<HashMap<String, CheckHostDisk>>,
    /// A trim runs (`trim`).
    pub(crate) trimming: AtomicBool,
    /// The hosts' power (`power`).
    pub power: power::PowerBook,
}

/// A host a check cannot use: why, and whether its key changed.
#[derive(Clone, Debug)]
pub(crate) struct Unusable {
    pub reason: String,
    pub key_changed: bool,
}

impl HostStates {
    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, HostState>> {
        self.states
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Why the host is down, while it is.
    pub fn known_down(&self, host_id: &str) -> Option<String> {
        match self.lock().get(host_id) {
            Some(HostState::Down { reason, until, .. }) if Instant::now() < *until => {
                Some(reason.clone())
            }
            _ => None,
        }
    }

    /// Epoch ms the host was first found down, while no probe found it up
    /// since.
    pub fn down_since(&self, host_id: &str) -> Option<u64> {
        match self.lock().get(host_id) {
            Some(HostState::Down { since_ms, .. }) => Some(*since_ms),
            _ => None,
        }
    }

    /// Forget what is known of the host (a test of it passed).
    pub fn forget(&self, host_id: &str) {
        self.lock().remove(host_id);
    }

    pub fn mark_down(&self, host_id: &str, reason: &str) {
        let mut states = self.lock();
        let since_ms = match states.get(host_id) {
            Some(HostState::Down { since_ms, .. }) => *since_ms,
            _ => crate::clock::wall_millis(),
        };
        states.insert(
            host_id.to_string(),
            HostState::Down {
                reason: reason.to_string(),
                until: Instant::now() + DOWN_FOR,
                since_ms,
            },
        );
    }

    fn mark_up(&self, host_id: &str, probe: &Probe) {
        self.lock().insert(
            host_id.to_string(),
            HostState::Up {
                probe: probe.clone(),
                at: Instant::now(),
            },
        );
        if let Some(free) = probe.disk_free_mb {
            let mut disks = self.disks();
            let disk = disks.entry(host_id.to_string()).or_default();
            disk.free_mb = Some(free);
            disk.at = crate::clock::wall_millis().to_string();
        }
    }

    /// Whether the host answered its last probe and has not failed or
    /// been powered off since.
    pub fn is_up(&self, host_id: &str) -> bool {
        matches!(self.lock().get(host_id), Some(HostState::Up { .. }))
    }

    fn disks(&self) -> std::sync::MutexGuard<'_, HashMap<String, CheckHostDisk>> {
        self.disk
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// The host's disk as last seen.
    pub fn disk(&self, host_id: &str) -> Option<CheckHostDisk> {
        self.disks().get(host_id).cloned()
    }

    pub(crate) fn set_disk(&self, host_id: &str, disk: CheckHostDisk) {
        self.disks().insert(host_id.to_string(), disk);
    }

    /// The host, up: a fresh probe, else one now. An unreachable host is
    /// powered on by its provider (`PowerControl`; with `PowerOn::Ask` once
    /// the user approves) and waited for up to its boot wait. `asker` is
    /// the check, for an `Ask` brief. `again`: probe even while the host
    /// counts as down (a check waiting for it). Blocking; on the check's
    /// thread.
    pub fn ensure_up(
        &self,
        target: &HostTarget,
        asker: Option<&PowerAsk>,
        stop: &AtomicBool,
        log: &mut std::fs::File,
        again: bool,
    ) -> Result<Probe, Unusable> {
        self.power.touch(&target.host_id);
        match self.lock().get(&target.host_id) {
            Some(HostState::Up { probe, at }) if at.elapsed() < PROBE_FRESH => {
                return Ok(probe.clone())
            }
            Some(HostState::Down { reason, until, .. }) if !again && Instant::now() < *until => {
                return Err(Unusable {
                    reason: reason.clone(),
                    key_changed: false,
                })
            }
            _ => {}
        }
        // The boot (or approval) wait counts awake time: a PC asleep
        // meanwhile does not give up on the host the moment it wakes.
        let since = crate::awake::stopwatch(&AwakeClock::system());
        let mut told = false;
        let mut asked = false;
        let stop_asking = || {
            if let Some(asker) = asker {
                self.power.stop_asking(&target.host_id, &asker.check_id);
            }
        };
        let down = |reason: String| {
            stop_asking();
            self.mark_down(&target.host_id, &reason);
            Err(Unusable {
                reason,
                key_changed: false,
            })
        };
        loop {
            match probe(target) {
                Ok(probe) => {
                    stop_asking();
                    self.mark_up(&target.host_id, &probe);
                    self.power.ssh_up(&target.host_id);
                    return Ok(probe);
                }
                Err(error) if error.unreachable && !stop.load(Ordering::SeqCst) => {
                    match &target.power {
                        None => {
                            if let Err(why) = power::NoPower.ensure_up() {
                                return down(format!("{}; {why}", error.reason));
                            }
                        }
                        Some(power) if power.ask() && !self.power.approved(&target.host_id) => {
                            let Some(asker) = asker else {
                                return down(format!(
                                    "{}; powering it on needs your approval",
                                    error.reason
                                ));
                            };
                            if !asked {
                                asked = true;
                                self.power.ask(&target.host_id, asker.clone());
                                let _ = writeln!(
                                    log,
                                    "# {} is off: asked you to approve powering on {}; waiting up to {}",
                                    target.destination,
                                    power.name(),
                                    setup::human(target.boot_wait)
                                );
                            }
                        }
                        Some(power) => {
                            stop_asking();
                            if let Err(why) =
                                self.power.power_up(&target.host_id, &*power.control())
                            {
                                return down(format!(
                                    "{}; powering it on failed: {why}",
                                    error.reason
                                ));
                            }
                            if !told {
                                told = true;
                                let _ = writeln!(
                                    log,
                                    "# {} does not answer: powering on {}; waiting up to {} for it",
                                    target.destination,
                                    power.name(),
                                    setup::human(target.boot_wait)
                                );
                            }
                        }
                    }
                    if since.awake() + target.boot_poll > target.boot_wait {
                        let waited = setup::human(since.elapsed());
                        return down(if asked && !self.power.approved(&target.host_id) {
                            format!(
                                "{} is off and nobody approved powering it on within {waited}",
                                target.destination
                            )
                        } else {
                            format!("{} still booting after {waited}", target.destination)
                        });
                    }
                    std::thread::sleep(target.boot_poll);
                }
                Err(error) => {
                    stop_asking();
                    self.mark_down(&target.host_id, &error.reason);
                    return Err(Unusable {
                        reason: error.reason,
                        key_changed: error.key_changed,
                    });
                }
            }
        }
    }

    /// Hold remote checkout `key` of `target`: wait while another check
    /// syncs or runs there. `None` when stopped meanwhile.
    pub fn claim(
        self: &Arc<Self>,
        target: &HostTarget,
        key: &str,
        stop: &AtomicBool,
    ) -> Option<CheckoutClaim> {
        let name = format!("{}/{}/{key}", target.host_id, target.ws);
        loop {
            {
                let mut busy = self.busy.lock().unwrap_or_else(|p| p.into_inner());
                if busy.insert(name.clone()) {
                    return Some(CheckoutClaim {
                        states: Arc::clone(self),
                        name,
                    });
                }
            }
            if stop.load(Ordering::SeqCst) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    }
}

impl HostStates {
    /// Hold remote checkout `<ws>/<key>` of host `host_id` unless a check
    /// holds it (for a trim: no waiting).
    pub fn try_claim(
        self: &Arc<Self>,
        host_id: &str,
        ws: &str,
        key: &str,
    ) -> Option<CheckoutClaim> {
        let name = format!("{host_id}/{ws}/{key}");
        let mut busy = self.busy.lock().unwrap_or_else(|p| p.into_inner());
        busy.insert(name.clone()).then(|| CheckoutClaim {
            states: Arc::clone(self),
            name,
        })
    }
}

/// A remote checkout a check holds; freed when dropped.
pub(crate) struct CheckoutClaim {
    states: Arc<HostStates>,
    name: String,
}

impl Drop for CheckoutClaim {
    fn drop(&mut self) {
        self.states
            .busy
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&self.name);
    }
}

/// What a check needs to run its remote steps.
#[derive(Clone)]
pub(crate) struct RemoteJob {
    pub target: HostTarget,
    pub states: Arc<HostStates>,
    pub place: CheckWhere,
    /// The local checkout's root: step dirs map below it.
    pub root: PathBuf,
    /// Each Git repo of the check (rel, local dir); ("", root) for one repo.
    pub repos: Vec<(String, PathBuf)>,
    /// The remote checkout's name (`checkout_key`).
    pub key: String,
    /// The local checkout it mirrors; `None` for one shared by checkouts
    /// made for each check (after landing).
    pub local: Option<PathBuf>,
    /// The workspace's own setup command per repo, for a remote setup step
    /// that runs here after a fallback (`None`: it is skipped here).
    pub local_setup: HashMap<String, Option<String>>,
    /// The check's workspace and plan (an `Ask` power-on brief names them).
    pub workspace_id: String,
    pub run_id: RunId,
    /// While the host cannot be used the check waits for it instead of
    /// running here (`HostTarget::waits_for`).
    pub wait: bool,
}

impl RemoteJob {
    /// `dir` relative to the root, with `/` ("." = the root); `None` when it
    /// is not below it.
    pub fn rel_dir(&self, dir: &str) -> Option<String> {
        let normalize = |path: &Path| {
            path.to_string_lossy()
                .replace('\\', "/")
                .trim_end_matches('/')
                .to_string()
        };
        let root = normalize(&self.root);
        let dir = normalize(Path::new(dir));
        let (root_cmp, dir_cmp) = if cfg!(windows) {
            (root.to_lowercase(), dir.to_lowercase())
        } else {
            (root.clone(), dir.clone())
        };
        if dir_cmp == root_cmp {
            return Some(".".into());
        }
        let rest = dir_cmp.strip_prefix(&format!("{root_cmp}/"))?;
        // The original case of the part below the root.
        let rel = &dir[dir.len() - rest.len()..];
        (!rel.split('/').any(|part| part == "..")).then(|| rel.to_string())
    }
}

/// How a remote step ended.
pub(crate) struct StepEnd {
    pub status: CheckState,
    pub detail: Option<String>,
    /// The scope's OOM kills and memory peak, when it had any.
    pub memory_hit: Option<String>,
    /// The connection broke: later checks treat the host as down.
    pub lost: bool,
}

/// What a remote step runs.
pub(crate) struct RemoteStep<'a> {
    pub job: &'a RemoteJob,
    pub check_id: &'a str,
    pub index: usize,
    pub dir: String,
    pub command: &'a str,
    pub memory_mb: u64,
    /// The runner records a passing setup step as `<slug>.setup`.
    pub setup_state: Option<(String, String)>,
    /// The step's local `VERIFY_OUT` (`CheckJob::out_dir/<index>`): the
    /// remote one is copied into it after the command.
    pub out_dir: PathBuf,
    /// Its plan base variables (`check_base`): the runner exports each
    /// whose commit its repo has on the host.
    pub bases: Vec<crate::check_base::BaseVar>,
    /// Its no-output watchdog and command limit (`watch`).
    pub limits: StepLimits,
    /// What its limits count: awake time (tests replace it).
    pub awake: &'a AwakeClock,
}

/// The runner's `SAMBL-REMOTE` lines of a step.
#[derive(Default)]
struct Marks {
    exit: Option<i32>,
    oom: Option<(u64, u64)>,
    /// macOS: the cap is the runner's RSS watchdog, not a cgroup.
    soft_cap: bool,
    last_ssh_line: Option<String>,
}

/// Run one remote step until it exits, times out or is stopped; its output
/// goes into `log` as it comes. `deadline` and the step's own limits
/// (`watch`: no output for too long, its command limit) count this PC's
/// awake time: the runner on the host enforces the time left until the
/// earlier of the deadline and the command limit when the step starts
/// (plus a minute) on its own, in the host's time, so a step that runs on
/// while this PC sleeps is still stopped there.
pub(crate) fn run_step(
    step: &RemoteStep,
    log: &std::fs::File,
    deadline: &Deadline,
    stop: &AtomicBool,
    timed_out: &dyn Fn() -> String,
) -> StepEnd {
    let end = |status, detail: String| StepEnd {
        status,
        detail: Some(detail),
        memory_hit: None,
        lost: false,
    };
    let target = &step.job.target;
    let ssh = match target.ssh() {
        Ok(ssh) => ssh,
        Err(error) => return end(CheckState::Fail, error),
    };
    let unit = format!(
        "sambl-{}-{}-{}",
        safe_id(&target.instance),
        safe_id(step.check_id),
        step.index
    );
    let limits = watch::Running::start(&step.limits, step.awake, deadline);
    let watch = Arc::new(watch::Watch::new(step.awake));
    let runtime = limits.remaining().as_secs().saturating_add(60);
    let (state, state_value) = step.setup_state.clone().unwrap_or_default();
    let mem = step.memory_mb.to_string();
    let runtime = runtime.to_string();
    let index = step.index.to_string();
    let (check, instance) = (safe_id(step.check_id), safe_id(&target.instance));
    let bases: Vec<String> = step
        .bases
        .iter()
        .map(|var| {
            let rel = if var.repo.is_empty() {
                ".".to_string()
            } else {
                var.repo.replace('\\', "/")
            };
            format!("{} {} {rel}", var.name, var.commit)
        })
        .collect();
    let mut fields: Vec<(&str, &str)> = vec![
        ("ws", &target.ws),
        ("key", &step.job.key),
        ("unit", &unit),
        ("dir", &step.dir),
        ("cmd", step.command),
        ("check", &check),
        ("instance", &instance),
        ("index", &index),
        ("mem", &mem),
        ("runtime", &runtime),
        ("state", &state),
        ("state_value", &state_value),
    ];
    fields.extend(bases.iter().map(|line| ("plan_base", line.as_str())));
    let input = ssh::header(&fields);
    // The output comes through a pipe the step copies into the log: an
    // append-only log handle is not something every ssh writes to.
    let mut output_log = match log.try_clone() {
        Ok(file) => file,
        Err(error) => return end(CheckState::Fail, format!("log: {error}")),
    };
    let mut command = ssh.command(HostKeys::Pinned, &ssh.known_hosts, &target.runner("run"));
    command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let started = Instant::now();
    let (mut child, tree) = match ssh::spawn_in_tree(command) {
        Ok(started) => started,
        Err(error) => return end(CheckState::Fail, error),
    };
    // The header, then stdin stays open: the remote command's lifeline.
    let mut lifeline = child.stdin.take();
    if let Some(stdin) = lifeline.as_mut() {
        let _ = stdin.write_all(&input);
        let _ = stdin.flush();
    }
    let copier = child.stdout.take().map(|mut stdout| {
        let watch = Arc::clone(&watch);
        std::thread::spawn(move || {
            use std::io::Read;
            let mut buffer = [0u8; 8192];
            loop {
                match stdout.read(&mut buffer) {
                    Ok(0) => break,
                    Ok(n) => {
                        watch.output(&buffer[..n]);
                        let _ = output_log.write_all(&buffer[..n]);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
                    Err(_) => break,
                }
            }
        })
    });
    let marks = Arc::new(Mutex::new(Marks::default()));
    let reader = child.stderr.take().map(|stderr| {
        let marks = Arc::clone(&marks);
        let log = log.try_clone().ok();
        let watch = Arc::clone(&watch);
        std::thread::spawn(move || {
            use std::io::BufRead;
            let mut log = log;
            for line in std::io::BufReader::new(stderr).lines() {
                let Ok(line) = line else { break };
                let mut marks = marks.lock().unwrap_or_else(|p| p.into_inner());
                match line.strip_prefix("SAMBL-REMOTE ") {
                    Some(mark) => {
                        let words: Vec<&str> = mark.split_whitespace().collect();
                        match words.as_slice() {
                            ["exit", code] => marks.exit = code.parse().ok(),
                            ["cap", "soft-rss"] => marks.soft_cap = true,
                            ["oom", kills, "peak", peak] => {
                                marks.oom =
                                    Some((kills.parse().unwrap_or(0), peak.parse().unwrap_or(0)))
                            }
                            ["error", ..] => {
                                if let Some(log) = log.as_mut() {
                                    let _ = writeln!(log, "# remote: {}", &mark[6..]);
                                }
                            }
                            _ => {}
                        }
                    }
                    None if !line.trim().is_empty() => {
                        watch.heard();
                        if let Some(log) = log.as_mut() {
                            let _ = writeln!(log, "# ssh: {line}");
                        }
                        marks.last_ssh_line = Some(line.trim().to_string());
                    }
                    None => watch.heard(),
                }
            }
        })
    });
    // The command's last lines when a limit stopped it, taken before the
    // kill (whatever the kill makes it print is not why it stopped).
    let mut stopped_at = None;
    let halt = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status.code()),
            Ok(None) if stop.load(Ordering::SeqCst) => {
                break Err((CheckState::Cancelled, "cancelled".to_string()))
            }
            Ok(None) => match limits.passed(&watch, step.command, timed_out) {
                // A limit stopped it: what it printed last shows why.
                Some(detail) => {
                    stopped_at = Some(watch.last_lines());
                    break Err((CheckState::Timeout, detail));
                }
                None => std::thread::sleep(Duration::from_millis(100)),
            },
            Err(error) => break Err((CheckState::Fail, format!("wait: {error}"))),
        }
    };
    let result = match halt {
        Err((status, detail)) => {
            // Kill the unit over a second connection, then end ssh: its
            // closed stdin kills the unit too, should the first fail.
            let killed = ssh::call(
                ssh.command(HostKeys::Pinned, &ssh.known_hosts, &target.runner("kill")),
                &ssh::header(&[("unit", &unit)]),
                Duration::from_secs(30),
            );
            if !killed.as_ref().is_ok_and(|reply| reply.ok()) {
                tracing::warn!(unit = %unit, host = %target.destination, "could not kill a remote check command over a second connection");
            }
            drop(lifeline.take());
            if let Some(tree) = &tree {
                let _ = tree.terminate();
            }
            let _ = child.kill();
            let _ = child.wait();
            Err((status, detail))
        }
        Ok(code) => Ok(code),
    };
    drop(lifeline);
    let threads: Vec<_> = [reader, copier].into_iter().flatten().collect();
    if ssh::pipes_closed(|| threads.iter().all(|t| t.is_finished()), tree.as_ref()) {
        for thread in threads {
            let _ = thread.join();
        }
    } else {
        let _ = writeln!(
            &mut &*log,
            "# ssh: ssh ended, but a process it started kept its output open"
        );
    }
    drop(tree);
    let result = match (result, stopped_at) {
        (Err((status, detail)), Some(lines)) => {
            let _ = (&*log).write_all(watch::stopped_tail(&lines).as_bytes());
            Err((status, watch::with_last_line(detail, &lines)))
        }
        (result, _) => result,
    };
    let marks = std::mem::take(&mut *marks.lock().unwrap_or_else(|p| p.into_inner()));
    // The peak goes into the log for every command, not only a capped one,
    // so a passing check shows how close it came to the cap.
    if let Some((_, peak)) = marks.oom.filter(|(_, peak)| *peak > 0) {
        let _ = writeln!(
            &mut &*log,
            "# remote: peak memory {} of {} on {}{}",
            crate::memory::size(peak),
            match step.memory_mb {
                0 => "no cap".to_string(),
                mb => format!("{} cap", crate::memory::size(mb << 20)),
            },
            target.destination,
            if marks.soft_cap {
                " (the RSS of its process group, sampled each second)"
            } else {
                ""
            }
        );
    }
    let memory_hit = marks
        .oom
        .filter(|(kills, _)| *kills > 0)
        .map(|(kills, peak)| {
            format!(
                "{kills} process(es) of `{}` were killed at the {} memory cap on {} (peak {}{})",
                step.command,
                crate::memory::size(step.memory_mb << 20),
                target.destination,
                crate::memory::size(peak),
                if marks.soft_cap {
                    "; the soft macOS cap: the RSS of its process group, sampled each second"
                } else {
                    ""
                }
            )
        });
    let on = &target.destination;
    let end = match result {
        Err((status, detail)) => StepEnd {
            status,
            detail: Some(detail),
            memory_hit,
            lost: false,
        },
        Ok(code) => match (marks.exit, code) {
            (Some(0), _) => StepEnd {
                status: CheckState::Pass,
                detail: None,
                memory_hit,
                lost: false,
            },
            (Some(exit), _) => StepEnd {
                status: CheckState::Fail,
                detail: Some(if exit == 137 && memory_hit.is_some() {
                    let soft = if marks.soft_cap { "soft " } else { "" };
                    format!("was killed at its {soft}memory cap on {on}")
                } else {
                    format!("exited with code {exit} on {on}")
                }),
                memory_hit,
                lost: false,
            },
            (None, Some(ssh::SSH_ERROR)) => StepEnd {
                status: CheckState::Fail,
                detail: Some(format!(
                    "lost the connection to {on} after {}: {}",
                    setup::human(started.elapsed()),
                    marks.last_ssh_line.as_deref().unwrap_or("no message")
                )),
                memory_hit,
                lost: true,
            },
            (None, code) => StepEnd {
                status: CheckState::Fail,
                detail: Some(format!(
                    "the runner on {on} ended without an exit code (ssh exit {}): {}",
                    code.map_or("none".to_string(), |code| code.to_string()),
                    marks.last_ssh_line.as_deref().unwrap_or("no message")
                )),
                memory_hit,
                lost: false,
            },
        },
    };
    // Its VERIFY_OUT, back where a local command leaves it; a cancelled
    // command's is only dropped. A lost host keeps it until `reap`/`trim`.
    if !end.lost {
        out::fetch(step, &ssh, log, end.status != CheckState::Cancelled);
    }
    end
}

/// Stop every leftover unit of journal `instance` on `target` (a restart
/// interrupted its checks). Best effort, on a thread of its own.
pub(crate) fn reap_later(target: HostTarget) {
    let _ = std::thread::Builder::new()
        .name("sambl-check-host-reap".into())
        .spawn(move || {
            let Ok(ssh) = target.ssh() else { return };
            let _ = ssh::call(
                ssh.command(HostKeys::Pinned, &ssh.known_hosts, &target.runner("reap")),
                &ssh::header(&[("instance", &safe_id(&target.instance))]),
                Duration::from_secs(30),
            );
        });
}

/// `SHA256:<base64>` of a known_hosts key ("ssh-ed25519 AAAA...").
pub(crate) fn fingerprint(key: &str) -> Option<String> {
    use base64ct::Encoding;
    use sha2::Digest;
    let blob = key.split_whitespace().nth(1)?;
    let bytes = base64ct::Base64::decode_vec(blob).ok()?;
    let digest = sha2::Sha256::digest(&bytes);
    Some(format!(
        "SHA256:{}",
        base64ct::Base64Unpadded::encode_string(&digest)
    ))
}

/// A known_hosts key as the settings keep it: type and data, one space.
fn normalize_key(key: &str) -> Option<String> {
    let mut words = key.split_whitespace();
    let kind = words.next()?;
    let data = words.next()?;
    (kind.starts_with("ssh-") || kind.starts_with("ecdsa-") || kind.starts_with("sk-"))
        .then(|| format!("{kind} {data}"))
}

/// A probe of `CheckHostTest`, run outside the daemon lock.
pub(crate) struct TestJob {
    host: CheckHost,
    target: HostTarget,
    pin: Option<String>,
}

/// What a `TestJob` found.
pub(crate) struct TestResult {
    probe: CheckHostProbe,
    /// The key to pin.
    pin: Option<String>,
}

impl TestJob {
    /// The host as the settings had it when the job was taken.
    pub fn host(&self) -> &CheckHost {
        &self.host
    }

    pub fn run(self) -> TestResult {
        let target = &self.target;
        let mut report = CheckHostProbe {
            host_id: target.host_id.clone(),
            destination: target.destination.clone(),
            identity_file: target.identity.to_string_lossy().into_owned(),
            public_key: public_key(&target.identity),
            ..CheckHostProbe::default()
        };
        let ssh = match target.ssh() {
            Ok(ssh) => ssh,
            Err(error) => {
                report.problem = Some(error);
                return TestResult {
                    probe: report,
                    pin: None,
                };
            }
        };
        let pinned = target.host_key.as_deref().and_then(normalize_key);
        let mut to_pin = None;
        // The key the host offers, learnt into a file of its own.
        if pinned.is_none() || self.pin.is_some() {
            let learn = target.scratch.join("offered_known_hosts");
            let _ = std::fs::create_dir_all(&target.scratch);
            let _ = std::fs::remove_file(&learn);
            let reply = ssh::call(
                ssh.command(HostKeys::Learn, &learn, "true"),
                b"",
                Duration::from_secs(30),
            );
            let offered = std::fs::read_to_string(&learn).ok().and_then(|text| {
                text.lines().find_map(|line| {
                    let (_, key) = line.split_once(' ')?;
                    normalize_key(key)
                })
            });
            let _ = std::fs::remove_file(&learn);
            match offered {
                Some(key) => {
                    report.reachable = reply.as_ref().is_ok_and(|reply| reply.ok());
                    report.offered_fingerprint = fingerprint(&key);
                    report.offered_key = Some(key);
                }
                None => {
                    report.problem = Some(match reply {
                        Ok(reply) => ssh_failure(&target.destination, &reply).reason,
                        Err(error) => error,
                    });
                    return TestResult {
                        probe: report,
                        pin: None,
                    };
                }
            }
            if let Some(wanted) = &self.pin {
                let want = wanted.trim().trim_start_matches("SHA256:");
                let have = report.offered_fingerprint.clone().unwrap_or_default();
                if have.trim_start_matches("SHA256:") == want && !want.is_empty() {
                    to_pin = report.offered_key.clone();
                    report.pinned = true;
                } else {
                    report.problem = Some(format!(
                        "{} offers the key {have}, not SHA256:{want}: nothing was pinned",
                        target.destination
                    ));
                    return TestResult {
                        probe: report,
                        pin: None,
                    };
                }
            }
        }
        let key = to_pin.clone().or(pinned.clone());
        let Some(key) = key else {
            report.problem = Some(format!(
                "no host key is pinned: compare {} with the fingerprint the host's console shows, then pin it: sambl check-host pin --fingerprint {}",
                report.offered_fingerprint.as_deref().unwrap_or("the fingerprint"),
                report.offered_fingerprint.as_deref().unwrap_or("SHA256:...")
            ));
            return TestResult {
                probe: report,
                pin: None,
            };
        };
        if pinned.as_ref().is_some_and(|pinned| *pinned == key) {
            report.offered_key = None;
            report.offered_fingerprint = None;
        }
        let mut target = target.clone();
        target.host_key = Some(key.clone());
        if let Err(error) = write_known_hosts(&target) {
            report.problem = Some(error);
            return TestResult {
                probe: report,
                pin: to_pin,
            };
        }
        let found = match probe(&target) {
            Ok(probe) => {
                report.reachable = true;
                report.ok = true;
                Some(probe)
            }
            Err(error) => {
                report.reachable = !error.unreachable;
                report.problem = Some(error.reason);
                error.found.map(|probe| *probe)
            }
        };
        if let Some(probe) = found {
            report.systemd = probe.systemd.as_deref() == Some("ok");
            report.os = Some(probe.os.clone().unwrap_or_else(|| "linux".to_string()));
            report.case_sensitive = probe.case_sensitive;
            report.missing = probe.missing();
            report.git = probe.git;
            report.memory_mb = probe.memory_mb;
            report.disk_free_mb = probe.disk_free_mb;
        }
        TestResult {
            probe: report,
            pin: to_pin,
        }
    }
}

/// The public half of the key at `identity`, if any.
fn public_key(identity: &Path) -> Option<String> {
    let mut path = identity.as_os_str().to_owned();
    path.push(".pub");
    std::fs::read_to_string(PathBuf::from(path))
        .ok()
        .map(|text| text.trim().to_string())
        .filter(|text| !text.is_empty())
}

/// Write the pinned key into the host's known_hosts file (when it changed).
fn write_known_hosts(target: &HostTarget) -> Result<(), String> {
    let Some(key) = target.host_key.as_deref().and_then(normalize_key) else {
        return Ok(());
    };
    let text = format!("sambl-{} {key}\n", target.host_id);
    if std::fs::read_to_string(&target.known_hosts).ok().as_deref() == Some(text.as_str()) {
        return Ok(());
    }
    if let Some(dir) = target.known_hosts.parent() {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("create {}: {error}", dir.display()))?;
    }
    std::fs::write(&target.known_hosts, text)
        .map_err(|error| format!("write {}: {error}", target.known_hosts.display()))
}

/// Characters a destination may hold: `user@host` with a plain host name,
/// IPv4 or bracketless IPv6.
fn valid_destination(text: &str) -> bool {
    let Some((user, host)) = text.split_once('@') else {
        return false;
    };
    let plain = |part: &str, extra: &[char]| {
        !part.is_empty()
            && !part.starts_with('-')
            && part.chars().all(|c| {
                c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') || extra.contains(&c)
            })
    };
    plain(user, &[]) && plain(host, &[':'])
}

/// A base folder the runner and the remote shell take without quoting.
fn valid_base_dir(text: &str) -> bool {
    text.starts_with('/')
        && text.len() > 1
        && !text.ends_with('/')
        && !text.split('/').any(|part| part == "..")
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '.' | '_' | '-'))
}

/// `host` as the settings keep it, or why it cannot be.
fn checked_host(mut host: CheckHost) -> Result<CheckHost, String> {
    host.destination = host.destination.trim().to_string();
    host.base_dir = host.base_dir.trim().to_string();
    if !valid_destination(&host.destination) {
        return Err(format!(
            "the destination must be user@address (letters, digits, '.', '-', '_'), not {:?}",
            host.destination
        ));
    }
    if !valid_base_dir(&host.base_dir) {
        return Err(format!(
            "the base folder must be an absolute POSIX path of letters, digits, '/', '.', '-' and '_', not {:?}",
            host.base_dir
        ));
    }
    if host.port == Some(0) {
        return Err("the port must be 1 to 65535".into());
    }
    if host.slots == Some(0) {
        return Err("a check host needs at least 1 slot".into());
    }
    if let Some(key) = &host.host_key {
        match normalize_key(key) {
            Some(key) if fingerprint(&key).is_some() => host.host_key = Some(key),
            _ => {
                return Err(
                    "the host key must be one known_hosts key: \"ssh-ed25519 AAAA...\"".into(),
                )
            }
        }
    }
    if let Some(path) = &host.identity_file {
        if path.contains(['\n', '\r']) || path.trim().is_empty() {
            host.identity_file = None;
        }
    }
    if let Some(power) = &mut host.power {
        match &mut power.provider {
            PowerProvider::Scaleway { zone, server_id } => {
                *zone = zone.trim().to_string();
                *server_id = server_id.trim().to_string();
                if !scaleway::valid_id(zone) || !scaleway::valid_id(server_id) {
                    return Err(format!(
                        "the Scaleway zone and server id are letters, digits and '-' (\"nl-ams-1\", a UUID), not {zone:?} and {server_id:?}"
                    ));
                }
            }
        }
    }
    Ok(host)
}

/// A workspace's override as the settings keep it (`None`: it says
/// nothing the machine's host does not), or why it cannot be.
fn checked_override(mut own: WorkspaceCheckHost) -> Result<Option<WorkspaceCheckHost>, String> {
    own.legacy_host = None;
    own.local_commands = own
        .local_commands
        .iter()
        .map(|command| command.trim().to_string())
        .filter(|command| !command.is_empty())
        .collect();
    if own
        .local_commands
        .iter()
        .chain(own.setup_commands.iter().map(|setup| &setup.command))
        .any(|command| command.contains(['\n', '\r']))
    {
        return Err("commands are one line each".into());
    }
    own.setup_commands
        .retain(|setup| !setup.command.trim().is_empty());
    for setup in &mut own.setup_commands {
        setup.repo = crate::multirepo::normalize_repo(&setup.repo);
        setup.command = setup.command.trim().to_string();
    }
    Ok((!own.is_default()).then_some(own))
}

impl Daemon {
    /// Where host keys, known_hosts files and snapshot indexes go:
    /// `<data dir>/check-hosts`, or (in memory) a folder of the worktree root.
    pub(crate) fn check_hosts_dir(&self) -> PathBuf {
        match &self.data_dir {
            Some(dir) => dir.join("check-hosts"),
            None => self
                .worktree_root
                .join("sambl-check-hosts")
                .join(&self.instance_id),
        }
    }

    /// How checks of `settings`' workspace reach the machine's check host;
    /// `None` without one, with it off, or with the workspace's override
    /// off.
    pub(crate) fn check_host_target(&self, settings: &WorkspaceSettings) -> Option<HostTarget> {
        let global = match self.journal.global_settings() {
            Ok(global) => global,
            Err(error) => {
                tracing::warn!(%error, "could not read the check host setting");
                return None;
            }
        };
        let host = settings.active_check_host(&global)?;
        Some(self.host_target(&settings.workspace_id, host))
    }

    /// The machine's check host (on or off), or why there is none.
    fn machine_check_host(&self) -> Result<CheckHost, DaemonError> {
        self.journal.global_settings()?.check_host.ok_or_else(|| {
            DaemonError::Rejected(
                "no check host is set: set one with `sambl check-host set`".into(),
            )
        })
    }

    /// The machine's check host as a target of no workspace in particular
    /// (probe, key, power).
    pub(crate) fn machine_host_target(&self) -> Result<HostTarget, DaemonError> {
        Ok(self.host_target("", &self.machine_check_host()?))
    }

    fn host_target(&self, workspace_id: &str, host: &CheckHost) -> HostTarget {
        let id = host_id(host);
        let dir = self.check_hosts_dir().join(&id);
        let target = HostTarget {
            host_id: id,
            destination: host.destination.trim().to_string(),
            port: host.port(),
            base_dir: host.base_dir.trim().to_string(),
            ws: workspace_slug(workspace_id),
            instance: self.instance_id.clone(),
            ssh_program: ssh::program(self.checks.ssh_override()),
            known_hosts: dir.join("known_hosts"),
            identity: host
                .identity_file
                .as_deref()
                .map(str::trim)
                .filter(|path| !path.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| dir.join("id_ed25519")),
            host_key: host.host_key.clone(),
            memory_limit_mb: host.memory_limit_mb,
            slots: host.slots(),
            boot_wait: host.boot_wait(),
            boot_poll: self.checks.boot_poll.unwrap_or(BOOT_POLL),
            fallback: host.fallback,
            local_up_to: host.local_up_to(),
            wait_poll: self.checks.wait_poll.unwrap_or(WAIT_POLL),
            power: host.power.clone().map(|settings| power::PowerTarget {
                settings,
                api: self
                    .checks
                    .scaleway_api
                    .clone()
                    .or_else(|| {
                        std::env::var("SAMBL_SCALEWAY_API_URL")
                            .ok()
                            .filter(|url| !url.trim().is_empty())
                    })
                    .unwrap_or_else(|| scaleway::SCALEWAY_API.to_string()),
                token_file: self.check_hosts_dir().join(SCALEWAY_TOKEN_FILE),
            }),
            scratch: dir.join("tmp"),
        };
        if let Err(error) = write_known_hosts(&target) {
            tracing::warn!(host = %target.destination, %error, "could not write the check host's known_hosts");
        }
        target
    }

    fn workspace_exists(&self, workspace_id: &str) -> Result<bool, DaemonError> {
        Ok(self
            .journal
            .runs()?
            .iter()
            .any(|run| workspace_key(&run.root, &run.id) == workspace_id))
    }

    pub(crate) fn settings_of_workspace(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceSettings, DaemonError> {
        Ok(self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id: workspace_id.to_string(),
                ..Default::default()
            }))
    }

    /// `SetCheckHost`: set or remove the machine's check host.
    pub(crate) fn set_check_host(
        &mut self,
        host: Option<CheckHost>,
    ) -> Result<Vec<u64>, DaemonError> {
        let host = host
            .map(checked_host)
            .transpose()
            .map_err(DaemonError::Rejected)?;
        let mut global = self.journal.global_settings()?;
        if global.check_host == host {
            return Ok(Vec::new());
        }
        // Another host or provider: what was known of its power is not.
        if let Some(old) = &global.check_host {
            if host.as_ref().map(|host| (host_id(host), &host.power))
                != Some((host_id(old), &old.power))
            {
                self.checks.hosts.power.forget(&host_id(old));
            }
        }
        global.check_host = host;
        let mut seqs = vec![self
            .journal
            .append(&Event::GlobalSettingsChanged { settings: global })?];
        seqs.extend(self.clear_attention(&check_host_key_attention_id())?);
        seqs.extend(self.clear_attention(&check_host_power_attention_id())?);
        Ok(seqs)
    }

    /// `WorkspaceSetCheckHost`: set or remove a workspace's override of the
    /// machine's check host.
    pub(crate) fn set_workspace_check_host(
        &mut self,
        workspace_id: String,
        own: Option<WorkspaceCheckHost>,
    ) -> Result<Vec<u64>, DaemonError> {
        if !self.workspace_exists(&workspace_id)? {
            return Err(DaemonError::Rejected(format!(
                "unknown workspace {workspace_id}"
            )));
        }
        let own = match own {
            None => None,
            Some(own) => checked_override(own).map_err(DaemonError::Rejected)?,
        };
        let mut settings = self.settings_of_workspace(&workspace_id)?;
        if settings.check_host == own {
            return Ok(Vec::new());
        }
        settings.check_host = own;
        Ok(vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?])
    }

    /// Journals from the time the host was a workspace setting keep it in
    /// that workspace's settings (`WorkspaceCheckHost::legacy_host`). The
    /// first such host becomes the machine's when it has none; the
    /// workspace keeps its own parts (local and setup commands) as its
    /// override. Another workspace naming another host loses it, said in
    /// `problems`. Runs when the daemon opens its journal.
    pub(crate) fn migrate_workspace_check_hosts(
        &mut self,
        problems: &mut Vec<String>,
    ) -> Result<(), DaemonError> {
        let old: Vec<WorkspaceSettings> = self
            .journal
            .workspace_settings()?
            .into_iter()
            .filter(|settings| {
                settings
                    .check_host
                    .as_ref()
                    .is_some_and(|own| own.legacy_host.is_some())
            })
            .collect();
        if old.is_empty() {
            return Ok(());
        }
        let mut global = self.journal.global_settings()?;
        for mut settings in old {
            let Some(mut own) = settings.check_host.take() else {
                continue;
            };
            let Some(host) = own.legacy_host.take() else {
                continue;
            };
            match &global.check_host {
                None => {
                    tracing::info!(workspace = %settings.workspace_id, host = %host.destination, "the workspace's check host is now the machine's");
                    global.check_host = Some(host);
                    self.journal.append(&Event::GlobalSettingsChanged {
                        settings: global.clone(),
                    })?;
                }
                Some(machine) if host_id(machine) == host_id(&host) => {}
                Some(machine) => problems.push(format!(
                    "{} named the check host {} ({}), but the machine has {}: its checks use that one now (`sambl check-host` shows it)",
                    settings.workspace_id, host.destination, host.base_dir, machine.destination
                )),
            }
            settings.check_host = (!own.is_default()).then_some(own);
            self.journal
                .append(&Event::WorkspaceSettingsChanged { settings })?;
        }
        // The items were per workspace then.
        for item in self.journal.attention()? {
            if item.id.starts_with(&format!("{ATTENTION_CHECK_HOST_KEY}:"))
                || item
                    .id
                    .starts_with(&format!("{ATTENTION_CHECK_HOST_POWER}:"))
            {
                self.clear_attention(&item.id)?;
            }
        }
        Ok(())
    }

    /// `CheckHostTest`: the probe to run outside the lock.
    pub(crate) fn check_host_test_job(&self, pin: Option<String>) -> Result<TestJob, DaemonError> {
        let host = self.machine_check_host()?;
        Ok(TestJob {
            target: self.host_target("", &host),
            host,
            pin,
        })
    }

    /// Record what a `TestJob` found: pin the key it was told to, and
    /// forget an older state of the host.
    pub(crate) fn check_host_test_finish(
        &mut self,
        result: TestResult,
        job_host: CheckHost,
    ) -> Result<CheckHostProbe, DaemonError> {
        let TestResult { probe, pin } = result;
        if let Some(key) = pin {
            let mut host = job_host;
            host.host_key = Some(key);
            self.set_check_host(Some(host))?;
        }
        if probe.ok {
            self.checks.hosts.forget(&probe.host_id);
        }
        Ok(probe)
    }

    /// `CheckHostTest`, all in one (transports without a lock).
    pub(crate) fn check_host_test(
        &mut self,
        pin: Option<String>,
    ) -> Result<CheckHostProbe, DaemonError> {
        let job = self.check_host_test_job(pin)?;
        let host = job.host.clone();
        let result = job.run();
        self.check_host_test_finish(result, host)
    }

    /// `CheckHostKey`: the host's login key; with `generate`, Sambl's own
    /// key for it when the file does not exist.
    pub(crate) fn check_host_key(&self, generate: bool) -> Result<CheckHostKey, DaemonError> {
        let host = self.machine_check_host()?;
        let target = self.host_target("", &host);
        let identity = target.identity.clone();
        let mut generated = false;
        if generate && !identity.exists() {
            if host.identity_file.is_some() {
                return Err(DaemonError::Rejected(format!(
                    "{} does not exist; Sambl makes keys only for hosts without an identity file of their own",
                    identity.display()
                )));
            }
            if let Some(dir) = identity.parent() {
                std::fs::create_dir_all(dir).map_err(|error| {
                    DaemonError::Rejected(format!("create {}: {error}", dir.display()))
                })?;
            }
            let program =
                ssh::keygen_program(target.ssh_program.as_deref().unwrap_or(Path::new("ssh")));
            let computer = std::env::var("COMPUTERNAME")
                .or_else(|_| std::env::var("HOSTNAME"))
                .unwrap_or_else(|_| "this-pc".into());
            let out = crate::worktrees::quiet_command(&program)
                .args(["-q", "-t", "ed25519", "-N", ""])
                .arg("-C")
                .arg(format!("sambl-checks@{}", tidy(&computer, 40)))
                .arg("-f")
                .arg(&identity)
                .stdin(std::process::Stdio::null())
                .output()
                .map_err(|error| {
                    DaemonError::Rejected(format!("could not run {}: {error}", program.display()))
                })?;
            if !out.status.success() {
                return Err(DaemonError::Rejected(format!(
                    "ssh-keygen failed: {}",
                    String::from_utf8_lossy(&out.stderr).trim()
                )));
            }
            sambl_natives::token::private_file(&identity).map_err(|error| {
                DaemonError::Rejected(format!(
                    "could not make {} readable by you only: {error}",
                    identity.display()
                ))
            })?;
            tracing::info!(host = %target.destination, path = %identity.display(), "check host key generated");
            generated = true;
        }
        let public = public_key(&identity);
        Ok(CheckHostKey {
            identity_file: identity.to_string_lossy().into_owned(),
            authorized_keys_line: public.as_ref().map(|key| format!("restrict {key}")),
            public_key: public,
            generated,
        })
    }

    /// After a restart: stop leftover remote units of this daemon's
    /// interrupted checks on each host their workspaces name.
    pub(crate) fn reap_check_hosts(&self, run_ids: &[RunId]) {
        let mut seen = HashSet::new();
        for run_id in run_ids {
            let Some(run) = self.run_by_id(run_id) else {
                continue;
            };
            let settings = self.workspace_settings_of(&run);
            if let Some(target) = self.check_host_target(&settings) {
                if target.host_key.is_some() && seen.insert(target.host_id.clone()) {
                    reap_later(target);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_command_patterns_match_exact_text_or_stars() {
        let local: Vec<String> = vec![
            "cargo test -p sambl-shell".into(),
            "node scripts/verify-*-e2e.mjs".into(),
        ];
        assert!(runs_locally(&local, "cargo test -p sambl-shell"));
        assert!(runs_locally(&local, " node scripts/verify-claude-e2e.mjs"));
        assert!(!runs_locally(&local, "node scripts/verify-home-cards.mjs"));
        assert!(!runs_locally(&local, "cargo test -p sambl-shell --lib"));
        assert!(glob_match("*", "anything"));
        assert!(glob_match("a*b*c", "a-x-b-y-c"));
        assert!(!glob_match("a*b*c", "a-x-c-y-b"));
    }

    #[test]
    fn names_on_the_host_are_safe() {
        assert_eq!(sync::repo_slug(""), "_root");
        assert_eq!(sync::repo_slug("apps/booking api"), "apps--booking_api");
        let ws = workspace_slug("root:c:/users/me/booking");
        assert!(ws.starts_with("booking-"), "{ws}");
        assert_eq!(ws.len(), "booking-".len() + 8);
        let key = checkout_key(Path::new(r"C:\w\attempt-130841"));
        assert!(key.starts_with("attempt-130841-"), "{key}");
        assert_eq!(key, checkout_key(Path::new("c:/w/attempt-130841")));
        assert!(valid_destination("sambl@51.15.1.2"));
        assert!(valid_destination("me@box.tail1234.ts.net"));
        assert!(!valid_destination("box"));
        assert!(!valid_destination("-oProxyCommand=x@h"));
        assert!(!valid_destination("me@h; rm -rf /"));
        assert!(valid_base_dir("/srv/sambl"));
        assert!(!valid_base_dir("srv/sambl"));
        assert!(!valid_base_dir("/srv/$(id)"));
        assert!(!valid_base_dir("/srv/../etc"));
    }

    #[test]
    fn fingerprints_read_like_openssh() {
        // `ssh-keygen -lf` of this key prints this fingerprint.
        assert_eq!(
            fingerprint(sambl_test_fakes::FAKE_HOST_KEY).as_deref(),
            Some(sambl_test_fakes::FAKE_HOST_KEY_FINGERPRINT)
        );
        assert_eq!(
            normalize_key("ssh-ed25519   AAAA  comment").as_deref(),
            Some("ssh-ed25519 AAAA")
        );
        assert_eq!(normalize_key("bogus"), None);
    }
}
