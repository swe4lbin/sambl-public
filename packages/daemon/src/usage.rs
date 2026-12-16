//! Claude usage (docs/daemon-ops.md, "Claude usage";
//! docs/investigations/2026-12-usage-display.md): the account's limit %
//! and reset times, and which plans and panes spent the tokens.
//!
//! - **Limits.** Claude panes get Sambl's statusLine
//!   (`sambl_harness_claude::usage::STATUS_LINE_COMMAND`, unless the user's
//!   own settings define one, or the global/workspace setting
//!   `claude_usage_status_line` is off). It writes Claude Code's JSON to
//!   `<data>/usage/status/<agent>.json` after each response. Per window the
//!   newest parsable file is the account's reading; torn files are skipped,
//!   a missing window stays unknown, and a reading whose reset passed shows
//!   as reset until the next request brings a new one.
//! - **Login change.** A folder is not an account: the user can `/login`
//!   another Claude account into it. The scanner looks at the folder's
//!   `.claude.json` (only `oauthAccount.accountUuid` and
//!   `organizationUuid`, kept as a hash); when they change, the folder's
//!   readings start over and hits recorded before are dropped
//!   ([`View::fresh_since`]). The folder stays the store's key; spend
//!   history stays.
//! - **Hits** (`Pane.usage_limit`) count until their reset passes or a
//!   later reading of the same window is below 100%.
//! - **Session map.** Each Claude session the daemon starts (fresh, a fresh
//!   wake, a keep-awake refresh, a replaced pane, a resume) is appended to
//!   `<data>/usage/sessions.jsonl` with its run, stage, attempt, pane, role
//!   and agent ([`record_session`]): journal compaction may drop the
//!   `AgentSpawned` that once said so.
//! - **Spend.** A thread of its own ([`spawn`]) scans the transcripts under
//!   `<config>/projects` incrementally: an offset per file, a streaming
//!   reader (never a whole file in memory, lines over 16 MiB skipped), only
//!   `assistant` and `cost-state` lines, each response once (by message
//!   id), subagent files folded into their parent session. Its rows live in
//!   `<data>/usage/usage.db` (its own SQLite file, never the journal) for 8
//!   days, then fold into per-session totals for plan lifetimes. The first
//!   pass back-fills the last 7 days at low priority, later passes read
//!   only what was appended; a turn end (`agent-waiting`) wakes one early.
//!   **It never takes the daemon lock**: it only reads files and publishes
//!   a [`View`] the daemon reads under its lock.
//! - Sessions Sambl did not start belong to a plan when their project
//!   folder (Claude Code's encoding of the cwd) is one of Sambl's worktree
//!   folders naming the plan's run; otherwise they are "outside Sambl".
//! - Spend is shown first as each plan's and pane's share of all tokens in
//!   the window (input + output + cache read + cache write); an API list
//!   price estimate in USD comes second (`sambl_harness_claude::usage::PRICES`,
//!   models the table lacks priced from their `cost-state` ratios). Cloud
//!   sessions: not measured. omp panes: not covered.
//! - A "needs you" item (`usage-near-limit`) is up while the 5-hour window
//!   is at 90% or more, or the weekly one at 75% or more.

use crate::{Daemon, DaemonError};
use sambl_harness_claude::usage as cu;
use sambl_wire::*;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, Seek};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

const HOUR_MS: u64 = 3_600_000;
pub(crate) const FIVE_HOURS_MS: u64 = 5 * HOUR_MS;
pub(crate) const WEEK_MS: u64 = 7 * 24 * HOUR_MS;
/// Rows older than this fold into per-session totals.
pub(crate) const KEEP_MS: u64 = 8 * 24 * HOUR_MS;
/// Between two passes of the scanner.
const PASS_MS: u64 = 60_000;
/// At least this long between two passes a turn end woke.
const WAKE_GAP_MS: u64 = 5_000;
/// A statusLine file of an agent that is gone is removed once this old.
const GONE_STATUS_MS: u64 = 10 * 60_000;
/// Longer transcript lines (huge tool output) are skipped, never held.
const MAX_LINE: usize = 16 << 20;
/// A statusLine JSON is a few KB; anything this big is not one.
const MAX_STATUS_FILE: u64 = 1 << 20;
/// How often the daemon tick looks at the limits and hands the scanner
/// the live agents.
const TICK_MS: u64 = 15_000;
/// Claude Code's own warning thresholds (`JOn` in 2.1.283).
pub(crate) const FIVE_HOUR_NEAR: f64 = 90.0;
pub(crate) const SEVEN_DAY_NEAR: f64 = 75.0;
/// What `api_usd_estimate` is, in every report.
pub(crate) const ESTIMATE_NOTE: &str = "API list price equivalent in USD (Anthropic's per-model prices; models without a listed price from the ratios in Claude Code's cost-state lines): an estimate, not a bill";

/// The usage folder under the daemon's data folder.
pub(crate) fn usage_root(data_dir: &Path) -> PathBuf {
    data_dir.join("usage")
}

/// A Claude account's folder under the usage folder: its statusLine
/// files and its store. Accounts are told apart by their Claude config
/// folder (`CLAUDE_CONFIG_DIR`, else `~/.claude`), the folder's path being
/// the account's name; no credential is ever read.
pub(crate) fn account_root(root: &Path, account: &str) -> PathBuf {
    root.join("accounts").join(account_key(account))
}

/// A short, stable folder name for `account` (FNV-1a of its path, case and
/// slashes folded): `acct-<16 hex>`.
pub(crate) fn account_key(account: &str) -> String {
    let folded = account
        .replace('\\', "/")
        .trim_end_matches('/')
        .to_lowercase();
    format!("acct-{:016x}", fnv(&folded))
}

fn fnv(text: &str) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    hash
}

/// Who is signed in to a folder, from its `.claude.json`
/// (`oauthAccount.accountUuid` and `organizationUuid`): a hash of the two,
/// never the ids themselves. `None` without an account id (signed out, no
/// file): unknown, nothing changes.
pub(crate) fn identity_of(observed: &crate::claude_setup::Observed) -> Option<String> {
    let account = observed.account_uuid.as_deref()?;
    let organization = observed.organization_uuid.as_deref().unwrap_or_default();
    Some(format!(
        "id-{:016x}",
        fnv(&format!("{account}\n{organization}"))
    ))
}

/// Where an account's statusLine files go (`SAMBL_USAGE_DIR`).
pub(crate) fn status_dir(account_root: &Path) -> PathBuf {
    account_root.join("status")
}

fn sessions_file(root: &Path) -> PathBuf {
    root.join("sessions.jsonl")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

/// Who a Claude session belongs to, recorded when the daemon starts it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct SessionOwner {
    pub session: String,
    pub run_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stage_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attempt_id: Option<String>,
    pub pane_id: String,
    pub role: String,
    pub agent_id: String,
    /// The Claude account (its config folder) the session runs under.
    #[serde(default)]
    pub account: String,
    /// Epoch ms.
    pub at: u64,
}

/// Append `owner` to the session map. A few hundred bytes per launch,
/// flushed to disk: the map must outlive a crash right after the launch.
pub(crate) fn record_session(root: &Path, owner: &SessionOwner) -> std::io::Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(root)?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(sessions_file(root))?;
    let mut line = serde_json::to_vec(owner)?;
    line.push(b'\n');
    file.write_all(&line)?;
    file.sync_data()
}

/// One window's newest reading.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Reading {
    pub used_percentage: f64,
    pub resets_at_ms: u64,
    pub observed_at_ms: u64,
    /// The agent whose statusLine file it came from.
    pub agent_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Limits {
    pub five_hour: Option<Reading>,
    pub seven_day: Option<Reading>,
}

/// Tokens and their estimated price in one window.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct Spend {
    pub tokens: cu::Tokens,
    /// `None` while no model of the tokens has a price.
    pub usd: Option<f64>,
}

impl Spend {
    fn add(&mut self, other: &Spend) {
        self.tokens.add(&other.tokens);
        if let Some(usd) = other.usd {
            *self.usd.get_or_insert(0.0) += usd;
        }
    }
}

/// The windows of [`SessionSpend::windows`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Window {
    FiveHour = 0,
    SevenDay = 1,
    Plan = 2,
}

impl Window {
    pub(crate) fn parse(text: Option<&str>) -> Result<Window, String> {
        match text.unwrap_or("5h") {
            "5h" | "five_hour" => Ok(Window::FiveHour),
            "7d" | "week" | "seven_day" => Ok(Window::SevenDay),
            "plan" | "lifetime" => Ok(Window::Plan),
            other => Err(format!("unknown usage window {other} (5h, 7d or plan)")),
        }
    }

    fn name(self) -> &'static str {
        match self {
            Window::FiveHour => "five_hour",
            Window::SevenDay => "seven_day",
            Window::Plan => "plan",
        }
    }
}

/// One session's spend.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct SessionSpend {
    pub session: String,
    pub owner: Option<SessionOwner>,
    /// Its transcript's project folder name.
    pub folder: Option<String>,
    /// 5 hours, 7 days, everything kept ([`Window`]).
    pub windows: [Spend; 3],
}

/// What an account's scanner publishes after each pass.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct View {
    /// The Claude account: its config folder.
    pub account: String,
    /// Panes whose newest session runs under this account.
    pub panes: HashSet<String>,
    pub limits: Limits,
    /// Agent → pane, from the session map (where a reading came from).
    pub agent_panes: HashMap<String, String>,
    /// Starts of the 5-hour and the 7-day window, epoch ms.
    pub since: [u64; 2],
    pub sessions: Vec<SessionSpend>,
    pub scanned_at: Option<u64>,
    pub backfilling: bool,
    /// When another Claude account signed in to the folder (epoch ms; 0 =
    /// never seen): readings and hits from before it are the old login's.
    pub fresh_since: u64,
}

#[derive(Debug, Clone)]
struct FileMark {
    offset: u64,
    len: u64,
    mtime: u64,
    session: String,
    folder: String,
}

/// Lines of `file` from `from` on, each without its line end, to `line`;
/// the offset after the last complete one. A last line without its end (a
/// write in progress) is left for the next read. Streams through a 64 KiB
/// buffer: a line over [`MAX_LINE`] is skipped, never held whole.
pub(crate) fn read_lines(
    file: &mut std::fs::File,
    from: u64,
    mut line: impl FnMut(&[u8]),
) -> std::io::Result<u64> {
    file.seek(std::io::SeekFrom::Start(from))?;
    let mut reader = std::io::BufReader::with_capacity(64 * 1024, file);
    let mut offset = from;
    let mut pending: u64 = 0;
    let mut current = Vec::new();
    let mut overlong = false;
    loop {
        let buf = reader.fill_buf()?;
        if buf.is_empty() {
            return Ok(offset);
        }
        let (take, end) = match buf.iter().position(|byte| *byte == b'\n') {
            Some(at) => (at, true),
            None => (buf.len(), false),
        };
        if !overlong && current.len() + take <= MAX_LINE {
            current.extend_from_slice(&buf[..take]);
        } else {
            overlong = true;
            current = Vec::new();
        }
        let used = if end { take + 1 } else { take };
        reader.consume(used);
        pending += used as u64;
        if end {
            if !overlong {
                let text = current.strip_suffix(b"\r").unwrap_or(&current);
                line(text);
            }
            offset += pending;
            pending = 0;
            current.clear();
            overlong = false;
        }
    }
}

/// One account's off-lock scanner: its SQLite store, the files it has read
/// and how far, the session map and the newest limit readings.
pub(crate) struct Scanner {
    account: String,
    /// The account sessions recorded without one belong to.
    default_account: bool,
    /// The account's folder ([`account_root`]).
    root: PathBuf,
    sessions_path: PathBuf,
    projects: Option<PathBuf>,
    db: rusqlite::Connection,
    files: HashMap<PathBuf, FileMark>,
    sessions: HashMap<String, SessionOwner>,
    agent_panes: HashMap<String, String>,
    sessions_offset: u64,
    learned: HashMap<String, cu::Price>,
    limits: Limits,
    /// The folder's global config (`.claude.json`), when watched for the
    /// account signed in to it, and its stamp at the last look.
    global_config: Option<PathBuf>,
    global_stamp: Option<crate::claude_setup::Stamp>,
    /// [`identity_of`] the folder's login; `None` = not known yet.
    identity: Option<String>,
    /// [`View::fresh_since`].
    fresh_since: u64,
    backfilled: bool,
    /// Bytes read by the current pass.
    pub(crate) read_bytes: u64,
}

impl Scanner {
    /// Open (or create) `account`'s store under the usage folder `usage`;
    /// transcripts come from `projects` (`<config>/projects`), `None` = no
    /// spend. `default_account`: sessions recorded without an account are
    /// this one's.
    pub(crate) fn open(
        usage: &Path,
        account: &str,
        default_account: bool,
        projects: Option<PathBuf>,
    ) -> rusqlite::Result<Scanner> {
        let root = &account_root(usage, account);
        let _ = std::fs::create_dir_all(status_dir(root));
        let db = rusqlite::Connection::open(root.join("usage.db"))?;
        db.execute_batch(
            "PRAGMA journal_mode=WAL;
             CREATE TABLE IF NOT EXISTS files (path TEXT PRIMARY KEY, offset INTEGER NOT NULL,
                 len INTEGER NOT NULL, mtime INTEGER NOT NULL, session TEXT NOT NULL, folder TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS responses (message_id TEXT PRIMARY KEY, session TEXT NOT NULL,
                 at INTEGER NOT NULL, model TEXT NOT NULL, input INTEGER NOT NULL, output INTEGER NOT NULL,
                 cache_read INTEGER NOT NULL, write_5m INTEGER NOT NULL, write_1h INTEGER NOT NULL);
             CREATE INDEX IF NOT EXISTS responses_at ON responses (at);
             CREATE TABLE IF NOT EXISTS folded (session TEXT NOT NULL, model TEXT NOT NULL,
                 folder TEXT, input INTEGER NOT NULL, output INTEGER NOT NULL, cache_read INTEGER NOT NULL,
                 write_5m INTEGER NOT NULL, write_1h INTEGER NOT NULL, PRIMARY KEY (session, model));
             CREATE TABLE IF NOT EXISTS meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);",
        )?;
        let mut files = HashMap::new();
        {
            let mut rows =
                db.prepare("SELECT path, offset, len, mtime, session, folder FROM files")?;
            let marks = rows.query_map([], |row| {
                Ok((
                    PathBuf::from(row.get::<_, String>(0)?),
                    FileMark {
                        offset: row.get::<_, i64>(1)? as u64,
                        len: row.get::<_, i64>(2)? as u64,
                        mtime: row.get::<_, i64>(3)? as u64,
                        session: row.get(4)?,
                        folder: row.get(5)?,
                    },
                ))
            })?;
            for mark in marks.flatten() {
                files.insert(mark.0, mark.1);
            }
        }
        let meta = |key: &str| -> Option<String> {
            db.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .ok()
        };
        let limits = meta("limits")
            .and_then(|text| serde_json::from_str(&text).ok())
            .unwrap_or_default();
        let learned = meta("learned_prices")
            .and_then(|text| serde_json::from_str::<HashMap<String, [f64; 3]>>(&text).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|(model, [input, output, cache_read])| {
                (
                    model,
                    cu::Price {
                        input,
                        output,
                        cache_read,
                    },
                )
            })
            .collect();
        let backfilled = meta("backfilled").is_some();
        let identity = meta("identity");
        let fresh_since = meta("fresh_since")
            .and_then(|text| text.parse().ok())
            .unwrap_or_default();
        Ok(Scanner {
            account: account.to_string(),
            default_account,
            root: root.to_path_buf(),
            sessions_path: sessions_file(usage),
            projects,
            db,
            files,
            sessions: HashMap::new(),
            agent_panes: HashMap::new(),
            sessions_offset: 0,
            learned,
            limits,
            global_config: None,
            global_stamp: None,
            identity,
            fresh_since,
            backfilled,
            read_bytes: 0,
        })
    }

    /// Watch `global_config` (the folder's `.claude.json`) for the account
    /// signed in to the folder: a new one starts its limits fresh.
    pub(crate) fn watch_identity(&mut self, global_config: PathBuf) {
        self.global_config = Some(global_config);
    }

    /// Look at the folder's login (only when its `.claude.json` changed;
    /// two keys read). The user may `/login` another Claude account into
    /// the same folder: its readings then start over, and hits recorded
    /// before are not the folder's state any more. Spend history stays.
    fn check_identity(&mut self, now: u64) {
        let Some(path) = &self.global_config else {
            return;
        };
        let crate::claude_setup::Look::Seen(observed) =
            crate::claude_setup::look(path, self.global_stamp)
        else {
            return;
        };
        self.global_stamp = Some(observed.stamp);
        let Some(identity) = identity_of(&observed) else {
            return;
        };
        if self.identity.as_deref() == Some(identity.as_str()) {
            return;
        }
        let known = self.identity.replace(identity.clone()).is_some();
        self.set_meta("identity", &identity);
        if !known {
            return;
        }
        // The config's write time is the sign-in's (or later): readings
        // and hits from before it are the old account's.
        self.fresh_since = observed
            .stamp
            .map(|(_, ns)| ns / 1_000_000)
            .filter(|ms| *ms > 0 && *ms <= now)
            .unwrap_or(now);
        self.set_meta("fresh_since", &self.fresh_since.to_string());
        self.limits = Limits::default();
        if let Ok(text) = serde_json::to_string(&self.limits) {
            self.set_meta("limits", &text);
        }
        tracing::info!(account = %self.account, "another Claude account signed in to this folder; its usage limits start fresh");
    }

    fn set_meta(&self, key: &str, value: &str) {
        let _ = self.db.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        );
    }

    /// New lines of the session map.
    fn read_sessions(&mut self) {
        let Ok(mut file) = std::fs::File::open(&self.sessions_path) else {
            return;
        };
        let len = file.metadata().map(|meta| meta.len()).unwrap_or_default();
        if len < self.sessions_offset {
            self.sessions_offset = 0;
        }
        let mut owners = Vec::new();
        if let Ok(offset) = read_lines(&mut file, self.sessions_offset, |line| {
            if let Ok(owner) = serde_json::from_slice::<SessionOwner>(line) {
                owners.push(owner);
            }
        }) {
            self.sessions_offset = offset;
        }
        for owner in owners {
            self.agent_panes
                .insert(owner.agent_id.clone(), owner.pane_id.clone());
            self.sessions.insert(owner.session.clone(), owner);
        }
    }

    /// The statusLine files: the newest reading per window; files of agents
    /// no longer `live` removed once old.
    fn read_status(&mut self, now: u64, live: Option<&HashSet<String>>) {
        let Ok(entries) = std::fs::read_dir(status_dir(&self.root)) else {
            return;
        };
        let mut changed = false;
        for entry in entries.flatten() {
            let path = entry.path();
            let Some(agent) = path
                .file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.strip_suffix(".json"))
                .map(str::to_string)
            else {
                continue;
            };
            let Ok(meta) = entry.metadata() else { continue };
            let mtime = mtime_ms(&meta);
            if live.is_some_and(|live| !live.contains(&agent))
                && now.saturating_sub(mtime) > GONE_STATUS_MS
            {
                let _ = std::fs::remove_file(&path);
                continue;
            }
            if meta.len() > MAX_STATUS_FILE || mtime < self.fresh_since {
                continue;
            }
            let newer =
                |known: &Option<Reading>| known.as_ref().is_none_or(|r| mtime > r.observed_at_ms);
            if !newer(&self.limits.five_hour) && !newer(&self.limits.seven_day) {
                continue;
            }
            let Some(reading) = std::fs::read_to_string(&path)
                .ok()
                .and_then(|text| cu::parse_status_line(&text))
            else {
                continue;
            };
            for (slot, window) in [
                (&mut self.limits.five_hour, reading.five_hour),
                (&mut self.limits.seven_day, reading.seven_day),
            ] {
                if let Some(window) = window.filter(|_| newer(slot)) {
                    *slot = Some(Reading {
                        used_percentage: window.used_percentage,
                        resets_at_ms: window.resets_at_ms,
                        observed_at_ms: mtime,
                        agent_id: agent.clone(),
                    });
                    changed = true;
                }
            }
        }
        if changed {
            if let Ok(text) = serde_json::to_string(&self.limits) {
                self.set_meta("limits", &text);
            }
        }
    }

    /// Every transcript file under the projects folder: (path, session,
    /// project folder). Subagent files count for their parent session.
    fn transcript_files(&self) -> Vec<(PathBuf, String, String)> {
        let Some(projects) = &self.projects else {
            return Vec::new();
        };
        let mut found = Vec::new();
        for folder in std::fs::read_dir(projects).into_iter().flatten().flatten() {
            let Some(folder_name) = folder.file_name().to_str().map(str::to_string) else {
                continue;
            };
            for entry in std::fs::read_dir(folder.path())
                .into_iter()
                .flatten()
                .flatten()
            {
                let path = entry.path();
                let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                    continue;
                };
                if let Some(session) = name.strip_suffix(".jsonl") {
                    found.push((path, session.to_string(), folder_name.clone()));
                } else if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                    let subagents = path.join("subagents");
                    for sub in std::fs::read_dir(&subagents)
                        .into_iter()
                        .flatten()
                        .flatten()
                    {
                        let sub_path = sub.path();
                        if sub_path.extension().is_some_and(|ext| ext == "jsonl") {
                            found.push((sub_path, name.clone(), folder_name.clone()));
                        }
                    }
                }
            }
        }
        found
    }

    /// Read what was appended to each transcript since the last pass.
    /// `throttle`: the back-fill, which pauses after each file in step with
    /// what it read so it stays in the background.
    fn scan_transcripts(&mut self, now: u64, throttle: bool) {
        let cutoff = now.saturating_sub(KEEP_MS);
        for (path, session, folder) in self.transcript_files() {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            let (len, mtime) = (meta.len(), mtime_ms(&meta));
            let mark = match self.files.get(&path) {
                Some(mark) if mark.len == len && mark.mtime == mtime => continue,
                Some(mark) => mark.clone(),
                None if mtime < cutoff => continue,
                None => FileMark {
                    offset: 0,
                    len: 0,
                    mtime: 0,
                    session,
                    folder,
                },
            };
            let from = if mark.offset > len { 0 } else { mark.offset };
            let Ok(mut file) = std::fs::File::open(&path) else {
                continue;
            };
            let mut responses = Vec::new();
            let mut costs = Vec::new();
            let Ok(offset) = read_lines(&mut file, from, |line| {
                let Ok(text) = std::str::from_utf8(line) else {
                    return;
                };
                match cu::parse_transcript_line(text) {
                    Some(cu::TranscriptEntry::Response(response)) if response.at_ms >= cutoff => {
                        responses.push(response)
                    }
                    Some(cu::TranscriptEntry::CostState(models)) => costs.extend(models),
                    _ => {}
                }
            }) else {
                continue;
            };
            self.read_bytes += offset.saturating_sub(from);
            for cost in costs {
                if cu::price_of(&cost.model).is_none() {
                    if let Some(price) = cu::learn_price(&cost) {
                        self.learned.insert(cost.model.clone(), price);
                        self.save_learned();
                    }
                }
            }
            let mark = FileMark {
                offset,
                len,
                mtime,
                ..mark
            };
            if let Err(error) = self.store(&path, &mark, &responses) {
                tracing::warn!(%error, "storing Claude usage rows failed");
                continue;
            }
            self.files.insert(path, mark);
            if throttle {
                let mib = offset.saturating_sub(from) >> 20;
                std::thread::sleep(std::time::Duration::from_millis(5 * mib + 1));
            }
        }
    }

    fn save_learned(&self) {
        let learned: HashMap<&String, [f64; 3]> = self
            .learned
            .iter()
            .map(|(model, price)| (model, [price.input, price.output, price.cache_read]))
            .collect();
        if let Ok(text) = serde_json::to_string(&learned) {
            self.set_meta("learned_prices", &text);
        }
    }

    fn store(
        &mut self,
        path: &Path,
        mark: &FileMark,
        responses: &[cu::Response],
    ) -> rusqlite::Result<()> {
        let tx = self.db.transaction()?;
        {
            let mut insert = tx.prepare_cached(
                "INSERT OR IGNORE INTO responses (message_id, session, at, model, input, output,
                     cache_read, write_5m, write_1h) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?;
            for response in responses {
                let t = &response.tokens;
                insert.execute(rusqlite::params![
                    response.message_id,
                    mark.session,
                    response.at_ms as i64,
                    response.model,
                    t.input as i64,
                    t.output as i64,
                    t.cache_read as i64,
                    t.cache_write_5m as i64,
                    t.cache_write_1h as i64,
                ])?;
            }
            tx.execute(
                "INSERT INTO files (path, offset, len, mtime, session, folder) VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(path) DO UPDATE SET offset = excluded.offset, len = excluded.len,
                     mtime = excluded.mtime",
                rusqlite::params![
                    path.to_string_lossy(),
                    mark.offset as i64,
                    mark.len as i64,
                    mark.mtime as i64,
                    mark.session,
                    mark.folder,
                ],
            )?;
        }
        tx.commit()
    }

    /// Rows older than [`KEEP_MS`] fold into per-session totals; files not
    /// written since are forgotten (read again from the start, should they
    /// grow: their old rows are skipped, the kept ones are known).
    fn prune(&mut self, now: u64) -> rusqlite::Result<()> {
        let cutoff = now.saturating_sub(KEEP_MS) as i64;
        let tx = self.db.transaction()?;
        tx.execute(
            "INSERT INTO folded (session, model, folder, input, output, cache_read, write_5m, write_1h)
             SELECT session, model,
                 (SELECT folder FROM files WHERE files.session = responses.session LIMIT 1),
                 SUM(input), SUM(output), SUM(cache_read), SUM(write_5m), SUM(write_1h)
             FROM responses WHERE at < ?1 GROUP BY session, model
             ON CONFLICT(session, model) DO UPDATE SET
                 input = input + excluded.input, output = output + excluded.output,
                 cache_read = cache_read + excluded.cache_read,
                 write_5m = write_5m + excluded.write_5m, write_1h = write_1h + excluded.write_1h,
                 folder = COALESCE(folder, excluded.folder)",
            [cutoff],
        )?;
        tx.execute("DELETE FROM responses WHERE at < ?1", [cutoff])?;
        tx.execute("DELETE FROM files WHERE mtime < ?1", [cutoff])?;
        tx.commit()?;
        let cutoff = cutoff as u64;
        self.files.retain(|_, mark| mark.mtime >= cutoff);
        Ok(())
    }

    fn price(&self, model: &str) -> Option<cu::Price> {
        cu::price_of(model).or_else(|| self.learned.get(model).copied())
    }

    /// Per (session, model) token sums of `sql`, priced.
    fn sums(
        &self,
        sql: &str,
        params: &[&dyn rusqlite::ToSql],
    ) -> rusqlite::Result<HashMap<String, Spend>> {
        let mut statement = self.db.prepare(sql)?;
        let rows = statement.query_map(params, |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                cu::Tokens {
                    input: row.get::<_, i64>(2)? as u64,
                    output: row.get::<_, i64>(3)? as u64,
                    cache_read: row.get::<_, i64>(4)? as u64,
                    cache_write_5m: row.get::<_, i64>(5)? as u64,
                    cache_write_1h: row.get::<_, i64>(6)? as u64,
                },
            ))
        })?;
        let mut sums: HashMap<String, Spend> = HashMap::new();
        for (session, model, tokens) in rows.flatten() {
            let spend = Spend {
                tokens,
                usd: self
                    .price(&model)
                    .map(|price| cu::cost_usd(&price, &tokens)),
            };
            sums.entry(session).or_default().add(&spend);
        }
        Ok(sums)
    }

    fn view(&self, now: u64) -> rusqlite::Result<View> {
        let since = |reading: &Option<Reading>, span: u64| -> u64 {
            reading
                .as_ref()
                .filter(|reading| reading.resets_at_ms > now)
                .map(|reading| reading.resets_at_ms.saturating_sub(span).min(now))
                .unwrap_or_else(|| now.saturating_sub(span))
        };
        let since = [
            since(&self.limits.five_hour, FIVE_HOURS_MS),
            since(&self.limits.seven_day, WEEK_MS),
        ];
        const COLUMNS: &str = "session, model, SUM(input), SUM(output), SUM(cache_read), SUM(write_5m), SUM(write_1h)";
        let five = self.sums(
            &format!("SELECT {COLUMNS} FROM responses WHERE at >= ?1 GROUP BY session, model"),
            &[&(since[0] as i64)],
        )?;
        let week = self.sums(
            &format!("SELECT {COLUMNS} FROM responses WHERE at >= ?1 GROUP BY session, model"),
            &[&(since[1] as i64)],
        )?;
        let mut all = self.sums(
            &format!("SELECT {COLUMNS} FROM responses GROUP BY session, model"),
            &[],
        )?;
        for (session, spend) in self.sums(
            &format!("SELECT {COLUMNS} FROM folded GROUP BY session, model"),
            &[],
        )? {
            all.entry(session).or_default().add(&spend);
        }
        let mut folders: HashMap<String, String> = HashMap::new();
        {
            let mut statement = self
                .db
                .prepare("SELECT session, folder FROM folded WHERE folder IS NOT NULL")?;
            for row in statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .flatten()
            {
                folders.insert(row.0, row.1);
            }
        }
        for mark in self.files.values() {
            folders.insert(mark.session.clone(), mark.folder.clone());
        }
        let mut sessions: Vec<SessionSpend> = all
            .into_iter()
            .map(|(session, lifetime)| SessionSpend {
                owner: self.sessions.get(&session).cloned(),
                folder: folders.get(&session).cloned(),
                windows: [
                    five.get(&session).copied().unwrap_or_default(),
                    week.get(&session).copied().unwrap_or_default(),
                    lifetime,
                ],
                session,
            })
            .collect();
        sessions.sort_by(|a, b| a.session.cmp(&b.session));
        Ok(View {
            account: self.account.clone(),
            panes: self.own_panes(),
            limits: self.limits.clone(),
            agent_panes: self.agent_panes.clone(),
            since,
            sessions,
            scanned_at: Some(now),
            backfilling: !self.backfilled,
            fresh_since: self.fresh_since,
        })
    }

    /// Every account the session map names.
    pub(crate) fn accounts(&self) -> HashSet<String> {
        self.sessions
            .values()
            .map(|owner| owner.account.clone())
            .filter(|account| !account.is_empty())
            .collect()
    }

    /// Panes whose newest session runs under this account.
    fn own_panes(&self) -> HashSet<String> {
        let mut newest: HashMap<&str, &SessionOwner> = HashMap::new();
        for owner in self.sessions.values() {
            let entry = newest.entry(owner.pane_id.as_str()).or_insert(owner);
            if entry.at < owner.at {
                *entry = owner;
            }
        }
        newest
            .into_iter()
            .filter(|(_, owner)| {
                owner.account == self.account || (owner.account.is_empty() && self.default_account)
            })
            .map(|(pane, _)| pane.to_string())
            .collect()
    }

    /// The limits only, before the first (slow) transcript pass.
    pub(crate) fn quick_view(&mut self, now: u64, live: Option<&HashSet<String>>) -> View {
        self.read_sessions();
        self.check_identity(now);
        self.read_status(now, live);
        View {
            account: self.account.clone(),
            panes: self.own_panes(),
            limits: self.limits.clone(),
            agent_panes: self.agent_panes.clone(),
            since: [
                now.saturating_sub(FIVE_HOURS_MS),
                now.saturating_sub(WEEK_MS),
            ],
            sessions: Vec::new(),
            scanned_at: None,
            backfilling: true,
            fresh_since: self.fresh_since,
        }
    }

    /// One pass: the session map, the statusLine files, the transcripts,
    /// pruning, then the view.
    pub(crate) fn pass(
        &mut self,
        now: u64,
        live: Option<&HashSet<String>>,
        throttle: bool,
    ) -> rusqlite::Result<View> {
        self.read_bytes = 0;
        self.read_sessions();
        self.check_identity(now);
        self.read_status(now, live);
        self.scan_transcripts(now, throttle);
        self.prune(now)?;
        if !self.backfilled {
            self.backfilled = true;
            self.set_meta("backfilled", "1");
        }
        self.view(now)
    }
}

fn mtime_ms(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|at| at.as_millis() as u64)
        .unwrap_or_default()
}

/// What the scanner thread and the daemon share. The daemon only sets the
/// live agents, wakes it and reads the last views: short locks of this
/// mutex, never the daemon's lock from the thread.
#[derive(Default)]
pub(crate) struct Shared {
    inner: Mutex<SharedInner>,
    wake: Condvar,
}

#[derive(Default)]
struct SharedInner {
    live: Option<HashSet<String>>,
    woken: bool,
    /// One view per account, the default account first.
    views: Option<Arc<Vec<View>>>,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, SharedInner> {
        self.inner
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

/// Start the scanner thread over the usage folder `root`. `account` is the
/// daemon's own Claude account (its config folder); others come from the
/// session map. `transcripts`: scan `<account>/projects` for spend and
/// watch each folder's `.claude.json` for its login; `main_home_file`: the
/// default account's `.claude.json` when not in its folder.
pub(crate) fn spawn(
    root: PathBuf,
    account: String,
    transcripts: bool,
    main_home_file: Option<PathBuf>,
) -> Arc<Shared> {
    let shared = Arc::new(Shared::default());
    let thread_shared = Arc::clone(&shared);
    let spawned = std::thread::Builder::new()
        .name("sambld-usage".into())
        .spawn(move || run(&thread_shared, &root, &account, transcripts, main_home_file));
    if let Err(error) = spawned {
        tracing::error!(%error, "could not start the Claude usage scanner");
    }
    shared
}

fn open_account(
    root: &Path,
    account: &str,
    default: bool,
    transcripts: bool,
    home_file: Option<PathBuf>,
) -> Option<Scanner> {
    let projects =
        (transcripts && !account.is_empty()).then(|| Path::new(account).join("projects"));
    match Scanner::open(root, account, default, projects) {
        Ok(mut scanner) => {
            if transcripts && !account.is_empty() {
                scanner.watch_identity(crate::claude_setup::global_config_path(
                    Path::new(account),
                    home_file.filter(|_| default),
                ));
            }
            Some(scanner)
        }
        Err(error) => {
            tracing::warn!(%error, account, "Claude usage store did not open; no usage readings for this account");
            None
        }
    }
}

fn run(
    shared: &Shared,
    root: &Path,
    account: &str,
    transcripts: bool,
    main_home_file: Option<PathBuf>,
) {
    // The default account first; others join as the session map names them.
    let mut scanners: Vec<Scanner> = open_account(root, account, true, transcripts, main_home_file)
        .into_iter()
        .collect();
    let mut failed: HashSet<String> = HashSet::new();
    let live = shared.lock().live.clone();
    let quick: Vec<View> = scanners
        .iter_mut()
        .map(|scanner| scanner.quick_view(now_ms(), live.as_ref()))
        .collect();
    shared.lock().views = Some(Arc::new(quick));
    let mut throttle: HashSet<String> = scanners.iter().map(|s| s.account.clone()).collect();
    loop {
        let named: HashSet<String> = scanners.iter().flat_map(Scanner::accounts).collect();
        for other in named {
            if !scanners.iter().any(|scanner| scanner.account == other) && !failed.contains(&other)
            {
                match open_account(root, &other, false, transcripts, None) {
                    Some(scanner) => {
                        throttle.insert(other);
                        scanners.push(scanner);
                    }
                    None => {
                        failed.insert(other);
                    }
                }
            }
        }
        let live = shared.lock().live.clone();
        let mut views = Vec::new();
        for scanner in &mut scanners {
            let started = std::time::Instant::now();
            let slow = throttle.remove(&scanner.account);
            let pass = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                scanner.pass(now_ms(), live.as_ref(), slow)
            }));
            match pass {
                Ok(Ok(view)) => {
                    if slow {
                        tracing::info!(
                            account = %scanner.account,
                            read_mb = scanner.read_bytes >> 20,
                            secs = started.elapsed().as_secs(),
                            sessions = view.sessions.len(),
                            "Claude usage back-fill done"
                        );
                    }
                    views.push(view);
                }
                Ok(Err(error)) => {
                    tracing::warn!(%error, account = %scanner.account, "Claude usage pass failed")
                }
                Err(_) => {
                    tracing::error!(account = %scanner.account, "Claude usage pass panicked; the next one runs anyway")
                }
            }
        }
        shared.lock().views = Some(Arc::new(views));
        // Until the next pass is due, or a turn end wakes one (not sooner
        // than the gap after this one).
        std::thread::sleep(std::time::Duration::from_millis(WAKE_GAP_MS));
        let mut inner = shared.lock();
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_millis(PASS_MS - WAKE_GAP_MS);
        while !inner.woken {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            inner = shared
                .wake
                .wait_timeout(inner, left)
                .map(|(guard, _)| guard)
                .unwrap_or_else(|poisoned| poisoned.into_inner().0);
        }
        inner.woken = false;
    }
}

/// Sessions not in the session map: the plan whose Sambl worktree their
/// project folder is. Claude Code names the folder after the cwd with
/// every character but letters and digits made `-`, so a worker checkout
/// `...\sambl-worktrees\<ws>\run-12-attempt-3` reads
/// `...-sambl-worktrees-<ws>-run-12-attempt-3`.
pub(crate) fn folder_run(folder: &str) -> Option<String> {
    let at = ["-sambl-worktrees-", "-sambl-plans-"]
        .iter()
        .filter_map(|marker| folder.find(marker).map(|at| at + marker.len()))
        .min()?;
    let parts: Vec<&str> = folder[at..].split('-').collect();
    parts.windows(2).find_map(|pair| {
        (["run", "session"].contains(&pair[0])
            && !pair[1].is_empty()
            && pair[1].bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| format!("{}-{}", pair[0], pair[1]))
    })
}

fn wire_tokens(tokens: &cu::Tokens) -> UsageTokens {
    UsageTokens {
        input: tokens.input,
        output: tokens.output,
        cache_read: tokens.cache_read,
        cache_write: tokens.cache_write(),
    }
}

fn share(part: u64, total: u64) -> f64 {
    if total == 0 {
        0.0
    } else {
        part as f64 / total as f64
    }
}

fn usd(value: Option<f64>) -> Option<f64> {
    value.map(|usd| (usd * 100.0).round() / 100.0)
}

/// A reading as the wire shows it.
pub(crate) fn wire_reading(view: &View, reading: &Reading, now: u64) -> UsageReading {
    UsageReading {
        used_percentage: reading.used_percentage,
        resets_at: cu::ms_to_iso(reading.resets_at_ms),
        observed_at: cu::ms_to_iso(reading.observed_at_ms),
        from_pane: view.agent_panes.get(&reading.agent_id).cloned(),
        reset: reading.resets_at_ms <= now,
    }
}

/// Whether `limit` still holds for `view`'s account: its reset is ahead,
/// it was recorded under the folder's current login, and no later reading
/// of its window is below 100%.
pub(crate) fn hit_holds(limit: &UsageLimit, view: Option<&View>, now: u64) -> bool {
    let at: u64 = limit.at.parse().unwrap_or_default();
    let ahead = limit
        .resets_at
        .as_deref()
        .and_then(|at| at.parse::<u64>().ok())
        .is_none_or(|at| at > now);
    let Some(view) = view else {
        return ahead;
    };
    let reading = match limit.window.as_str() {
        "five_hour" => view.limits.five_hour.as_ref(),
        "seven_day" => view.limits.seven_day.as_ref(),
        _ => None,
    };
    let lower_since = reading
        .is_some_and(|reading| reading.observed_at_ms > at && reading.used_percentage < 100.0);
    ahead && at >= view.fresh_since && !lower_since
}

/// The newest usage limit hit among `panes` that still holds
/// ([`hit_holds`]; without a view: whose reset is still ahead).
pub(crate) fn newest_hit(panes: &[Pane], view: Option<&View>, now: u64) -> Option<UsageHit> {
    panes
        .iter()
        .filter_map(|pane| Some((pane, pane.usage_limit.as_ref()?)))
        .filter(|(_, limit)| hit_holds(limit, view, now))
        .max_by_key(|(_, limit)| limit.at.parse::<u64>().unwrap_or_default())
        .map(|(pane, limit)| UsageHit {
            kind: limit.window.clone(),
            resets_at: limit
                .resets_at
                .as_deref()
                .and_then(|at| at.parse().ok())
                .map(cu::ms_to_iso),
            at: limit.at.parse().map(cu::ms_to_iso).unwrap_or_default(),
            pane: pane.id.0.clone(),
        })
}

/// The limits part of a report.
pub(crate) fn limits(view: Option<&View>, panes: &[Pane], now: u64) -> UsageLimits {
    UsageLimits {
        five_hour: view.and_then(|view| {
            view.limits
                .five_hour
                .as_ref()
                .map(|reading| wire_reading(view, reading, now))
        }),
        seven_day: view.and_then(|view| {
            view.limits
                .seven_day
                .as_ref()
                .map(|reading| wire_reading(view, reading, now))
        }),
        hit: newest_hit(panes, view, now),
    }
}

/// The spend in `window`: each plan's and pane's share of all tokens, then
/// the estimate. `runs`: run id → title of the plans the daemon knows.
pub(crate) fn spend(
    view: Option<&View>,
    runs: &HashMap<String, String>,
    window: Window,
) -> UsageSpend {
    let mut spend = UsageSpend {
        window: window.name().into(),
        unit: "token_share".into(),
        estimate: ESTIMATE_NOTE.into(),
        cloud: UsageCloud { measured: false },
        ..UsageSpend::default()
    };
    let Some(view) = view else {
        spend.backfilling = true;
        return spend;
    };
    spend.since = match window {
        Window::FiveHour => Some(cu::ms_to_iso(view.since[0])),
        Window::SevenDay => Some(cu::ms_to_iso(view.since[1])),
        Window::Plan => None,
    };
    spend.scanned_at = view.scanned_at.map(cu::ms_to_iso);
    spend.backfilling = view.backfilling;
    // Plan → pane key → (owner, spend).
    type PaneKey = Option<String>;
    let mut plans: HashMap<String, HashMap<PaneKey, (Option<SessionOwner>, Spend)>> =
        HashMap::new();
    let mut outside = Spend::default();
    let mut total = 0u64;
    for session in &view.sessions {
        let used = session.windows[window as usize];
        if used.tokens.total() == 0 {
            continue;
        }
        total += used.tokens.total();
        let owned = session.owner.as_ref().map(|owner| owner.run_id.clone());
        let guessed = || {
            session
                .folder
                .as_deref()
                .and_then(folder_run)
                .filter(|run| runs.contains_key(run))
        };
        match owned.or_else(guessed) {
            Some(run) => {
                let key = session.owner.as_ref().map(|owner| owner.pane_id.clone());
                let entry = plans
                    .entry(run)
                    .or_default()
                    .entry(key)
                    .or_insert_with(|| (None, Spend::default()));
                // The pane's newest session names its role and attempt.
                if let Some(owner) = &session.owner {
                    if entry.0.as_ref().is_none_or(|known| known.at <= owner.at) {
                        entry.0 = Some(owner.clone());
                    }
                }
                entry.1.add(&used);
            }
            None => outside.add(&used),
        }
    }
    spend.total_tokens = total;
    spend.outside_sambl = UsageShare {
        share: share(outside.tokens.total(), total),
        tokens: wire_tokens(&outside.tokens),
        api_usd_estimate: usd(outside.usd),
    };
    for (run_id, panes) in plans {
        let mut plan_spend = Spend::default();
        let mut rows: Vec<UsagePane> = panes
            .into_iter()
            .map(|(pane_id, (owner, used))| {
                plan_spend.add(&used);
                UsagePane {
                    pane_id,
                    role: owner
                        .as_ref()
                        .map(|owner| owner.role.clone())
                        .unwrap_or_else(|| "unknown".into()),
                    attempt_id: owner.as_ref().and_then(|owner| owner.attempt_id.clone()),
                    stage_id: owner.as_ref().and_then(|owner| owner.stage_id.clone()),
                    share: share(used.tokens.total(), total),
                    tokens: wire_tokens(&used.tokens),
                    api_usd_estimate: usd(used.usd),
                }
            })
            .collect();
        rows.sort_by(|a, b| b.share.total_cmp(&a.share).then(a.pane_id.cmp(&b.pane_id)));
        spend.plans.push(UsagePlan {
            title: runs.get(&run_id).cloned().unwrap_or_default(),
            share: share(plan_spend.tokens.total(), total),
            tokens: wire_tokens(&plan_spend.tokens),
            api_usd_estimate: usd(plan_spend.usd),
            panes: rows,
            run_id,
        });
    }
    spend
        .plans
        .sort_by(|a, b| b.share.total_cmp(&a.share).then(a.run_id.cmp(&b.run_id)));
    spend
}

/// The near-limit item's label while a window is past Claude Code's
/// warning threshold and not reset; `None` otherwise.
pub(crate) fn near_limit_label(limits: &Limits, now: u64, offset_minutes: i32) -> Option<String> {
    let parts: Vec<String> = [
        (&limits.five_hour, FIVE_HOUR_NEAR, "session"),
        (&limits.seven_day, SEVEN_DAY_NEAR, "weekly"),
    ]
    .into_iter()
    .filter_map(|(reading, threshold, name)| {
        let reading = reading.as_ref()?;
        (reading.resets_at_ms > now && reading.used_percentage >= threshold).then(|| {
            format!(
                "{name} {:.0}% · resets {}",
                reading.used_percentage.floor(),
                sambl_harness_claude::limit::format_reset(
                    reading.resets_at_ms,
                    now,
                    offset_minutes
                )
            )
        })
    })
    .collect();
    (!parts.is_empty()).then(|| format!("Claude usage near its limit: {}", parts.join("; ")))
}

/// The daemon's side: the scanner it started and the near-limit items.
#[derive(Default)]
pub(crate) struct UsageState {
    /// Set once the scanner starts; shared with the app API's off-lock
    /// reads ([`UsageSource`]).
    shared: Arc<OnceLock<Arc<Shared>>>,
    /// Tests: views in place of the scanner's (shared like `shared`).
    views: Arc<std::sync::RwLock<Option<Arc<Vec<View>>>>>,
    /// Each near-limit item's label now (`None`: none is up), by item id;
    /// read from the journal once.
    near: Option<HashMap<String, Option<String>>>,
    last_tick: Option<u64>,
}

/// The near-limit item's id of `account`: the daemon's own account keeps
/// the plain one.
pub(crate) fn near_limit_id(account: &str, own: &str) -> String {
    if account == own {
        ATTENTION_USAGE_NEAR_LIMIT.to_string()
    } else {
        format!("{ATTENTION_USAGE_NEAR_LIMIT}-{}", account_key(account))
    }
}

/// The views to report: the scanner's, or one empty view of the daemon's
/// own account before it published any (no limit is then known).
fn report_views(views: Option<Arc<Vec<View>>>, own: &str) -> (Vec<View>, bool) {
    match views {
        Some(views) if !views.is_empty() => (views.as_ref().clone(), true),
        _ => (
            vec![View {
                account: own.to_string(),
                ..View::default()
            }],
            false,
        ),
    }
}

/// The panes of `panes` whose newest session ran under `view`'s account;
/// panes no account claims are the daemon's own account's.
fn account_panes(views: &[View], view: &View, own: &str, panes: &[Pane]) -> Vec<Pane> {
    panes
        .iter()
        .filter(|pane| {
            view.panes.contains(&pane.id.0)
                || (view.account == own
                    && !views.iter().any(|other| other.panes.contains(&pane.id.0)))
        })
        .cloned()
        .collect()
}

/// The scanner's views and the daemon's own account, for a read outside
/// the daemon lock (the app API's `/app/plans`).
#[derive(Clone, Default)]
pub(crate) struct UsageSource {
    shared: Arc<OnceLock<Arc<Shared>>>,
    views: Arc<std::sync::RwLock<Option<Arc<Vec<View>>>>>,
    own: String,
}

impl UsageSource {
    pub(crate) fn views(&self) -> Option<Arc<Vec<View>>> {
        self.views
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone()
            .or_else(|| {
                self.shared
                    .get()
                    .and_then(|shared| shared.lock().views.clone())
            })
    }
}

/// The slim usage: per account its limits and 5-hour plan shares; `None`
/// while nothing is known.
pub(crate) fn snapshot_of(
    source: &UsageSource,
    runs: &[Run],
    panes: &[Pane],
    now: u64,
) -> Option<UsageSnapshot> {
    let (views, scanned) = report_views(source.views(), &source.own);
    let titles: HashMap<String, String> = runs
        .iter()
        .map(|run| (run.id.0.clone(), run.title.clone()))
        .collect();
    let accounts: Vec<UsageAccountSnapshot> = views
        .iter()
        .map(|view| UsageAccountSnapshot {
            account: view.account.clone(),
            limits: limits(
                scanned.then_some(view),
                &account_panes(&views, view, &source.own, panes),
                now,
            ),
            plans_five_hour: spend(scanned.then_some(view), &titles, Window::FiveHour)
                .plans
                .into_iter()
                .map(|plan| UsagePlanShare {
                    run_id: plan.run_id,
                    share: plan.share,
                })
                .collect(),
        })
        .filter(|account| {
            account.limits != UsageLimits::default() || !account.plans_five_hour.is_empty()
        })
        .collect();
    (!accounts.is_empty()).then_some(UsageSnapshot { accounts })
}

impl Daemon {
    /// `<data>/usage`, for a daemon with a journal file.
    pub(crate) fn usage_root(&self) -> Option<PathBuf> {
        self.data_dir.as_deref().map(usage_root)
    }

    /// The default Claude account, the one the daemon itself runs under:
    /// its config folder (`CLAUDE_CONFIG_DIR`, else `~/.claude`), as a path.
    /// A pane's own account: [`Daemon::usage_account_of`].
    pub(crate) fn usage_account(&self) -> String {
        sambl_harness_claude::config_dir()
            .map(|dir| dir.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// Start the scanner (serving daemons, once). Transcripts come from
    /// each account's config folder; a test daemon reads them only when the
    /// test set `CLAUDE_CONFIG_DIR`, never the user's own.
    pub(crate) fn start_usage(&mut self) {
        if self.usage.shared.get().is_some() {
            return;
        }
        let Some(root) = self.usage_root() else {
            return;
        };
        let transcripts =
            !crate::test_mode::active() || std::env::var_os("CLAUDE_CONFIG_DIR").is_some();
        let _ = self.usage.shared.set(spawn(
            root,
            self.usage_account(),
            transcripts,
            self.claude_accounts.main_home_file.clone(),
        ));
    }

    /// A turn ended somewhere: the scanner may pass early.
    pub(crate) fn usage_wake(&self) {
        if let Some(shared) = self.usage.shared.get() {
            shared.lock().woken = true;
            shared.wake.notify_one();
        }
    }

    /// Tests: use `views` as the scanner's.
    #[cfg(test)]
    pub(crate) fn set_usage_views(&mut self, views: Vec<View>) {
        *self
            .usage
            .views
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(Arc::new(views));
    }

    pub(crate) fn usage_views(&self) -> Option<Arc<Vec<View>>> {
        self.usage_source().views()
    }

    /// What the app API's off-lock reads compute the slim usage from.
    pub(crate) fn usage_source(&self) -> UsageSource {
        UsageSource {
            shared: Arc::clone(&self.usage.shared),
            views: Arc::clone(&self.usage.views),
            own: self.usage_account(),
        }
    }

    /// The statusLine folder of a Claude pane of `run` starting in `cwd`
    /// under `account`, when it gets the usage statusLine: the workspace's
    /// setting, else the global one; never without a usage folder, nor over
    /// the user's own statusLine (in that account's settings). Each account
    /// has its own folder.
    pub(crate) fn usage_status_line_for(
        &self,
        run: Option<&Run>,
        cwd: &str,
        account: Option<&ClaudeAccountRef>,
    ) -> Result<Option<PathBuf>, DaemonError> {
        let Some(root) = self.usage_root() else {
            return Ok(None);
        };
        let global = self.journal.global_settings()?.claude_usage_status_line;
        let on = run
            .and_then(|run| self.workspace_settings_of(run).claude_usage_status_line)
            .unwrap_or(global);
        if !on {
            return Ok(None);
        }
        let config = match account.and_then(|account| account.config_dir.as_deref()) {
            Some(dir) => Some(PathBuf::from(dir)),
            None => sambl_harness_claude::config_dir(),
        };
        if let Some(theirs) =
            sambl_harness_claude::usage::user_status_line(config.as_deref(), Path::new(cwd))
        {
            tracing::debug!(settings = %theirs.display(), "the user's statusLine stays; no usage statusLine for this pane");
            return Ok(None);
        }
        let dir = status_dir(&account_root(&root, &self.usage_account_of(account)));
        let _ = std::fs::create_dir_all(&dir);
        Ok(Some(dir))
    }

    /// Record a Claude session the daemon started, under its `account`.
    pub(crate) fn record_usage_session(
        &self,
        owner: &SessionOwner,
        account: Option<&ClaudeAccountRef>,
    ) {
        let Some(root) = self.usage_root() else {
            return;
        };
        let owner = SessionOwner {
            account: self.usage_account_of(account),
            ..owner.clone()
        };
        if let Err(error) = record_session(&root, &owner) {
            tracing::warn!(%error, session = %owner.session, "recording a Claude session for usage failed");
        }
    }

    /// `WorkspaceSetClaudeUsageStatusLine`.
    pub(crate) fn set_claude_usage_status_line(
        &mut self,
        workspace_id: String,
        on: Option<bool>,
    ) -> Result<Vec<u64>, DaemonError> {
        if !self
            .journal
            .runs()?
            .iter()
            .any(|run| workspace_key(&run.root, &run.id) == workspace_id)
        {
            return Err(DaemonError::Rejected(format!(
                "unknown workspace {workspace_id}"
            )));
        }
        let mut settings = self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id: workspace_id.clone(),
                ..Default::default()
            });
        settings.claude_usage_status_line = on;
        Ok(vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?])
    }

    /// `Command::Usage`: one entry per account, the daemon's own first.
    pub(crate) fn usage_report(&self, window: Option<&str>) -> Result<UsageReport, DaemonError> {
        let window = Window::parse(window).map_err(DaemonError::Rejected)?;
        let own = self.usage_account();
        let (views, scanned) = report_views(self.usage_views(), &own);
        let now = self.now();
        let runs: HashMap<String, String> = self
            .journal
            .runs()?
            .into_iter()
            .map(|run| (run.id.0, run.title))
            .collect();
        let panes = self.journal.panes()?;
        // Each folder's registered account, by its usage name.
        let registered: HashMap<String, ClaudeAccount> = self
            .journal
            .global_settings()?
            .claude_account_registry()
            .into_iter()
            .map(|account| {
                let name = self.usage_account_of(Some(&account.reference()));
                (account_key(&name), account)
            })
            .collect();
        let accounts = views
            .iter()
            .map(|view| UsageAccount {
                account: view.account.clone(),
                account_id: registered
                    .get(&account_key(&view.account))
                    .map(|account| account.id.clone()),
                label: registered
                    .get(&account_key(&view.account))
                    .map(|account| account.label.trim().to_string())
                    .filter(|label| !label.is_empty()),
                limits: limits(
                    scanned.then_some(view),
                    &account_panes(&views, view, &own, &panes),
                    now,
                ),
                spend: spend(scanned.then_some(view), &runs, window),
            })
            .collect();
        Ok(UsageReport { accounts })
    }

    /// The snapshot's slim usage: per account its limits and 5-hour plan
    /// shares; `None` while nothing is known.
    pub(crate) fn usage_snapshot(&self, runs: &[Run], panes: &[Pane]) -> Option<UsageSnapshot> {
        snapshot_of(&self.usage_source(), runs, panes, self.now())
    }

    /// The tick's part: hand the scanner the live agents, raise or clear
    /// the near-limit items. At most every [`TICK_MS`].
    pub(crate) fn usage_tick(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        if self
            .usage
            .last_tick
            .is_some_and(|last| now.saturating_sub(last) < TICK_MS)
        {
            return Ok(Vec::new());
        }
        self.usage.last_tick = Some(now);
        if let Some(shared) = self.usage.shared.get() {
            let live: HashSet<String> = self.ptys.keys().cloned().collect();
            shared.lock().live = Some(live);
        }
        self.check_usage_near_limit(now)
    }

    fn check_usage_near_limit(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        let Some(views) = self.usage_views() else {
            return Ok(Vec::new());
        };
        if self.usage.near.is_none() {
            let up = self
                .journal
                .attention()?
                .into_iter()
                .filter(|item| item.kind.as_deref() == Some(ATTENTION_USAGE_NEAR_LIMIT))
                .map(|item| (item.id, Some(item.label)))
                .collect();
            self.usage.near = Some(up);
        }
        let own = self.usage_account();
        let offset = self.role_tz_offset();
        let mut seqs = Vec::new();
        for view in views.iter() {
            let id = near_limit_id(&view.account, &own);
            let label = near_limit_label(&view.limits, now, offset).map(|label| {
                if view.account == own {
                    label
                } else {
                    format!("{label} ({})", view.account)
                }
            });
            let near = self.usage.near.get_or_insert_with(HashMap::new);
            if near.get(&id).cloned().flatten() == label {
                continue;
            }
            let was_up = near.get(&id).is_some_and(Option::is_some);
            near.insert(id.clone(), label.clone());
            let event = match label {
                Some(label) => {
                    tracing::info!(%label, "Claude usage near its limit");
                    Event::AttentionUpserted {
                        item: AttentionItem {
                            id,
                            label,
                            kind: Some(ATTENTION_USAGE_NEAR_LIMIT.into()),
                            ..AttentionItem::default()
                        },
                    }
                }
                None if was_up => Event::AttentionCleared { id },
                None => continue,
            };
            seqs.push(self.journal.append(&event)?);
        }
        Ok(seqs)
    }
}

#[cfg(test)]
#[path = "usage_tests.rs"]
mod tests;
