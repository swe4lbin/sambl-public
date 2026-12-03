//! Power control of a check host (ADR-007 section 7): a provider powers
//! the configured server on when a stage of a plan in its workspace starts
//! or a remote check needs it, and off once nothing used it for its idle
//! time (no remote check queued or running there, no running plan in a
//! workspace naming it). [`NoPower`] is a host nobody can start but its
//! owner; [`super::scaleway::Scaleway`] is the Scaleway provider.
//!
//! What the daemon knows of each host's power lives in [`PowerBook`],
//! shared with check threads and the power threads: the state the user
//! sees, the last API error (one `check-host-power` attention item while it
//! lasts), when the host was last used, and an `Ask` request waiting for
//! the user. API calls never run under the daemon lock, and one host gets
//! one call at a time.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sambl_wire::{PowerOn, PowerProvider, PowerSettings, PowerStatus, RunId};

use super::scaleway::Scaleway;

/// What a provider says about its server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum PowerState {
    Running,
    Starting,
    Stopped,
    Stopping,
    Unknown(String),
}

pub(crate) trait PowerControl: Send + Sync {
    /// Start the host if it is off. Returns at once; the caller probes.
    fn ensure_up(&self) -> Result<PowerState, String>;
    /// No check used the host for its idle time: power it down when it
    /// runs. Returns the state it left it in.
    fn idle(&self) -> Result<PowerState, String>;
    fn state(&self) -> Result<PowerState, String>;
}

/// A host with no power control: it is on, or someone starts it.
pub(crate) struct NoPower;

impl PowerControl for NoPower {
    fn ensure_up(&self) -> Result<PowerState, String> {
        Err("no power control: start it yourself".into())
    }

    fn idle(&self) -> Result<PowerState, String> {
        Ok(PowerState::Unknown("no power control".into()))
    }

    fn state(&self) -> Result<PowerState, String> {
        Err("no power control".into())
    }
}

/// An API token, read from its file for each use. Prints as hidden, and
/// [`Token::scrub`] takes it out of any text before that text is logged,
/// journaled or shown.
pub(crate) struct Token(String);

impl std::fmt::Debug for Token {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Token(<hidden>)")
    }
}

/// The token in a token file's text: the value of a `SCW_SECRET_KEY=` line
/// (a `scaleway.env` file), else the first line that is not an assignment.
fn token_in(text: &str) -> Option<String> {
    let lines = || text.lines().map(str::trim).filter(|line| !line.is_empty());
    let unquote = |value: &str| {
        value
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .to_string()
    };
    lines()
        .find_map(|line| {
            let line = line.strip_prefix("export ").unwrap_or(line);
            line.strip_prefix("SCW_SECRET_KEY=").map(unquote)
        })
        .or_else(|| {
            lines()
                .find(|line| !line.starts_with('#') && !line.contains('='))
                .map(unquote)
        })
        .filter(|token| !token.is_empty())
}

impl Token {
    /// The token of `file`, else (outside test mode) `SCW_SECRET_KEY` of
    /// the daemon's environment.
    pub fn read(file: &Path) -> Result<Token, String> {
        match std::fs::read_to_string(file) {
            Ok(text) => token_in(&text)
                .map(Token)
                .ok_or_else(|| format!("{} holds no API token", file.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                if !crate::test_mode::active() {
                    if let Some(token) = std::env::var("SCW_SECRET_KEY")
                        .ok()
                        .map(|token| token.trim().to_string())
                        .filter(|token| !token.is_empty())
                    {
                        return Ok(Token(token));
                    }
                }
                Err(format!(
                    "no Scaleway API token: put it in {} (sambl check-host power --token-file <file>)",
                    file.display()
                ))
            }
            Err(error) => Err(format!("read {}: {error}", file.display())),
        }
    }

    /// Whether a token is there to read.
    pub fn present(file: &Path) -> bool {
        Token::read(file).is_ok()
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    /// `text` without the token.
    pub fn scrub(&self, text: &str) -> String {
        if self.0.len() < 4 {
            return text.to_string();
        }
        text.replace(&self.0, "<token>")
    }
}

/// How the daemon reaches a host's power provider. Built under the daemon
/// lock, used off it.
#[derive(Clone, Debug)]
pub(crate) struct PowerTarget {
    pub settings: PowerSettings,
    /// The provider's API base URL (the fake in tests).
    pub api: String,
    /// The API token's file.
    pub token_file: PathBuf,
}

impl PowerTarget {
    pub fn control(&self) -> Box<dyn PowerControl> {
        match &self.settings.provider {
            PowerProvider::Scaleway { zone, server_id } => Box::new(Scaleway {
                api: self.api.clone(),
                zone: zone.clone(),
                server_id: server_id.clone(),
                token_file: self.token_file.clone(),
            }),
        }
    }

    /// "Scaleway server <id> in <zone>".
    pub fn name(&self) -> String {
        match &self.settings.provider {
            PowerProvider::Scaleway { zone, server_id } => {
                format!("Scaleway server {server_id} in {zone}")
            }
        }
    }

    pub fn ask(&self) -> bool {
        self.settings.power_on == PowerOn::Ask
    }

    /// The idle time; `None` = never powered off.
    pub fn idle(&self) -> Option<Duration> {
        match self.settings.idle_minutes() {
            0 => None,
            minutes => Some(Duration::from_secs(u64::from(minutes) * 60)),
        }
    }
}

/// How long the user's approval of a power-on (`Ask`) lasts.
const APPROVAL_FOR: Duration = Duration::from_secs(30 * 60);

/// A check waiting for the user to approve powering its host on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct PowerAsk {
    pub workspace_id: String,
    pub run_id: RunId,
    pub check_id: String,
}

/// What the daemon knows of one host's power.
#[derive(Clone, Debug)]
pub(crate) struct PowerEntry {
    pub status: Option<PowerStatus>,
    pub detail: Option<String>,
    /// When `status` last changed (epoch ms).
    pub since: u64,
    /// The last API call failed: why. Cleared by the next call that works.
    pub error: Option<String>,
    /// When something last used the host (a check, a running plan).
    pub last_used: Instant,
    /// Bumped by every use: an idle power-off decided before a use is
    /// dropped.
    pub uses: u64,
    /// Powered on by the daemon, and ssh has not answered since.
    pub waiting_ssh: bool,
    /// `Ask`: checks waiting for the user's approval.
    pub asks: Vec<PowerAsk>,
    /// `Ask`: the user approved powering it on, until then.
    pub approved_until: Option<Instant>,
    /// When the provider was last asked for the state.
    pub checked_at: Option<Instant>,
}

impl PowerEntry {
    fn new() -> Self {
        PowerEntry {
            status: None,
            detail: None,
            since: crate::clock::wall_millis(),
            error: None,
            last_used: Instant::now(),
            uses: 0,
            waiting_ssh: false,
            asks: Vec::new(),
            approved_until: None,
            checked_at: None,
        }
    }

    fn set(&mut self, status: Option<PowerStatus>, detail: Option<String>) {
        if self.status != status {
            self.since = crate::clock::wall_millis();
        }
        self.status = status;
        self.detail = detail;
    }
}

/// The power of every host, shared with the check and power threads.
#[derive(Default)]
pub(crate) struct PowerBook {
    entries: Mutex<HashMap<String, PowerEntry>>,
    /// One API call per host at a time: a second caller sees the first
    /// one's result (a server already starting gets no second `poweron`).
    calls: Mutex<HashMap<String, Arc<Mutex<()>>>>,
}

impl PowerBook {
    fn with<T>(&self, host_id: &str, f: impl FnOnce(&mut PowerEntry) -> T) -> T {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        f(entries
            .entry(host_id.to_string())
            .or_insert_with(PowerEntry::new))
    }

    fn call_lock(&self, host_id: &str) -> Arc<Mutex<()>> {
        Arc::clone(
            self.calls
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .entry(host_id.to_string())
                .or_default(),
        )
    }

    /// A copy of what is known of `host_id`.
    pub fn entry(&self, host_id: &str) -> PowerEntry {
        self.with(host_id, |entry| entry.clone())
    }

    /// Forget a host's power (its settings changed).
    pub fn forget(&self, host_id: &str) {
        self.entries
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(host_id);
    }

    /// Something uses the host now: a pending idle power-off is dropped.
    pub fn touch(&self, host_id: &str) {
        self.with(host_id, |entry| {
            entry.last_used = Instant::now();
            entry.uses += 1;
        });
    }

    /// ssh answered: the host is up.
    pub fn ssh_up(&self, host_id: &str) {
        self.with(host_id, |entry| {
            entry.waiting_ssh = false;
            if matches!(
                entry.status,
                None | Some(PowerStatus::Starting | PowerStatus::Off)
            ) {
                entry.set(Some(PowerStatus::Up), None);
            }
        });
    }

    /// Record what an API call returned.
    fn record(&self, host_id: &str, result: &Result<PowerState, String>) {
        self.with(host_id, |entry| {
            entry.checked_at = Some(Instant::now());
            match result {
                Ok(state) => {
                    entry.error = None;
                    match state {
                        PowerState::Running if entry.waiting_ssh => entry.set(
                            Some(PowerStatus::Starting),
                            Some("running; waiting for ssh to answer".into()),
                        ),
                        PowerState::Running => entry.set(Some(PowerStatus::Up), None),
                        PowerState::Starting => {
                            entry.waiting_ssh = true;
                            entry.set(Some(PowerStatus::Starting), None)
                        }
                        PowerState::Stopped => {
                            entry.waiting_ssh = false;
                            entry.set(Some(PowerStatus::Off), None)
                        }
                        PowerState::Stopping => entry.set(Some(PowerStatus::Stopping), None),
                        PowerState::Unknown(what) => entry.set(
                            Some(PowerStatus::Error),
                            Some(format!("the server is {what}")),
                        ),
                    }
                }
                Err(error) => {
                    entry.error = Some(error.clone());
                    entry.set(Some(PowerStatus::Error), Some(error.clone()));
                }
            }
        });
    }

    /// Power the host on unless it runs or starts (one call at a time).
    pub fn power_up(
        &self,
        host_id: &str,
        control: &dyn PowerControl,
    ) -> Result<PowerState, String> {
        let lock = self.call_lock(host_id);
        let _one = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        self.touch(host_id);
        let result = control.ensure_up();
        self.record(host_id, &result);
        result
    }

    /// Power the host off for being idle, unless something used it since
    /// the decision (`uses`). `None` = dropped.
    pub fn power_idle(
        &self,
        host_id: &str,
        control: &dyn PowerControl,
        uses: Option<u64>,
    ) -> Option<Result<PowerState, String>> {
        let lock = self.call_lock(host_id);
        let _one = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if uses.is_some_and(|uses| self.with(host_id, |entry| entry.uses) != uses) {
            return None;
        }
        let result = control.idle();
        self.record(host_id, &result);
        Some(result)
    }

    /// Ask the provider for the state.
    pub fn refresh(&self, host_id: &str, control: &dyn PowerControl) -> Result<PowerState, String> {
        let lock = self.call_lock(host_id);
        let _one = lock.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        let result = control.state();
        self.record(host_id, &result);
        result
    }

    /// `Ask`: a check waits for the user to approve the power-on.
    pub fn ask(&self, host_id: &str, ask: PowerAsk) {
        self.with(host_id, |entry| {
            if !entry.asks.contains(&ask) {
                entry.asks.push(ask);
            }
        });
    }

    /// The check stopped waiting.
    pub fn stop_asking(&self, host_id: &str, check_id: &str) {
        self.with(host_id, |entry| {
            entry.asks.retain(|ask| ask.check_id != check_id)
        });
    }

    /// `Ask`: the user approved powering the host on.
    pub fn approve(&self, host_id: &str) {
        self.with(host_id, |entry| {
            entry.approved_until = Some(Instant::now() + APPROVAL_FOR);
            entry.asks.clear();
        });
    }

    pub fn approved(&self, host_id: &str) -> bool {
        self.with(host_id, |entry| {
            entry
                .approved_until
                .is_some_and(|until| Instant::now() < until)
        })
    }
}

/// Power `target`'s host on, on a thread of its own (a stage started, a
/// remote check was queued, the user said so). The result lands in the
/// book.
pub(crate) fn power_up_later(states: Arc<super::HostStates>, target: super::HostTarget) {
    let Some(power) = target.power.clone() else {
        return;
    };
    let _ = std::thread::Builder::new()
        .name("sambl-check-host-power".into())
        .spawn(move || {
            if let Err(error) = states.power.power_up(&target.host_id, &*power.control()) {
                tracing::warn!(host = %target.destination, %error, "powering the check host on failed");
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_files_hold_the_token_or_an_env_line() {
        assert_eq!(token_in("abc-123\n").as_deref(), Some("abc-123"));
        assert_eq!(
            token_in("# Scaleway\nSCW_DEFAULT_PROJECT_ID=p-1\nSCW_SECRET_KEY=\"s-2\"\n").as_deref(),
            Some("s-2")
        );
        assert_eq!(
            token_in("export SCW_SECRET_KEY=s-3").as_deref(),
            Some("s-3")
        );
        assert_eq!(token_in("SCW_DEFAULT_PROJECT_ID=p-1\n"), None);
        assert_eq!(token_in("  \n"), None);
        let token = Token("secret-value".into());
        assert_eq!(format!("{token:?}"), "Token(<hidden>)");
        assert_eq!(
            token.scrub("denied for secret-value, really"),
            "denied for <token>, really"
        );
    }

    /// A provider that counts calls and answers what it is told.
    struct Counting {
        state: Mutex<PowerState>,
        poweron: Mutex<u32>,
    }

    impl PowerControl for Counting {
        fn ensure_up(&self) -> Result<PowerState, String> {
            let mut state = self.state.lock().unwrap();
            if *state == PowerState::Stopped {
                *self.poweron.lock().unwrap() += 1;
                *state = PowerState::Starting;
            }
            Ok(state.clone())
        }
        fn idle(&self) -> Result<PowerState, String> {
            let mut state = self.state.lock().unwrap();
            if *state == PowerState::Running {
                *state = PowerState::Stopping;
            }
            Ok(state.clone())
        }
        fn state(&self) -> Result<PowerState, String> {
            Ok(self.state.lock().unwrap().clone())
        }
    }

    #[test]
    fn the_book_tracks_states_and_drops_an_idle_power_off_after_a_use() {
        let book = PowerBook::default();
        let control = Counting {
            state: Mutex::new(PowerState::Stopped),
            poweron: Mutex::new(0),
        };
        assert_eq!(book.power_up("h", &control), Ok(PowerState::Starting));
        assert_eq!(book.power_up("h", &control), Ok(PowerState::Starting));
        assert_eq!(*control.poweron.lock().unwrap(), 1);
        assert_eq!(book.entry("h").status, Some(PowerStatus::Starting));
        // Running, but ssh has not answered yet: still starting.
        *control.state.lock().unwrap() = PowerState::Running;
        book.refresh("h", &control).unwrap();
        assert_eq!(book.entry("h").status, Some(PowerStatus::Starting));
        book.ssh_up("h");
        assert_eq!(book.entry("h").status, Some(PowerStatus::Up));
        // An idle decision taken before a use is dropped.
        let uses = book.entry("h").uses;
        book.touch("h");
        assert!(book.power_idle("h", &control, Some(uses)).is_none());
        let uses = book.entry("h").uses;
        assert_eq!(
            book.power_idle("h", &control, Some(uses)),
            Some(Ok(PowerState::Stopping))
        );
        assert_eq!(book.entry("h").status, Some(PowerStatus::Stopping));
        // An error is kept until a call works.
        book.record("h", &Err("API down".into()));
        assert_eq!(book.entry("h").error.as_deref(), Some("API down"));
        assert_eq!(book.entry("h").status, Some(PowerStatus::Error));
        book.refresh("h", &control).unwrap();
        assert_eq!(book.entry("h").error, None);
    }
}
