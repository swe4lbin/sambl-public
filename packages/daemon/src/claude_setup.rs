//! Claude account setup and readiness
//! (docs/investigations/2026-12-multi-account.md, sections 2 and 5,
//! "Account registry", build stage 2).
//!
//! - `ClaudeAccountAdd` makes the folder `<home>\.claude-<id>`, copies the
//!   default account's non-secret user files into it when asked (never
//!   `.claude.json`, never a login) and registers it, disabled until it is
//!   ready. A login brief tells the user the steps; its action opens the
//!   setup terminal: a plain shell pane with `CLAUDE_CONFIG_DIR` set and no
//!   `SAMBL_*` variables, the user's own (no agent types into it).
//! - The readiness watch reads each registered folder's global config
//!   (`.claude.json`) in the maintenance thread, outside the daemon lock,
//!   only when its size or time changed, and only two keys of it:
//!   `hasCompletedOnboarding` and `oauthAccount` (email, organization and
//!   their ids). Ready = onboarding done and signed in. The email is the
//!   label an account added without one gets; the ids find a folder signed
//!   in to the same Claude account as another (`duplicate_of`).
//! - A pane showing Claude Code's login screen or theme picker, or a turn
//!   ending on an auth `StopFailure`, marks its account "needs setup" until
//!   the folder's `.claude.json` is written again (a new sign-in).
//! - The gate: no Claude pane starts on a folder that is not ready, the
//!   default account's included (the onboarding stall of 2026-12-10). A
//!   stage waits with a reason naming the account; a launch is refused. The
//!   default account without any global config (test and e2e daemons) is
//!   not held: Claude Code there is what the user runs anyway.
//!
//! Sambl never opens `.credentials.json` nor Credential Manager entries:
//! every read of a file in a config folder goes through
//! [`read_account_file`], which refuses that name before opening anything.

use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

/// The file holding a folder's login: never opened, copied or listed into
/// a file by Sambl.
pub(crate) const CREDENTIALS_FILE: &str = ".credentials.json";

/// A folder's global config, as Claude Code names it with
/// `CLAUDE_CONFIG_DIR` set (`<home>/.claude.json` without it).
const GLOBAL_CONFIG: &str = ".claude.json";
/// The legacy name, which wins in a folder that still has it.
const LEGACY_GLOBAL_CONFIG: &str = ".config.json";

/// The profile name of a setup terminal: spawned without any `SAMBL_*`
/// variable, also when it is relaunched.
pub(crate) const SETUP_PROFILE: &str = "claude-account-setup";

/// Start of the reason a stage waits with for a Claude account.
pub(crate) const ACCOUNT_WAIT: &str = "Waiting for Claude account";

/// How often the maintenance thread looks at the folders.
const LOOK_EVERY_MS: u64 = 3_000;
/// At most one login brief per account in this long, unless one is open.
const BRIEF_EVERY_MS: u64 = 60 * 60 * 1000;

/// `StopFailure` errors that mean the folder's login no longer works.
pub(crate) const AUTH_ERRORS: [&str; 3] = [
    "authentication_failed",
    "oauth_org_not_allowed",
    "account_on_hold",
];

/// Keys of `settings.json` a new account never gets: secrets can live in
/// `env` and in helper commands, and the force-login keys would pin it to
/// the old account's organization.
pub(crate) const SETTINGS_SKIPPED: [&str; 8] = [
    "env",
    "apiKeyHelper",
    "awsAuthRefresh",
    "awsCredentialExport",
    "gcpAuthRefresh",
    "otelHeadersHelper",
    "forceLoginMethod",
    "forceLoginOrgUUID",
];

/// What a new account gets from the default one besides `settings.json`.
const COPIED_FILES: [&str; 2] = ["CLAUDE.md", "keybindings.json"];
const COPIED_FOLDERS: [&str; 4] = ["skills", "agents", "commands", "output-styles"];

/// What a setup terminal must not inherit from the daemon: every `SAMBL_*`
/// variable (the API token among them) and Claude Code's parent-session
/// variables.
pub(crate) fn setup_removed_env() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| name.to_ascii_uppercase().starts_with("SAMBL_"))
        .collect();
    names.push(sambl_natives::token::TOKEN_ENV.to_string());
    names.extend(
        sambl_harness_claude::PARENT_SESSION_ENV
            .iter()
            .map(|name| name.to_string()),
    );
    names.sort();
    names.dedup();
    names
}

fn is_credentials(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case(CREDENTIALS_FILE))
}

/// Read a file of a Claude config folder. A `.credentials.json` is refused
/// before anything is opened: Sambl never reads a login.
pub(crate) fn read_account_file(path: &Path) -> std::io::Result<Vec<u8>> {
    if is_credentials(path) {
        #[cfg(test)]
        reads::note(path, false);
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "Sambl never reads a Claude login",
        ));
    }
    #[cfg(test)]
    reads::note(path, true);
    std::fs::read(path)
}

/// Every path [`read_account_file`] was asked for, in tests.
#[cfg(test)]
pub(crate) mod reads {
    use std::path::{Path, PathBuf};
    use std::sync::Mutex;

    static ASKED: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

    pub(crate) fn note(path: &Path, opened: bool) {
        ASKED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push((path.to_path_buf(), opened));
    }

    /// The paths asked for under `root`, and whether each was opened.
    pub(crate) fn under(root: &Path) -> Vec<(PathBuf, bool)> {
        ASKED
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .iter()
            .filter(|(path, _)| path.starts_with(root))
            .cloned()
            .collect()
    }
}

/// `settings.json` of the default account without [`SETTINGS_SKIPPED`]:
/// the text to write, and the names of the `env` variables left out (for
/// the brief; their values are never shown). `None` when it is no JSON
/// object.
pub(crate) fn filtered_settings(raw: &[u8]) -> Option<(String, Vec<String>)> {
    let mut value: serde_json::Value = serde_json::from_slice(raw).ok()?;
    let object = value.as_object_mut()?;
    let env_names = object
        .get("env")
        .and_then(|env| env.as_object())
        .map(|env| env.keys().cloned().collect())
        .unwrap_or_default();
    for key in SETTINGS_SKIPPED {
        object.remove(key);
    }
    Some((serde_json::to_string_pretty(&value).ok()?, env_names))
}

/// What a new account's folder got.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Copied {
    /// The folder existed with something in it: taken as it is.
    pub adopted: bool,
    /// Copied from the default account, relative to its folder.
    pub items: Vec<String>,
    /// `env` names left out of `settings.json`.
    pub skipped_env: Vec<String>,
    /// What could not be copied, said in the brief.
    pub problems: Vec<String>,
}

/// Make `folder` and, when `copy` and it is new, copy the allowed files of
/// `from` (the default account's folder) into it. No lock held.
pub(crate) fn make_folder(
    folder: &Path,
    from: Option<&Path>,
    copy: bool,
) -> Result<Copied, String> {
    let mut copied = Copied::default();
    if folder.is_file() {
        return Err(format!("{} is a file, not a folder", folder.display()));
    }
    if folder.is_dir() {
        let used = std::fs::read_dir(folder)
            .map_err(|error| format!("read {}: {error}", folder.display()))?
            .next()
            .is_some();
        if used {
            copied.adopted = true;
            return Ok(copied);
        }
    }
    std::fs::create_dir_all(folder)
        .map_err(|error| format!("create {}: {error}", folder.display()))?;
    let Some(from) = from.filter(|from| copy && from.is_dir()) else {
        return Ok(copied);
    };
    let settings = from.join("settings.json");
    if settings.is_file() {
        match read_account_file(&settings)
            .map_err(|error| error.to_string())
            .and_then(|raw| filtered_settings(&raw).ok_or_else(|| "not a JSON object".into()))
        {
            Ok((text, env)) => match std::fs::write(folder.join("settings.json"), text) {
                Ok(()) => {
                    copied.items.push("settings.json".into());
                    copied.skipped_env = env;
                }
                Err(error) => copied.problems.push(format!("settings.json: {error}")),
            },
            Err(error) => copied.problems.push(format!("settings.json: {error}")),
        }
    }
    for name in COPIED_FILES {
        let source = from.join(name);
        if source.is_file() {
            match copy_file(&source, &folder.join(name)) {
                Ok(()) => copied.items.push(name.into()),
                Err(error) => copied.problems.push(format!("{name}: {error}")),
            }
        }
    }
    for name in COPIED_FOLDERS {
        let source = from.join(name);
        if source.is_dir() && !is_link(&source) {
            match copy_tree(&source, &folder.join(name)) {
                Ok(()) => copied.items.push(format!("{name}/")),
                Err(error) => copied.problems.push(format!("{name}/: {error}")),
            }
        }
    }
    Ok(copied)
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_symlink())
}

fn copy_file(from: &Path, to: &Path) -> Result<(), String> {
    let bytes = read_account_file(from).map_err(|error| error.to_string())?;
    std::fs::write(to, bytes).map_err(|error| error.to_string())
}

/// Copy a folder's files and subfolders, never a link and never a login.
fn copy_tree(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|error| error.to_string())?;
    for entry in std::fs::read_dir(from).map_err(|error| error.to_string())? {
        let entry = entry.map_err(|error| error.to_string())?;
        let source = entry.path();
        let kind = entry.file_type().map_err(|error| error.to_string())?;
        if kind.is_symlink() || is_credentials(&source) {
            continue;
        }
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&source, &target)?;
        } else if kind.is_file() {
            copy_file(&source, &target)?;
        }
    }
    Ok(())
}

/// The global config file of a folder: the legacy name when it is there,
/// else `home_file` (the default account without `CLAUDE_CONFIG_DIR`:
/// `<home>/.claude.json`), else `<folder>/.claude.json`.
pub(crate) fn global_config_path(folder: &Path, home_file: Option<PathBuf>) -> PathBuf {
    let legacy = folder.join(LEGACY_GLOBAL_CONFIG);
    if legacy.is_file() {
        return legacy;
    }
    home_file.unwrap_or_else(|| folder.join(GLOBAL_CONFIG))
}

/// What Sambl knows of a folder's global config.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct Observed {
    /// Size and modification time (ns) when read; `None` = no file.
    pub stamp: Option<(u64, u64)>,
    pub onboarded: bool,
    pub signed_in: bool,
    pub email: Option<String>,
    pub organization: Option<String>,
    pub account_uuid: Option<String>,
    pub organization_uuid: Option<String>,
}

/// The two keys of `.claude.json` Sambl reads; every other key is skipped
/// unread.
#[derive(serde::Deserialize)]
struct GlobalKeys {
    #[serde(default, rename = "hasCompletedOnboarding")]
    onboarded: Option<serde_json::Value>,
    #[serde(default, rename = "oauthAccount")]
    oauth: Option<serde_json::Value>,
}

/// `.claude.json` content, read: `None` when it does not parse (a torn
/// read while Claude Code writes it: tried again next time).
pub(crate) fn parse_global(raw: &[u8]) -> Option<Observed> {
    let keys: GlobalKeys = serde_json::from_slice(raw).ok()?;
    let oauth = keys.oauth.as_ref().and_then(|oauth| oauth.as_object());
    let text = |key: &str| {
        oauth
            .and_then(|oauth| oauth.get(key))
            .and_then(|value| value.as_str())
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .map(str::to_string)
    };
    Some(Observed {
        stamp: None,
        onboarded: keys.onboarded == Some(serde_json::Value::Bool(true)),
        signed_in: oauth.is_some(),
        email: text("emailAddress"),
        organization: text("organizationName"),
        account_uuid: text("accountUuid"),
        organization_uuid: text("organizationUuid"),
    })
}

fn stamp_of(path: &Path) -> Option<(u64, u64)> {
    let meta = std::fs::metadata(path).ok().filter(|meta| meta.is_file())?;
    let modified = meta
        .modified()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |at| at.as_nanos() as u64);
    Some((meta.len(), modified))
}

/// A global config's size and modification time (ns); `None` = no file.
pub(crate) type Stamp = Option<(u64, u64)>;

/// What one look at a global config found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Look {
    /// Same size and time as last read.
    Unchanged,
    Seen(Observed),
    /// Did not parse: kept as it was, read again next time.
    Torn,
}

/// Look at `path`, read only when its stamp is not `known`. No lock held.
pub(crate) fn look(path: &Path, known: Option<Stamp>) -> Look {
    let stamp = stamp_of(path);
    if known == Some(stamp) {
        return Look::Unchanged;
    }
    let Some(stamp) = stamp else {
        return Look::Seen(Observed::default());
    };
    match read_account_file(path)
        .ok()
        .and_then(|raw| parse_global(&raw))
    {
        Some(observed) => Look::Seen(Observed {
            stamp: Some(stamp),
            ..observed
        }),
        None => Look::Torn,
    }
}

/// A pane's sign: the account's login stopped working.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SignedOut {
    pub reason: String,
    /// The global config's stamp then: a new write ends the mark.
    pub stamp: Option<(u64, u64)>,
}

/// What the watch shares with off-lock readers (`GET /app/plans`).
#[derive(Debug, Default)]
pub(crate) struct Seen {
    /// By global config path.
    observed: HashMap<PathBuf, Observed>,
    signed_out: HashMap<PathBuf, SignedOut>,
}

/// The daemon's watch of its accounts' folders.
#[derive(Debug)]
pub(crate) struct AccountWatch {
    pub(crate) seen: Arc<RwLock<Seen>>,
    /// Where new folders go: the user's home; a folder of its own in tests.
    pub(crate) home: PathBuf,
    /// The default account's global config file, when not `<folder>/.claude.json`.
    pub(crate) main_home_file: Option<PathBuf>,
    last_look: Option<u64>,
    /// Last login brief per account (epoch ms).
    briefed: HashMap<String, u64>,
    /// Each account's state at the last pass, for its transitions.
    states: HashMap<String, ClaudeAccountState>,
}

impl AccountWatch {
    pub(crate) fn new(instance: &str) -> Self {
        let test = cfg!(test) || crate::test_mode::active();
        let home = if test {
            std::env::temp_dir()
                .join("sambl-test-claude-accounts")
                .join(instance)
        } else {
            std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
                .filter(|home| !home.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
        };
        // Without `CLAUDE_CONFIG_DIR` Claude Code keeps the default
        // account's global config in the home folder. Test daemons have a
        // config folder of their own, and keep it there.
        let main_home_file = (!test
            && std::env::var_os(sambl_harness_claude::CONFIG_DIR_ENV)
                .is_none_or(|dir| dir.is_empty()))
        .then(|| home.join(GLOBAL_CONFIG));
        Self {
            seen: Arc::default(),
            home,
            main_home_file,
            last_look: None,
            briefed: HashMap::new(),
            states: HashMap::new(),
        }
    }
}

/// What an off-lock reader needs to word the accounts.
#[derive(Debug, Clone)]
pub(crate) struct AccountsSource {
    seen: Arc<RwLock<Seen>>,
    main_folder: Option<PathBuf>,
    main_home_file: Option<PathBuf>,
    main_usage: String,
}

impl AccountsSource {
    fn config_path(&self, account: &ClaudeAccount) -> Option<PathBuf> {
        match &account.config_dir {
            Some(dir) => Some(global_config_path(Path::new(dir), None)),
            None => self
                .main_folder
                .as_deref()
                .map(|folder| global_config_path(folder, self.main_home_file.clone())),
        }
    }
}

/// Whether a folder may run Claude Code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Readiness {
    Ready,
    /// The default account with no global config at all (test daemons):
    /// not held.
    NoConfig,
    /// Not looked at yet.
    Unknown,
    NeedsSetup(String),
}

fn readiness(observed: Option<&Observed>, signed_out: Option<&SignedOut>, main: bool) -> Readiness {
    let Some(observed) = observed else {
        return Readiness::Unknown;
    };
    if observed.stamp.is_none() {
        return if main {
            Readiness::NoConfig
        } else {
            Readiness::NeedsSetup("Claude Code was never set up in its folder".into())
        };
    }
    if !observed.onboarded {
        return Readiness::NeedsSetup("Claude Code's first-run onboarding is not finished".into());
    }
    if !observed.signed_in {
        return Readiness::NeedsSetup("not signed in".into());
    }
    if let Some(mark) = signed_out.filter(|mark| mark.stamp == observed.stamp) {
        return Readiness::NeedsSetup(mark.reason.clone());
    }
    Readiness::Ready
}

/// The accounts with what was seen of their folders, in registry order.
pub(crate) fn statuses(
    source: &AccountsSource,
    global: &GlobalSettings,
) -> Vec<ClaudeAccountStatus> {
    let seen = source
        .seen
        .read()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let registry = global.claude_account_registry();
    let looked: Vec<(Readiness, Option<&Observed>)> = registry
        .iter()
        .map(|account| {
            let path = source.config_path(account);
            let observed = path.as_ref().and_then(|path| seen.observed.get(path));
            let mark = path.as_ref().and_then(|path| seen.signed_out.get(path));
            (readiness(observed, mark, account.is_main()), observed)
        })
        .collect();
    let ids = |observed: Option<&Observed>| {
        observed
            .filter(|observed| observed.signed_in)
            .and_then(|observed| {
                Some((
                    observed.account_uuid.clone()?,
                    observed.organization_uuid.clone(),
                ))
            })
    };
    registry
        .iter()
        .enumerate()
        .map(|(at, account)| {
            let (ready, observed) = &looked[at];
            let duplicate_of = ids(*observed).and_then(|own| {
                registry[..at]
                    .iter()
                    .zip(&looked[..at])
                    .find(|(_, (_, other))| ids(*other).as_ref() == Some(&own))
                    .map(|(other, _)| other.id.clone())
            });
            let (state, reason) = match ready {
                Readiness::NeedsSetup(reason) => {
                    (ClaudeAccountState::NeedsSetup, Some(reason.clone()))
                }
                Readiness::Unknown => (
                    ClaudeAccountState::NeedsSetup,
                    Some("not looked at yet".into()),
                ),
                _ if duplicate_of.is_some() => (ClaudeAccountState::Duplicate, None),
                _ if !account.enabled => (ClaudeAccountState::Disabled, None),
                _ => (ClaudeAccountState::Ready, None),
            };
            let folder = match &account.config_dir {
                Some(dir) => dir.clone(),
                None => source
                    .main_folder
                    .as_deref()
                    .map(|folder| folder.to_string_lossy().into_owned())
                    .unwrap_or_default(),
            };
            ClaudeAccountStatus {
                id: account.id.clone(),
                label: shown_label(account, *observed),
                folder,
                default: account.is_main(),
                enabled: account.enabled,
                state,
                reason,
                email: observed.and_then(|observed| observed.email.clone()),
                organization: observed.and_then(|observed| observed.organization.clone()),
                duplicate_of,
                enable_when_ready: account.enable_when_ready,
                cloud_ready: account.is_cloud_ready(),
                usage_account: match &account.config_dir {
                    Some(dir) => dir.clone(),
                    None => source.main_usage.clone(),
                },
            }
        })
        .collect()
}

/// The account's label, else its email, else its id.
fn shown_label(account: &ClaudeAccount, observed: Option<&Observed>) -> String {
    let label = account.label.trim();
    if !label.is_empty() {
        return label.to_string();
    }
    observed
        .and_then(|observed| observed.email.clone())
        .unwrap_or_else(|| account.id.clone())
}

/// A new account's id from what the user gave: lowercase letters, digits
/// and dashes, at most 24, never `main`.
pub(crate) fn checked_id(id: &str) -> Result<String, String> {
    let id = id.trim();
    let valid = !id.is_empty()
        && id.len() <= 24
        && id
            .chars()
            .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        && !id.starts_with('-')
        && !id.ends_with('-');
    if !valid {
        return Err(format!(
            "account id '{id}': use 1-24 lowercase letters, digits and dashes (it names the folder .claude-<id>)"
        ));
    }
    if id == MAIN_CLAUDE_ACCOUNT {
        return Err("'main' is the default account's id".into());
    }
    Ok(id.to_string())
}

/// `label` made an id: "Work (x)" is `work-x`.
pub(crate) fn slug(label: &str) -> String {
    let mut slug = String::new();
    for ch in label.trim().to_lowercase().chars() {
        if ch.is_ascii_lowercase() || ch.is_ascii_digit() {
            slug.push(ch);
        } else if !slug.ends_with('-') && !slug.is_empty() {
            slug.push('-');
        }
    }
    let mut slug: String = slug.chars().take(24).collect();
    while slug.ends_with('-') {
        slug.pop();
    }
    slug
}

/// An account about to be added (`ClaudeAccountAdd`).
#[derive(Debug, Clone)]
pub(crate) struct NewAccount {
    pub id: String,
    pub label: String,
    pub folder: PathBuf,
    pub from: Option<PathBuf>,
    pub copy: bool,
}

/// `ClaudeAccountAdd`, its folder made and filled with the lock released.
pub(crate) fn add<A: crate::prepare::Access>(
    d: &mut A,
    id: Option<String>,
    label: Option<String>,
    copy: bool,
) -> Result<Vec<u64>, DaemonError> {
    let new = d.with(|d| d.new_claude_account(id, label, copy))?;
    let copied = make_folder(&new.folder, new.from.as_deref(), new.copy)
        .map_err(|error| DaemonError::Rejected(format!("Claude account folder: {error}")))?;
    d.with(|d| d.register_claude_account(new, copied))
}

impl Daemon {
    /// What off-lock readers word the accounts from.
    pub(crate) fn accounts_source(&self) -> AccountsSource {
        AccountsSource {
            seen: Arc::clone(&self.claude_accounts.seen),
            main_folder: self.default_claude_folder(),
            main_home_file: self.claude_accounts.main_home_file.clone(),
            main_usage: self.usage_account(),
        }
    }

    /// Every registered account and its state now.
    pub(crate) fn claude_account_statuses(&self) -> Result<Vec<ClaudeAccountStatus>, DaemonError> {
        Ok(statuses(
            &self.accounts_source(),
            &self.journal.global_settings()?,
        ))
    }

    /// The global config file a session of `account` reads.
    fn account_config_path(&self, account: Option<&ClaudeAccountRef>) -> Option<PathBuf> {
        match account.and_then(|account| account.config_dir.as_deref()) {
            Some(dir) => Some(global_config_path(Path::new(dir), None)),
            None => self.default_claude_folder().map(|folder| {
                global_config_path(&folder, self.claude_accounts.main_home_file.clone())
            }),
        }
    }

    /// Whether `account`'s folder may run Claude Code now. Looks at a
    /// folder never looked at before (once; the watch keeps it after).
    pub(crate) fn account_readiness(&mut self, account: Option<&ClaudeAccountRef>) -> Readiness {
        let Some(path) = self.account_config_path(account) else {
            return Readiness::NoConfig;
        };
        let main = account.is_none_or(|account| account.config_dir.is_none());
        let known = {
            let seen = self
                .claude_accounts
                .seen
                .read()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            seen.observed.contains_key(&path)
        };
        if !known {
            if let Look::Seen(observed) = look(&path, None) {
                self.claude_accounts
                    .seen
                    .write()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .observed
                    .insert(path.clone(), observed);
            }
        }
        let seen = self
            .claude_accounts
            .seen
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        match readiness(seen.observed.get(&path), seen.signed_out.get(&path), main) {
            Readiness::Unknown => Readiness::NeedsSetup("its folder could not be read".into()),
            other => other,
        }
    }

    /// The registry entry `account` was recorded from, by id.
    fn registered_account(&self, id: &str) -> Result<Option<ClaudeAccount>, DaemonError> {
        Ok(self
            .journal
            .global_settings()?
            .claude_account_registry()
            .into_iter()
            .find(|account| account.id == id))
    }

    /// "Claude account Work (C:\…\.claude-work)", for reasons and briefs.
    fn account_name(&self, account: &ClaudeAccountRef) -> String {
        let label = self
            .registered_account(&account.id)
            .ok()
            .flatten()
            .map(|registered| registered.label.trim().to_string())
            .filter(|label| !label.is_empty())
            .unwrap_or_else(|| account.id.clone());
        match &account.config_dir {
            Some(dir) => format!("Claude account {label} ({dir})"),
            None => format!("Claude account {label} (the default one)"),
        }
    }

    /// The gate of every Claude launch: why `account` may not start a
    /// pane now, or `None`.
    pub(crate) fn claude_launch_blocked(
        &mut self,
        account: Option<&ClaudeAccountRef>,
    ) -> Option<String> {
        let Readiness::NeedsSetup(reason) = self.account_readiness(account) else {
            return None;
        };
        let main = ClaudeAccountRef::main();
        let account = account.unwrap_or(&main);
        Some(format!(
            "{} needs setup: {reason}. Sign in with sambl claude-account setup {} (or Settings > Claude accounts); no Claude pane starts on it until then",
            self.account_name(account),
            account.id
        ))
    }

    /// Why the next worker of `run` may not start for its Claude account
    /// (dispatch), raising the account's login brief; `None` when it may
    /// or the worker is no Claude Code.
    pub(crate) fn claude_account_wait_reason(
        &mut self,
        run: &Run,
    ) -> Result<Option<String>, DaemonError> {
        if self.cli_for_run(&run.id)? != AgentCli::Claude {
            return Ok(None);
        }
        // The account it starts on (`account_switch`); every account at
        // its limit: held until one resets.
        let account = match self.account_for_start(run)? {
            Ok(account) => account,
            Err(reason) => return Ok(Some(reason)),
        };
        let Readiness::NeedsSetup(reason) = self.account_readiness(Some(&account)) else {
            return Ok(None);
        };
        // "Waiting for Claude account Work (C:\…): …": shown without its
        // "Waiting for ".
        let name = self.account_name(&account);
        let name = name.strip_prefix("Claude account ").unwrap_or(&name);
        Ok(Some(format!(
            "{ACCOUNT_WAIT} {name}: it needs setup ({reason}); set it up with sambl claude-account setup {} or Settings > Claude accounts, the stage starts by itself once it is ready",
            account.id
        )))
    }

    /// The login brief of the account a stage waits for, when none is open
    /// (dispatch, after a wait was recorded).
    pub(crate) fn brief_waiting_account(
        &mut self,
        run_id: &RunId,
    ) -> Result<Vec<u64>, DaemonError> {
        let account = self.claude_account_for_launch(run_id);
        self.raise_login_brief(&account.id, None, false)
    }

    /// Dispatch the plans with a stage waiting for a Claude account that
    /// is ready now.
    pub(crate) fn retry_account_waits(&mut self) -> Result<Vec<u64>, DaemonError> {
        let waiting: Vec<RunId> = self
            .journal
            .active_attempts()?
            .into_iter()
            .filter(|attempt| {
                attempt.agent_id.is_none()
                    && attempt.exit_reason.as_deref().is_some_and(|reason| {
                        reason.starts_with(ACCOUNT_WAIT)
                            || reason.starts_with(crate::account_switch::LIMIT_WAIT)
                    })
            })
            .map(|attempt| attempt.run_id)
            .collect();
        let mut seqs = Vec::new();
        let mut done: HashSet<RunId> = HashSet::new();
        for run_id in waiting {
            if !done.insert(run_id.clone()) {
                continue;
            }
            let Some(run) = self.run_by_id(&run_id) else {
                continue;
            };
            if run.paused || run.archived {
                continue;
            }
            if self.claude_account_wait_reason(&run)?.is_none() {
                seqs.extend(self.reconcile_runnable_stage(&run_id)?);
            }
        }
        Ok(seqs)
    }

    /// The folders the maintenance thread should look at now, with what was
    /// known of each; `None` when not due.
    pub(crate) fn claude_account_looks_due(&mut self) -> Option<Vec<(PathBuf, Option<Stamp>)>> {
        let now = self.now();
        if self
            .claude_accounts
            .last_look
            .is_some_and(|last| now.saturating_sub(last) < LOOK_EVERY_MS)
        {
            return None;
        }
        self.claude_accounts.last_look = Some(now);
        let registry = self
            .journal
            .global_settings()
            .ok()?
            .claude_account_registry();
        let seen = self
            .claude_accounts
            .seen
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut paths = Vec::new();
        for account in &registry {
            let Some(path) = self.account_config_path(Some(&account.reference())) else {
                continue;
            };
            let known = seen.observed.get(&path).map(|observed| observed.stamp);
            paths.push((path, known));
        }
        Some(paths)
    }

    /// Look at every registered folder now and take what was seen (tests
    /// and direct callers; serving, the maintenance thread looks outside
    /// the lock).
    pub fn claude_accounts_pass(&mut self) -> Result<Vec<u64>, DaemonError> {
        self.claude_accounts.last_look = None;
        let due = self.claude_account_looks_due().unwrap_or_default();
        let looks = due
            .into_iter()
            .map(|(path, known)| {
                let seen = look(&path, known);
                (path, seen)
            })
            .collect();
        self.apply_claude_account_looks(looks)
    }

    /// Take what the looks saw: new observations, signed-out marks a new
    /// sign-in ended, accounts that became ready (enabled when added so,
    /// labelled with their email, their login brief withdrawn), duplicates
    /// and accounts that need setup again (a login brief), and stages
    /// waiting for an account that is ready now.
    pub(crate) fn apply_claude_account_looks(
        &mut self,
        looks: Vec<(PathBuf, Look)>,
    ) -> Result<Vec<u64>, DaemonError> {
        {
            let mut seen = self
                .claude_accounts
                .seen
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            for (path, look) in looks {
                if let Look::Seen(observed) = look {
                    let ended = seen
                        .signed_out
                        .get(&path)
                        .is_some_and(|mark| mark.stamp != observed.stamp);
                    if ended {
                        tracing::info!(config = %path.display(), "a Claude account's config was written again: its signed-out mark ends");
                        seen.signed_out.remove(&path);
                    }
                    if seen.observed.get(&path) != Some(&observed) {
                        tracing::info!(
                            config = %path.display(),
                            onboarded = observed.onboarded,
                            signed_in = observed.signed_in,
                            "Claude account folder looked at"
                        );
                    }
                    seen.observed.insert(path, observed);
                }
            }
        }
        let mut global = self.journal.global_settings()?;
        let statuses = statuses(&self.accounts_source(), &global);
        let mut seqs = Vec::new();
        let mut changed = false;
        let mut moved = false;
        for status in &statuses {
            let before = self
                .claude_accounts
                .states
                .insert(status.id.clone(), status.state);
            let ready = matches!(
                status.state,
                ClaudeAccountState::Ready | ClaudeAccountState::Disabled
            );
            if let Some(account) = global
                .claude_accounts
                .iter_mut()
                .find(|account| account.id == status.id)
            {
                if ready && account.enable_when_ready {
                    tracing::info!(account = %status.id, email = ?status.email, "Claude account is ready: enabled");
                    account.enabled = true;
                    account.enable_when_ready = false;
                    changed = true;
                }
                if ready && account.label.trim().is_empty() {
                    if let Some(email) = &status.email {
                        account.label = email.clone();
                        changed = true;
                    }
                }
            }
            if before == Some(status.state) {
                continue;
            }
            moved = true;
            tracing::info!(account = %status.id, state = ?status.state, reason = ?status.reason, "Claude account state");
            // Looked at once after a restart too: a brief left open for an
            // account that is ready now goes.
            if ready {
                let what = match &status.email {
                    Some(email) => format!("{} ({email}) is ready", status.label),
                    None => format!("{} is ready", status.label),
                };
                seqs.extend(self.withdraw_login_briefs(&status.id, &what)?);
            }
            let Some(before) = before else {
                continue;
            };
            if status.state == ClaudeAccountState::Duplicate {
                let other = status.duplicate_of.clone().unwrap_or_default();
                seqs.extend(self.withdraw_login_briefs(
                    &status.id,
                    &format!("it is signed in to the same Claude account as {other}"),
                )?);
                seqs.extend(self.raise_login_brief(&status.id, None, true)?);
            }
            let was_used = before != ClaudeAccountState::NeedsSetup && status.enabled;
            if status.state == ClaudeAccountState::NeedsSetup && was_used {
                seqs.extend(self.raise_login_brief(&status.id, status.reason.clone(), true)?);
            }
        }
        if changed {
            seqs.push(
                self.journal
                    .append(&Event::GlobalSettingsChanged { settings: global })?,
            );
        }
        if moved || changed {
            seqs.extend(self.retry_account_waits()?);
        }
        Ok(seqs)
    }

    /// A pane of `account` showed the login screen, or its turn ended on an
    /// auth failure: the account needs setup until its config is written
    /// again.
    fn mark_signed_out(
        &mut self,
        account: Option<&ClaudeAccountRef>,
        reason: String,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(path) = self.account_config_path(account) else {
            return Ok(Vec::new());
        };
        // As it is now: a sign-in that already happened ends it.
        let observed = look(&path, None);
        let stamp = match &observed {
            Look::Seen(observed) => observed.stamp,
            _ => None,
        };
        {
            let mut seen = self
                .claude_accounts
                .seen
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Look::Seen(observed) = observed {
                seen.observed.insert(path.clone(), observed);
            }
            if seen
                .signed_out
                .get(&path)
                .is_some_and(|mark| mark.stamp == stamp)
            {
                return Ok(Vec::new());
            }
            seen.signed_out.insert(
                path,
                SignedOut {
                    reason: reason.clone(),
                    stamp,
                },
            );
        }
        let id = account.map_or_else(
            || MAIN_CLAUDE_ACCOUNT.to_string(),
            |account| account.id.clone(),
        );
        tracing::warn!(account = %id, %reason, "Claude account needs setup: no Claude pane starts on it until its folder is signed in again");
        self.claude_accounts
            .states
            .insert(id.clone(), ClaudeAccountState::NeedsSetup);
        self.raise_login_brief(&id, Some(reason), true)
    }

    /// `AgentWaiting` with a StopFailure `error`: an auth failure marks the
    /// pane's account.
    pub(crate) fn note_claude_auth_failure(
        &mut self,
        agent_id: &AgentId,
        error: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        if !AUTH_ERRORS.contains(&error) {
            return Ok(Vec::new());
        }
        let Some(agent) = self.journal.agent(agent_id)? else {
            return Ok(Vec::new());
        };
        let Some(pane) = self.journal.pane(&agent.pane_id)? else {
            return Ok(Vec::new());
        };
        let account = pane
            .restart
            .and_then(|restart| restart.profile.claude_account);
        self.mark_signed_out(
            account.as_ref(),
            format!("a turn in {} ended with {error}", pane.id.0),
        )
    }

    /// A Claude pane shows the login screen or the theme picker.
    pub(crate) fn note_claude_login_screen(
        &mut self,
        pane_id: &PaneId,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(pane) = self.journal.pane(pane_id)? else {
            return Ok(Vec::new());
        };
        let account = pane
            .restart
            .and_then(|restart| restart.profile.claude_account);
        self.mark_signed_out(
            account.as_ref(),
            format!("Claude Code's login screen showed in {}", pane_id.0),
        )
    }

    /// Open login briefs of `account_id`.
    fn login_briefs(&self, account_id: &str) -> Result<Vec<Brief>, DaemonError> {
        Ok(self
            .open_daemon_briefs(BRIEF_KIND_LOGIN)?
            .into_iter()
            .filter(|brief| login_brief_account(brief) == Some(account_id))
            .collect())
    }

    fn withdraw_login_briefs(
        &mut self,
        account_id: &str,
        reason: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        for brief in self.login_briefs(account_id)? {
            seqs.extend(self.withdraw_brief(&brief.id, Some(reason.to_string()))?);
        }
        Ok(seqs)
    }

    /// Raise `account_id`'s login brief for the user, unless one is open or
    /// (`again` false) one was raised within the hour. `why`: what showed
    /// it needs setup again.
    pub(crate) fn raise_login_brief(
        &mut self,
        account_id: &str,
        why: Option<String>,
        again: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(account) = self.registered_account(account_id)? else {
            return Ok(Vec::new());
        };
        if !self.login_briefs(account_id)?.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.now();
        if !again
            && self
                .claude_accounts
                .briefed
                .get(account_id)
                .is_some_and(|at| now.saturating_sub(*at) < BRIEF_EVERY_MS)
        {
            return Ok(Vec::new());
        }
        let Some(run_id) = self.machine_brief_run()? else {
            tracing::warn!(account = %account_id, "a Claude account needs setup, but there is no plan to brief in yet");
            return Ok(Vec::new());
        };
        let status = self
            .claude_account_statuses()?
            .into_iter()
            .find(|status| status.id == account_id);
        let label = status
            .as_ref()
            .map(|status| status.label.clone())
            .unwrap_or_else(|| account.id.clone());
        let duplicate = status
            .as_ref()
            .and_then(|status| status.duplicate_of.clone());
        let title = match (&duplicate, &why) {
            (Some(other), _) => format!(
                "Claude account {label} is signed in as {other}'s account: sign in to another one?"
            ),
            (None, Some(_)) => format!("Sign in to Claude account {label} again?"),
            (None, None) => format!("Set up Claude account {label}: run claude and sign in?"),
        };
        let folder = status
            .as_ref()
            .map(|status| status.folder.clone())
            .unwrap_or_default();
        let body = login_body(
            &account,
            &label,
            &folder,
            why.as_deref(),
            duplicate.as_deref(),
            None,
        );
        self.claude_accounts
            .briefed
            .insert(account_id.to_string(), now);
        let (_, seqs) = self.create_brief(
            crate::briefs::NewBrief {
                permission: None,
                run_id: run_id.clone(),
                from: BRIEF_FROM_DAEMON.into(),
                attempt_id: None,
                stage_id: None,
                to: Some(BriefTarget::User),
                urgency: BriefUrgency::Soon,
                title,
                blocks: vec![BriefBlock::Markdown { text: body }],
                answer_spec: Some(BriefAnswerKind::Action),
                default_answer: None,
                timeout_secs: None,
                needs_desk: true,
                kind: Some(BRIEF_KIND_LOGIN.into()),
                actions: vec![BriefAction {
                    id: "open-terminal".into(),
                    label: "Open setup terminal".into(),
                    command: Some(Command::ClaudeAccountSetup {
                        account_id: account_id.to_string(),
                        run_id: Some(run_id),
                    }),
                    recommended: true,
                }],
            },
            None,
        )?;
        Ok(seqs)
    }

    /// `ClaudeAccountAdd`, under the lock: the id, folder and label, checked.
    pub(crate) fn new_claude_account(
        &mut self,
        id: Option<String>,
        label: Option<String>,
        copy: bool,
    ) -> Result<NewAccount, DaemonError> {
        let label = label
            .map(|label| label.trim().to_string())
            .unwrap_or_default();
        if label.chars().count() > 80 {
            return Err(DaemonError::Rejected(
                "the label is longer than 80 characters".into(),
            ));
        }
        let registry = self.journal.global_settings()?.claude_account_registry();
        let taken = |id: &str| registry.iter().any(|account| account.id == id);
        let id = match id.filter(|id| !id.trim().is_empty()) {
            Some(id) => checked_id(&id).map_err(DaemonError::Rejected)?,
            None => {
                let slug = slug(&label);
                if checked_id(&slug).is_ok() && !taken(&slug) {
                    slug
                } else {
                    (2..)
                        .map(|n| format!("account-{n}"))
                        .find(|id| !taken(id))
                        .unwrap_or_default()
                }
            }
        };
        if taken(&id) {
            return Err(DaemonError::Rejected(format!(
                "a Claude account '{id}' is registered already (sambl claude-account list)"
            )));
        }
        let folder = self.claude_accounts.home.join(format!(".claude-{id}"));
        Ok(NewAccount {
            id,
            label,
            folder,
            from: self.default_claude_folder(),
            copy,
        })
    }

    /// `ClaudeAccountAdd`, its folder ready: register it, look at it and
    /// brief the user.
    pub(crate) fn register_claude_account(
        &mut self,
        new: NewAccount,
        copied: Copied,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut global = self.journal.global_settings()?;
        let mut registry = global.claude_account_registry();
        if registry.iter().any(|account| account.id == new.id) {
            return Err(DaemonError::Rejected(format!(
                "a Claude account '{}' is registered already",
                new.id
            )));
        }
        let folder = new.folder.to_string_lossy().into_owned();
        tracing::info!(account = %new.id, %folder, adopted = copied.adopted, copied = ?copied.items, "Claude account added");
        registry.push(ClaudeAccount {
            id: new.id.clone(),
            label: new.label.clone(),
            config_dir: Some(folder.clone()),
            enabled: false,
            added_at: self.now().to_string(),
            enable_when_ready: true,
            cloud_ready: None,
        });
        global.claude_accounts = registry;
        let mut seqs = vec![self
            .journal
            .append(&Event::GlobalSettingsChanged { settings: global })?];
        let account = self
            .registered_account(&new.id)?
            .ok_or_else(|| DaemonError::Rejected("the account was not registered".into()))?;
        // Its first look, so its state shows at once; a folder that is
        // ready already (one set up before) is enabled by it.
        let path = global_config_path(&new.folder, None);
        let first = look(&path, None);
        seqs.extend(self.apply_claude_account_looks(vec![(path, first)])?);
        let ready = self
            .claude_account_statuses()?
            .into_iter()
            .any(|status| status.id == new.id && status.state == ClaudeAccountState::Ready);
        if !ready {
            seqs.extend(self.raise_added_brief(&account, &copied)?);
        }
        Ok(seqs)
    }

    /// The login brief of an account just added, saying what was copied.
    fn raise_added_brief(
        &mut self,
        account: &ClaudeAccount,
        copied: &Copied,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(run_id) = self.machine_brief_run()? else {
            tracing::warn!(account = %account.id, "Claude account added, but there is no plan to brief in yet");
            return Ok(Vec::new());
        };
        let label = if account.label.trim().is_empty() {
            account.id.clone()
        } else {
            account.label.trim().to_string()
        };
        let folder = account.config_dir.clone().unwrap_or_default();
        let duplicate = self
            .claude_account_statuses()?
            .into_iter()
            .find(|status| status.id == account.id)
            .and_then(|status| status.duplicate_of);
        let body = login_body(
            account,
            &label,
            &folder,
            None,
            duplicate.as_deref(),
            Some(copied),
        );
        self.claude_accounts
            .briefed
            .insert(account.id.clone(), self.now());
        let (_, seqs) = self.create_brief(
            crate::briefs::NewBrief {
                permission: None,
                run_id: run_id.clone(),
                from: BRIEF_FROM_DAEMON.into(),
                attempt_id: None,
                stage_id: None,
                to: Some(BriefTarget::User),
                urgency: BriefUrgency::Soon,
                title: format!("Set up Claude account {label}: run claude and sign in?"),
                blocks: vec![BriefBlock::Markdown { text: body }],
                answer_spec: Some(BriefAnswerKind::Action),
                default_answer: None,
                timeout_secs: None,
                needs_desk: true,
                kind: Some(BRIEF_KIND_LOGIN.into()),
                actions: vec![BriefAction {
                    id: "open-terminal".into(),
                    label: "Open setup terminal".into(),
                    command: Some(Command::ClaudeAccountSetup {
                        account_id: account.id.clone(),
                        run_id: Some(run_id),
                    }),
                    recommended: true,
                }],
            },
            None,
        )?;
        Ok(seqs)
    }

    /// `ClaudeAccountEdit`.
    pub(crate) fn edit_claude_account(
        &mut self,
        account_id: &str,
        label: Option<String>,
        enabled: Option<bool>,
        cloud_ready: Option<bool>,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut global = self.journal.global_settings()?;
        let mut registry = global.claude_account_registry();
        let Some(at) = registry.iter().position(|account| account.id == account_id) else {
            return Err(unknown_account(account_id));
        };
        let status = self
            .claude_account_statuses()?
            .into_iter()
            .find(|status| status.id == account_id);
        let mut seqs = Vec::new();
        let account = &mut registry[at];
        if let Some(label) = label {
            let label = label.trim().to_string();
            if label.is_empty() || label.chars().count() > 80 {
                return Err(DaemonError::Rejected("a label is 1-80 characters".into()));
            }
            account.label = label;
        }
        match enabled {
            Some(false) if account.is_main() => {
                return Err(DaemonError::Rejected(
                    "the default Claude account stays enabled: Claude panes start on it when no plan, workspace or default picks another account".into(),
                ))
            }
            Some(false) => {
                account.enabled = false;
                account.enable_when_ready = false;
            }
            Some(true) => {
                if let Some(other) = status.as_ref().and_then(|status| status.duplicate_of.clone()) {
                    return Err(DaemonError::Rejected(format!(
                        "{account_id} is signed in to the same Claude account as {other}: sign it in to another account first (sambl claude-account setup {account_id})"
                    )));
                }
                // The user says it works: a pane's signed-out mark ends.
                if let Some(path) = self.account_config_path(Some(&account.reference())) {
                    self.claude_accounts
                        .seen
                        .write()
                        .unwrap_or_else(|poisoned| poisoned.into_inner())
                        .signed_out
                        .remove(&path);
                }
                let ready = status.as_ref().is_some_and(|status| {
                    matches!(
                        status.state,
                        ClaudeAccountState::Ready | ClaudeAccountState::Disabled
                    )
                }) || status
                    .as_ref()
                    .is_some_and(|status| status.reason.as_deref().is_some_and(|reason| {
                        reason.starts_with("a turn in") || reason.starts_with("Claude Code's login screen")
                    }));
                if ready {
                    account.enabled = true;
                    account.enable_when_ready = false;
                } else {
                    // Enabled once it is set up.
                    account.enable_when_ready = true;
                }
            }
            None => {}
        }
        // Recorded only where it differs from the default (on for the
        // default account, off for the others).
        if let Some(on) = cloud_ready {
            account.cloud_ready = (on != account.is_main()).then_some(on);
        }
        if global.claude_account_registry() == registry {
            return Ok(seqs);
        }
        global.claude_accounts = registry;
        seqs.push(
            self.journal
                .append(&Event::GlobalSettingsChanged { settings: global })?,
        );
        seqs.extend(self.retry_account_waits()?);
        // Cloud starts held for a cloud-ready account look again.
        if cloud_ready.is_some() {
            self.account_switch_looks_again();
            seqs.extend(self.reconcile_waiting_stages()?);
        }
        Ok(seqs)
    }

    /// `ClaudeAccountRemove`: unregister; the folder stays.
    pub(crate) fn remove_claude_account(
        &mut self,
        account_id: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        if account_id == MAIN_CLAUDE_ACCOUNT {
            return Err(DaemonError::Rejected(
                "the default Claude account cannot be removed".into(),
            ));
        }
        let mut global = self.journal.global_settings()?;
        let mut registry = global.claude_account_registry();
        let Some(at) = registry.iter().position(|account| account.id == account_id) else {
            return Err(unknown_account(account_id));
        };
        let removed = registry.remove(at);
        tracing::info!(account = %account_id, folder = ?removed.config_dir, "Claude account removed; its folder stays");
        global.claude_accounts = registry;
        let mut seqs = vec![self
            .journal
            .append(&Event::GlobalSettingsChanged { settings: global })?];
        seqs.extend(self.withdraw_login_briefs(account_id, "the account was removed")?);
        self.claude_accounts.states.remove(account_id);
        Ok(seqs)
    }

    /// `ClaudeAccountSetup`: open the account's setup terminal.
    pub(crate) fn open_claude_setup(
        &mut self,
        account_id: &str,
        run_id: Option<RunId>,
    ) -> Result<Vec<u64>, DaemonError> {
        let account = self
            .registered_account(account_id)?
            .ok_or_else(|| unknown_account(account_id))?;
        let run_id = match run_id.filter(|run_id| self.run_by_id(run_id).is_some()) {
            Some(run_id) => run_id,
            None => self.machine_brief_run()?.ok_or_else(|| {
                DaemonError::Rejected(
                    "no plan to open the setup terminal in: create a plan or session first, or run claude with CLAUDE_CONFIG_DIR set in your own terminal".into(),
                )
            })?,
        };
        let pane_id = claude_setup_pane_id(&account.id);
        if let Some(agent) = self.pane_agent(&pane_id)? {
            if self.live_pty(&agent).is_some() {
                return Ok(Vec::new());
            }
        }
        // Where Claude Code asks to trust the folder it starts in: the
        // plan's own, which the account then trusts.
        let cwd = self.cwd_for_run(&run_id);
        let profile = AgentProfile {
            name: SETUP_PROFILE.into(),
            binary: String::new(),
            args: Vec::new(),
            profile: String::new(),
            native_session: None,
            skip_permissions: None,
            permission_mode: None,
            allowed_tools: Vec::new(),
            claude_account: Some(account.reference()),
            claude_fork_from: None,
        };
        let label = if account.label.trim().is_empty() {
            account.id.clone()
        } else {
            account.label.trim().to_string()
        };
        let (binary, argv) = Self::fresh_shell();
        tracing::info!(account = %account.id, pane = %pane_id.0, run = %run_id.0, "opening a Claude account's setup terminal");
        self.defer_ready_check = true;
        Ok(vec![self.spawn_session(
            run_id,
            pane_id,
            format!("Claude account setup: {label}"),
            profile,
            binary,
            argv,
            cwd,
            120,
            32,
            false,
            None,
        )?])
    }
}

fn unknown_account(id: &str) -> DaemonError {
    DaemonError::Rejected(format!(
        "unknown Claude account '{id}' (sambl claude-account list)"
    ))
}

/// The account a login brief is about: its "Open setup terminal" action's.
pub(crate) fn login_brief_account(brief: &Brief) -> Option<&str> {
    brief
        .actions
        .iter()
        .find_map(|action| match &action.command {
            Some(Command::ClaudeAccountSetup { account_id, .. }) => Some(account_id.as_str()),
            _ => None,
        })
}

/// The steps the login brief gives (section 5 of the investigation).
fn login_body(
    account: &ClaudeAccount,
    label: &str,
    folder: &str,
    why: Option<&str>,
    duplicate: Option<&str>,
    copied: Option<&Copied>,
) -> String {
    let mut text = String::new();
    if let Some(other) = duplicate {
        text.push_str(&format!(
            "**This folder is signed in to the same Claude account as {other}.** It stays off until it is signed in to another one: in its setup terminal run `claude`, then `/logout` and `/login`.\n\n"
        ));
    } else if let Some(why) = why {
        text.push_str(&format!(
            "**Claude account {label} is signed out:** {why}. Sign in in its setup terminal; no Claude pane starts on it until its folder is signed in.\n\n"
        ));
    } else {
        text.push_str(&format!(
            "**Sambl made a Claude config folder for account {label}.** Its login is yours: Sambl never signs in nor reads a login. No Claude pane starts on it until you have signed in there.\n\n"
        ));
    }
    match &account.config_dir {
        Some(dir) => text.push_str(&format!(
            "Folder: `{folder}`\n\n1. **Open setup terminal** (below) opens a terminal with `CLAUDE_CONFIG_DIR` set to it. In your own terminal instead:\n   - cmd: `set \"CLAUDE_CONFIG_DIR={dir}\" && claude`\n   - PowerShell: `$env:CLAUDE_CONFIG_DIR=\"{dir}\"; claude`\n"
        )),
        None => text.push_str(&format!(
            "Folder: `{folder}` (the default account: no `CLAUDE_CONFIG_DIR`)\n\n1. **Open setup terminal** (below), or any terminal of yours, and run `claude` there.\n"
        )),
    }
    text.push_str(
        "2. Run `claude` and go through the first-run setup: the theme, then **Select login method** > **Claude account with subscription**.\n\
3. In the browser, sign in as **the other claude.ai account**. If the browser is signed in to your main account, this signs in the main account again: use a private window, sign out on claude.ai first, or the paste-code fallback.\n\
4. Finish the setup (security notes, terminal setup) and trust the folder it started in. If \"Teach auto mode about your environment?\" shows, answer \"Don't show again\".\n\
5. Optional: `/plugin` for plugins, `claude mcp add --scope user ...` for your own MCP servers, `/web-setup` for cloud sessions.\n\
6. `/exit`. Sambl sees the sign-in by itself (it reads only the onboarding flag and the signed-in account's name and ids in the folder's `.claude.json`) and turns the account on, unless it is signed in to the same Claude account as another one.\n",
    );
    if let Some(copied) = copied {
        if copied.adopted {
            text.push_str(
                "\nThe folder existed already: Sambl took it as it is and copied nothing.\n",
            );
        } else if copied.items.is_empty() {
            text.push_str("\nNothing was copied from the default account.\n");
        } else {
            text.push_str(&format!(
                "\nCopied from the default account: {}.",
                copied.items.join(", ")
            ));
            if !copied.skipped_env.is_empty() {
                text.push_str(&format!(
                    " Left out of settings.json: its `env` ({}) and auth helpers; add the variables this account needs again.",
                    copied.skipped_env.join(", ")
                ));
            }
            text.push_str(" Plugins and your own MCP servers are not copied.\n");
        }
        if !copied.problems.is_empty() {
            text.push_str(&format!("\nNot copied: {}.\n", copied.problems.join("; ")));
        }
    }
    text
}

#[cfg(test)]
#[path = "claude_setup_tests.rs"]
mod tests;
