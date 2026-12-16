//! `sambl-journal`: SQLite WAL event store + rebuildable projections.
//!
//! Invariants:
//! - `events` is append-only. `seq` is daemon-assigned (`AUTOINCREMENT`)
//!   and the row is committed before any broadcast.
//! - PTY bytes NEVER enter this store (ring buffer + log spill instead).
//!   A sleeping pane's last screen is stored rendered: bounded plain text.
//! - Projections (`runs`, `stages`) are derived and rebuildable by replay.

use rusqlite::{params, Connection, OptionalExtension};
use sambl_wire::{Event, SequencedEvent};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum JournalError {
    #[error("sqlite: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("codec: {0}")]
    Codec(#[from] serde_json::Error),
}

/// Schema 6: the role tables (`roles`, `role_states`, ADR-008), filled
/// from any role events already in the log. Schema 5: superseded pane events compacted (see [`Journal::compact_in`])
/// and the WAL truncated after the migration's `VACUUM`. Schema 4: no
/// outbox, compacted heartbeats, lookup indexes. Schema 3 was the knowledge
/// tables (created by `open` itself, no migration), and daemons of that
/// schema still wrote the outbox. Every journal older than 5 runs the
/// same compaction, and every one older than 6 the role step
/// ([`Journal::migrate`]).
const SCHEMA_VERSION: u32 = 6;

/// One `RunLanded`: `base_branch` of `repo` moved to `to` at `at`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunLanding {
    pub run_id: sambl_wire::RunId,
    pub repo: String,
    pub base_branch: String,
    pub to: String,
    pub at: String,
}

/// What the WAL file is cut back to once a checkpoint emptied it. Without
/// it the file keeps the size of its largest burst (a `VACUUM` writes the
/// whole database into it) for good.
const WAL_SIZE_LIMIT: u64 = 4 * 1024 * 1024;

/// Lookups on hot daemon paths: stage owner by id, attempts by run, event
/// scans by kind (compaction, removed stages, agent panes), and open briefs
/// and active attempts and running checks (read every poll or sweep: without
/// an index each read scans every brief, attempt or check ever made). A row
/// that is not JSON gets no status in the index instead of failing its write.
/// Roles (ADR-008): each role's definition with its latest state, and
/// every saved state version (history on demand).
const ROLE_TABLES: &str = "CREATE TABLE IF NOT EXISTS roles (
       workspace_id TEXT NOT NULL,
       id TEXT NOT NULL,
       payload TEXT NOT NULL,
       PRIMARY KEY (workspace_id, id)
     );
     CREATE TABLE IF NOT EXISTS role_states (
       workspace_id TEXT NOT NULL,
       role_id TEXT NOT NULL,
       version INTEGER NOT NULL,
       payload TEXT NOT NULL,
       PRIMARY KEY (workspace_id, role_id, version)
     );";

const INDEXES: &str = "CREATE INDEX IF NOT EXISTS events_kind ON events(kind);
     CREATE INDEX IF NOT EXISTS stages_id ON stages(id);
     CREATE INDEX IF NOT EXISTS attempts_run ON attempts(run_id);
     CREATE INDEX IF NOT EXISTS briefs_status ON briefs(status);
     CREATE INDEX IF NOT EXISTS attempts_status ON attempts(
       CASE WHEN json_valid(payload) THEN json_extract(payload, '$.status') END);
     CREATE INDEX IF NOT EXISTS checks_status ON checks(
       CASE WHEN json_valid(payload) THEN json_extract(payload, '$.status') END);
     CREATE INDEX IF NOT EXISTS checks_attempt ON checks(
       CASE WHEN json_valid(payload) THEN json_extract(payload, '$.attempt_id') END);
     CREATE INDEX IF NOT EXISTS checks_run ON checks(run_id);
     CREATE INDEX IF NOT EXISTS messages_run ON messages(run_id);";
/// Apply one event's changes to `stage` when the event targets it: status
/// and progress (`StageUpdated`), acceptance (`StageAccepted`), and content
/// (`StageEdited`; its `repos: None`, `test_level: None`, `runs_on: None` and
/// `cloud_primary: None` keep the stage's repos, test level and where it
/// runs). Returns
/// whether the event applied. The one definition of these changes, shared
/// by the `stages` projection and callers that rebuild a stage by replay,
/// so the two always agree.
pub fn apply_stage_event(stage: &mut sambl_wire::Stage, event: &Event) -> bool {
    match event {
        Event::StageUpdated {
            stage_id,
            status,
            progress,
            done_items,
            total_items,
            ..
        } if *stage_id == stage.id => {
            stage.status = *status;
            stage.progress = *progress;
            stage.done_items = *done_items;
            stage.total_items = *total_items;
            true
        }
        Event::StageAccepted { stage_id, auto, .. } if *stage_id == stage.id => {
            stage.accepted = true;
            stage.auto_accepted |= *auto;
            true
        }
        Event::StageEdited {
            stage_id,
            stage_kind,
            title,
            spec,
            parallel_group,
            repos,
            test_level,
            runs_on,
            cloud_primary,
            local_reason,
            ..
        } if *stage_id == stage.id => {
            stage.kind = *stage_kind;
            stage.title = title.clone();
            stage.spec = spec.clone();
            stage.parallel_group = parallel_group.clone();
            if let Some(repos) = repos {
                stage.repos = repos.clone();
            }
            if let Some(choice) = test_level {
                stage.test_level = choice.level;
                stage.test_level_reason = choice.reason.clone();
                stage.test_level_set_by = choice.set_by.clone();
            }
            if let Some(runs_on) = runs_on {
                stage.runs_on = Some(*runs_on);
            }
            if let Some(primary) = cloud_primary {
                stage.cloud_primary = (!primary.is_empty()).then(|| primary.clone());
            }
            if let Some(reason) = local_reason {
                stage.local_reason = (!reason.is_empty()).then(|| reason.clone());
            }
            true
        }
        Event::StageRiskAccepted {
            stage_id, level, ..
        } if *stage_id == stage.id => {
            stage.risk_accepted = Some(stage.risk_accepted.map_or(*level, |old| old.max(*level)));
            true
        }
        _ => false,
    }
}

pub struct Journal {
    conn: Connection,
    /// Projection rows that failed to decode since the last
    /// [`Journal::take_skipped_rows`], as "table: error". Listing reads skip
    /// such a row instead of failing every caller over it.
    skipped: std::sync::Mutex<Vec<String>>,
}

/// How long a connection waits for another one's write lock (a CLI reading
/// while the daemon writes, or the other way round) before giving up.
const BUSY_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// `role` with `keep_awake` and `memory_dir` filled in when a journal
/// from before them left them out (ADR-008 amendments of 2026-11-15 and
/// 2026-11-22): on and auto for the Coordinator, off for other roles.
fn keep_awake_filled_one(mut role: sambl_wire::Role) -> sambl_wire::Role {
    role.keep_awake = Some(role.keeps_awake());
    role.memory_dir = Some(role.memory_dir_setting().to_string());
    role
}

fn keep_awake_filled(roles: Vec<sambl_wire::Role>) -> Vec<sambl_wire::Role> {
    roles.into_iter().map(keep_awake_filled_one).collect()
}

impl Journal {
    /// Open (or create) the journal. Caller resolves the path via
    /// `natives::paths` — never inside a synced tree.
    pub fn open(path: &std::path::Path) -> Result<Self, JournalError> {
        Self::open_with(path, true)
    }

    /// [`Journal::open`] for a reader that may run beside the daemon (the
    /// CLI without a daemon to ask): it never migrates or vacuums the
    /// journal, which only its owner may do.
    pub fn open_without_migration(path: &std::path::Path) -> Result<Self, JournalError> {
        Self::open_with(path, false)
    }

    fn open_with(path: &std::path::Path, migrate: bool) -> Result<Self, JournalError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                JournalError::Sqlite(rusqlite::Error::ToSqlConversionFailure(Box::new(e)))
            })?;
        }
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        // FULL, not NORMAL: an acknowledged command must survive a power cut
        // (see "Durability" in docs/verification/perf/README.md). Coalesced
        // heartbeats keep the number of fsyncs low instead.
        conn.execute_batch(&format!(
            "PRAGMA journal_mode=WAL;
             PRAGMA synchronous=FULL;
             PRAGMA journal_size_limit={WAL_SIZE_LIMIT};
             CREATE TABLE IF NOT EXISTS events (
               seq INTEGER PRIMARY KEY AUTOINCREMENT,
               kind TEXT NOT NULL,
               payload TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS runs (
               id TEXT PRIMARY KEY,
               payload TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS workspaces (
               id TEXT PRIMARY KEY,
               archived INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS stages (
               run_id TEXT NOT NULL,
               id TEXT NOT NULL,
               payload TEXT NOT NULL,
               PRIMARY KEY (run_id, id)
             );
             CREATE TABLE IF NOT EXISTS attention (
               id TEXT PRIMARY KEY,
               payload TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS leases (
               path TEXT PRIMARY KEY,
               agent_id TEXT NOT NULL
             );
             CREATE TABLE IF NOT EXISTS agents (
               id TEXT PRIMARY KEY,
               payload TEXT NOT NULL
             );
            CREATE TABLE IF NOT EXISTS panes (
              id TEXT PRIMARY KEY,
              payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS artifacts (
              id TEXT PRIMARY KEY,
              run_id TEXT NOT NULL,
              payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS attempts (
              id TEXT PRIMARY KEY,
              run_id TEXT NOT NULL,
              stage_id TEXT NOT NULL,
              payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS journal_meta (
              key TEXT PRIMARY KEY,
              value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS messages (
              id TEXT PRIMARY KEY,
              run_id TEXT NOT NULL,
              payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS settings (
              key TEXT PRIMARY KEY,
              payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS knowledge (
              id TEXT PRIMARY KEY,
              workspace_id TEXT NOT NULL,
              payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS knowledge_proposals (
              id TEXT PRIMARY KEY,
              workspace_id TEXT NOT NULL,
              payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS briefs (
              id TEXT PRIMARY KEY,
              run_id TEXT,
              status TEXT NOT NULL,
              payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS checks (
              id TEXT PRIMARY KEY,
              run_id TEXT NOT NULL,
              payload TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS knowledge_reviews (
              run_id TEXT PRIMARY KEY,
              workspace_id TEXT NOT NULL,
              payload TEXT NOT NULL
            );
            {ROLE_TABLES}"
        ))?;
        conn.execute_batch(INDEXES)?;
        let version: u32 = conn
            .query_row(
                "SELECT value FROM journal_meta WHERE key = 'schema_version'",
                [],
                |row| row.get::<_, String>(0),
            )
            .optional()?
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        // A journal another process holds (an older daemon, while a new CLI
        // reads it) stays unmigrated until the next open: nothing needs it.
        if migrate && version < SCHEMA_VERSION && Self::migrate(&mut conn, version).is_ok() {
            conn.execute(
                "INSERT INTO journal_meta (key, value) VALUES ('schema_version', ?1)
                   ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![SCHEMA_VERSION.to_string()],
            )?;
        }
        Ok(Self::with_conn(conn))
    }

    fn with_conn(conn: Connection) -> Self {
        Self {
            conn,
            skipped: Default::default(),
        }
    }

    /// Decode projection rows of `table`, skipping (and remembering, see
    /// [`Journal::take_skipped_rows`]) any whose payload no longer decodes.
    fn decode_rows<T: serde::de::DeserializeOwned>(
        &self,
        table: &str,
        rows: impl Iterator<Item = rusqlite::Result<String>>,
    ) -> Result<Vec<T>, JournalError> {
        let mut out = Vec::new();
        for row in rows {
            match serde_json::from_str(&row?) {
                Ok(value) => out.push(value),
                Err(error) => {
                    let note = format!("{table}: {error}");
                    let mut skipped = self.skipped.lock().unwrap_or_else(|e| e.into_inner());
                    if !skipped.contains(&note) {
                        skipped.push(note);
                    }
                }
            }
        }
        Ok(out)
    }

    /// The undecodable rows listing reads skipped since the last call.
    pub fn take_skipped_rows(&self) -> Vec<String> {
        std::mem::take(&mut *self.skipped.lock().unwrap_or_else(|e| e.into_inner()))
    }

    /// One-time upgrade of a journal at schema `from`. Before schema 5: the
    /// outbox nobody read goes, superseded rows are dropped
    /// ([`Journal::compact_in`]; projections are unchanged), the file
    /// shrinks to what is left, and the WAL the `VACUUM` filled is emptied
    /// and cut back. Before schema 6: the role tables (created by `open`)
    /// are filled from the role events already in the log, so a journal a
    /// newer daemon wrote and an older one reopened replays the same.
    fn migrate(conn: &mut Connection, from: u32) -> Result<(), JournalError> {
        let tx = conn.transaction()?;
        tx.execute_batch("DROP TABLE IF EXISTS outbox;")?;
        if from < 5 {
            Self::compact_in(&tx)?;
        }
        Self::project_role_events(&tx)?;
        tx.commit()?;
        if from < 5 {
            conn.execute_batch("VACUUM;")?;
            Self::checkpoint_conn(conn)?;
        }
        Ok(())
    }

    /// Rebuild the role tables from the role events in the log.
    fn project_role_events(tx: &rusqlite::Transaction) -> Result<(), JournalError> {
        tx.execute_batch("DELETE FROM roles; DELETE FROM role_states;")?;
        let events: Vec<(u64, String)> = {
            let mut stmt = tx.prepare(
                "SELECT seq, payload FROM events
                 WHERE kind IN ('role-created', 'role-edited', 'role-state-saved')
                 ORDER BY seq ASC",
            )?;
            let rows = stmt.query_map([], |row| Ok((row.get::<_, i64>(0)? as u64, row.get(1)?)))?;
            rows.collect::<Result<_, _>>()?
        };
        for (seq, payload) in events {
            Self::project(tx, seq, &serde_json::from_str(&payload)?)?;
        }
        Ok(())
    }

    /// Copy the WAL into the database and truncate it (`wal_checkpoint
    /// (TRUNCATE)`). Returns whether it completed: a reader in the middle of
    /// a read (a CLI) can keep part of the WAL alive until the next one.
    pub fn checkpoint(&self) -> Result<bool, JournalError> {
        Self::checkpoint_conn(&self.conn)
    }

    fn checkpoint_conn(conn: &Connection) -> Result<bool, JournalError> {
        // In-memory journals have no WAL: the pragma answers busy = 0 and
        // log = -1 there.
        let busy: i64 = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| row.get(0))?;
        Ok(busy == 0)
    }

    /// This journal's file; `None` in memory.
    pub fn file(&self) -> Option<std::path::PathBuf> {
        self.conn
            .path()
            .filter(|path| !path.is_empty())
            .map(std::path::PathBuf::from)
    }

    /// A read-only connection to the journal at `path` ([`Journal::file`]),
    /// for reads that must not wait for the daemon lock (a `/stream` catching
    /// up). It runs no schema statements and never writes; WAL readers see
    /// every committed append.
    pub fn open_reader(path: &std::path::Path) -> Result<Journal, JournalError> {
        let conn = Connection::open_with_flags(
            path,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        conn.busy_timeout(BUSY_TIMEOUT)?;
        Ok(Self::with_conn(conn))
    }

    /// `read` in one read transaction: every query in it sees the journal as
    /// of the first, so a snapshot read off the daemon lock (a reader's)
    /// has tables and a cursor that agree.
    pub fn read_consistent<T>(
        &self,
        read: impl FnOnce(&Self) -> Result<T, JournalError>,
    ) -> Result<T, JournalError> {
        self.conn.execute_batch("BEGIN DEFERRED")?;
        let out = read(self);
        let _ = self.conn.execute_batch("COMMIT");
        out
    }

    /// [`Journal::open_reader`] on this journal's file; `None` in memory.
    pub fn reader(&self) -> Result<Option<Journal>, JournalError> {
        self.file().map(|path| Self::open_reader(&path)).transpose()
    }

    pub fn open_in_memory() -> Result<Self, JournalError> {
        let conn = Connection::open_in_memory()?;
        conn.execute_batch(
            "CREATE TABLE events (seq INTEGER PRIMARY KEY AUTOINCREMENT, kind TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE TABLE runs (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE stages (run_id TEXT NOT NULL, id TEXT NOT NULL, payload TEXT NOT NULL, PRIMARY KEY (run_id, id));
             CREATE TABLE attention (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE leases (path TEXT PRIMARY KEY, agent_id TEXT NOT NULL);
             CREATE TABLE agents (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE panes (id TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE artifacts (id TEXT PRIMARY KEY, run_id TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE TABLE attempts (id TEXT PRIMARY KEY, run_id TEXT NOT NULL, stage_id TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE TABLE journal_meta (key TEXT PRIMARY KEY, value TEXT NOT NULL);
             CREATE TABLE messages (id TEXT PRIMARY KEY, run_id TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE TABLE workspaces (id TEXT PRIMARY KEY, archived INTEGER NOT NULL);
             CREATE TABLE settings (key TEXT PRIMARY KEY, payload TEXT NOT NULL);
             CREATE TABLE knowledge (id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE TABLE knowledge_proposals (id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE TABLE briefs (id TEXT PRIMARY KEY, run_id TEXT, status TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE TABLE checks (id TEXT PRIMARY KEY, run_id TEXT NOT NULL, payload TEXT NOT NULL);
             CREATE TABLE knowledge_reviews (run_id TEXT PRIMARY KEY, workspace_id TEXT NOT NULL, payload TEXT NOT NULL);
             INSERT INTO journal_meta (key, value) VALUES ('schema_version', '1');"
        )?;
        conn.execute_batch(ROLE_TABLES)?;
        conn.execute_batch(INDEXES)?;
        Ok(Self::with_conn(conn))
    }
    /// Rebuild all derived projections from the immutable event log.
    /// This is deterministic and safe to run after a crash or schema migration.
    pub fn rebuild_projections(&mut self) -> Result<(), JournalError> {
        let tx = self.conn.transaction()?;
        for table in [
            "runs",
            "workspaces",
            "stages",
            "attention",
            "leases",
            "agents",
            "panes",
            "artifacts",
            "attempts",
            "messages",
            "settings",
            "knowledge",
            "knowledge_proposals",
            "briefs",
            "checks",
            "knowledge_reviews",
            "roles",
            "role_states",
        ] {
            tx.execute(&format!("DELETE FROM {table}"), [])?;
        }
        let mut stmt = tx.prepare("SELECT seq, payload FROM events ORDER BY seq ASC")?;
        let events: Vec<(u64, Event)> = stmt
            .query_map([], |row| {
                let seq: i64 = row.get(0)?;
                let payload: String = row.get(1)?;
                let event = serde_json::from_str(&payload)
                    .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                Ok((seq as u64, event))
            })?
            .collect::<Result<_, _>>()?;
        drop(stmt);
        for (seq, event) in events {
            Self::project(&tx, seq, &event)?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Return the on-disk schema version used for migrations and diagnostics.
    pub fn schema_version(&self) -> Result<u32, JournalError> {
        let version: String = self.conn.query_row(
            "SELECT value FROM journal_meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )?;
        Ok(version.parse().unwrap_or(0))
    }

    /// This journal's stable identity, created on first use and kept in
    /// `journal_meta`. Daemons namespace what they share with other daemons
    /// on the machine (worker worktree folders and branches) by it.
    pub fn instance_id(&self) -> Result<String, JournalError> {
        let read = || {
            self.conn
                .query_row(
                    "SELECT value FROM journal_meta WHERE key = 'journal_id'",
                    [],
                    |row| row.get::<_, String>(0),
                )
                .optional()
        };
        if let Some(id) = read()? {
            return Ok(id);
        }
        use std::hash::{BuildHasher, Hasher};
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default(),
        );
        hasher.write_u32(std::process::id());
        let fresh = format!("{:016x}", hasher.finish())[..10].to_string();
        self.conn.execute(
            "INSERT OR IGNORE INTO journal_meta (key, value) VALUES ('journal_id', ?1)",
            params![fresh],
        )?;
        Ok(read()?.unwrap_or(fresh))
    }

    /// When the daemon last said it was alive (epoch ms), kept in
    /// `journal_meta` outside the event log. After a crash it tells how long
    /// the daemon was down. None until first stamped.
    pub fn alive_at(&self) -> Result<Option<u64>, JournalError> {
        let value: Option<String> = self
            .conn
            .query_row(
                "SELECT value FROM journal_meta WHERE key = 'alive_at'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value.and_then(|value| value.parse().ok()))
    }

    pub fn set_alive_at(&self, at: u64) -> Result<(), JournalError> {
        self.conn.execute(
            "INSERT INTO journal_meta (key, value) VALUES ('alive_at', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![at.to_string()],
        )?;
        Ok(())
    }

    /// A value kept in `journal_meta`, outside the event log (and so out of
    /// every client's event stream): secrets such as the Web Push key.
    pub fn meta(&self, key: &str) -> Result<Option<String>, JournalError> {
        Ok(self
            .conn
            .query_row(
                "SELECT value FROM journal_meta WHERE key = ?1",
                params![key],
                |row| row.get(0),
            )
            .optional()?)
    }

    /// Set (`Some`) or delete (`None`) a `journal_meta` value.
    pub fn set_meta(&self, key: &str, value: Option<&str>) -> Result<(), JournalError> {
        match value {
            Some(value) => self.conn.execute(
                "INSERT INTO journal_meta (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )?,
            None => self
                .conn
                .execute("DELETE FROM journal_meta WHERE key = ?1", params![key])?,
        };
        Ok(())
    }

    /// Every `journal_meta` entry whose key starts with `prefix`, by key.
    pub fn meta_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT key, value FROM journal_meta WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key",
        )?;
        let rows = stmt.query_map(params![prefix], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Append one event. Returns the durable `seq`. Commit happens here —
    /// broadcast must only occur after this returns.
    pub fn append(&mut self, event: &Event) -> Result<u64, JournalError> {
        let payload = serde_json::to_string(event)?;
        let kind = event_kind(event);
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO events (kind, payload) VALUES (?1, ?2)",
            params![kind, payload],
        )?;
        let seq = tx.last_insert_rowid() as u64;
        Self::project(&tx, seq, event)?;
        tx.commit()?;
        Ok(seq)
    }

    /// Append `events` in one transaction: either all of them are durable
    /// (their seqs returned in order) or none is. A multi-step transition
    /// (a worker's message, attempt and stage) is never half-recorded.
    pub fn append_all(&mut self, events: &[Event]) -> Result<Vec<u64>, JournalError> {
        let tx = self.conn.transaction()?;
        let mut seqs = Vec::with_capacity(events.len());
        for event in events {
            let payload = serde_json::to_string(event)?;
            tx.execute(
                "INSERT INTO events (kind, payload) VALUES (?1, ?2)",
                params![event_kind(event), payload],
            )?;
            let seq = tx.last_insert_rowid() as u64;
            Self::project(&tx, seq, event)?;
            seqs.push(seq);
        }
        tx.commit()?;
        Ok(seqs)
    }

    /// Ordered replay for `WS /stream?cursor=N` and crash recovery.
    pub fn read_after(&self, cursor: u64, limit: u64) -> Result<Vec<SequencedEvent>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT seq, payload FROM events WHERE seq > ?1 ORDER BY seq ASC LIMIT ?2")?;
        let rows = stmt.query_map(params![cursor as i64, limit as i64], |row| {
            let seq: i64 = row.get(0)?;
            let payload: String = row.get(1)?;
            Ok((seq as u64, payload))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (seq, payload) = row?;
            let event: Event = serde_json::from_str(&payload)?;
            out.push(SequencedEvent { seq, event });
        }
        Ok(out)
    }

    /// The events of `kinds` journaled after `seq`, oldest first: a range
    /// of the `kind` index per kind, so a cache of what those events
    /// project can tell cheaply whether it is still current.
    pub fn events_of_kinds_after(
        &self,
        seq: u64,
        kinds: &[&str],
    ) -> Result<Vec<SequencedEvent>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT seq, payload FROM events WHERE kind = ?1 AND seq > ?2")?;
        let mut out = Vec::new();
        for kind in kinds {
            let rows = stmt.query_map(params![kind, seq as i64], |row| {
                Ok((row.get::<_, i64>(0)? as u64, row.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (seq, payload) = row?;
                out.push(SequencedEvent {
                    seq,
                    event: serde_json::from_str(&payload)?,
                });
            }
        }
        out.sort_by_key(|event| event.seq);
        Ok(out)
    }

    pub fn latest_seq(&self) -> Result<u64, JournalError> {
        let seq: Option<i64> = self
            .conn
            .query_row("SELECT MAX(seq) FROM events", [], |r| r.get(0))?;
        Ok(seq.unwrap_or(0) as u64)
    }

    /// Compaction: drop superseded `stage-updated` rows, keeping the latest
    /// per (run, stage), superseded `attempt-heartbeat` rows, keeping the
    /// latest per attempt, and superseded pane rows ([`Journal::compact_in`]).
    /// Progress, heartbeat and resize spam collapses; state is unchanged
    /// because replay still ends at the same latest rows.
    pub fn compact_progress(&mut self) -> Result<usize, JournalError> {
        let tx = self.conn.transaction()?;
        let n = Self::compact_in(&tx)?;
        tx.commit()?;
        Ok(n)
    }

    /// Also pane events nothing replays to anymore: `pane-resized` and
    /// `pane-slept` keep the latest row per pane (each overwrites what the
    /// one before set: the size, the whole sleep record), and a closed
    /// pane's resize, sleep and wake rows from before its latest
    /// `pane-closed` or `pane-replaced` go (the close deletes the row; a
    /// later `agent-spawned` writes the whole pane again).
    fn compact_in(tx: &rusqlite::Transaction) -> Result<usize, JournalError> {
        let progress = tx.execute(
            "DELETE FROM events WHERE kind = 'stage-updated' AND seq NOT IN (
               SELECT MAX(seq) FROM events WHERE kind = 'stage-updated'
               GROUP BY json_extract(payload, '$.run_id'), json_extract(payload, '$.stage_id')
             )",
            [],
        )?;
        let heartbeats = tx.execute(
            "DELETE FROM events WHERE kind = 'attempt-heartbeat' AND seq NOT IN (
               SELECT MAX(seq) FROM events WHERE kind = 'attempt-heartbeat'
               GROUP BY json_extract(payload, '$.attempt_id')
             )",
            [],
        )?;
        let mut panes = 0;
        for kind in ["pane-resized", "pane-slept"] {
            panes += tx.execute(
                "DELETE FROM events WHERE kind = ?1 AND seq NOT IN (
                   SELECT MAX(seq) FROM events WHERE kind = ?1
                   GROUP BY json_extract(payload, '$.pane_id')
                 )",
                params![kind],
            )?;
        }
        tx.execute_batch(
            "DROP TABLE IF EXISTS temp.closed_panes;
             CREATE TEMP TABLE closed_panes (pane TEXT PRIMARY KEY, seq INTEGER NOT NULL);
             INSERT INTO closed_panes (pane, seq)
               SELECT json_extract(payload, '$.pane_id'), MAX(seq) FROM events
               WHERE kind IN ('pane-closed', 'pane-replaced') GROUP BY 1;",
        )?;
        panes += tx.execute(
            "DELETE FROM events
             WHERE kind IN ('pane-resized', 'pane-slept', 'pane-woken', 'pane-wake-failed')
               AND seq < COALESCE((SELECT seq FROM temp.closed_panes
                                   WHERE pane = json_extract(events.payload, '$.pane_id')), 0)",
            [],
        )?;
        tx.execute_batch("DROP TABLE temp.closed_panes;")?;
        Ok(progress + heartbeats + panes)
    }

    /// Every `ReleaseRecorded`, oldest first (by the event kind index).
    pub fn release_records(&self) -> Result<Vec<sambl_wire::ReleaseRecord>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM events WHERE kind = 'release-recorded' ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Event::ReleaseRecorded { record } = serde_json::from_str(&row?)? {
                out.push(record);
            }
        }
        Ok(out)
    }

    /// Every `ReleasePushed`, oldest first (by the event kind index).
    pub fn release_pushes(&self) -> Result<Vec<sambl_wire::ReleasePushRecord>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM events WHERE kind = 'release-pushed' ORDER BY seq ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Event::ReleasePushed {
                workspace_id,
                repo,
                base_branch,
                from,
                to,
                plans,
                by,
                at,
                target_branch,
                brief_id,
            } = serde_json::from_str(&row?)?
            {
                out.push(sambl_wire::ReleasePushRecord {
                    workspace_id,
                    repo,
                    base_branch,
                    from,
                    to,
                    plans,
                    by,
                    at,
                    target_branch,
                    brief_id,
                });
            }
        }
        Ok(out)
    }

    /// Every `ProdCommandRan`, oldest first (by the event kind index).
    pub fn prod_runs(&self) -> Result<Vec<sambl_wire::ProdRun>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM events WHERE kind = 'prod-command-ran' ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Event::ProdCommandRan {
                workspace_id,
                name,
                command,
                when,
                repo,
                by,
                brief_id,
                at,
                exit_code,
                duration_ms,
                log,
                error,
            } = serde_json::from_str(&row?)?
            {
                out.push(sambl_wire::ProdRun {
                    workspace_id,
                    name,
                    command,
                    when,
                    repo,
                    by,
                    brief_id,
                    at,
                    exit_code,
                    duration_ms,
                    log,
                    error,
                });
            }
        }
        Ok(out)
    }

    /// Every `DecisionRecorded`, oldest first (by the event kind index,
    /// off the snapshot: no table).
    pub fn decisions(&self) -> Result<Vec<sambl_wire::RecordedDecision>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM events WHERE kind = 'decision-recorded' ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Event::DecisionRecorded { decision } = serde_json::from_str(&row?)? {
                out.push(decision);
            }
        }
        Ok(out)
    }

    /// Every `RunLanded`, oldest first (by the event kind index):
    /// landings outlive the plan branch records archiving drops.
    pub fn run_landings(&self) -> Result<Vec<RunLanding>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM events WHERE kind = 'run-landed' ORDER BY seq ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Event::RunLanded {
                run_id,
                repo,
                base_branch,
                to,
                at,
                ..
            } = serde_json::from_str(&row?)?
            {
                out.push(RunLanding {
                    run_id,
                    repo,
                    base_branch,
                    to,
                    at,
                });
            }
        }
        Ok(out)
    }

    /// The newest seq of an event of one of `kinds` (by the event kind
    /// index), 0 when there is none.
    pub fn latest_seq_of(&self, kinds: &[&str]) -> Result<u64, JournalError> {
        let mut latest = 0;
        for kind in kinds {
            let seq: Option<i64> = self.conn.query_row(
                "SELECT MAX(seq) FROM events WHERE kind = ?1",
                params![kind],
                |row| row.get(0),
            )?;
            latest = latest.max(seq.unwrap_or(0) as u64);
        }
        Ok(latest)
    }

    /// Every event whose kind starts with `prefix`, in order.
    pub fn events_with_kind_prefix(&self, prefix: &str) -> Result<Vec<Event>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM events WHERE kind LIKE ?1 || '%' ORDER BY seq ASC")?;
        let rows = stmt.query_map(params![prefix], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// How many rows of `kind` the event log holds.
    pub fn count_events(&self, kind: &str) -> Result<u64, JournalError> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM events WHERE kind = ?1",
            params![kind],
            |row| row.get(0),
        )?;
        Ok(n as u64)
    }

    /// One projected run.
    pub fn run(&self, run_id: &sambl_wire::RunId) -> Result<Option<sambl_wire::Run>, JournalError> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM runs WHERE id = ?1",
                params![run_id.0],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    /// One projected stage of one run.
    pub fn stage(
        &self,
        run_id: &sambl_wire::RunId,
        stage_id: &sambl_wire::StageId,
    ) -> Result<Option<sambl_wire::Stage>, JournalError> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM stages WHERE run_id = ?1 AND id = ?2",
                params![run_id.0, stage_id.0],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    /// The runs holding a projected stage with this id, oldest first.
    pub fn stage_owners(
        &self,
        stage_id: &sambl_wire::StageId,
    ) -> Result<Vec<sambl_wire::RunId>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT run_id FROM stages WHERE id = ?1 ORDER BY rowid ASC")?;
        let rows = stmt.query_map(params![stage_id.0], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(sambl_wire::RunId(row?))).collect()
    }

    /// The projected stages of one run, oldest first.
    pub fn stages_of_run(
        &self,
        run_id: &sambl_wire::RunId,
    ) -> Result<Vec<sambl_wire::Stage>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM stages WHERE run_id = ?1 ORDER BY rowid ASC")?;
        let rows = stmt.query_map(params![run_id.0], |row| row.get::<_, String>(0))?;
        self.decode_rows("stages", rows)
    }

    /// A stage no longer projected (`stage-removed`), rebuilt from its own
    /// added/updated/accepted events: its last owner and its last state.
    /// Reads only those event kinds, through the `kind` index.
    pub fn removed_stage(
        &self,
        stage_id: &sambl_wire::StageId,
    ) -> Result<Option<(sambl_wire::RunId, sambl_wire::Stage)>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM events
             WHERE (kind = 'stage-added' AND json_extract(payload, '$.stage.id') = ?1)
                OR (kind IN ('stage-updated', 'stage-accepted', 'stage-edited')
                    AND json_extract(payload, '$.stage_id') = ?1)
             ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map(params![stage_id.0], |row| row.get::<_, String>(0))?;
        let mut found: Option<(sambl_wire::RunId, sambl_wire::Stage)> = None;
        for row in rows {
            match serde_json::from_str::<Event>(&row?)? {
                Event::StageAdded { run_id, stage, .. } => found = Some((run_id, stage)),
                event => {
                    if let Some((_, stage)) = found.as_mut() {
                        apply_stage_event(stage, &event);
                    }
                }
            }
        }
        Ok(found)
    }

    /// One projected attempt.
    pub fn attempt(&self, id: &str) -> Result<Option<sambl_wire::StageAttempt>, JournalError> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM attempts WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    /// The projected attempts of one run, oldest first.
    pub fn attempts_of_run(
        &self,
        run_id: &sambl_wire::RunId,
    ) -> Result<Vec<sambl_wire::StageAttempt>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM attempts WHERE run_id = ?1 ORDER BY rowid ASC")?;
        let rows = stmt.query_map(params![run_id.0], |row| row.get::<_, String>(0))?;
        self.decode_rows("attempts", rows)
    }

    /// Current attention queue, insertion-ordered by first appearance.
    pub fn attention(&self) -> Result<Vec<sambl_wire::AttentionItem>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM attention ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |row| {
            let payload: String = row.get(0)?;
            Ok(payload)
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    /// Journaled briefs, oldest first.
    pub fn briefs(&self) -> Result<Vec<sambl_wire::Brief>, JournalError> {
        self.briefs_where("1 = 1")
    }

    /// Open journaled briefs, oldest first.
    pub fn open_briefs(&self) -> Result<Vec<sambl_wire::Brief>, JournalError> {
        self.briefs_where("status = 'open'")
    }

    pub fn brief(&self, id: &str) -> Result<Option<sambl_wire::Brief>, JournalError> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM briefs WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    fn briefs_where(&self, filter: &str) -> Result<Vec<sambl_wire::Brief>, JournalError> {
        let mut stmt = self.conn.prepare(&format!(
            "SELECT payload FROM briefs WHERE {filter} ORDER BY rowid ASC"
        ))?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// Current holder of a path lease, if any.
    pub fn lease_holder(&self, path: &str) -> Result<Option<String>, JournalError> {
        let holder: Option<String> = self
            .conn
            .query_row(
                "SELECT agent_id FROM leases WHERE path = ?1",
                params![path],
                |r| r.get(0),
            )
            .ok();
        Ok(holder)
    }

    /// All currently projected path leases.
    pub fn leases(&self) -> Result<Vec<(String, String)>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT path, agent_id FROM leases ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row?);
        }
        Ok(out)
    }

    /// All projected runs.
    pub fn runs(&self) -> Result<Vec<sambl_wire::Run>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM runs ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        self.decode_rows("runs", rows)
    }

    /// All projected stages.
    pub fn stages(&self) -> Result<Vec<sambl_wire::Stage>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM stages ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        self.decode_rows("stages", rows)
    }

    /// All projected agents.
    pub fn agents(&self) -> Result<Vec<sambl_wire::Agent>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM agents ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        self.decode_rows("agents", rows)
    }

    /// All projected panes.
    pub fn panes(&self) -> Result<Vec<sambl_wire::Pane>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM panes ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        self.decode_rows("panes", rows)
    }

    /// One projected pane.
    pub fn pane(&self, id: &sambl_wire::PaneId) -> Result<Option<sambl_wire::Pane>, JournalError> {
        self.one("panes", "SELECT payload FROM panes WHERE id = ?1", &id.0)
    }

    /// One projected (live) agent.
    pub fn agent(
        &self,
        id: &sambl_wire::AgentId,
    ) -> Result<Option<sambl_wire::Agent>, JournalError> {
        self.one("agents", "SELECT payload FROM agents WHERE id = ?1", &id.0)
    }

    /// The projected agents in `pane`, oldest first.
    pub fn agents_in_pane(
        &self,
        pane: &sambl_wire::PaneId,
    ) -> Result<Vec<sambl_wire::Agent>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM agents WHERE json_extract(payload, '$.pane_id') = ?1
             ORDER BY rowid ASC",
        )?;
        let rows = stmt.query_map(params![pane.0], |row| row.get::<_, String>(0))?;
        self.decode_rows("agents", rows)
    }

    /// Projected attempts that are created or running, oldest first.
    pub fn active_attempts(&self) -> Result<Vec<sambl_wire::StageAttempt>, JournalError> {
        let mut stmt = self.conn.prepare(
            // The expression of the `attempts_status` index, so it is used.
            "SELECT payload FROM attempts
             WHERE CASE WHEN json_valid(payload) THEN json_extract(payload, '$.status') END
                   IN ('created', 'running')
             ORDER BY rowid ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        self.decode_rows("attempts", rows)
    }

    /// The single row `sql` finds for `key`, decoded; an undecodable row
    /// is skipped like in listing reads.
    fn one<T: serde::de::DeserializeOwned>(
        &self,
        table: &str,
        sql: &str,
        key: &str,
    ) -> Result<Option<T>, JournalError> {
        let payload: Option<String> = self
            .conn
            .query_row(sql, params![key], |row| row.get(0))
            .optional()?;
        Ok(self
            .decode_rows(table, payload.into_iter().map(Ok))?
            .into_iter()
            .next())
    }

    /// One projected message.
    pub fn message(
        &self,
        id: &str,
    ) -> Result<Option<sambl_wire::OrchestrationMessage>, JournalError> {
        self.one("messages", "SELECT payload FROM messages WHERE id = ?1", id)
    }

    /// All attached artifacts, oldest first.
    /// The pane an agent was spawned into, live or long gone. Agent IDs
    /// change with every relaunch, so a message to an old ID still finds
    /// its pane (and the agent living there now).
    pub fn agent_pane(
        &self,
        agent_id: &sambl_wire::AgentId,
    ) -> Result<Option<sambl_wire::PaneId>, JournalError> {
        let pane: Option<String> = self
            .conn
            .query_row(
                "SELECT json_extract(payload, '$.agent.pane_id') FROM events
                 WHERE kind = 'agent-spawned' AND json_extract(payload, '$.agent.id') = ?1
                 ORDER BY seq DESC LIMIT 1",
                params![agent_id.0],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(pane.map(sambl_wire::PaneId))
    }

    /// An agent as it was spawned, live or long gone (its run and pane).
    pub fn spawned_agent(
        &self,
        agent_id: &sambl_wire::AgentId,
    ) -> Result<Option<sambl_wire::Agent>, JournalError> {
        let agent: Option<String> = self
            .conn
            .query_row(
                "SELECT json_extract(payload, '$.agent') FROM events
                 WHERE kind = 'agent-spawned' AND json_extract(payload, '$.agent.id') = ?1
                 ORDER BY seq DESC LIMIT 1",
                params![agent_id.0],
                |row| row.get(0),
            )
            .optional()?
            .flatten();
        Ok(agent.and_then(|agent| serde_json::from_str(&agent).ok()))
    }

    pub fn artifacts(&self) -> Result<Vec<sambl_wire::Artifact>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM artifacts ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |row| {
            let payload: String = row.get(0)?;
            Ok(payload)
        })?;
        let mut out = Vec::new();
        for row in rows {
            out.push(serde_json::from_str(&row?)?);
        }
        Ok(out)
    }

    /// Every attempt's id and agent id (`None` before it had an agent), in
    /// journal order, without decoding the attempts.
    pub fn attempt_agents(&self) -> Result<Vec<(String, Option<String>)>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT id, CASE WHEN json_valid(payload) THEN json_extract(payload, '$.agent_id') END
             FROM attempts ORDER BY rowid ASC",
        )?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    pub fn attempts(&self) -> Result<Vec<sambl_wire::StageAttempt>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM attempts ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        self.decode_rows("attempts", rows)
    }

    pub fn messages(&self) -> Result<Vec<sambl_wire::OrchestrationMessage>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM messages ORDER BY rowid ASC")?;
        let rows = stmt.query_map([], |row| {
            let payload: String = row.get(0)?;
            Ok(payload)
        })?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }
    /// The messages of one run, oldest first.
    pub fn messages_of_run(
        &self,
        run_id: &sambl_wire::RunId,
    ) -> Result<Vec<sambl_wire::OrchestrationMessage>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM messages WHERE run_id = ?1 ORDER BY rowid ASC")?;
        let rows = stmt.query_map(params![run_id.0], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// The newest message of one run (any sender), decoding only that row:
    /// the plan list's latest news.
    pub fn latest_message_of_run(
        &self,
        run_id: &sambl_wire::RunId,
    ) -> Result<Option<sambl_wire::OrchestrationMessage>, JournalError> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM messages WHERE run_id = ?1 ORDER BY rowid DESC LIMIT 1",
                params![run_id.0],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    /// `run_id`'s messages from or to the user, newest first, to `visit`
    /// until it returns false: a page of chat or a conversation's last line
    /// decodes only the rows it looks at.
    ///
    /// Only messages from or to the user (a chat's lines) are read: the
    /// rest of a plan's messages (orchestrator and workers) never are.
    /// Payloads are compact `serde_json`, and a quote inside a string value
    /// is escaped, so the fields match as written.
    pub fn visit_user_messages_of_run_newest_first(
        &self,
        run_id: &sambl_wire::RunId,
        mut visit: impl FnMut(sambl_wire::OrchestrationMessage) -> bool,
    ) -> Result<(), JournalError> {
        let mut stmt = self.conn.prepare(
            r#"SELECT payload FROM messages WHERE run_id = ?1
               AND (instr(payload, '"from":"user"') > 0 OR instr(payload, '"to":"user"') > 0)
               ORDER BY rowid DESC"#,
        )?;
        let mut rows = stmt.query(params![run_id.0])?;
        while let Some(row) = rows.next()? {
            let payload: String = row.get(0)?;
            if !visit(serde_json::from_str(&payload)?) {
                break;
            }
        }
        Ok(())
    }

    /// The one-time backfill of `Run::last_user_contact`: per run, the
    /// newest of its user brief answers (`BriefAnswered` by the user or a
    /// device) and of the user's chat messages to it (`from` "user", but
    /// not of the daemon's `skip_message_types`). Marked backfilled.
    /// Nothing else is read, and nothing is estimated.
    pub fn user_contact_backfill(
        &self,
        skip_message_types: &[&str],
    ) -> Result<Vec<(sambl_wire::RunId, sambl_wire::UserContact)>, JournalError> {
        use sambl_wire::{UserContact, UserContactKind};
        let mut newest: std::collections::BTreeMap<String, UserContact> = Default::default();
        let mut offer = |run_id: String, at: String, kind: UserContactKind| {
            let found = UserContact {
                at,
                kind,
                backfilled: true,
            };
            if found.at_ms() == 0 {
                return;
            }
            let entry = newest.entry(run_id).or_insert_with(|| found.clone());
            if found.at_ms() > entry.at_ms() {
                *entry = found;
            }
        };
        let mut stmt = self.conn.prepare(
            r#"SELECT run_id, payload FROM messages WHERE instr(payload, '"from":"user"') > 0"#,
        )?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let run_id: String = row.get(0)?;
            let payload: String = row.get(1)?;
            let Ok(message) = serde_json::from_str::<sambl_wire::OrchestrationMessage>(&payload)
            else {
                continue;
            };
            if message.from == "user"
                && !skip_message_types.contains(&message.message_type.as_str())
            {
                offer(run_id, message.created_at, UserContactKind::Chat);
            }
        }
        drop(rows);
        drop(stmt);
        let mut stmt = self
            .conn
            .prepare("SELECT id, run_id FROM briefs WHERE run_id IS NOT NULL")?;
        let brief_runs: std::collections::HashMap<String, String> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        drop(stmt);
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM events WHERE kind = 'brief-answered'")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let payload: String = row.get(0)?;
            let Ok(Event::BriefAnswered {
                brief_id, by, at, ..
            }) = serde_json::from_str::<Event>(&payload)
            else {
                continue;
            };
            if !matches!(
                by,
                sambl_wire::BriefResponder::User | sambl_wire::BriefResponder::Device
            ) {
                continue;
            }
            if let Some(run_id) = brief_runs.get(&brief_id) {
                offer(run_id.clone(), at, UserContactKind::BriefAnswer);
            }
        }
        Ok(newest
            .into_iter()
            .map(|(run_id, contact)| (sambl_wire::RunId(run_id), contact))
            .collect())
    }

    pub fn workspaces(&self) -> Result<Vec<sambl_wire::Workspace>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT id, archived FROM workspaces ORDER BY id")?;
        let rows = stmt.query_map([], |row| {
            Ok(sambl_wire::Workspace {
                id: row.get(0)?,
                archived: row.get::<_, i64>(1)? != 0,
            })
        })?;
        rows.map(|row| Ok(row?)).collect()
    }

    /// Daemon-wide preferences; defaults until first changed.
    pub fn global_settings(&self) -> Result<sambl_wire::GlobalSettings, JournalError> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM settings WHERE key = 'global'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(match payload {
            Some(payload) => serde_json::from_str(&payload)?,
            None => sambl_wire::GlobalSettings::default(),
        })
    }

    /// Workspace preferences recorded so far, by workspace id.
    pub fn workspace_settings(&self) -> Result<Vec<sambl_wire::WorkspaceSettings>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM settings WHERE key LIKE 'workspace:%' ORDER BY key")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// Workspace knowledge entries, retired included, in creation order.
    pub fn knowledge(&self) -> Result<Vec<sambl_wire::KnowledgeEntry>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM knowledge ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// Knowledge proposals in proposal order; resolved ones stay for history.
    pub fn knowledge_proposals(
        &self,
        pending_only: bool,
    ) -> Result<Vec<sambl_wire::KnowledgeProposal>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM knowledge_proposals ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let proposals = rows
            .map(|row| Ok(serde_json::from_str(&row?)?))
            .collect::<Result<Vec<sambl_wire::KnowledgeProposal>, JournalError>>()?;
        Ok(proposals
            .into_iter()
            .filter(|proposal| {
                !pending_only || proposal.status == sambl_wire::ProposalStatus::Pending
            })
            .collect())
    }

    /// Every workspace's roles with their latest state, by workspace, the
    /// Coordinator first, then in creation order.
    pub fn roles(&self) -> Result<Vec<sambl_wire::Role>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM roles
             ORDER BY workspace_id, id <> 'role:coordinator', rowid",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        Ok(keep_awake_filled(self.decode_rows("roles", rows)?))
    }

    /// The roles of one workspace, in [`Journal::roles`] order.
    pub fn roles_of(&self, workspace_id: &str) -> Result<Vec<sambl_wire::Role>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM roles WHERE workspace_id = ?1
             ORDER BY id <> 'role:coordinator', rowid",
        )?;
        let rows = stmt.query_map(params![workspace_id], |row| row.get::<_, String>(0))?;
        Ok(keep_awake_filled(self.decode_rows("roles", rows)?))
    }

    /// One role with its latest state.
    pub fn role(
        &self,
        workspace_id: &str,
        role_id: &str,
    ) -> Result<Option<sambl_wire::Role>, JournalError> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM roles WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id, role_id],
                |row| row.get(0),
            )
            .optional()?;
        let role: Option<sambl_wire::Role> =
            payload.map(|p| serde_json::from_str(&p)).transpose()?;
        Ok(role.map(keep_awake_filled_one))
    }

    /// Every saved version of a role's state, oldest first.
    pub fn role_states(
        &self,
        workspace_id: &str,
        role_id: &str,
    ) -> Result<Vec<sambl_wire::RoleState>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM role_states WHERE workspace_id = ?1 AND role_id = ?2
             ORDER BY version",
        )?;
        let rows = stmt.query_map(params![workspace_id, role_id], |row| {
            row.get::<_, String>(0)
        })?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// The Decisions archived out of a role's state file, oldest first
    /// (`RoleDecisionsArchived`, read from the log: no table).
    pub fn role_decisions_archived(
        &self,
        workspace_id: &str,
        role_id: &str,
    ) -> Result<Vec<sambl_wire::RoleDecisionsArchive>, JournalError> {
        let mut stmt = self.conn.prepare(
            "SELECT payload FROM events WHERE kind = 'role-decisions-archived' ORDER BY seq ASC",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        let mut out = Vec::new();
        for row in rows {
            if let Event::RoleDecisionsArchived {
                workspace_id: ws,
                role_id: id,
                lines,
                at,
            } = serde_json::from_str(&row?)?
            {
                if ws == workspace_id && id == role_id {
                    out.push(sambl_wire::RoleDecisionsArchive { at, lines });
                }
            }
        }
        Ok(out)
    }

    /// One role read inside a projection transaction.
    fn role_in(
        tx: &rusqlite::Transaction,
        workspace_id: &str,
        role_id: &str,
    ) -> Result<Option<sambl_wire::Role>, JournalError> {
        let payload: Option<String> = tx
            .query_row(
                "SELECT payload FROM roles WHERE workspace_id = ?1 AND id = ?2",
                params![workspace_id, role_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    /// The latest knowledge review of each plan, in the order they opened.
    pub fn knowledge_reviews(&self) -> Result<Vec<sambl_wire::KnowledgeReview>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM knowledge_reviews ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// Every check, oldest first.
    pub fn checks(&self) -> Result<Vec<sambl_wire::Check>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM checks ORDER BY rowid")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// Checks newest first, one at a time, until `visit` returns false:
    /// a list of recent checks reads only as far as it shows.
    pub fn visit_checks_newest_first(
        &self,
        mut visit: impl FnMut(sambl_wire::Check) -> bool,
    ) -> Result<(), JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM checks ORDER BY rowid DESC")?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let payload: String = row.get(0)?;
            if !visit(serde_json::from_str(&payload)?) {
                break;
            }
        }
        Ok(())
    }

    /// The checks still running, oldest first.
    pub fn running_checks(&self) -> Result<Vec<sambl_wire::Check>, JournalError> {
        let mut stmt = self.conn.prepare(
            // The expression of the `checks_status` index, so it is used.
            "SELECT payload FROM checks
             WHERE CASE WHEN json_valid(payload) THEN json_extract(payload, '$.status') END
                   = 'running'
             ORDER BY rowid",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// The newest check of an attempt (`attempt`) or else of a plan (`run`),
    /// through an index: `sambl check status` asks this while the daemon
    /// lock is held, and reading every check (thousands, tens of MB) took
    /// minutes on a PC paging hard (2026-11-01).
    pub fn latest_check(
        &self,
        attempt: Option<&str>,
        run: Option<&str>,
    ) -> Result<Option<sambl_wire::Check>, JournalError> {
        // The expression of the `checks_attempt` index, the `checks_run` column.
        let (sql, key) = match (attempt, run) {
            (Some(attempt), _) => (
                "SELECT payload FROM checks
                 WHERE CASE WHEN json_valid(payload) THEN json_extract(payload, '$.attempt_id') END = ?1
                 ORDER BY rowid DESC LIMIT 1",
                attempt,
            ),
            (None, Some(run)) => (
                "SELECT payload FROM checks WHERE run_id = ?1 ORDER BY rowid DESC LIMIT 1",
                run,
            ),
            (None, None) => return Ok(None),
        };
        let payload: Option<String> = self
            .conn
            .query_row(sql, params![key], |row| row.get(0))
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    /// One check.
    pub fn check(&self, id: &str) -> Result<Option<sambl_wire::Check>, JournalError> {
        let payload: Option<String> = self
            .conn
            .query_row(
                "SELECT payload FROM checks WHERE id = ?1",
                params![id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    /// The checks of one plan, oldest first.
    pub fn checks_of_run(
        &self,
        run_id: &sambl_wire::RunId,
    ) -> Result<Vec<sambl_wire::Check>, JournalError> {
        let mut stmt = self
            .conn
            .prepare("SELECT payload FROM checks WHERE run_id = ?1 ORDER BY rowid")?;
        let rows = stmt.query_map(params![run_id.0], |row| row.get::<_, String>(0))?;
        rows.map(|row| Ok(serde_json::from_str(&row?)?)).collect()
    }

    /// The latest skip of `run_id`'s final verification recorded by removing
    /// Sambl's Verify plan stage before it passed (`StageRemoved::verify_skip`):
    /// the removed stage and the user's reason.
    pub fn verify_skip_recorded(
        &self,
        run_id: &sambl_wire::RunId,
    ) -> Result<Option<(sambl_wire::StageId, String)>, JournalError> {
        let row = self
            .conn
            .query_row(
                "SELECT json_extract(payload, '$.stage_id'), json_extract(payload, '$.verify_skip')
                 FROM events
                 WHERE kind = 'stage-removed'
                   AND json_extract(payload, '$.run_id') = ?1
                   AND json_extract(payload, '$.verify_skip') IS NOT NULL
                 ORDER BY seq DESC LIMIT 1",
                params![run_id.0],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        Ok(row.map(|(stage, why)| (sambl_wire::StageId(stage), why)))
    }

    /// Full projection snapshot. Shared by the daemon (`GET /snapshot?full=1`)
    /// and the CLI (local journal read).
    pub fn snapshot(&self) -> Result<sambl_wire::Snapshot, JournalError> {
        Ok(sambl_wire::Snapshot {
            stages: self.stages()?,
            artifacts: self.artifacts()?,
            attempts: self.attempts()?,
            messages: self.messages()?,
            checks: self.checks()?,
            ..self.snapshot_base(self.runs()?, self.workspaces()?)?
        })
    }

    /// [`Journal::snapshot`] without its messages, and with only the running
    /// checks (stage waits read them): what a streamed full snapshot decodes
    /// whole. The messages and every check follow row by row while it is
    /// written ([`Journal::visit_messages`], [`Journal::visit_checks`]), in
    /// the same read transaction (daemon `http::StreamedFull`).
    pub fn snapshot_unstreamed(&self) -> Result<sambl_wire::Snapshot, JournalError> {
        Ok(sambl_wire::Snapshot {
            stages: self.stages()?,
            artifacts: self.artifacts()?,
            attempts: self.attempts()?,
            messages: Vec::new(),
            checks: self.running_checks()?,
            ..self.snapshot_base(self.runs()?, self.workspaces()?)?
        })
    }

    /// Every message oldest first, as [`Journal::messages`] has them, one
    /// at a time until `visit` returns false.
    pub fn visit_messages(
        &self,
        visit: impl FnMut(sambl_wire::OrchestrationMessage) -> bool,
    ) -> Result<(), JournalError> {
        self.visit_rows("SELECT payload FROM messages ORDER BY rowid ASC", visit)
    }

    /// Every check oldest first, as [`Journal::checks`] has them, one at a
    /// time until `visit` returns false.
    pub fn visit_checks(
        &self,
        visit: impl FnMut(sambl_wire::Check) -> bool,
    ) -> Result<(), JournalError> {
        self.visit_rows("SELECT payload FROM checks ORDER BY rowid", visit)
    }

    /// The payloads of `sql`, decoded one at a time until `visit` returns false.
    fn visit_rows<T: serde::de::DeserializeOwned>(
        &self,
        sql: &str,
        mut visit: impl FnMut(T) -> bool,
    ) -> Result<(), JournalError> {
        let mut stmt = self.conn.prepare(sql)?;
        let mut rows = stmt.query([])?;
        while let Some(row) = rows.next()? {
            let payload: String = row.get(0)?;
            if !visit(serde_json::from_str(&payload)?) {
                break;
            }
        }
        Ok(())
    }

    /// [`sambl_wire::Snapshot::recent`] of [`Journal::snapshot`] without
    /// decoding what it leaves out: rows of archived plans are dropped by
    /// their `run_id` and `stage_id` columns, and of the messages and checks
    /// past the per-plan cap only the few fields that can pin one are read
    /// (`pinned_message`, `status_in`). The two always agree (test
    /// `recent_snapshot_matches_the_filtered_full_snapshot`). Filtering in
    /// SQL with `json_extract` cost more than decoding everything.
    pub fn recent_snapshot(
        &self,
        messages_per_run: usize,
    ) -> Result<sambl_wire::Snapshot, JournalError> {
        use std::collections::{HashMap, HashSet};
        let runs = self.runs()?;
        let workspaces = self.workspaces()?;
        let archived_workspaces: HashSet<&str> = workspaces
            .iter()
            .filter(|workspace| workspace.archived)
            .map(|workspace| workspace.id.as_str())
            .collect();
        let archived: Vec<sambl_wire::RunId> = runs
            .iter()
            .filter(|run| {
                run.archived
                    || archived_workspaces
                        .contains(sambl_wire::workspace_key(&run.root, &run.id).as_str())
            })
            .map(|run| run.id.clone())
            .collect();
        let archived_ids: HashSet<&str> = archived.iter().map(|id| id.0.as_str()).collect();
        let is_archived = |run_id: &str| archived_ids.contains(run_id);

        // Attempts: an archived plan keeps only its active ones. Their
        // stages go, with the archived plans' pipelines.
        let mut archived_stages: HashSet<String> = runs
            .iter()
            .filter(|run| is_archived(&run.id.0))
            .flat_map(|run| run.pipeline.stages.iter().map(|id| id.0.clone()))
            .collect();
        let mut kept = Vec::new();
        for (run_id, stage_id, payload) in
            self.rows3("SELECT run_id, stage_id, payload FROM attempts ORDER BY rowid ASC")?
        {
            if is_archived(&run_id) {
                archived_stages.insert(stage_id);
                if !status_in(&payload, &["created", "running"]) {
                    continue;
                }
            }
            kept.push(payload);
        }
        let attempts: Vec<sambl_wire::StageAttempt> =
            self.decode_rows("attempts", std::mem::take(&mut kept).into_iter().map(Ok))?;
        let live_attempts: HashSet<&str> = attempts
            .iter()
            .filter(|attempt| {
                matches!(
                    attempt.status,
                    sambl_wire::AttemptStatus::Created | sambl_wire::AttemptStatus::Running
                )
            })
            .map(|attempt| attempt.id.as_str())
            .collect();

        for (id, payload) in self.rows2("SELECT id, payload FROM stages ORDER BY rowid ASC")? {
            if !archived_stages.contains(&id) {
                kept.push(payload);
            }
        }
        let stages: Vec<sambl_wire::Stage> =
            self.decode_rows("stages", std::mem::take(&mut kept).into_iter().map(Ok))?;

        for (run_id, payload) in
            self.rows2("SELECT run_id, payload FROM artifacts ORDER BY rowid ASC")?
        {
            if !is_archived(&run_id) {
                kept.push(payload);
            }
        }
        let artifacts: Vec<sambl_wire::Artifact> = decode_all(std::mem::take(&mut kept))?;

        // Messages, newest first per plan: the cap, plus pinned ones (a live
        // attempt's question, a message still queued for a pane) anywhere.
        // Pinned messages count against the cap, as in `Snapshot::recent`.
        // Only rows past the cap are looked into, and only for those flags.
        // Agent replies have a cap of their own (`reply_message`).
        let rows = self.rows2("SELECT run_id, payload FROM messages ORDER BY rowid ASC")?;
        let mut keep = vec![false; rows.len()];
        let mut seen: HashMap<(&str, bool), usize> = HashMap::new();
        let mut omitted: HashMap<String, u64> = HashMap::new();
        for (index, (run_id, payload)) in rows.iter().enumerate().rev() {
            let archived = is_archived(run_id);
            let count = seen
                .entry((run_id.as_str(), !archived && reply_message(payload)))
                .or_default();
            if !archived && *count < messages_per_run || pinned_message(payload, &live_attempts) {
                keep[index] = true;
            } else if !archived {
                *omitted.entry(run_id.clone()).or_default() += 1;
            }
            if !archived {
                *count += 1;
            }
        }
        let messages: Vec<sambl_wire::OrchestrationMessage> = decode_all(
            rows.into_iter()
                .zip(keep)
                .filter_map(|((_, payload), keep)| keep.then_some(payload))
                .collect(),
        )?;

        // Checks: the running ones, and the newest per live plan.
        let rows = self.rows2("SELECT run_id, payload FROM checks ORDER BY rowid ASC")?;
        let mut keep = vec![false; rows.len()];
        let mut seen: HashMap<&str, usize> = HashMap::new();
        for (index, (run_id, payload)) in rows.iter().enumerate().rev() {
            let count = seen.entry(run_id.as_str()).or_default();
            keep[index] = (!is_archived(run_id) && *count < sambl_wire::RECENT_CHECKS_PER_RUN)
                || status_in(payload, &["running"]);
            *count += 1;
        }
        let checks: Vec<sambl_wire::Check> = decode_all(
            rows.into_iter()
                .zip(keep)
                .filter_map(|((_, payload), keep)| keep.then_some(payload))
                .collect(),
        )?;

        let mut messages_omitted: Vec<sambl_wire::OmittedMessages> = omitted
            .into_iter()
            .map(|(run_id, count)| sambl_wire::OmittedMessages {
                run_id: sambl_wire::RunId(run_id),
                count,
            })
            .collect();
        messages_omitted.sort_by(|a, b| a.run_id.0.cmp(&b.run_id.0));
        let mut snapshot = sambl_wire::Snapshot {
            stages,
            artifacts,
            attempts,
            messages,
            checks,
            ..self.snapshot_base(runs, workspaces)?
        };
        snapshot.briefs.retain(|brief| {
            brief.is_open() || !brief.run_id.as_ref().is_some_and(|id| is_archived(&id.0))
        });
        snapshot.omitted = Some(sambl_wire::SnapshotOmitted {
            archived_runs: archived,
            messages: messages_omitted,
        });
        snapshot.slim_recent(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_millis() as u64),
        );
        Ok(snapshot)
    }

    /// Every row of a two-column text query.
    fn rows2(&self, sql: &str) -> Result<Vec<(String, String)>, JournalError> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// Every row of a three-column text query.
    fn rows3(&self, sql: &str) -> Result<Vec<(String, String, String)>, JournalError> {
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
        Ok(rows.collect::<Result<_, _>>()?)
    }

    /// The plan-family view: runs, stages, attempts and attention, every
    /// other list empty and `cursor` 0. All the plan-wait, finish and
    /// progress rules read (daemon `family.rs`), without decoding messages,
    /// panes, checks or knowledge as [`Journal::snapshot`] does.
    /// Runs, workspaces and their settings, knowledge and attention, every
    /// other list empty and `cursor` 0: what workspace knowledge checks
    /// read, without the messages, checks and attempts a full
    /// [`Journal::snapshot`] decodes (tens of MB on a long-used journal).
    pub fn knowledge_snapshot(&self) -> Result<sambl_wire::Snapshot, JournalError> {
        Ok(sambl_wire::Snapshot {
            runs: self.runs()?,
            workspaces: self.workspaces()?,
            workspace_settings: self.workspace_settings()?,
            knowledge: self.knowledge()?,
            attention: self.attention()?,
            ..Self::empty_snapshot()
        })
    }

    /// [`Journal::snapshot`] without its messages, checks, briefs, releases
    /// and artifacts (empty): what the daemon's knowledge, plan family and plan
    /// context code reads. Those four are most of a long-used journal (tens
    /// of MB of JSON), and these reads run under the daemon lock.
    pub fn lean_snapshot(&self) -> Result<sambl_wire::Snapshot, JournalError> {
        Ok(sambl_wire::Snapshot {
            cursor: self.latest_seq()?,
            runs: self.runs()?,
            workspaces: self.workspaces()?,
            stages: self.stages()?,
            attempts: self.attempts()?,
            agents: self.agents()?,
            panes: self.panes()?,
            attention: self.attention()?,
            settings: self.global_settings()?,
            workspace_settings: self.workspace_settings()?,
            knowledge: self.knowledge()?,
            knowledge_proposals: self.knowledge_proposals(true)?,
            knowledge_reviews: self.knowledge_reviews()?,
            // Knowledge from a role pane is the role's (ADR-008).
            roles: self.roles()?,
            ..Self::empty_snapshot()
        })
    }

    /// The `SnapshotLean` view (`sambl_wire::Command::SnapshotLean`):
    /// [`Journal::lean_snapshot`] plus the running checks (stage waits read
    /// them) and, with `briefs`, the briefs as [`Journal::snapshot`] has
    /// them. Messages, artifacts and finished checks are left out.
    pub fn lean_view(&self, briefs: bool) -> Result<sambl_wire::Snapshot, JournalError> {
        let mut snapshot = self.lean_snapshot()?;
        snapshot.checks = self.running_checks()?;
        if briefs {
            snapshot.briefs = self.briefs()?;
            snapshot
                .briefs
                .extend(sambl_wire::attention_briefs(&snapshot.attention));
            sambl_wire::link_permission_dialogs(&mut snapshot.briefs);
        }
        Ok(snapshot)
    }

    /// A snapshot with every list empty.
    fn empty_snapshot() -> sambl_wire::Snapshot {
        sambl_wire::Snapshot {
            cursor: 0,
            runs: Vec::new(),
            workspaces: Vec::new(),
            stages: Vec::new(),
            agents: Vec::new(),
            panes: Vec::new(),
            attention: Vec::new(),
            artifacts: Vec::new(),
            attempts: Vec::new(),
            messages: Vec::new(),
            settings: sambl_wire::GlobalSettings::default(),
            omitted: None,
            memory: None,
            previous_panes: None,
            usage: None,
            claude_accounts: Vec::new(),
            workspace_settings: Vec::new(),
            knowledge: Vec::new(),
            knowledge_proposals: Vec::new(),
            briefs: Vec::new(),
            knowledge_reviews: Vec::new(),
            checks: Vec::new(),
            roles: Vec::new(),
            releases: Vec::new(),
            stage_waits: Vec::new(),
        }
    }

    /// [`Self::plans_snapshot`] with the stages and attempts of `run_ids`
    /// only (every run and the attention queue whole).
    pub fn plans_snapshot_of(
        &self,
        run_ids: &[sambl_wire::RunId],
    ) -> Result<sambl_wire::Snapshot, JournalError> {
        let mut snapshot = self.plans_snapshot_parts(Vec::new(), Vec::new())?;
        for run_id in run_ids {
            snapshot.stages.extend(self.stages_of_run(run_id)?);
            snapshot.attempts.extend(self.attempts_of_run(run_id)?);
        }
        Ok(snapshot)
    }

    pub fn plans_snapshot(&self) -> Result<sambl_wire::Snapshot, JournalError> {
        self.plans_snapshot_parts(self.stages()?, self.attempts()?)
    }

    fn plans_snapshot_parts(
        &self,
        stages: Vec<sambl_wire::Stage>,
        attempts: Vec<sambl_wire::StageAttempt>,
    ) -> Result<sambl_wire::Snapshot, JournalError> {
        Ok(sambl_wire::Snapshot {
            cursor: 0,
            runs: self.runs()?,
            workspaces: Vec::new(),
            stages,
            agents: Vec::new(),
            panes: Vec::new(),
            attention: self.attention()?,
            artifacts: Vec::new(),
            attempts,
            messages: Vec::new(),
            settings: sambl_wire::GlobalSettings::default(),
            omitted: None,
            memory: None,
            previous_panes: None,
            usage: None,
            claude_accounts: Vec::new(),
            workspace_settings: Vec::new(),
            knowledge: Vec::new(),
            knowledge_proposals: Vec::new(),
            briefs: Vec::new(),
            knowledge_reviews: Vec::new(),
            checks: Vec::new(),
            roles: Vec::new(),
            releases: Vec::new(),
            stage_waits: Vec::new(),
        })
    }

    /// The parts of a snapshot both views share whole; stages, artifacts,
    /// attempts, messages and checks are left empty for the caller.
    fn snapshot_base(
        &self,
        runs: Vec<sambl_wire::Run>,
        workspaces: Vec<sambl_wire::Workspace>,
    ) -> Result<sambl_wire::Snapshot, JournalError> {
        let attention = self.attention()?;
        Ok(sambl_wire::Snapshot {
            cursor: self.latest_seq()?,
            runs,
            workspaces,
            stages: Vec::new(),
            agents: self.agents()?,
            panes: self.panes()?,
            attention: attention.clone(),
            artifacts: Vec::new(),
            attempts: Vec::new(),
            messages: Vec::new(),
            settings: self.global_settings()?,
            omitted: None,
            memory: None,
            previous_panes: None,
            usage: None,
            claude_accounts: Vec::new(),
            workspace_settings: self.workspace_settings()?,
            knowledge: self.knowledge()?,
            knowledge_proposals: self.knowledge_proposals(true)?,
            briefs: {
                let mut briefs = self.briefs()?;
                briefs.extend(sambl_wire::attention_briefs(&attention));
                sambl_wire::link_permission_dialogs(&mut briefs);
                briefs
            },
            knowledge_reviews: self.knowledge_reviews()?,
            checks: Vec::new(),
            roles: self.roles()?,
            releases: Vec::new(),
            stage_waits: Vec::new(),
        })
    }

    /// Replace a plan's knowledge review record.
    fn put_knowledge_review(
        tx: &rusqlite::Transaction<'_>,
        review: &sambl_wire::KnowledgeReview,
    ) -> Result<(), JournalError> {
        tx.execute(
            "INSERT INTO knowledge_reviews (run_id, workspace_id, payload) VALUES (?1, ?2, ?3)
             ON CONFLICT(run_id) DO UPDATE SET payload = excluded.payload",
            params![
                review.run_id.0,
                review.workspace_id,
                serde_json::to_string(review)?
            ],
        )?;
        Ok(())
    }

    /// Apply a stage-changing event to the projected row of `stage_id`, if
    /// the row exists, through [`apply_stage_event`].
    fn patch_stage(
        tx: &rusqlite::Transaction<'_>,
        run_id: &sambl_wire::RunId,
        stage_id: &sambl_wire::StageId,
        event: &Event,
    ) -> Result<(), JournalError> {
        let current: Option<String> = tx
            .query_row(
                "SELECT payload FROM stages WHERE run_id = ?1 AND id = ?2",
                params![run_id.0, stage_id.0],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(payload) = current {
            let mut stage: sambl_wire::Stage = serde_json::from_str(&payload)?;
            if apply_stage_event(&mut stage, event) {
                tx.execute(
                    "UPDATE stages SET payload = ?1 WHERE run_id = ?2 AND id = ?3",
                    params![serde_json::to_string(&stage)?, run_id.0, stage_id.0],
                )?;
            }
        }
        Ok(())
    }

    /// Patch the run projection's `pipeline.stages` order in place. Missing
    /// run rows (foreign stages) are ignored — the daemon guards ownership
    /// before append; the projection never invents runs.
    fn update_pipeline(
        tx: &rusqlite::Transaction,
        run_id: &sambl_wire::RunId,
        f: impl FnOnce(&mut Vec<String>),
    ) -> Result<(), JournalError> {
        let current: Option<String> = tx
            .query_row(
                "SELECT payload FROM runs WHERE id = ?1",
                params![run_id.0],
                |r| r.get(0),
            )
            .ok();
        let Some(payload) = current else {
            return Ok(());
        };
        let mut v: serde_json::Value = serde_json::from_str(&payload)?;
        let mut order: Vec<String> = v
            .get("pipeline")
            .and_then(|p| p.get("stages"))
            .and_then(|s| serde_json::from_value(s.clone()).ok())
            .unwrap_or_default();
        f(&mut order);
        v["pipeline"]["stages"] = serde_json::to_value(&order)?;
        tx.execute(
            "UPDATE runs SET payload = ?1 WHERE id = ?2",
            params![v.to_string(), run_id.0],
        )?;
        Ok(())
    }

    /// An attempt that ended has no one left to answer: its open question
    /// leaves the attention queue with it.
    /// An ended attempt has no open question, no stall and no over-budget
    /// item left.
    fn clear_question(tx: &rusqlite::Transaction, attempt_id: &str) -> Result<(), JournalError> {
        for id in [
            sambl_wire::question_attention_id(attempt_id),
            sambl_wire::over_budget_attention_id(attempt_id),
        ] {
            tx.execute("DELETE FROM attention WHERE id = ?1", params![id])?;
        }
        Self::clear_stall(tx, attempt_id)
    }

    fn clear_stall(tx: &rusqlite::Transaction, attempt_id: &str) -> Result<(), JournalError> {
        tx.execute(
            "DELETE FROM attention WHERE id = ?1",
            params![sambl_wire::worker_stalled_attention_id(attempt_id)],
        )?;
        Ok(())
    }

    fn brief_exists(tx: &rusqlite::Transaction, brief_id: &str) -> Result<bool, JournalError> {
        Ok(tx
            .query_row(
                "SELECT 1 FROM briefs WHERE id = ?1",
                params![brief_id],
                |_| Ok(()),
            )
            .optional()?
            .is_some())
    }

    fn attention_item(
        tx: &rusqlite::Transaction,
        id: &str,
    ) -> Result<Option<sambl_wire::AttentionItem>, JournalError> {
        let payload: Option<String> = tx
            .query_row(
                "SELECT payload FROM attention WHERE id = ?1",
                params![id],
                |r| r.get(0),
            )
            .optional()?;
        Ok(payload.map(|p| serde_json::from_str(&p)).transpose()?)
    }

    fn patch_brief(
        tx: &rusqlite::Transaction,
        brief_id: &str,
        patch: impl FnOnce(&mut sambl_wire::Brief),
    ) -> Result<(), JournalError> {
        let current: Option<String> = tx
            .query_row(
                "SELECT payload FROM briefs WHERE id = ?1",
                params![brief_id],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(payload) = current {
            let mut brief: sambl_wire::Brief = serde_json::from_str(&payload)?;
            patch(&mut brief);
            let status = serde_json::to_value(brief.status)?;
            tx.execute(
                "UPDATE briefs SET status = ?1, payload = ?2 WHERE id = ?3",
                params![
                    status.as_str().unwrap_or("open"),
                    serde_json::to_string(&brief)?,
                    brief_id
                ],
            )?;
        }
        Ok(())
    }

    /// A paused plan's brief timeouts don't run: on resume, the open briefs'
    /// due times move on by how long the plan was paused.
    fn shift_brief_timeouts(
        tx: &rusqlite::Transaction,
        run_id: &str,
        paused_ms: u64,
    ) -> Result<(), JournalError> {
        if paused_ms == 0 {
            return Ok(());
        }
        let mut stmt =
            tx.prepare("SELECT id, payload FROM briefs WHERE run_id = ?1 AND status = 'open'")?;
        let rows: Vec<(String, String)> = stmt
            .query_map(params![run_id], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<_, _>>()?;
        drop(stmt);
        let shift = |at: &mut Option<String>| {
            if let Some(due) = at.as_deref().and_then(|t| t.parse::<u64>().ok()) {
                *at = Some(due.saturating_add(paused_ms).to_string());
            }
        };
        for (id, payload) in rows {
            let mut brief: sambl_wire::Brief = serde_json::from_str(&payload)?;
            if brief.due_at.is_none() && brief.escalate_at.is_none() {
                continue;
            }
            shift(&mut brief.due_at);
            shift(&mut brief.escalate_at);
            tx.execute(
                "UPDATE briefs SET payload = ?1 WHERE id = ?2",
                params![serde_json::to_string(&brief)?, id],
            )?;
        }
        Ok(())
    }

    fn patch_attempt(
        tx: &rusqlite::Transaction,
        attempt_id: &str,
        patch: impl FnOnce(&mut serde_json::Value) -> Result<(), serde_json::Error>,
    ) -> Result<(), JournalError> {
        let current: Option<String> = tx
            .query_row(
                "SELECT payload FROM attempts WHERE id = ?1",
                params![attempt_id],
                |r| r.get(0),
            )
            .ok();
        if let Some(payload) = current {
            let mut value: serde_json::Value = serde_json::from_str(&payload)?;
            patch(&mut value)?;
            tx.execute(
                "UPDATE attempts SET payload = ?1 WHERE id = ?2",
                params![value.to_string(), attempt_id],
            )?;
        }
        Ok(())
    }

    fn project(tx: &rusqlite::Transaction, _seq: u64, event: &Event) -> Result<(), JournalError> {
        match event {
            Event::RunCreated { run } | Event::SessionCreated { run } => {
                tx.execute(
                    "INSERT INTO runs (id, payload) VALUES (?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![run.id.0, serde_json::to_string(run)?],
                )?;
            }
            Event::RunArchived { run_id, archived } => {
                let current: Option<String> = tx
                    .query_row(
                        "SELECT payload FROM runs WHERE id = ?1",
                        params![run_id.0],
                        |row| row.get(0),
                    )
                    .ok();
                if let Some(payload) = current {
                    let mut value: serde_json::Value = serde_json::from_str(&payload)?;
                    value["archived"] = serde_json::json!(archived);
                    tx.execute(
                        "UPDATE runs SET payload = ?1 WHERE id = ?2",
                        params![value.to_string(), run_id.0],
                    )?;
                }
            }
            Event::RunRetitled { run_id, title } => {
                Self::patch_run(tx, run_id, |run| run.title = title.clone())?;
            }
            Event::RunParentSet { run_id, parent } => {
                Self::patch_run(tx, run_id, |run| run.parent = parent.clone())?;
            }
            Event::RunWaitsSet { run_id, waits, by } => {
                Self::patch_run(tx, run_id, |run| {
                    run.waits = waits.clone();
                    if by.is_some() {
                        run.ownership.waits_set_by = by.clone();
                    }
                })?;
            }
            Event::RunOwnerSet {
                run_id, owner, by, ..
            } => {
                Self::patch_run(tx, run_id, |run| {
                    run.ownership.owner = owner.clone();
                    run.ownership.owner_set_by = owner.as_ref().map(|_| by.clone());
                })?;
            }
            Event::RunNotesChanged { run_id, notes, .. } => {
                Self::patch_run(tx, run_id, |run| run.notes = notes.clone())?;
            }
            Event::RunUserContact {
                run_id,
                at,
                contact_kind,
                backfilled,
            } => {
                let contact = sambl_wire::UserContact {
                    at: at.clone(),
                    kind: *contact_kind,
                    backfilled: *backfilled,
                };
                Self::patch_run(tx, run_id, |run| {
                    run.last_user_contact = sambl_wire::UserContact::newest(
                        run.last_user_contact.as_ref(),
                        Some(&contact),
                    );
                })?;
            }
            Event::RunKept { run_id, kept } => {
                Self::patch_run(tx, run_id, |run| run.kept = *kept)?;
            }
            Event::RunSliderSuggested { run_id, suggestion } => {
                Self::patch_run(tx, run_id, |run| {
                    run.slider_suggestions
                        .retain(|open| open.slider != suggestion.slider);
                    run.slider_suggestions.push(suggestion.clone());
                })?;
            }
            Event::RunSliderSuggestionClosed { run_id, slider, .. } => {
                Self::patch_run(tx, run_id, |run| {
                    run.slider_suggestions.retain(|open| open.slider != *slider)
                })?;
            }
            Event::RunWaitReleased {
                run_id,
                wait_for,
                at,
            } => {
                Self::patch_run(tx, run_id, |run| {
                    for wait in run.waits.iter_mut().filter(|wait| wait.run_id == *wait_for) {
                        wait.released_at.get_or_insert_with(|| at.clone());
                    }
                })?;
            }
            Event::WorkspaceArchived {
                workspace_id,
                archived,
            } => {
                tx.execute(
                    "INSERT INTO workspaces (id, archived) VALUES (?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET archived = excluded.archived",
                    params![workspace_id, *archived as i64],
                )?;
            }
            Event::RunSettingsChanged { run_id, settings } => {
                let current: Option<String> = tx
                    .query_row(
                        "SELECT payload FROM runs WHERE id = ?1",
                        params![run_id.0],
                        |row| row.get(0),
                    )
                    .ok();
                if let Some(payload) = current {
                    let mut value: serde_json::Value = serde_json::from_str(&payload)?;
                    value["settings"] = serde_json::to_value(settings)?;
                    tx.execute(
                        "UPDATE runs SET payload = ?1 WHERE id = ?2",
                        params![value.to_string(), run_id.0],
                    )?;
                }
            }
            Event::RunPauseChanged {
                run_id,
                paused,
                at,
                by,
                ..
            } => {
                let current: Option<String> = tx
                    .query_row(
                        "SELECT payload FROM runs WHERE id = ?1",
                        params![run_id.0],
                        |row| row.get(0),
                    )
                    .ok();
                if let Some(payload) = current {
                    let mut value: serde_json::Value = serde_json::from_str(&payload)?;
                    if !*paused {
                        let since = value["paused_at"]
                            .as_str()
                            .and_then(|t| t.parse::<u64>().ok());
                        if let (Some(since), Ok(now)) = (since, at.parse::<u64>()) {
                            Self::shift_brief_timeouts(tx, &run_id.0, now.saturating_sub(since))?;
                        }
                    }
                    value["paused"] = serde_json::json!(paused);
                    if *paused {
                        value["paused_at"] = serde_json::json!(at);
                        value["paused_by"] = serde_json::json!(by);
                    } else if let Some(run) = value.as_object_mut() {
                        run.remove("paused_at");
                        run.remove("paused_by");
                    }
                    // Who resumed it last, until the next pause.
                    if let Some(run) = value.as_object_mut() {
                        let ownership = run
                            .entry("ownership")
                            .or_insert_with(|| serde_json::json!({}));
                        if let Some(ownership) = ownership.as_object_mut() {
                            if *paused {
                                ownership.remove("resumed_by");
                            } else {
                                ownership.insert("resumed_by".into(), serde_json::json!(by));
                            }
                        }
                        if run["ownership"].as_object().is_some_and(|o| o.is_empty()) {
                            run.remove("ownership");
                        }
                    }
                    tx.execute(
                        "UPDATE runs SET payload = ?1 WHERE id = ?2",
                        params![value.to_string(), run_id.0],
                    )?;
                }
            }
            Event::GlobalSettingsChanged { settings } => {
                tx.execute(
                    "INSERT INTO settings (key, payload) VALUES ('global', ?1)
                     ON CONFLICT(key) DO UPDATE SET payload = excluded.payload",
                    params![serde_json::to_string(settings)?],
                )?;
            }
            Event::WorkspaceSettingsChanged { settings } => {
                tx.execute(
                    "INSERT INTO settings (key, payload) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET payload = excluded.payload",
                    params![
                        format!("workspace:{}", settings.workspace_id),
                        serde_json::to_string(settings)?
                    ],
                )?;
            }
            Event::KnowledgeProposed { proposal } => {
                tx.execute(
                    "INSERT INTO knowledge_proposals (id, workspace_id, payload) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![
                        proposal.id.0,
                        proposal.workspace_id,
                        serde_json::to_string(proposal)?
                    ],
                )?;
            }
            Event::KnowledgeProposalResolved {
                proposal_id,
                status,
                by,
                at,
                note,
                ..
            } => {
                let current: Option<String> = tx
                    .query_row(
                        "SELECT payload FROM knowledge_proposals WHERE id = ?1",
                        params![proposal_id.0],
                        |row| row.get(0),
                    )
                    .optional()?;
                if let Some(payload) = current {
                    let mut proposal: sambl_wire::KnowledgeProposal =
                        serde_json::from_str(&payload)?;
                    proposal.status = *status;
                    proposal.resolved_by = Some(by.clone());
                    proposal.resolved_at = Some(at.clone());
                    proposal.resolution_note = note.clone();
                    tx.execute(
                        "UPDATE knowledge_proposals SET payload = ?2 WHERE id = ?1",
                        params![proposal_id.0, serde_json::to_string(&proposal)?],
                    )?;
                }
            }
            Event::KnowledgeEntryWritten { entry } => {
                tx.execute(
                    "INSERT INTO knowledge (id, workspace_id, payload) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![
                        entry.id.0,
                        entry.workspace_id,
                        serde_json::to_string(entry)?
                    ],
                )?;
            }
            Event::KnowledgeReviewOpened { review } => {
                Self::put_knowledge_review(tx, review)?;
            }
            Event::RoleCreated { role } | Event::RoleEdited { role } => {
                // The definition only: the state and last wake stay.
                let mut role = keep_awake_filled_one(role.clone());
                let current = Self::role_in(tx, &role.workspace_id, &role.id)?;
                role.state = current.as_ref().and_then(|current| current.state.clone());
                role.last_wake = current.and_then(|current| current.last_wake);
                tx.execute(
                    "INSERT INTO roles (workspace_id, id, payload) VALUES (?1, ?2, ?3)
                     ON CONFLICT(workspace_id, id) DO UPDATE SET payload = excluded.payload",
                    params![role.workspace_id, role.id, serde_json::to_string(&role)?],
                )?;
            }
            Event::RoleStateSaved {
                workspace_id,
                role_id,
                version,
                body,
                by,
                at,
                reverted_from,
            } => {
                let state = sambl_wire::RoleState {
                    version: *version,
                    body: body.clone(),
                    by: by.clone(),
                    at: at.clone(),
                    reverted_from: *reverted_from,
                };
                tx.execute(
                    "INSERT INTO role_states (workspace_id, role_id, version, payload)
                     VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(workspace_id, role_id, version) DO UPDATE SET payload = excluded.payload",
                    params![workspace_id, role_id, version, serde_json::to_string(&state)?],
                )?;
                if let Some(mut role) = Self::role_in(tx, workspace_id, role_id)? {
                    if role
                        .state
                        .as_ref()
                        .is_none_or(|current| current.version <= *version)
                    {
                        role.state = Some(state);
                        tx.execute(
                            "UPDATE roles SET payload = ?3 WHERE workspace_id = ?1 AND id = ?2",
                            params![workspace_id, role_id, serde_json::to_string(&role)?],
                        )?;
                    }
                }
            }
            Event::RoleWoke {
                workspace_id,
                role_id,
                wake,
            } => {
                if let Some(mut role) = Self::role_in(tx, workspace_id, role_id)? {
                    role.last_wake = Some(wake.clone());
                    tx.execute(
                        "UPDATE roles SET payload = ?3 WHERE workspace_id = ?1 AND id = ?2",
                        params![workspace_id, role_id, serde_json::to_string(&role)?],
                    )?;
                }
            }
            // The daemon reads these itself (`release_pushes`,
            // `release_records`,
            // `role_decisions_archived`, `decisions`).
            Event::ReleasePushed { .. }
            | Event::ReleaseRecorded { .. }
            | Event::ProdCommandRan { .. }
            | Event::RoleDecisionsArchived { .. }
            | Event::DecisionRecorded { .. } => {}
            Event::KnowledgeReviewed { review } => {
                Self::put_knowledge_review(tx, review)?;
                // Entries it left unreviewed need review since this plan.
                for item in review.items.iter().filter(|item| {
                    item.outcome == Some(sambl_wire::KnowledgeReviewOutcome::Unreviewed)
                }) {
                    let current: Option<String> = tx
                        .query_row(
                            "SELECT payload FROM knowledge WHERE id = ?1",
                            params![item.entry_id.0],
                            |row| row.get(0),
                        )
                        .optional()?;
                    let Some(payload) = current else {
                        continue;
                    };
                    let mut entry: sambl_wire::KnowledgeEntry = serde_json::from_str(&payload)?;
                    entry.needs_review = Some(sambl_wire::KnowledgeNeedsReview {
                        run_id: review.run_id.clone(),
                        plan_title: review.plan_title.clone(),
                        review_id: review.id.clone(),
                        since: review.closed_at.clone().unwrap_or_default(),
                    });
                    tx.execute(
                        "UPDATE knowledge SET payload = ?2 WHERE id = ?1",
                        params![item.entry_id.0, serde_json::to_string(&entry)?],
                    )?;
                }
            }
            Event::StageAdded {
                run_id,
                stage,
                after,
            } => {
                tx.execute(
                    "INSERT INTO stages (run_id, id, payload) VALUES (?1, ?2, ?3)
                     ON CONFLICT(run_id, id) DO UPDATE SET payload = excluded.payload",
                    params![run_id.0, stage.id.0, serde_json::to_string(stage)?],
                )?;
                let id = stage.id.0.clone();
                let after = after.as_ref().map(|a| a.0.clone());
                Self::update_pipeline(tx, run_id, |order| {
                    order.retain(|x| x != &id);
                    match after
                        .as_ref()
                        .and_then(|a| order.iter().position(|x| x == a))
                    {
                        Some(pos) => order.insert(pos + 1, id),
                        None => order.push(id),
                    }
                })?;
            }
            Event::StageAccepted {
                run_id, stage_id, ..
            } => {
                // Flip the projected row; order is unchanged.
                Self::patch_stage(tx, run_id, stage_id, event)?;
            }
            Event::MessageCreated { message } => {
                tx.execute(
                    "INSERT INTO messages (id, run_id, payload) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![
                        message.id,
                        message.run_id.0,
                        serde_json::to_string(message)?
                    ],
                )?;
            }
            Event::StageUpdated {
                run_id, stage_id, ..
            }
            | Event::StageEdited {
                run_id, stage_id, ..
            }
            | Event::StageRiskAccepted {
                run_id, stage_id, ..
            } => {
                // Patch the projected stage row if present; the event row
                // stays immutable in `events`.
                Self::patch_stage(tx, run_id, stage_id, event)?;
            }
            Event::StageRemoved {
                run_id, stage_id, ..
            } => {
                tx.execute(
                    "DELETE FROM stages WHERE run_id = ?1 AND id = ?2",
                    params![run_id.0, stage_id.0],
                )?;
                let id = stage_id.0.clone();
                Self::update_pipeline(tx, run_id, |order| order.retain(|x| x != &id))?;
            }
            Event::StageMoved {
                run_id,
                stage_id,
                to,
            } => {
                let id = stage_id.0.clone();
                let to = *to;
                Self::update_pipeline(tx, run_id, |order| {
                    order.retain(|x| x != &id);
                    order.insert(to.min(order.len()), id);
                })?;
            }
            Event::PlanReordered { run_id, order } => {
                let order: Vec<String> = order.iter().map(|s| s.0.clone()).collect();
                Self::update_pipeline(tx, run_id, |o| *o = order)?;
            }
            Event::AttentionUpserted { item } => {
                // A dismissed item stays dismissed over refreshes about the
                // same thing (`attention_dismiss_key`).
                let mut item = item.clone();
                if item.dismissed.is_none() {
                    if let Some(current) = Self::attention_item(tx, &item.id)? {
                        item.dismissed = current.dismissed.filter(|dismissed| {
                            dismissed.key == sambl_wire::attention_dismiss_key(&item)
                        });
                    }
                }
                tx.execute(
                    "INSERT INTO attention (id, payload) VALUES (?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![item.id, serde_json::to_string(&item)?],
                )?;
            }
            Event::AttentionCleared { id } => {
                tx.execute("DELETE FROM attention WHERE id = ?1", params![id])?;
            }
            Event::BriefCreated { brief } => {
                tx.execute(
                    "INSERT INTO briefs (id, run_id, status, payload) VALUES (?1, ?2, 'open', ?3)
                     ON CONFLICT(id) DO UPDATE SET status = 'open', payload = excluded.payload",
                    params![
                        brief.id,
                        brief.run_id.as_ref().map(|run| run.0.clone()),
                        serde_json::to_string(brief)?
                    ],
                )?;
            }
            Event::BriefAnswered {
                brief_id,
                answer,
                by,
                by_id,
                at,
            } => Self::patch_brief(tx, brief_id, |brief| {
                if brief.is_open() {
                    brief.status = sambl_wire::BriefStatus::Answered;
                    brief.answer = Some(answer.clone());
                    brief.answered_by = Some(*by);
                    brief.answered_by_id = by_id.clone();
                    brief.updated_at = at.clone();
                }
            })?,
            Event::BriefWithdrawn {
                brief_id,
                reason,
                at,
            } => Self::patch_brief(tx, brief_id, |brief| {
                if brief.is_open() {
                    brief.status = sambl_wire::BriefStatus::Withdrawn;
                    brief.reason = reason.clone();
                    brief.updated_at = at.clone();
                }
            })?,
            Event::BriefExpired {
                brief_id,
                reason,
                at,
            } => Self::patch_brief(tx, brief_id, |brief| {
                if brief.is_open() {
                    brief.status = sambl_wire::BriefStatus::Expired;
                    brief.reason = Some(reason.clone());
                    brief.updated_at = at.clone();
                }
            })?,
            Event::BriefEscalated {
                brief_id,
                by,
                note,
                at,
            } => Self::patch_brief(tx, brief_id, |brief| {
                brief.to = sambl_wire::BriefTarget::User;
                brief.escalated_at = Some(at.clone());
                brief.escalated_by = by.clone();
                brief.escalation_note = note.clone();
                brief.escalate_at = None;
                brief.updated_at = at.clone();
            })?,
            Event::BriefNeedsDesk {
                brief_id,
                needs_desk,
                at,
            } => Self::patch_brief(tx, brief_id, |brief| {
                if brief.is_open() {
                    brief.needs_desk = *needs_desk;
                    brief.updated_at = at.clone();
                }
            })?,
            Event::BriefDismissed {
                brief_id,
                by,
                by_id,
                at,
            } => {
                if Self::brief_exists(tx, brief_id)? {
                    Self::patch_brief(tx, brief_id, |brief| {
                        if brief.is_open() {
                            brief.status = sambl_wire::BriefStatus::Dismissed;
                            brief.dismissed_by = Some(*by);
                            brief.dismissed_by_id = by_id.clone();
                            brief.dismissed_at = Some(at.clone());
                            brief.updated_at = at.clone();
                        }
                    })?;
                } else if let Some(mut item) = Self::attention_item(tx, brief_id)? {
                    item.dismissed = Some(sambl_wire::AttentionDismissal {
                        by: *by,
                        by_id: by_id.clone(),
                        at: at.clone(),
                        key: sambl_wire::attention_dismiss_key(&item),
                    });
                    tx.execute(
                        "UPDATE attention SET payload = ?1 WHERE id = ?2",
                        params![serde_json::to_string(&item)?, brief_id],
                    )?;
                }
            }
            Event::BriefRestored { brief_id, at } => {
                if Self::brief_exists(tx, brief_id)? {
                    Self::patch_brief(tx, brief_id, |brief| {
                        if brief.status == sambl_wire::BriefStatus::Dismissed {
                            brief.status = sambl_wire::BriefStatus::Open;
                            brief.dismissed_by = None;
                            brief.dismissed_by_id = None;
                            brief.dismissed_at = None;
                            brief.delivered_at = None;
                            brief.delivered_via = None;
                            brief.updated_at = at.clone();
                        }
                    })?;
                } else if let Some(mut item) = Self::attention_item(tx, brief_id)? {
                    item.dismissed = None;
                    tx.execute(
                        "UPDATE attention SET payload = ?1 WHERE id = ?2",
                        params![serde_json::to_string(&item)?, brief_id],
                    )?;
                }
            }
            Event::BriefDelivered { brief_id, via, at } => {
                Self::patch_brief(tx, brief_id, |brief| {
                    brief.delivered_at = Some(at.clone());
                    brief.delivered_via = Some(*via);
                })?
            }
            Event::LeaseGranted { agent_id, path } => {
                tx.execute(
                    "INSERT INTO leases (path, agent_id) VALUES (?1, ?2)
                     ON CONFLICT(path) DO UPDATE SET agent_id = excluded.agent_id",
                    params![path, agent_id.0],
                )?;
            }
            Event::LeaseReleased { path, .. } => {
                tx.execute("DELETE FROM leases WHERE path = ?1", params![path])?;
            }
            Event::AgentSpawned { agent, pane } => {
                tx.execute(
                    "INSERT INTO agents (id, payload) VALUES (?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![agent.id.0, serde_json::to_string(agent)?],
                )?;
                tx.execute(
                    "INSERT INTO panes (id, payload) VALUES (?1, ?2)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![pane.id.0, serde_json::to_string(pane)?],
                )?;
            }
            Event::AgentExited { agent_id, .. } => {
                tx.execute("DELETE FROM agents WHERE id = ?1", params![agent_id.0])?;
            }
            Event::PaneClosed { pane_id } | Event::PaneReplaced { pane_id, .. } => {
                tx.execute("DELETE FROM panes WHERE id = ?1", params![pane_id.0])?;
            }
            Event::PaneSlept { pane_id, sleep } => {
                Self::patch_pane(tx, pane_id, |pane| pane.sleeping = Some(sleep.clone()))?;
            }
            Event::PaneWoken { pane_id, .. } => {
                Self::patch_pane(tx, pane_id, |pane| pane.sleeping = None)?;
            }
            Event::PaneWakeFailed {
                pane_id, reason, ..
            } => {
                Self::patch_pane(tx, pane_id, |pane| {
                    if let Some(sleep) = pane.sleeping.as_mut() {
                        sleep.cannot_resume = Some(reason.clone());
                    }
                })?;
            }
            Event::ClaudeTrustAccepted {
                pane_id,
                folder,
                at,
                ..
            } => {
                Self::patch_pane(tx, pane_id, |pane| {
                    pane.trust_accepted = Some(sambl_wire::PaneTrustAccepted {
                        folder: folder.clone(),
                        at: at.clone(),
                    });
                })?;
            }
            Event::PaneUsageLimitChanged { pane_id, limit } => {
                Self::patch_pane(tx, pane_id, |pane| pane.usage_limit = limit.clone())?;
            }
            Event::PaneAccountMoveChanged { pane_id, pending } => {
                Self::patch_pane(tx, pane_id, |pane| pane.account_move = pending.clone())?;
            }
            Event::PaneAccountMoved { pane_id, .. } => {
                Self::patch_pane(tx, pane_id, |pane| pane.account_move = None)?;
            }
            Event::MessageQueued {
                message_id,
                pane_id,
            } => {
                // Queued again after a failed write: not delivered after all.
                Self::patch_message(tx, message_id, |message| {
                    message.queued_for = Some(pane_id.clone());
                    message.delivered_at = None;
                })?;
            }
            Event::MessageDelivered { message_id, at, .. } => {
                Self::patch_message(tx, message_id, |message| {
                    message.delivered_at = Some(at.clone());
                })?;
            }
            Event::MessageDiscarded {
                message_id, reason, ..
            } => {
                Self::patch_message(tx, message_id, |message| {
                    message.queued_for = None;
                    if reason.is_some() {
                        message.undeliverable = reason.clone();
                    }
                })?;
            }
            Event::PaneResized {
                pane_id,
                cols,
                rows,
            } => {
                let current: Option<String> = tx
                    .query_row(
                        "SELECT payload FROM panes WHERE id = ?1",
                        params![pane_id.0],
                        |r| r.get(0),
                    )
                    .ok();
                if let Some(payload) = current {
                    let mut pane: sambl_wire::Pane = serde_json::from_str(&payload)?;
                    if let Some(restart) = pane.restart.as_mut() {
                        restart.cols = *cols;
                        restart.rows = *rows;
                        tx.execute(
                            "UPDATE panes SET payload = ?1 WHERE id = ?2",
                            params![serde_json::to_string(&pane)?, pane_id.0],
                        )?;
                    }
                }
            }
            Event::PaneToolsAllowed { pane_id, rules } => {
                let current: Option<String> = tx
                    .query_row(
                        "SELECT payload FROM panes WHERE id = ?1",
                        params![pane_id.0],
                        |r| r.get(0),
                    )
                    .ok();
                if let Some(payload) = current {
                    let mut pane: sambl_wire::Pane = serde_json::from_str(&payload)?;
                    if let Some(restart) = pane.restart.as_mut() {
                        for rule in rules {
                            if !restart.profile.allowed_tools.contains(rule) {
                                restart.profile.allowed_tools.push(rule.clone());
                            }
                        }
                        tx.execute(
                            "UPDATE panes SET payload = ?1 WHERE id = ?2",
                            params![serde_json::to_string(&pane)?, pane_id.0],
                        )?;
                    }
                }
            }
            Event::ArtifactAttached { artifact } => {
                tx.execute(
                    "INSERT INTO artifacts (id, run_id, payload) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![
                        artifact.id.0,
                        artifact.run_id.0,
                        serde_json::to_string(artifact)?
                    ],
                )?;
            }
            Event::AttemptCreated { attempt } => {
                tx.execute(
                    "INSERT INTO attempts (id, run_id, stage_id, payload) VALUES (?1, ?2, ?3, ?4)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![
                        attempt.id,
                        attempt.run_id.0,
                        attempt.stage_id.0,
                        serde_json::to_string(attempt)?
                    ],
                )?;
            }
            Event::AttemptStarted {
                attempt_id,
                agent_id,
                started_at,
                test_level,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["status"] = serde_json::json!("running");
                    v["agent_id"] = serde_json::to_value(agent_id)?;
                    v["started_at"] = serde_json::json!(started_at);
                    v["exit_reason"] = serde_json::Value::Null;
                    if let Some(test_level) = test_level {
                        v["test_level"] = serde_json::to_value(test_level)?;
                    }
                    Ok(())
                })?;
            }
            Event::AttemptTestLevelRaised {
                attempt_id,
                test_level,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["test_level"] = serde_json::to_value(test_level)?;
                    Ok(())
                })?;
            }
            Event::AttemptStartCommits {
                attempt_id,
                commits,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    let mut known: Vec<sambl_wire::AttemptStartCommit> =
                        serde_json::from_value(v["start_commits"].clone()).unwrap_or_default();
                    for commit in commits {
                        if !known.iter().any(|have| have.repo == commit.repo) {
                            known.push(commit.clone());
                        }
                    }
                    v["start_commits"] = serde_json::to_value(known)?;
                    Ok(())
                })?;
            }
            Event::AttemptKnowledgeBriefed {
                attempt_id,
                entries,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["briefed_knowledge"] = serde_json::to_value(entries)?;
                    Ok(())
                })?;
            }
            Event::AttemptBriefSections {
                attempt_id,
                sections,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["brief_sections"] = serde_json::to_value(sections)?;
                    Ok(())
                })?;
            }
            Event::CloudAttemptPushed { attempt_id, cloud } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["cloud"] = serde_json::to_value(cloud)?;
                    Ok(())
                })?;
            }
            Event::CloudAttemptStarting {
                attempt_id,
                at,
                claude_account,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    if v["cloud"].is_object() {
                        v["cloud"]["start_begun_at"] = serde_json::json!(at);
                        if let Some(account) = claude_account {
                            v["cloud"]["claude_account"] = serde_json::to_value(account)?;
                        }
                    }
                    Ok(())
                })?;
            }
            Event::CloudSaveChanged {
                attempt_id,
                asked_at,
                saved_at,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    if let Some(cloud) = v["cloud"].as_object_mut() {
                        for (field, value) in [("save_asked_at", asked_at), ("saved_at", saved_at)]
                        {
                            match value {
                                Some(at) => {
                                    cloud.insert(field.into(), serde_json::json!(at));
                                }
                                None => {
                                    cloud.remove(field);
                                }
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            Event::CloudSessionRestarting {
                attempt_id,
                claude_account,
                reason,
                at,
            } => {
                // Back to waiting for its next start, as `CloudStartReset`;
                // the status branch's applied commit stays (the next
                // session's events go on top).
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["status"] = serde_json::json!("created");
                    v["started_at"] = serde_json::Value::Null;
                    v["stalled_since"] = serde_json::Value::Null;
                    if let Some(cloud) = v["cloud"].as_object_mut() {
                        let field = |name: &str| cloud.get(name).cloned().filter(|v| !v.is_null());
                        let earlier = serde_json::json!({
                            "session": field("session"),
                            "url": field("url"),
                            "claude_account": field("claude_account"),
                            "status_commit": field("status_commit"),
                            "saved": field("saved_at").is_some(),
                            "reason": reason,
                            "ended_at": at,
                        });
                        let earlier: sambl_wire::CloudEarlierSession =
                            serde_json::from_value(earlier)?;
                        let mut list = cloud
                            .get("earlier_sessions")
                            .and_then(|list| list.as_array().cloned())
                            .unwrap_or_default();
                        list.push(serde_json::to_value(earlier)?);
                        cloud.insert("earlier_sessions".into(), serde_json::Value::Array(list));
                        cloud.insert(
                            "claude_account".into(),
                            serde_json::to_value(claude_account)?,
                        );
                        for field in [
                            "start_begun_at",
                            "started_at",
                            "session",
                            "url",
                            "status_note",
                            "start_held",
                            "start_output",
                            "wake_sent_at",
                            "save_asked_at",
                            "saved_at",
                        ] {
                            cloud.remove(field);
                        }
                    }
                    Ok(())
                })?;
            }
            Event::CloudAttemptStarted {
                attempt_id,
                session,
                url,
                branches: _,
                started_at,
                start_output,
            } => {
                // Running in the cloud: no agent, as for a local worker
                // the status is all a running attempt needs.
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["status"] = serde_json::json!("running");
                    v["started_at"] = serde_json::json!(started_at);
                    v["exit_reason"] = serde_json::Value::Null;
                    if let Some(cloud) = v["cloud"].as_object_mut() {
                        cloud.insert("started_at".into(), serde_json::json!(started_at));
                        cloud.insert("session".into(), serde_json::to_value(session)?);
                        cloud.insert("url".into(), serde_json::to_value(url)?);
                        match start_output {
                            Some(path) => {
                                cloud.insert("start_output".into(), serde_json::json!(path));
                            }
                            None => {
                                cloud.remove("start_output");
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            Event::CloudStartReset { attempt_id } => {
                // Back to waiting for its start, as before the first one.
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["status"] = serde_json::json!("created");
                    v["started_at"] = serde_json::Value::Null;
                    v["stalled_since"] = serde_json::Value::Null;
                    if let Some(cloud) = v["cloud"].as_object_mut() {
                        for field in [
                            "start_begun_at",
                            "started_at",
                            "session",
                            "url",
                            "status_at",
                            "status_note",
                            "start_held",
                            "wake_sent_at",
                        ] {
                            cloud.remove(field);
                        }
                    }
                    Ok(())
                })?;
            }
            Event::CloudStatusApplied {
                attempt_id,
                commit,
                session,
                note,
                at,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    if v["cloud"].is_object() {
                        v["cloud"]["status_commit"] = serde_json::json!(commit);
                        v["cloud"]["status_at"] = serde_json::json!(at);
                        if let Some(note) = note {
                            v["cloud"]["status_note"] = serde_json::json!(note);
                        }
                        if let Some(session) = session {
                            if v["cloud"]["session"].is_null() {
                                v["cloud"]["session"] = serde_json::json!(session);
                                v["cloud"]["url"] =
                                    serde_json::json!(format!("https://claude.ai/code/{session}"));
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            Event::CloudMessagesSent {
                message_ids, at, ..
            } => {
                for message_id in message_ids {
                    Self::patch_message(tx, message_id, |message| {
                        message.delivered_at = Some(at.clone());
                    })?;
                }
            }
            Event::CloudMessagesFailed {
                message_ids,
                reason,
                ..
            } => {
                for message_id in message_ids {
                    Self::patch_message(tx, message_id, |message| {
                        message.undeliverable = Some(reason.clone());
                    })?;
                }
            }
            Event::CloudStartHeld { attempt_id, reason } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    if let Some(cloud) = v["cloud"].as_object_mut() {
                        match reason {
                            Some(reason) => {
                                cloud.insert("start_held".into(), serde_json::json!(reason));
                            }
                            None => {
                                cloud.remove("start_held");
                                cloud.remove("start_begun_at");
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            Event::CloudWakeSent { attempt_id, at } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    if let Some(cloud) = v["cloud"].as_object_mut() {
                        match at {
                            Some(at) => {
                                cloud.insert("wake_sent_at".into(), serde_json::json!(at));
                            }
                            None => {
                                cloud.remove("wake_sent_at");
                            }
                        }
                    }
                    Ok(())
                })?;
            }
            Event::CloudStrayBranch {
                attempt_id,
                repo,
                branch,
                ..
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    if !v["cloud"].is_object() {
                        return Ok(());
                    }
                    let cloud = &mut v["cloud"];
                    let at = cloud["repos"].as_array().and_then(|repos| {
                        repos
                            .iter()
                            .position(|entry| entry["repo"].as_str() == Some(repo.as_str()))
                    });
                    let list = match at {
                        Some(at) => &mut cloud["repos"][at]["stray_branches"],
                        None => &mut cloud["stray_branches"],
                    };
                    if !list.is_array() {
                        *list = serde_json::json!([]);
                    }
                    if let Some(list) = list.as_array_mut() {
                        if !list
                            .iter()
                            .any(|seen| seen.as_str() == Some(branch.as_str()))
                        {
                            list.push(serde_json::json!(branch));
                        }
                    }
                    Ok(())
                })?;
            }
            Event::CloudReposChanged { attempt_id, repos } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    if v["cloud"].is_object() {
                        v["cloud"]["repos"] = serde_json::to_value(repos)?;
                    }
                    Ok(())
                })?;
            }
            Event::CloudIntakeChanged { attempt_id, intake } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    if v["cloud"].is_object() {
                        v["cloud"]["intake"] = serde_json::to_value(intake)?;
                    }
                    Ok(())
                })?;
            }
            Event::AttemptHeartbeat {
                attempt_id,
                heartbeat_at,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["heartbeat_at"] = serde_json::json!(heartbeat_at);
                    Ok(())
                })?;
            }
            Event::AttemptStallChanged {
                attempt_id,
                stalled_since,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["stalled_since"] = serde_json::to_value(stalled_since)?;
                    Ok(())
                })?;
                if stalled_since.is_none() {
                    Self::clear_stall(tx, attempt_id)?;
                }
            }
            Event::AttemptFinished {
                attempt_id,
                status,
                finished_at,
                exit_reason,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["status"] = serde_json::to_value(status)?;
                    v["finished_at"] = serde_json::json!(finished_at);
                    v["exit_reason"] = serde_json::to_value(exit_reason)?;
                    v["stalled_since"] = serde_json::Value::Null;
                    Ok(())
                })?;
                if !matches!(
                    status,
                    sambl_wire::AttemptStatus::Created | sambl_wire::AttemptStatus::Running
                ) {
                    Self::clear_question(tx, attempt_id)?;
                }
            }
            Event::AttemptHandoverSet {
                attempt_id,
                handover,
                ..
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["handover"] = serde_json::to_value(handover)?;
                    Ok(())
                })?;
            }
            Event::AttemptCancelled {
                attempt_id,
                finished_at,
                reason,
                worktree,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["status"] = serde_json::json!("cancelled");
                    v["finished_at"] = serde_json::json!(finished_at);
                    v["exit_reason"] = serde_json::json!(reason);
                    // A stopped attempt is not stalled any more.
                    v["stalled_since"] = serde_json::Value::Null;
                    if let Some(worktree) = worktree {
                        v["worktree"] = serde_json::to_value(worktree)?;
                    }
                    Ok(())
                })?;
                Self::clear_question(tx, attempt_id)?;
            }
            Event::AttemptCheckoutPrepared {
                attempt_id,
                worktree,
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    v["worktree"] = serde_json::to_value(worktree)?;
                    Ok(())
                })?;
            }
            Event::AttemptCheckoutResidue {
                attempt_id,
                pending,
                ..
            } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    if let Some(worktree) = v.get_mut("worktree").and_then(|w| w.as_object_mut()) {
                        if *pending {
                            worktree.insert("pending_removal".into(), serde_json::json!(true));
                        } else {
                            worktree.remove("pending_removal");
                        }
                    }
                    Ok(())
                })?;
            }
            Event::AttemptSetupUpdated { attempt_id, setup } => {
                Self::patch_attempt(tx, attempt_id, |v| {
                    let record = serde_json::to_value(setup)?;
                    let mut list = match v.get("setup") {
                        Some(serde_json::Value::Array(list)) => list.clone(),
                        _ => Vec::new(),
                    };
                    match list
                        .iter_mut()
                        .find(|known| known["repo"] == record["repo"])
                    {
                        Some(known) => *known = record,
                        None => list.push(record),
                    }
                    v["setup"] = serde_json::Value::Array(list);
                    Ok(())
                })?;
            }
            Event::RunBaseBranchSet {
                run_id,
                repo,
                base_branch,
            } => {
                Self::patch_run(tx, run_id, |run| {
                    run.base_branches.retain(|base| base.repo != *repo);
                    run.base_branches.push(sambl_wire::RepoBase {
                        repo: repo.clone(),
                        base_branch: base_branch.clone(),
                        create_local: false,
                    });
                })?;
            }
            Event::RunReposDiscovered { run_id, repos } => {
                Self::patch_run(tx, run_id, |run| {
                    run.workspace_repos = Some(repos.clone());
                })?;
            }
            Event::PlanBranchCreated { run_id, branch } => {
                Self::patch_run(tx, run_id, |run| {
                    run.branches.retain(|other| other.repo != branch.repo);
                    run.branches.push(branch.clone());
                })?;
            }
            Event::RunLanded {
                run_id,
                repo,
                from,
                to,
                at,
                overrides,
                ..
            } => {
                Self::patch_run(tx, run_id, |run| {
                    if let Some(branch) = run.branches.iter_mut().find(|b| b.repo == *repo) {
                        branch.landed = Some(sambl_wire::PlanLanding {
                            from: from.clone(),
                            to: to.clone(),
                            at: at.clone(),
                            overrides: overrides.clone(),
                        });
                    }
                })?;
            }
            // Audit record only; the attention item carries the conflict.
            Event::RunLandFailed { .. } => {}
            // The daemon replays these itself (`events_with_kind_prefix`):
            // device tokens and the audit stay out of the snapshot.
            Event::RemoteSettingsChanged { .. }
            | Event::RemoteDevicePaired { .. }
            | Event::RemoteDeviceChanged { .. }
            | Event::RemoteDeviceRevoked { .. }
            | Event::RemoteWrite { .. } => {}
            Event::PlanBranchDeleted {
                run_id,
                repo,
                plan_branch,
                ..
            } => {
                Self::patch_run(tx, run_id, |run| {
                    run.branches
                        .retain(|plan| plan.repo != *repo || plan.plan_branch != *plan_branch);
                })?;
            }
            Event::SessionLanded { run_id, .. } => {
                Self::patch_run(tx, run_id, |run| {
                    if let Some(session) = run.session.as_mut() {
                        session.state = sambl_wire::SessionState::Landed;
                    }
                })?;
            }
            Event::SessionDiscarded { run_id, .. } => {
                Self::patch_run(tx, run_id, |run| {
                    if let Some(session) = run.session.as_mut() {
                        session.state = sambl_wire::SessionState::Discarded;
                    }
                })?;
            }
            Event::SessionPromoted {
                run_id,
                title,
                orchestrator_pane,
                pane_title,
                ..
            } => {
                Self::patch_run(tx, run_id, |run| {
                    run.kind = sambl_wire::RunKind::Plan;
                    run.title = title.clone();
                    if let Some(session) = run.session.as_mut() {
                        session.state = sambl_wire::SessionState::Promoted;
                    }
                })?;
                if let (Some(pane_id), Some(pane_title)) = (orchestrator_pane, pane_title) {
                    let current: Option<String> = tx
                        .query_row(
                            "SELECT payload FROM panes WHERE id = ?1",
                            params![pane_id.0],
                            |r| r.get(0),
                        )
                        .ok();
                    if let Some(payload) = current {
                        let mut pane: sambl_wire::Pane = serde_json::from_str(&payload)?;
                        pane.title = pane_title.clone();
                        tx.execute(
                            "UPDATE panes SET payload = ?1 WHERE id = ?2",
                            params![serde_json::to_string(&pane)?, pane_id.0],
                        )?;
                    }
                }
            }
            Event::CheckStarted { check } => {
                tx.execute(
                    "INSERT INTO checks (id, run_id, payload) VALUES (?1, ?2, ?3)
                     ON CONFLICT(id) DO UPDATE SET payload = excluded.payload",
                    params![check.id, check.run_id.0, serde_json::to_string(check)?],
                )?;
            }
            Event::CheckFinished { finish } => {
                let current: Option<String> = tx
                    .query_row(
                        "SELECT payload FROM checks WHERE id = ?1",
                        params![finish.check_id],
                        |r| r.get(0),
                    )
                    .optional()?;
                if let Some(payload) = current {
                    let mut check: sambl_wire::Check = serde_json::from_str(&payload)?;
                    check.finish(finish);
                    tx.execute(
                        "UPDATE checks SET payload = ?1 WHERE id = ?2",
                        params![serde_json::to_string(&check)?, finish.check_id],
                    )?;
                }
            }
        }
        Ok(())
    }

    fn patch_pane(
        tx: &rusqlite::Transaction,
        pane_id: &sambl_wire::PaneId,
        patch: impl FnOnce(&mut sambl_wire::Pane),
    ) -> Result<(), JournalError> {
        let current: Option<String> = tx
            .query_row(
                "SELECT payload FROM panes WHERE id = ?1",
                params![pane_id.0],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(payload) = current {
            let mut pane: sambl_wire::Pane = serde_json::from_str(&payload)?;
            patch(&mut pane);
            tx.execute(
                "UPDATE panes SET payload = ?1 WHERE id = ?2",
                params![serde_json::to_string(&pane)?, pane_id.0],
            )?;
        }
        Ok(())
    }

    fn patch_message(
        tx: &rusqlite::Transaction,
        message_id: &str,
        patch: impl FnOnce(&mut sambl_wire::OrchestrationMessage),
    ) -> Result<(), JournalError> {
        let current: Option<String> = tx
            .query_row(
                "SELECT payload FROM messages WHERE id = ?1",
                params![message_id],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(payload) = current {
            let mut message: sambl_wire::OrchestrationMessage = serde_json::from_str(&payload)?;
            patch(&mut message);
            tx.execute(
                "UPDATE messages SET payload = ?1 WHERE id = ?2",
                params![serde_json::to_string(&message)?, message_id],
            )?;
        }
        Ok(())
    }

    fn patch_run(
        tx: &rusqlite::Transaction,
        run_id: &sambl_wire::RunId,
        patch: impl FnOnce(&mut sambl_wire::Run),
    ) -> Result<(), JournalError> {
        let current: Option<String> = tx
            .query_row(
                "SELECT payload FROM runs WHERE id = ?1",
                params![run_id.0],
                |row| row.get(0),
            )
            .ok();
        if let Some(payload) = current {
            let mut run: sambl_wire::Run = serde_json::from_str(&payload)?;
            patch(&mut run);
            tx.execute(
                "UPDATE runs SET payload = ?1 WHERE id = ?2",
                params![serde_json::to_string(&run)?, run_id.0],
            )?;
        }
        Ok(())
    }
}

/// Whether a payload's top-level `status` is one of `statuses`, reading only
/// that field (the rest is skipped unparsed).
fn status_in(payload: &str, statuses: &[&str]) -> bool {
    #[derive(serde::Deserialize)]
    struct Status<'a> {
        #[serde(borrow)]
        status: std::borrow::Cow<'a, str>,
    }
    serde_json::from_str::<Status>(payload).is_ok_and(|row| statuses.contains(&row.status.as_ref()))
}

/// Whether a message stays in every recent snapshot: the question of a live
/// attempt, or queued for a pane and not delivered. Reads only those fields.
fn pinned_message(payload: &str, live_attempts: &std::collections::HashSet<&str>) -> bool {
    #[derive(serde::Deserialize)]
    struct Flags<'a> {
        #[serde(borrow)]
        message_type: std::borrow::Cow<'a, str>,
        #[serde(default, borrow)]
        attempt_id: Option<std::borrow::Cow<'a, str>>,
        #[serde(default)]
        queued_for: Option<serde::de::IgnoredAny>,
        #[serde(default)]
        delivered_at: Option<serde::de::IgnoredAny>,
    }
    serde_json::from_str::<Flags>(payload).is_ok_and(|flags| {
        (flags.message_type == "question"
            && flags
                .attempt_id
                .as_deref()
                .is_some_and(|id| live_attempts.contains(id)))
            || (flags.queued_for.is_some() && flags.delivered_at.is_none())
    })
}

/// Whether a message row is an agent reply ([`sambl_wire::AGENT_REPLY_MESSAGE`]).
/// Payloads are compact `serde_json` (`MessageCreated`, `patch_message`),
/// and a quote inside a string value is escaped, so the field reads as is.
fn reply_message(payload: &str) -> bool {
    payload.contains(r#""message_type":"agent_reply""#)
}

/// Decode every payload, failing on the first that does not decode.
fn decode_all<T: serde::de::DeserializeOwned>(rows: Vec<String>) -> Result<Vec<T>, JournalError> {
    rows.iter()
        .map(|payload| Ok(serde_json::from_str(payload)?))
        .collect()
}

fn event_kind(event: &Event) -> &'static str {
    match event {
        Event::RunCreated { .. } => "run-created",
        Event::RunArchived { .. } => "run-archived",
        Event::RunRetitled { .. } => "run-retitled",
        Event::RunParentSet { .. } => "run-parent-set",
        Event::RunWaitsSet { .. } => "run-waits-set",
        Event::RunOwnerSet { .. } => "run-owner-set",
        Event::RunWaitReleased { .. } => "run-wait-released",
        Event::WorkspaceArchived { .. } => "workspace-archived",
        Event::RunSettingsChanged { .. } => "run-settings-changed",
        Event::RunNotesChanged { .. } => "run-notes-changed",
        Event::RunUserContact { .. } => "run-user-contact",
        Event::RunKept { .. } => "run-kept",
        Event::RunSliderSuggested { .. } => "run-slider-suggested",
        Event::RunSliderSuggestionClosed { .. } => "run-slider-suggestion-closed",
        Event::GlobalSettingsChanged { .. } => "global-settings-changed",
        Event::WorkspaceSettingsChanged { .. } => "workspace-settings-changed",
        Event::KnowledgeProposed { .. } => "knowledge-proposed",
        Event::KnowledgeProposalResolved { .. } => "knowledge-proposal-resolved",
        Event::KnowledgeEntryWritten { .. } => "knowledge-entry-written",
        Event::KnowledgeReviewOpened { .. } => "knowledge-review-opened",
        Event::KnowledgeReviewed { .. } => "knowledge-reviewed",
        Event::RoleCreated { .. } => "role-created",
        Event::RoleEdited { .. } => "role-edited",
        Event::RoleStateSaved { .. } => "role-state-saved",
        Event::RoleWoke { .. } => "role-woke",
        Event::RoleDecisionsArchived { .. } => "role-decisions-archived",
        Event::ReleasePushed { .. } => "release-pushed",
        Event::ReleaseRecorded { .. } => "release-recorded",
        Event::ProdCommandRan { .. } => "prod-command-ran",
        Event::DecisionRecorded { .. } => "decision-recorded",
        Event::RunPauseChanged { .. } => "run-pause-changed",
        Event::StageAdded { .. } => "stage-added",
        Event::StageRemoved { .. } => "stage-removed",
        Event::StageMoved { .. } => "stage-moved",
        Event::StageUpdated { .. } => "stage-updated",
        Event::PlanReordered { .. } => "plan-reordered",
        Event::StageEdited { .. } => "stage-edited",
        Event::StageAccepted { .. } => "stage-accepted",
        Event::AttentionUpserted { .. } => "attention-upserted",
        Event::AttentionCleared { .. } => "attention-cleared",
        Event::BriefCreated { .. } => "brief-created",
        Event::BriefAnswered { .. } => "brief-answered",
        Event::BriefWithdrawn { .. } => "brief-withdrawn",
        Event::BriefEscalated { .. } => "brief-escalated",
        Event::BriefNeedsDesk { .. } => "brief-needs-desk",
        Event::BriefExpired { .. } => "brief-expired",
        Event::BriefDelivered { .. } => "brief-delivered",
        Event::BriefDismissed { .. } => "brief-dismissed",
        Event::BriefRestored { .. } => "brief-restored",
        Event::LeaseGranted { .. } => "lease-granted",
        Event::LeaseReleased { .. } => "lease-released",
        Event::AgentSpawned { .. } => "agent-spawned",
        Event::AgentExited { .. } => "agent-exited",
        Event::PaneClosed { .. } => "pane-closed",
        Event::PaneReplaced { .. } => "pane-replaced",
        Event::PaneResized { .. } => "pane-resized",
        Event::PaneToolsAllowed { .. } => "pane-tools-allowed",
        Event::PaneSlept { .. } => "pane-slept",
        Event::PaneWoken { .. } => "pane-woken",
        Event::PaneWakeFailed { .. } => "pane-wake-failed",
        Event::ClaudeTrustAccepted { .. } => "claude-trust-accepted",
        Event::PaneUsageLimitChanged { .. } => "pane-usage-limit-changed",
        Event::PaneAccountMoveChanged { .. } => "pane-account-move-changed",
        Event::PaneAccountMoved { .. } => "pane-account-moved",
        Event::MessageQueued { .. } => "message-queued",
        Event::MessageDelivered { .. } => "message-delivered",
        Event::MessageDiscarded { .. } => "message-discarded",
        Event::AttemptCreated { .. } => "attempt-created",
        Event::AttemptStarted { .. } => "attempt-started",
        Event::AttemptHeartbeat { .. } => "attempt-heartbeat",
        Event::AttemptStartCommits { .. } => "attempt-start-commits",
        Event::AttemptKnowledgeBriefed { .. } => "attempt-knowledge-briefed",
        Event::AttemptBriefSections { .. } => "attempt-brief-sections",
        Event::CloudAttemptPushed { .. } => "cloud-attempt-pushed",
        Event::CloudAttemptStarting { .. } => "cloud-attempt-starting",
        Event::CloudAttemptStarted { .. } => "cloud-attempt-started",
        Event::CloudStatusApplied { .. } => "cloud-status-applied",
        Event::CloudMessagesSent { .. } => "cloud-messages-sent",
        Event::CloudMessagesFailed { .. } => "cloud-messages-failed",
        Event::CloudIntakeChanged { .. } => "cloud-intake-changed",
        Event::CloudStrayBranch { .. } => "cloud-stray-branch",
        Event::CloudReposChanged { .. } => "cloud-repos-changed",
        Event::CloudStartHeld { .. } => "cloud-start-held",
        Event::CloudStartReset { .. } => "cloud-start-reset",
        Event::CloudSaveChanged { .. } => "cloud-save-changed",
        Event::CloudSessionRestarting { .. } => "cloud-session-restarting",
        Event::CloudWakeSent { .. } => "cloud-wake-sent",
        Event::AttemptTestLevelRaised { .. } => "attempt-test-level-raised",
        Event::StageRiskAccepted { .. } => "stage-risk-accepted",
        Event::AttemptStallChanged { .. } => "attempt-stall-changed",
        Event::AttemptFinished { .. } => "attempt-finished",
        Event::AttemptHandoverSet { .. } => "attempt-handover-set",
        Event::AttemptCancelled { .. } => "attempt-cancelled",
        Event::AttemptCheckoutPrepared { .. } => "attempt-checkout-prepared",
        Event::AttemptSetupUpdated { .. } => "attempt-setup-updated",
        Event::AttemptCheckoutResidue { .. } => "attempt-checkout-residue",
        Event::RunBaseBranchSet { .. } => "run-base-branch-set",
        Event::RunReposDiscovered { .. } => "run-repos-discovered",
        Event::PlanBranchCreated { .. } => "plan-branch-created",
        Event::RunLanded { .. } => "run-landed",
        Event::RunLandFailed { .. } => "run-land-failed",
        Event::PlanBranchDeleted { .. } => "plan-branch-deleted",
        Event::ArtifactAttached { .. } => "artifact-attached",
        Event::MessageCreated { .. } => "message-created",
        Event::SessionCreated { .. } => "session-created",
        Event::SessionLanded { .. } => "session-landed",
        Event::SessionDiscarded { .. } => "session-discarded",
        Event::SessionPromoted { .. } => "session-promoted",
        Event::RemoteSettingsChanged { .. } => "remote-settings-changed",
        Event::RemoteDevicePaired { .. } => "remote-device-paired",
        Event::RemoteDeviceChanged { .. } => "remote-device-changed",
        Event::RemoteDeviceRevoked { .. } => "remote-device-revoked",
        Event::RemoteWrite { .. } => "remote-write",
        Event::CheckStarted { .. } => "check-started",
        Event::CheckFinished { .. } => "check-finished",
    }
}

#[cfg(test)]
mod compaction_tests;

#[cfg(test)]
mod roles_tests;

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_wire::*;

    /// Times the snapshot reads on a copy of a real journal:
    /// `SAMBL_JOURNAL_COPY=<copy.db> cargo test -p sambl-journal -- --ignored --nocapture snapshot_read_times`.
    #[test]
    #[ignore]
    fn snapshot_read_times() {
        let Ok(path) = std::env::var("SAMBL_JOURNAL_COPY") else {
            return;
        };
        let journal = Journal::open_reader(std::path::Path::new(&path)).unwrap();
        let time = |name: &str, read: &dyn Fn() -> Snapshot| {
            let runs = 5;
            let size = serde_json::to_string(&read()).unwrap().len();
            let started = std::time::Instant::now();
            for _ in 0..runs {
                drop(read());
            }
            println!(
                "{name}: {:?} per read, {size} bytes as JSON",
                started.elapsed() / runs
            );
        };
        time("snapshot", &|| journal.snapshot().unwrap());
        time("lean_snapshot", &|| journal.lean_snapshot().unwrap());
        time("knowledge_snapshot", &|| {
            journal.knowledge_snapshot().unwrap()
        });
        let run = journal.runs().unwrap().pop().unwrap();
        let started = std::time::Instant::now();
        let all = journal
            .messages()
            .unwrap()
            .into_iter()
            .filter(|m| m.run_id == run.id)
            .count();
        let full = started.elapsed();
        let started = std::time::Instant::now();
        let one = journal.messages_of_run(&run.id).unwrap().len();
        println!(
            "messages filtered: {full:?} ({all}); messages_of_run: {:?} ({one})",
            started.elapsed()
        );
    }

    fn run() -> Run {
        Run {
            id: RunId("r1".into()),
            title: "t".into(),
            status: RunStatus::Running,
            pipeline: Pipeline::default(),
            root: String::new(),
            archived: false,
            settings: PlanSettings::default(),
            paused: false,
            paused_at: None,
            paused_by: None,
            base_branches: Vec::new(),
            branches: Vec::new(),
            workspace_repos: None,
            parent: None,
            waits: Vec::new(),
            notes: String::new(),
            slider_suggestions: Vec::new(),
            forked_from: None,
            ownership: Default::default(),
            kind: RunKind::Plan,
            session: None,
            last_user_contact: None,
            contact_recorded: false,
            kept: false,
        }
    }

    #[test]
    fn session_lifecycle_projects_and_legacy_runs_rebuild_as_plans() {
        let mut j = Journal::open_in_memory().unwrap();
        // A run-created row written before runs had a kind.
        j.conn
            .execute(
                "INSERT INTO events (kind, payload) VALUES ('run-created', ?1)",
                params![
                    r#"{"kind":"run-created","run":{"id":"old","title":"t","status":"running","pipeline":{"stages":[]},"root":"C:/w"}}"#
                ],
            )
            .unwrap();
        let session = |id: &str| Run {
            id: RunId(id.into()),
            kind: RunKind::Session,
            session: Some(SessionInfo {
                mode: SessionMode::Worktree,
                agent_cli: Some(AgentCli::Claude),
                cwd: "C:/wt".into(),
                state: SessionState::Open,
            }),
            ..run()
        };
        j.append(&Event::SessionCreated { run: session("s1") })
            .unwrap();
        j.append(&Event::SessionCreated { run: session("s2") })
            .unwrap();
        j.append(&Event::SessionLanded {
            run_id: RunId("s1".into()),
            branch: "sambl/session-1".into(),
            base_branch: "main".into(),
            at: "1".into(),
        })
        .unwrap();
        j.append(&Event::SessionDiscarded {
            run_id: RunId("s2".into()),
            at: "2".into(),
        })
        .unwrap();
        j.rebuild_projections().unwrap();
        let runs = j.runs().unwrap();
        let of = |id: &str| runs.iter().find(|run| run.id.0 == id).unwrap();
        assert_eq!(of("old").kind, RunKind::Plan);
        assert!(of("old").session.is_none());
        let state = |id: &str| of(id).session.as_ref().unwrap().state;
        assert_eq!(of("s1").kind, RunKind::Session);
        assert_eq!(state("s1"), SessionState::Landed);
        assert_eq!(state("s2"), SessionState::Discarded);
    }

    #[test]
    fn plan_notes_project_and_survive_a_rebuild() {
        let mut j = Journal::open_in_memory().unwrap();
        j.append(&Event::RunCreated { run: run() }).unwrap();
        // Older runs carry no notes and serialize without them.
        assert!(j.runs().unwrap()[0].notes.is_empty());
        let json = serde_json::to_value(&j.runs().unwrap()[0]).unwrap();
        assert!(json.get("notes").is_none());
        j.append(&Event::RunNotesChanged {
            run_id: run().id,
            notes: "Never touch the live :4499 daemon.".into(),
            at: "1700".into(),
            by: "user".into(),
        })
        .unwrap();
        for _ in 0..2 {
            assert_eq!(
                j.runs().unwrap()[0].notes,
                "Never touch the live :4499 daemon."
            );
            j.rebuild_projections().unwrap();
        }
    }

    #[test]
    fn slider_suggestions_replace_per_slider_close_and_survive_a_rebuild() {
        let mut j = Journal::open_in_memory().unwrap();
        j.append(&Event::RunCreated { run: run() }).unwrap();
        // Older runs carry none and serialize without them.
        assert!(j.runs().unwrap()[0].slider_suggestions.is_empty());
        let json = serde_json::to_value(&j.runs().unwrap()[0]).unwrap();
        assert!(json.get("slider_suggestions").is_none());
        let suggest = |j: &mut Journal, slider, to: &str| {
            j.append(&Event::RunSliderSuggested {
                run_id: run().id,
                suggestion: SliderSuggestion {
                    slider,
                    to: to.into(),
                    reason: format!("move to {to}"),
                    created_at: "1700".into(),
                    by: "agent-1".into(),
                },
            })
            .unwrap();
        };
        suggest(&mut j, PlanSlider::Testing, "careful");
        suggest(&mut j, PlanSlider::Parallel, "2");
        suggest(&mut j, PlanSlider::Testing, "release");
        let open = |j: &Journal| {
            j.runs().unwrap()[0]
                .slider_suggestions
                .iter()
                .map(|open| (open.slider, open.to.clone()))
                .collect::<Vec<_>>()
        };
        for _ in 0..2 {
            assert_eq!(
                open(&j),
                [
                    (PlanSlider::Parallel, "2".to_string()),
                    (PlanSlider::Testing, "release".to_string())
                ]
            );
            j.rebuild_projections().unwrap();
        }
        j.append(&Event::RunSliderSuggestionClosed {
            run_id: run().id,
            slider: PlanSlider::Testing,
            applied: false,
            at: "1800".into(),
            by: "user".into(),
        })
        .unwrap();
        j.rebuild_projections().unwrap();
        assert_eq!(open(&j), [(PlanSlider::Parallel, "2".to_string())]);
    }

    #[test]
    fn promoted_session_projects_as_a_plan_with_its_orchestrator_pane() {
        let mut j = Journal::open_in_memory().unwrap();
        let run_id = RunId("session-1".into());
        j.append(&Event::SessionCreated {
            run: Run {
                id: run_id.clone(),
                title: "claude session".into(),
                kind: RunKind::Session,
                session: Some(SessionInfo {
                    mode: SessionMode::Worktree,
                    agent_cli: Some(AgentCli::Claude),
                    cwd: "C:/wt".into(),
                    state: SessionState::Open,
                }),
                ..run()
            },
        })
        .unwrap();
        let pane_id = PaneId("pane-session-1".into());
        j.append(&Event::AgentSpawned {
            agent: Agent {
                id: AgentId("agent-1".into()),
                profile: "claude".into(),
                run_id: run_id.clone(),
                pane_id: pane_id.clone(),
            },
            pane: Pane {
                sleeping: None,
                trust_accepted: None,
                usage_limit: None,
                id: pane_id.clone(),
                run_id: run_id.clone(),
                title: "claude".into(),
                restart: None,
                account_move: None,
            },
        })
        .unwrap();
        j.append(&Event::SessionPromoted {
            run_id: run_id.clone(),
            title: "Checkout rework".into(),
            orchestrator_pane: Some(pane_id.clone()),
            pane_title: Some("orchestrator · claude".into()),
            commit: Some("abc".into()),
            at: "3".into(),
        })
        .unwrap();
        for rebuilt in [false, true] {
            if rebuilt {
                j.rebuild_projections().unwrap();
            }
            let promoted = j
                .runs()
                .unwrap()
                .into_iter()
                .find(|r| r.id == run_id)
                .unwrap();
            assert_eq!(promoted.kind, RunKind::Plan);
            assert!(!promoted.is_session() && promoted.open_session().is_none());
            assert_eq!(promoted.title, "Checkout rework");
            let session = promoted.session.unwrap();
            assert_eq!(session.state, SessionState::Promoted);
            assert_eq!(session.cwd, "C:/wt");
            let pane = j
                .panes()
                .unwrap()
                .into_iter()
                .find(|p| p.id == pane_id)
                .unwrap();
            assert_eq!(pane.title, "orchestrator · claude");
            assert_eq!(j.agents().unwrap().len(), 1, "the agent keeps running");
        }
    }

    #[test]
    fn pane_sleep_and_message_delivery_project_and_rebuild() {
        let mut j = Journal::open_in_memory().unwrap();
        j.append(&Event::RunCreated { run: run() }).unwrap();
        let pane_id = PaneId("pane-orch".into());
        let spawned = |agent: &str| Event::AgentSpawned {
            agent: Agent {
                id: AgentId(agent.into()),
                profile: "orchestrator".into(),
                run_id: RunId("run-1".into()),
                pane_id: pane_id.clone(),
            },
            pane: Pane {
                id: pane_id.clone(),
                run_id: RunId("run-1".into()),
                title: "orchestrator · claude".into(),
                restart: None,
                sleeping: None,
                trust_accepted: None,
                usage_limit: None,
                account_move: None,
            },
        };
        j.append(&spawned("agent-1")).unwrap();
        j.append(&Event::AgentExited {
            agent_id: AgentId("agent-1".into()),
            code: 0,
        })
        .unwrap();
        j.append(&Event::PaneSlept {
            pane_id: pane_id.clone(),
            sleep: PaneSleep {
                reason: SleepReason::Archived,
                at: "10".into(),
                screen: "last line".into(),
                cannot_resume: None,
            },
        })
        .unwrap();
        j.append(&Event::MessageCreated {
            message: OrchestrationMessage {
                id: "message-1".into(),
                run_id: RunId("run-1".into()),
                from: "agent-w".into(),
                to: "orchestrator".into(),
                message_type: "worker_done".into(),
                subject: "done".into(),
                body: "done".into(),
                stage_id: None,
                attempt_id: None,
                created_at: "11".into(),
                attention_id: None,
                queued_for: None,
                delivered_at: None,
                undeliverable: None,
                route: None,
            },
        })
        .unwrap();
        j.append(&Event::MessageQueued {
            message_id: "message-1".into(),
            pane_id: pane_id.clone(),
        })
        .unwrap();
        j.append(&Event::PaneWakeFailed {
            pane_id: pane_id.clone(),
            reason: "no transcript".into(),
            at: "12".into(),
        })
        .unwrap();
        for rebuilt in [false, true] {
            if rebuilt {
                j.rebuild_projections().unwrap();
            }
            let pane = j.panes().unwrap().pop().unwrap();
            let sleep = pane.sleeping.expect("pane sleeps");
            assert_eq!(sleep.reason, SleepReason::Archived);
            assert_eq!(sleep.screen, "last line");
            assert_eq!(sleep.cannot_resume.as_deref(), Some("no transcript"));
            assert!(j.agents().unwrap().is_empty());
            let message = j.messages().unwrap().pop().unwrap();
            assert_eq!(message.queued_for.as_ref(), Some(&pane_id));
            assert!(message.delivered_at.is_none());
        }
        // Relaunched into the same pane with a new ID: the old ID still
        // finds the pane.
        j.append(&spawned("agent-2")).unwrap();
        j.append(&Event::PaneWoken {
            pane_id: pane_id.clone(),
            at: "13".into(),
            fresh: false,
        })
        .unwrap();
        j.append(&Event::MessageDelivered {
            message_id: "message-1".into(),
            pane_id: pane_id.clone(),
            agent_id: AgentId("agent-2".into()),
            at: "14".into(),
        })
        .unwrap();
        for rebuilt in [false, true] {
            if rebuilt {
                j.rebuild_projections().unwrap();
            }
            assert!(j.panes().unwrap()[0].sleeping.is_none());
            assert_eq!(j.messages().unwrap()[0].delivered_at.as_deref(), Some("14"));
            assert_eq!(
                j.agent_pane(&AgentId("agent-1".into())).unwrap(),
                Some(pane_id.clone())
            );
            assert_eq!(j.agent_pane(&AgentId("agent-9".into())).unwrap(), None);
        }
        // Delivery is journaled before the write; a failed write queues the
        // message again, undelivered.
        j.append(&Event::MessageQueued {
            message_id: "message-1".into(),
            pane_id: pane_id.clone(),
        })
        .unwrap();
        for rebuilt in [false, true] {
            if rebuilt {
                j.rebuild_projections().unwrap();
            }
            let message = j.messages().unwrap().pop().unwrap();
            assert_eq!(message.queued_for.as_ref(), Some(&pane_id));
            assert!(message.delivered_at.is_none());
        }
        // Its recipient finished: archived with the reason, no longer queued.
        j.append(&Event::MessageDiscarded {
            message_id: "message-1".into(),
            pane_id: pane_id.clone(),
            at: "15".into(),
            reason: Some("recipient finished".into()),
        })
        .unwrap();
        for rebuilt in [false, true] {
            if rebuilt {
                j.rebuild_projections().unwrap();
            }
            let message = j.messages().unwrap().pop().unwrap();
            assert!(message.queued_for.is_none());
            assert_eq!(message.undeliverable.as_deref(), Some("recipient finished"));
        }
    }

    #[test]
    fn append_all_commits_every_event_or_none() {
        let mut j = Journal::open_in_memory().unwrap();
        let seqs = j
            .append_all(&[
                Event::RunCreated { run: run() },
                Event::AttemptCreated {
                    attempt: attempt_of("a1"),
                },
            ])
            .unwrap();
        assert_eq!(seqs.len(), 2);
        assert!(seqs[1] > seqs[0]);
        assert_eq!(j.attempts().unwrap().len(), 1);
        // A batch whose last write fails leaves nothing of the batch behind:
        // the crash-in-the-middle case of a multi-step transition.
        j.conn
            .execute_batch(
                "CREATE TRIGGER fail_second BEFORE INSERT ON events
                 WHEN (SELECT COUNT(*) FROM events) >= 3
                 BEGIN SELECT RAISE(ABORT, 'simulated crash'); END;",
            )
            .unwrap();
        let before = j.latest_seq().unwrap();
        assert!(j
            .append_all(&[
                Event::AttemptCreated {
                    attempt: attempt_of("a2"),
                },
                Event::AttemptCreated {
                    attempt: attempt_of("a3"),
                },
            ])
            .is_err());
        assert_eq!(j.latest_seq().unwrap(), before);
        assert_eq!(j.attempts().unwrap().len(), 1, "no half-applied batch");
    }

    #[test]
    fn a_bad_projection_row_is_skipped_and_reported() {
        let mut j = Journal::open_in_memory().unwrap();
        j.append(&Event::RunCreated { run: run() }).unwrap();
        j.append(&Event::AttemptCreated {
            attempt: attempt_of("a1"),
        })
        .unwrap();
        j.conn
            .execute(
                "INSERT INTO attempts (id, run_id, stage_id, payload) VALUES ('bad', 'r1', 's1', '{not json')",
                [],
            )
            .unwrap();
        let attempts = j.attempts().unwrap();
        assert_eq!(attempts.len(), 1, "the good row is still read");
        assert_eq!(j.attempts_of_run(&RunId("r1".into())).unwrap().len(), 1);
        let skipped = j.take_skipped_rows();
        assert_eq!(skipped.len(), 1, "{skipped:?}");
        assert!(skipped[0].starts_with("attempts: "), "{skipped:?}");
        assert!(j.take_skipped_rows().is_empty());
        assert_eq!(
            j.active_attempts().unwrap().len(),
            1,
            "the bad row has no status"
        );
    }

    #[test]
    fn open_briefs_active_attempts_and_running_checks_read_through_an_index() {
        let j = Journal::open_in_memory().unwrap();
        let plan = |sql: &str| -> String {
            let mut stmt = j
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let rows = stmt.query_map([], |row| row.get::<_, String>(3)).unwrap();
            rows.map(Result::unwrap).collect::<Vec<_>>().join("; ")
        };
        let briefs = plan("SELECT payload FROM briefs WHERE status = 'open' ORDER BY rowid ASC");
        assert!(briefs.contains("INDEX briefs_status"), "{briefs}");
        let attempts = plan(
            "SELECT payload FROM attempts
             WHERE CASE WHEN json_valid(payload) THEN json_extract(payload, '$.status') END
                   IN ('created', 'running')
             ORDER BY rowid ASC",
        );
        assert!(attempts.contains("INDEX attempts_status"), "{attempts}");
        let checks = plan(
            "SELECT payload FROM checks
             WHERE CASE WHEN json_valid(payload) THEN json_extract(payload, '$.status') END
                   = 'running'
             ORDER BY rowid",
        );
        assert!(checks.contains("INDEX checks_status"), "{checks}");
        let kinds =
            plan("SELECT seq, payload FROM events WHERE kind = 'brief-created' AND seq > 7");
        assert!(
            kinds.contains("INDEX events_kind (kind=? AND rowid>?)"),
            "{kinds}"
        );
    }

    #[test]
    fn events_of_kinds_after_reads_only_those_kinds_after_the_seq() {
        let mut j = Journal::open_in_memory().unwrap();
        let created = j.append(&Event::RunCreated { run: run() }).unwrap();
        let updated = j
            .append(&Event::RunRetitled {
                run_id: RunId("r1".into()),
                title: "again".into(),
            })
            .unwrap();
        let seqs = |after: u64, kinds: &[&str]| -> Vec<u64> {
            j.events_of_kinds_after(after, kinds)
                .unwrap()
                .into_iter()
                .map(|event| event.seq)
                .collect()
        };
        assert_eq!(
            seqs(0, &["run-retitled", "run-created"]),
            [created, updated]
        );
        assert_eq!(seqs(created, &["run-created", "run-retitled"]), [updated]);
        assert!(seqs(updated, &["run-created", "run-retitled"]).is_empty());
        assert!(seqs(0, &["brief-created"]).is_empty());
    }

    #[test]
    fn a_reader_never_migrates_and_waits_for_the_writer() {
        let dir = sambl_natives::scratch::TempGuard::unique("journal-reader");
        let path = dir.join("old.db");
        {
            let mut j = Journal::open(&path).unwrap();
            j.append(&Event::RunCreated { run: run() }).unwrap();
            j.conn
                .execute_batch("UPDATE journal_meta SET value = '3' WHERE key = 'schema_version';")
                .unwrap();
        }
        let reader = Journal::open_without_migration(&path).unwrap();
        assert_eq!(reader.schema_version().unwrap(), 3, "the CLI left it alone");
        assert_eq!(reader.runs().unwrap().len(), 1);
        let busy: i64 = reader
            .conn
            .query_row("PRAGMA busy_timeout", [], |row| row.get(0))
            .unwrap();
        assert_eq!(busy, BUSY_TIMEOUT.as_millis() as i64);
        drop(reader);
        // A writer holding the lock briefly delays, not fails, another writer.
        let mut owner = Journal::open(&path).unwrap();
        let holder = std::thread::spawn({
            let path = path.clone();
            move || {
                let conn = Connection::open(&path).unwrap();
                conn.execute_batch("BEGIN IMMEDIATE;").unwrap();
                std::thread::sleep(std::time::Duration::from_millis(300));
                conn.execute_batch("COMMIT;").unwrap();
            }
        });
        std::thread::sleep(std::time::Duration::from_millis(50));
        owner.append(&Event::RunCreated { run: run() }).unwrap();
        holder.join().unwrap();
        drop(owner);
    }

    #[test]
    fn append_then_replay_in_order() {
        let mut j = Journal::open_in_memory().unwrap();
        let s1 = j.append(&Event::RunCreated { run: run() }).unwrap();
        let s2 = j.append(&Event::RunCreated { run: run() }).unwrap();
        assert!(s2 > s1);
        let tail = j.read_after(s1, 10).unwrap();
        assert_eq!(tail.len(), 1);
        assert_eq!(tail[0].seq, s2);
    }
    #[test]
    fn archive_state_is_durable_and_rebuildable() {
        let mut journal = Journal::open_in_memory().unwrap();
        journal.append(&Event::RunCreated { run: run() }).unwrap();
        journal
            .append(&Event::RunArchived {
                run_id: RunId("r1".into()),
                archived: true,
            })
            .unwrap();

        assert!(journal.runs().unwrap()[0].archived);
        journal.rebuild_projections().unwrap();
        assert!(journal.runs().unwrap()[0].archived);
    }

    #[test]
    fn briefs_replay_keep_the_first_answer_and_resume_moves_timeouts() {
        let mut journal = Journal::open_in_memory().unwrap();
        journal.append(&Event::RunCreated { run: run() }).unwrap();
        let brief = |id: &str| sambl_wire::Brief {
            id: id.into(),
            run_id: Some(RunId("r1".into())),
            from: "agent-1".into(),
            title: id.into(),
            due_at: Some("5000".into()),
            created_at: "1000".into(),
            updated_at: "1000".into(),
            ..Default::default()
        };
        let answered = |choice: &str| Event::BriefAnswered {
            brief_id: "brief-1".into(),
            answer: sambl_wire::BriefAnswer {
                choice: Some(choice.into()),
                ..Default::default()
            },
            by: sambl_wire::BriefResponder::User,
            by_id: None,
            at: "2000".into(),
        };
        let pause = |paused: bool, at: &str| Event::RunPauseChanged {
            run_id: RunId("r1".into()),
            paused,
            at: at.into(),
            by: "user".into(),
            stop_workers: false,
        };
        for event in [
            Event::BriefCreated {
                brief: Box::new(brief("brief-1")),
            },
            Event::BriefCreated {
                brief: Box::new(brief("brief-2")),
            },
            answered("B"),
            answered("A"),
            Event::BriefDelivered {
                brief_id: "brief-1".into(),
                via: sambl_wire::BriefDelivery::Wait,
                at: "2100".into(),
            },
            pause(true, "3000"),
            pause(false, "4000"),
        ] {
            journal.append(&event).unwrap();
        }
        let check = |journal: &Journal| {
            let first = journal.brief("brief-1").unwrap().unwrap();
            assert_eq!(first.status, sambl_wire::BriefStatus::Answered);
            assert_eq!(first.answer.unwrap().choice.as_deref(), Some("B"));
            assert_eq!(first.delivered_via, Some(sambl_wire::BriefDelivery::Wait));
            let open = journal.open_briefs().unwrap();
            assert_eq!(open.len(), 1);
            assert_eq!(open[0].due_at.as_deref(), Some("6000"), "paused for 1 s");
            assert_eq!(journal.snapshot().unwrap().briefs.len(), 2);
        };
        check(&journal);
        journal.rebuild_projections().unwrap();
        check(&journal);
    }

    #[test]
    fn dismissed_briefs_and_items_stay_hidden_until_restored_or_changed() {
        let mut journal = Journal::open_in_memory().unwrap();
        journal.append(&Event::RunCreated { run: run() }).unwrap();
        let candidates = |branches: &[&str]| AttentionItem {
            id: "base-branch-r1".into(),
            label: "Choose a base".into(),
            run_id: Some(RunId("r1".into())),
            kind: Some(sambl_wire::ATTENTION_BASE_BRANCH.into()),
            base_candidates: branches
                .iter()
                .map(|branch| sambl_wire::BaseCandidate {
                    branch: (*branch).into(),
                    recommended: false,
                    remote_only: false,
                    note: String::new(),
                    warning: None,
                })
                .collect(),
            ..Default::default()
        };
        let dismissed = |id: &str| Event::BriefDismissed {
            brief_id: id.into(),
            by: sambl_wire::BriefResponder::Device,
            by_id: Some("device-1".into()),
            at: "2000".into(),
        };
        for event in [
            Event::BriefCreated {
                brief: Box::new(sambl_wire::Brief {
                    id: "brief-1".into(),
                    run_id: Some(RunId("r1".into())),
                    from: "agent-1".into(),
                    title: "Cache?".into(),
                    created_at: "1000".into(),
                    updated_at: "1000".into(),
                    ..Default::default()
                }),
            },
            dismissed("brief-1"),
            Event::AttentionUpserted {
                item: candidates(&["main"]),
            },
            dismissed("base-branch-r1"),
            // The same candidates again: still dismissed.
            Event::AttentionUpserted {
                item: candidates(&["main"]),
            },
        ] {
            journal.append(&event).unwrap();
        }
        let check = |journal: &Journal| {
            let brief = journal.brief("brief-1").unwrap().unwrap();
            assert_eq!(brief.status, sambl_wire::BriefStatus::Dismissed);
            assert_eq!(brief.dismissed_by_id.as_deref(), Some("device-1"));
            assert!(journal.open_briefs().unwrap().is_empty());
            let snapshot = journal.snapshot().unwrap();
            let item = snapshot
                .briefs
                .iter()
                .find(|brief| brief.id == "base-branch-r1")
                .unwrap();
            assert_eq!(item.status, sambl_wire::BriefStatus::Dismissed);
        };
        check(&journal);
        journal.rebuild_projections().unwrap();
        check(&journal);

        // A new candidate shows it again; a restore reopens the brief.
        journal
            .append(&Event::AttentionUpserted {
                item: candidates(&["main", "develop"]),
            })
            .unwrap();
        journal
            .append(&Event::BriefRestored {
                brief_id: "brief-1".into(),
                at: "3000".into(),
            })
            .unwrap();
        assert!(journal.attention().unwrap()[0].dismissed.is_none());
        let brief = journal.brief("brief-1").unwrap().unwrap();
        assert!(brief.is_open() && brief.dismissed_by.is_none());
    }

    #[test]
    fn pause_and_cancelled_attempts_are_durable_and_rebuildable() {
        let mut journal = Journal::open_in_memory().unwrap();
        journal.append(&Event::RunCreated { run: run() }).unwrap();
        let pause = |paused: bool| Event::RunPauseChanged {
            run_id: RunId("r1".into()),
            paused,
            at: "1700".into(),
            by: "user".into(),
            stop_workers: paused,
        };
        journal.append(&pause(true)).unwrap();
        journal
            .append(&Event::AttemptCreated {
                attempt: StageAttempt {
                    briefed_knowledge: Vec::new(),
                    start_commits: Vec::new(),
                    cloud: None,
                    handover: None,
                    brief_sections: None,
                    id: "attempt-1".into(),
                    run_id: RunId("r1".into()),
                    stage_id: StageId("s1".into()),
                    number: 1,
                    status: AttemptStatus::Running,
                    agent_id: Some(AgentId("agent-1".into())),
                    started_at: None,
                    finished_at: None,
                    heartbeat_at: None,
                    stalled_since: Some("1800".into()),
                    exit_reason: None,
                    worktree: None,
                    setup: Vec::new(),
                    test_level: None,
                },
            })
            .unwrap();
        let kept = AttemptWorktree {
            path: "/tmp/run-r1-attempt-1".into(),
            branch: "sambl/r1/attempt-1".into(),
            forked_from: None,
            plan_branch: None,
            recycled: false,
            repos: Vec::new(),
            pending_removal: false,
        };
        journal
            .append(&Event::AttemptCancelled {
                attempt_id: "attempt-1".into(),
                finished_at: "1750".into(),
                reason: "plan paused by user; worker stopped".into(),
                worktree: Some(kept.clone()),
            })
            .unwrap();
        for rebuilt in [false, true] {
            if rebuilt {
                journal.rebuild_projections().unwrap();
            }
            let run = &journal.runs().unwrap()[0];
            assert!(run.paused);
            assert_eq!(run.paused_at.as_deref(), Some("1700"));
            assert_eq!(run.paused_by.as_deref(), Some("user"));
            assert_eq!(run.settings, PlanSettings::default());
            let attempt = &journal.attempts().unwrap()[0];
            assert_eq!(attempt.status, AttemptStatus::Cancelled);
            assert_eq!(attempt.worktree.as_ref(), Some(&kept));
            assert_eq!(attempt.stalled_since, None);
            assert_eq!(attempt.finished_at.as_deref(), Some("1750"));
        }
        journal.append(&pause(false)).unwrap();
        journal.rebuild_projections().unwrap();
        let run = &journal.runs().unwrap()[0];
        assert!(!run.paused && run.paused_at.is_none() && run.paused_by.is_none());
    }
    #[test]
    fn workspace_archive_state_survives_restart_and_projection_rebuild() {
        let dir = sambl_natives::scratch::TempGuard::unique("workspace-archive");
        let path = dir.join("journal.db");
        {
            let mut journal = Journal::open(&path).unwrap();
            journal.append(&Event::RunCreated { run: run() }).unwrap();
            journal
                .append(&Event::WorkspaceArchived {
                    workspace_id: "run:r1".into(),
                    archived: true,
                })
                .unwrap();
        }

        let mut journal = Journal::open(&path).unwrap();
        assert_eq!(
            journal.workspaces().unwrap(),
            vec![Workspace {
                id: "run:r1".into(),
                archived: true,
            }]
        );
        journal.rebuild_projections().unwrap();
        assert!(journal.snapshot().unwrap().workspaces[0].archived);
        assert_eq!(journal.snapshot().unwrap().runs.len(), 1);
        journal
            .append(&Event::WorkspaceArchived {
                workspace_id: "run:r1".into(),
                archived: false,
            })
            .unwrap();
        assert!(!journal.snapshot().unwrap().workspaces[0].archived);
        drop(journal);
    }

    #[test]
    fn plan_settings_survive_replay_and_legacy_events_use_defaults() {
        let mut journal = Journal::open_in_memory().unwrap();
        let legacy = serde_json::json!({
            "id": "legacy", "title": "old", "status": "running",
            "pipeline": {"stages": []}, "root": ""
        });
        let old: Run = serde_json::from_value(legacy).unwrap();
        assert_eq!(old.settings.worker_assignment, WorkerAssignment::Fresh);
        assert_eq!(old.settings.granularity, PlanningGranularity::Balanced);
        assert_eq!(old.settings.start_policy, StartPolicy::Auto);
        assert_eq!(old.settings.worktree_policy, WorktreePolicy::Main);
        journal.append(&Event::RunCreated { run: old }).unwrap();
        journal.append(&Event::RunCreated { run: run() }).unwrap();
        let changed = PlanSettings {
            granularity: PlanningGranularity::Focused,
            worker_assignment: WorkerAssignment::Reuse,
            start_policy: StartPolicy::Manual,
            worktree_policy: WorktreePolicy::AutoWhenBusy,
            ..PlanSettings::default()
        };
        journal
            .append(&Event::RunSettingsChanged {
                run_id: RunId("r1".into()),
                settings: changed.clone(),
            })
            .unwrap();
        for _ in 0..2 {
            let runs = journal.runs().unwrap();
            assert_eq!(
                runs.iter().find(|r| r.id.0 == "r1").unwrap().settings,
                changed
            );
            assert_eq!(
                runs.iter().find(|r| r.id.0 == "legacy").unwrap().settings,
                PlanSettings::default()
            );
            journal.rebuild_projections().unwrap();
        }
    }

    #[test]
    fn knowledge_write_resolve_and_replace_survive_rebuild() {
        use sambl_wire::{
            KnowledgeAuthor, KnowledgeEntry, KnowledgeId, KnowledgeProposal, KnowledgeProposalId,
            KnowledgeSection, KnowledgeSource, KnowledgeStatus, ProposalStatus,
        };
        let mut journal = Journal::open_in_memory().unwrap();
        let proposal = |id: &str| KnowledgeProposal {
            id: KnowledgeProposalId(id.into()),
            workspace_id: "root:c:/w".into(),
            target: None,
            base_version: None,
            retire: false,
            section: KnowledgeSection::Test,
            title: "Unit tests".into(),
            body: "npm test".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            reason: "found it".into(),
            author: KnowledgeAuthor::user(),
            source: KnowledgeSource::default(),
            proposed_at: "1".into(),
            status: ProposalStatus::Pending,
            resolved_by: None,
            resolved_at: None,
            resolution_note: None,
            anchors: Default::default(),
            origin: None,
            scope: None,
            possible_duplicates: vec![],
        };
        let entry = KnowledgeEntry {
            pinned: false,
            id: KnowledgeId("kn-1".into()),
            workspace_id: "root:c:/w".into(),
            section: KnowledgeSection::Test,
            title: "Unit tests".into(),
            body: "npm test".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            status: KnowledgeStatus::Active,
            version: 1,
            author: KnowledgeAuthor::user(),
            accepted_by: Some(KnowledgeAuthor::user()),
            source: KnowledgeSource::default(),
            created_at: "2".into(),
            updated_at: "2".into(),
            verified_at: "2".into(),
            stale: None,
            anchors: Default::default(),
            origin: None,
            landed_version: None,
            needs_review: None,
            retired_reason: None,
            verified_evidence: None,
            scope: None,
            verified_by: None,
            released: None,
            release_asked: None,
        };
        for event in [
            Event::KnowledgeProposed {
                proposal: proposal("kp-1"),
            },
            Event::KnowledgeProposed {
                proposal: proposal("kp-2"),
            },
            Event::KnowledgeProposalResolved {
                workspace_id: "root:c:/w".into(),
                proposal_id: KnowledgeProposalId("kp-1".into()),
                status: ProposalStatus::Accepted,
                by: KnowledgeAuthor::user(),
                at: "2".into(),
                note: Some("ok".into()),
            },
            Event::KnowledgeEntryWritten {
                entry: Box::new(entry.clone()),
            },
            Event::KnowledgeEntryWritten {
                entry: Box::new(KnowledgeEntry {
                    body: "npm test -- --run".into(),
                    version: 2,
                    ..entry.clone()
                }),
            },
        ] {
            journal.append(&event).unwrap();
        }
        for _ in 0..2 {
            let knowledge = journal.knowledge().unwrap();
            assert_eq!(knowledge.len(), 1, "a rewrite replaces the record");
            assert_eq!(knowledge[0].version, 2);
            assert_eq!(knowledge[0].body, "npm test -- --run");
            let all = journal.knowledge_proposals(false).unwrap();
            assert_eq!(all.len(), 2);
            assert_eq!(all[0].status, ProposalStatus::Accepted);
            assert_eq!(all[0].resolution_note.as_deref(), Some("ok"));
            let pending = journal.knowledge_proposals(true).unwrap();
            assert_eq!(pending.len(), 1);
            assert_eq!(pending[0].id.0, "kp-2");
            let snapshot = journal.snapshot().unwrap();
            assert_eq!(snapshot.knowledge.len(), 1);
            assert_eq!(snapshot.knowledge_proposals.len(), 1);
            journal.rebuild_projections().unwrap();
        }
    }

    /// Entries journaled before plan scopes existed (the booking export of
    /// 2026-10-01) load workspace-wide and serialize without `scope`; a
    /// scoped entry survives a rebuild.
    #[test]
    fn knowledge_without_scope_round_trips_and_scoped_entries_survive_rebuild() {
        let old: Vec<serde_json::Value> = serde_json::from_str(include_str!(
            "../../daemon/src/knowledge_booking.fixture.json"
        ))
        .unwrap();
        let mut journal = Journal::open_in_memory().unwrap();
        for entry in &old {
            assert!(entry.get("scope").is_none());
            journal
                .conn
                .execute(
                    "INSERT INTO events (kind, payload) VALUES ('knowledge-entry-written', ?1)",
                    params![
                        serde_json::json!({"kind": "knowledge-entry-written", "entry": entry})
                            .to_string()
                    ],
                )
                .unwrap();
        }
        journal.rebuild_projections().unwrap();
        let loaded = journal.knowledge().unwrap();
        assert_eq!(loaded.len(), old.len());
        for (entry, raw) in loaded.iter().zip(&old) {
            assert_eq!(entry.scope, None, "{}", entry.id.0);
            let back = serde_json::to_value(entry).unwrap();
            assert!(back.get("scope").is_none());
            assert_eq!(back["id"], raw["id"]);
            assert_eq!(back["body"], raw["body"]);
        }
        let scoped = KnowledgeEntry {
            id: KnowledgeId("kn-scoped".into()),
            scope: Some(KnowledgeScope {
                run_id: RunId("run-7".into()),
                on_land: KnowledgeOnLand::Retire,
            }),
            ..loaded[0].clone()
        };
        journal
            .append(&Event::KnowledgeEntryWritten {
                entry: Box::new(scoped.clone()),
            })
            .unwrap();
        journal.rebuild_projections().unwrap();
        let after = journal.knowledge().unwrap();
        assert_eq!(after.len(), old.len() + 1);
        assert_eq!(after.last().unwrap(), &scoped);
        // `on_land` defaults to review.
        let scope: KnowledgeScope = serde_json::from_str(r#"{"run_id":"run-7"}"#).unwrap();
        assert_eq!(scope.on_land, KnowledgeOnLand::Review);
    }

    #[test]
    fn a_closed_knowledge_review_marks_unreviewed_entries_and_survives_rebuild() {
        use sambl_wire::{
            KnowledgeAuthor, KnowledgeEntry, KnowledgeId, KnowledgeReview, KnowledgeReviewGroup,
            KnowledgeReviewItem, KnowledgeReviewOutcome, KnowledgeReviewTrigger, KnowledgeSection,
            KnowledgeSource, KnowledgeStatus, RunId,
        };
        let mut journal = Journal::open_in_memory().unwrap();
        let entry = |id: &str| KnowledgeEntry {
            pinned: false,
            id: KnowledgeId(id.into()),
            workspace_id: "root:c:/w".into(),
            section: KnowledgeSection::Run,
            title: id.into(),
            body: "b".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            status: KnowledgeStatus::Active,
            version: 1,
            author: KnowledgeAuthor::user(),
            accepted_by: None,
            source: KnowledgeSource::default(),
            created_at: "1".into(),
            updated_at: "1".into(),
            verified_at: "1".into(),
            stale: None,
            anchors: Default::default(),
            origin: None,
            landed_version: None,
            needs_review: None,
            retired_reason: None,
            verified_evidence: None,
            scope: None,
            verified_by: None,
            released: None,
            release_asked: None,
        };
        let item = |id: &str, outcome| KnowledgeReviewItem {
            entry_id: KnowledgeId(id.into()),
            section: KnowledgeSection::Run,
            title: id.into(),
            version: 1,
            group: KnowledgeReviewGroup::Read,
            matched: vec![],
            proposed_here: false,
            outcome,
            note: None,
        };
        let open = KnowledgeReview {
            id: "kr-1".into(),
            run_id: RunId("run-1".into()),
            workspace_id: "root:c:/w".into(),
            plan_title: "Plan A".into(),
            trigger: KnowledgeReviewTrigger::Landing,
            opened_at: "5".into(),
            commits: vec![],
            changed_files: vec![],
            changed_files_total: 0,
            changed_symbols: vec![],
            items: vec![item("kn-1", None), item("kn-2", None)],
            skipped: 0,
            closed_at: None,
            closed_by: None,
            obsolete_workarounds: vec![],
        };
        let closed = KnowledgeReview {
            items: vec![
                item("kn-1", Some(KnowledgeReviewOutcome::Unchanged)),
                item("kn-2", Some(KnowledgeReviewOutcome::Unreviewed)),
            ],
            closed_at: Some("9".into()),
            ..open.clone()
        };
        for event in [
            Event::KnowledgeEntryWritten {
                entry: Box::new(entry("kn-1")),
            },
            Event::KnowledgeEntryWritten {
                entry: Box::new(entry("kn-2")),
            },
            Event::KnowledgeReviewOpened { review: open },
            Event::KnowledgeReviewed { review: closed },
        ] {
            journal.append(&event).unwrap();
        }
        for _ in 0..2 {
            let snapshot = journal.snapshot().unwrap();
            assert_eq!(snapshot.knowledge_reviews.len(), 1, "one record per plan");
            assert_eq!(
                snapshot.knowledge_reviews[0].closed_at.as_deref(),
                Some("9")
            );
            let marked = |id: &str| {
                snapshot
                    .knowledge
                    .iter()
                    .find(|entry| entry.id.0 == id)
                    .unwrap()
                    .needs_review
                    .clone()
            };
            assert!(marked("kn-1").is_none());
            let needs = marked("kn-2").unwrap();
            assert_eq!(
                (needs.plan_title.as_str(), needs.since.as_str()),
                ("Plan A", "9")
            );
            journal.rebuild_projections().unwrap();
        }
    }

    #[test]
    fn workspace_display_name_survives_replay_and_legacy_settings_have_none() {
        let mut journal = Journal::open_in_memory().unwrap();
        // An old daemon's settings event, written verbatim: no display name.
        let legacy = serde_json::json!({
            "kind": "workspace-settings-changed",
            "settings": {"workspace_id": "root:c:/old", "base_branches": [], "min_free_bytes": 7}
        });
        let event: Event = serde_json::from_value(legacy).unwrap();
        journal.append(&event).unwrap();
        let named = sambl_wire::WorkspaceSettings {
            workspace_id: "root:c:/new".into(),
            display_name: Some("Booking".into()),
            ..Default::default()
        };
        journal
            .append(&Event::WorkspaceSettingsChanged {
                settings: named.clone(),
            })
            .unwrap();
        for _ in 0..2 {
            let settings = journal.workspace_settings().unwrap();
            let of = |id: &str| settings.iter().find(|s| s.workspace_id == id).unwrap();
            assert_eq!(of("root:c:/old").display_name, None);
            assert_eq!(of("root:c:/old").min_free_bytes, Some(7));
            assert_eq!(of("root:c:/new"), &named);
            journal.rebuild_projections().unwrap();
        }
        // A later record without the name resets it (the folder name again).
        journal
            .append(&Event::WorkspaceSettingsChanged {
                settings: sambl_wire::WorkspaceSettings {
                    display_name: None,
                    ..named
                },
            })
            .unwrap();
        journal.rebuild_projections().unwrap();
        assert!(journal
            .workspace_settings()
            .unwrap()
            .iter()
            .all(|settings| settings.display_name.is_none()));
    }

    #[test]
    fn plan_branches_and_attempt_checkouts_survive_replay() {
        let mut journal = Journal::open_in_memory().unwrap();
        journal.append(&Event::RunCreated { run: run() }).unwrap();
        let run_id = RunId("r1".into());
        let branch = |base: &str, sha: &str| PlanRepoBranch {
            repo: String::new(),
            base_branch: base.into(),
            plan_branch: "sambl/plan/r1".into(),
            worktree: "/tmp/sambl-plans/i/r1".into(),
            forked_from: sha.into(),
            landed: None,
            unchanged: false,
        };
        journal
            .append(&Event::RunBaseBranchSet {
                run_id: run_id.clone(),
                repo: String::new(),
                base_branch: "dev".into(),
            })
            .unwrap();
        journal
            .append(&Event::PlanBranchCreated {
                run_id: run_id.clone(),
                branch: branch("main", "aaa"),
            })
            .unwrap();
        // A later record for the same repo replaces the earlier one.
        journal
            .append(&Event::PlanBranchCreated {
                run_id: run_id.clone(),
                branch: branch("dev", "bbb"),
            })
            .unwrap();
        journal
            .append(&Event::AttemptCreated {
                attempt: StageAttempt {
                    briefed_knowledge: Vec::new(),
                    start_commits: Vec::new(),
                    cloud: None,
                    handover: None,
                    brief_sections: None,
                    id: "a1".into(),
                    run_id: run_id.clone(),
                    stage_id: StageId("s1".into()),
                    number: 1,
                    status: AttemptStatus::Created,
                    agent_id: None,
                    started_at: None,
                    finished_at: None,
                    heartbeat_at: None,
                    stalled_since: None,
                    exit_reason: None,
                    worktree: None,
                    setup: Vec::new(),
                    test_level: None,
                },
            })
            .unwrap();
        let checkout = AttemptWorktree {
            path: "/tmp/w".into(),
            branch: "sambl/i/r1/a1".into(),
            forked_from: Some("bbb".into()),
            plan_branch: Some("sambl/plan/r1".into()),
            recycled: false,
            repos: Vec::new(),
            pending_removal: false,
        };
        journal
            .append(&Event::AttemptCheckoutPrepared {
                attempt_id: "a1".into(),
                worktree: checkout.clone(),
            })
            .unwrap();
        journal
            .append(&Event::RunLanded {
                run_id: run_id.clone(),
                repo: String::new(),
                base_branch: "dev".into(),
                from: "bbb".into(),
                to: "ccc".into(),
                at: "42".into(),
                overrides: vec!["skip-verify by the user: hotfix (plan run: ...)".into()],
            })
            .unwrap();
        journal
            .append(&Event::RunLandFailed {
                run_id: run_id.clone(),
                repo: String::new(),
                reason: "conflict".into(),
                conflict_files: vec!["f.txt".into()],
                at: "43".into(),
                base_branch: String::new(),
                base_sha: String::new(),
                plan_branch: String::new(),
                plan_sha: String::new(),
            })
            .unwrap();
        let landed = PlanRepoBranch {
            landed: Some(PlanLanding {
                from: "bbb".into(),
                to: "ccc".into(),
                at: "42".into(),
                overrides: vec!["skip-verify by the user: hotfix (plan run: ...)".into()],
            }),
            ..branch("dev", "bbb")
        };
        for _ in 0..2 {
            let run = journal.runs().unwrap().remove(0);
            assert_eq!(run.branches, vec![landed.clone()]);
            assert_eq!(
                run.base_branches,
                vec![RepoBase {
                    repo: String::new(),
                    base_branch: "dev".into(),
                    create_local: false,
                }]
            );
            let attempt = journal.attempts().unwrap().remove(0);
            assert_eq!(attempt.worktree, Some(checkout.clone()));
            journal.rebuild_projections().unwrap();
        }
        // A deferred removal marks the checkout merged residue until the
        // folder is gone; both survive replay.
        let residue = |pending| Event::AttemptCheckoutResidue {
            attempt_id: "a1".into(),
            path: "/tmp/w".into(),
            repo: "/tmp/repo".into(),
            branch: "sambl/i/r1/a1".into(),
            pending,
        };
        journal.append(&residue(true)).unwrap();
        for _ in 0..2 {
            let attempt = journal.attempts().unwrap().remove(0);
            let pending = AttemptWorktree {
                pending_removal: true,
                ..checkout.clone()
            };
            assert_eq!(attempt.worktree, Some(pending));
            journal.rebuild_projections().unwrap();
        }
        journal.append(&residue(false)).unwrap();
        for _ in 0..2 {
            let attempt = journal.attempts().unwrap().remove(0);
            assert_eq!(attempt.worktree, Some(checkout.clone()));
            journal.rebuild_projections().unwrap();
        }
    }

    /// A store written before subplans (no `parent`/`waits` anywhere, in
    /// events or projections) opens unchanged: every plan is top-level with
    /// no waits, before and after a rebuild. New family events then project
    /// and survive replay, the wait latch included.
    #[test]
    fn old_store_opens_as_top_level_plans_and_family_events_replay() {
        let dir = sambl_natives::scratch::TempGuard::unique("journal-family");
        let path = dir.join("old.db");
        {
            // The old daemon's rows, written verbatim.
            let j = Journal::open(&path).unwrap();
            for id in ["old-a", "old-b"] {
                let run = serde_json::json!({
                    "id": id, "title": id, "status": "running",
                    "pipeline": {"stages": []}, "root": "C:/work/app",
                    "archived": false, "paused": false,
                    "settings": {"granularity": "balanced", "worker_assignment": "fresh", "start_policy": "auto"}
                });
                j.conn
                    .execute(
                        "INSERT INTO events (kind, payload) VALUES ('run-created', ?1)",
                        params![serde_json::json!({"kind": "run-created", "run": run}).to_string()],
                    )
                    .unwrap();
                j.conn
                    .execute(
                        "INSERT INTO runs (id, payload) VALUES (?1, ?2)",
                        params![id, run.to_string()],
                    )
                    .unwrap();
            }
        }
        let mut j = Journal::open(&path).unwrap();
        for _ in 0..2 {
            let runs = j.runs().unwrap();
            assert_eq!(runs.len(), 2);
            for run in &runs {
                assert_eq!(run.parent, None);
                assert!(run.waits.is_empty());
                assert_eq!(run.settings, PlanSettings::default());
            }
            // Serialized back without the new fields.
            let json = serde_json::to_value(&runs[0]).unwrap();
            assert!(json.get("parent").is_none() && json.get("waits").is_none());
            j.rebuild_projections().unwrap();
        }

        let (a, b) = (RunId("old-a".into()), RunId("old-b".into()));
        j.append(&Event::RunParentSet {
            run_id: b.clone(),
            parent: Some(a.clone()),
        })
        .unwrap();
        let child = Run {
            id: RunId("child".into()),
            parent: Some(a.clone()),
            ..run()
        };
        j.append(&Event::RunCreated { run: child }).unwrap();
        j.append(&Event::RunWaitsSet {
            run_id: RunId("child".into()),
            by: None,
            waits: vec![PlanWait {
                run_id: b.clone(),
                until: WaitUntil::Done,
                released_at: None,
            }],
        })
        .unwrap();
        j.append(&Event::RunWaitReleased {
            run_id: RunId("child".into()),
            wait_for: b.clone(),
            at: "1700".into(),
        })
        .unwrap();
        // A second release never moves the latch.
        j.append(&Event::RunWaitReleased {
            run_id: RunId("child".into()),
            wait_for: b.clone(),
            at: "1800".into(),
        })
        .unwrap();
        j.append(&Event::RunRetitled {
            run_id: a.clone(),
            title: "Parent".into(),
        })
        .unwrap();
        for _ in 0..2 {
            let runs = j.runs().unwrap();
            let find = |id: &str| runs.iter().find(|run| run.id.0 == id).unwrap();
            assert_eq!(find("old-a").title, "Parent");
            assert_eq!(find("old-a").parent, None);
            assert_eq!(find("old-b").parent, Some(a.clone()));
            let waiting = find("child");
            assert_eq!(waiting.parent, Some(a.clone()));
            assert_eq!(
                waiting.waits,
                [PlanWait {
                    run_id: b.clone(),
                    until: WaitUntil::Done,
                    released_at: Some("1700".into()),
                }]
            );
            j.rebuild_projections().unwrap();
        }
        drop(j);
    }

    #[test]
    fn testing_settings_survive_replay_and_legacy_events_leave_them_unset() {
        use sambl_wire::{
            FinalVerification, FinalVerificationWhen, RealAgentChecks, TestBudgets, TestLevel,
            TestingSettings,
        };
        let mut journal = Journal::open_in_memory().unwrap();
        // Events of a daemon from before testing levels, written verbatim.
        for legacy in [
            serde_json::json!({"kind": "global-settings-changed", "settings": {"default_cli": "claude"}}),
            serde_json::json!({"kind": "workspace-settings-changed", "settings": {"workspace_id": "root:c:/old", "base_branches": []}}),
            serde_json::json!({"kind": "run-created", "run": {
                "id": "legacy", "title": "old", "status": "running", "pipeline": {"stages": []}, "root": "",
                "settings": {"granularity": "balanced", "worker_assignment": "fresh", "start_policy": "auto"}
            }}),
        ] {
            let event: Event = serde_json::from_value(legacy).unwrap();
            journal.append(&event).unwrap();
        }
        assert!(journal.global_settings().unwrap().testing.is_unset());
        assert!(journal.workspace_settings().unwrap()[0].testing.is_unset());
        assert!(journal.runs().unwrap()[0].settings.testing.is_unset());

        let testing = TestingSettings {
            test_level: Some(TestLevel::Hotfix),
            max_test_level: Some(TestLevel::Hotfix),
            final_verification: FinalVerification {
                mode: None,
                when: Some(FinalVerificationWhen::AfterLanding),
                scope: None,
            },
            real_agent_checks: Some(RealAgentChecks::Never),
            budgets: TestBudgets {
                hotfix: Some(5),
                ..Default::default()
            },
            ..Default::default()
        };
        let global = GlobalSettings {
            testing,
            ..GlobalSettings::default()
        };
        let workspace = sambl_wire::WorkspaceSettings {
            workspace_id: "root:c:/old".into(),
            testing,
            ..Default::default()
        };
        let plan = PlanSettings {
            testing,
            ..PlanSettings::default()
        };
        journal
            .append(&Event::GlobalSettingsChanged {
                settings: global.clone(),
            })
            .unwrap();
        journal
            .append(&Event::WorkspaceSettingsChanged {
                settings: workspace.clone(),
            })
            .unwrap();
        journal
            .append(&Event::RunSettingsChanged {
                run_id: RunId("legacy".into()),
                settings: plan.clone(),
            })
            .unwrap();
        for _ in 0..2 {
            assert_eq!(journal.global_settings().unwrap(), global);
            assert_eq!(
                journal.workspace_settings().unwrap(),
                vec![workspace.clone()]
            );
            assert_eq!(journal.runs().unwrap()[0].settings, plan);
            journal.rebuild_projections().unwrap();
        }
    }

    #[test]
    fn global_settings_default_then_survive_replay() {
        let mut journal = Journal::open_in_memory().unwrap();
        assert_eq!(
            journal.global_settings().unwrap(),
            GlobalSettings::default()
        );
        let claude = GlobalSettings {
            archived_idle_sleep_minutes: sambl_wire::DEFAULT_ARCHIVED_IDLE_SLEEP_MINUTES,
            orchestrator_idle_sleep_minutes: sambl_wire::DEFAULT_ORCHESTRATOR_IDLE_SLEEP_MINUTES,
            after_restart: sambl_wire::AfterRestart::Previous,
            default_cli: AgentCli::Claude,
            auto_accept_claude_trust: true,
            memory_limit_mb: None,
            worker_memory_limit_mb: Some(6144),
            memory_budget_mb: Some(24576),
            dispatch_memory_reserve_mb: Some(0),
            worker_memory_estimate_mb: Some(4096),
            commit_floor_mb: Some(2048),
            agent_commit_reserve_mb: Some(0),
            check_memory_estimate_mb: Some(3072),
            memory_wait_brief_minutes: Some(0),
            check_reserve_minutes: Some(5),
            pagefile_disk_margin_mb: Some(20480),
            token_leak_warn_tokens: Some(0),
            max_heavy_jobs: 2,
            cache_trim_mb: Some(0),
            cache_trim_idle_hours: Some(6),
            warm_build_mb: Some(0),
            warm_build_dir: Some(r"D:\warm".into()),
            worker_stall_minutes: sambl_wire::DEFAULT_WORKER_STALL_MINUTES,
            claude_skip_permissions: true,
            claude_permission_mode: Some(sambl_wire::ClaudePermissionMode::Default),
            claude_permission_minutes: 3,
            claude_usage_status_line: false,
            auto_accept_stages: true,
            auto_accept_knowledge: true,
            brief_escalation_minutes: 5,
            notifications: sambl_wire::NotificationSettings {
                questions: false,
                replies: true,
                briefs: false,
                quiet_hours: Some(sambl_wire::QuietHours {
                    start_minute: 22 * 60,
                    end_minute: 7 * 60,
                }),
                ..Default::default()
            },
            testing: Default::default(),
            attachment_max_mb: Some(10),
            check_host: None,
            cloud_workers: sambl_wire::CloudWorkers {
                enabled: true,
                max_parallel: 1,
                poll_seconds: 30,
            },
            claude_accounts: Vec::new(),
            claude_default_account: Some("work".into()),
            claude_switch_at_five_hour_pct: Some(90),
            claude_switch_at_seven_day_pct: None,
        };
        journal
            .append(&Event::GlobalSettingsChanged {
                settings: claude.clone(),
            })
            .unwrap();
        for _ in 0..2 {
            assert_eq!(journal.global_settings().unwrap(), claude);
            assert_eq!(journal.snapshot().unwrap().settings, claude);
            journal.rebuild_projections().unwrap();
        }
    }

    #[test]
    fn rebuild_projections_preserves_event_derived_state() {
        let mut j = Journal::open_in_memory().unwrap();
        assert_eq!(j.schema_version().unwrap(), 1);
        j.append(&Event::RunCreated { run: run() }).unwrap();
        assert_eq!(j.runs().unwrap().len(), 1);
        j.rebuild_projections().unwrap();
        let runs = j.runs().unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].id.0, "r1");
        assert_eq!(j.latest_seq().unwrap(), 1);
    }

    #[test]
    fn journal_survives_close_and_reopen() {
        let dir = sambl_natives::scratch::TempGuard::unique("spine");
        let path = dir.join("test.db");
        let seq = {
            let mut j = Journal::open(&path).unwrap();
            let seq = j.append(&Event::RunCreated { run: run() }).unwrap();
            j.append(&Event::RunSettingsChanged {
                run_id: RunId("r1".into()),
                settings: PlanSettings {
                    granularity: PlanningGranularity::Broad,
                    worker_assignment: WorkerAssignment::Reuse,
                    start_policy: StartPolicy::Manual,
                    worktree_policy: WorktreePolicy::Isolated,
                    ..PlanSettings::default()
                },
            })
            .unwrap();
            seq
        };
        let j2 = Journal::open(&path).unwrap();
        let tail = j2.read_after(0, 10).unwrap();
        assert_eq!(tail.len(), 2);
        assert_eq!(tail[0].seq, seq);
        assert_eq!(
            j2.runs().unwrap()[0].settings.start_policy,
            StartPolicy::Manual
        );
    }

    #[test]
    fn compaction_keeps_latest_progress() {
        let mut j = Journal::open_in_memory().unwrap();
        let run_id = RunId("r1".into());
        let stage_id = StageId("s1".into());
        for p in [0.1f32, 0.5, 0.9] {
            j.append(&Event::StageUpdated {
                run_id: run_id.clone(),
                stage_id: stage_id.clone(),
                status: StageStatus::Running,
                progress: p,
                done_items: 1,
                total_items: 8,
            })
            .unwrap();
        }
        let dropped = j.compact_progress().unwrap();
        assert_eq!(dropped, 2);
        assert_eq!(j.latest_seq().unwrap(), 3);
    }

    fn attempt_of(id: &str) -> StageAttempt {
        StageAttempt {
            briefed_knowledge: Vec::new(),
            start_commits: Vec::new(),
            cloud: None,
            handover: None,
            brief_sections: None,
            id: id.into(),
            run_id: RunId("r1".into()),
            stage_id: StageId("s1".into()),
            number: 1,
            status: AttemptStatus::Running,
            agent_id: Some(AgentId("agent-1".into())),
            started_at: Some("1".into()),
            finished_at: None,
            heartbeat_at: None,
            stalled_since: None,
            exit_reason: None,
            worktree: None,
            setup: Vec::new(),
            test_level: None,
        }
    }

    fn heartbeat(attempt: &str, at: u32) -> Event {
        Event::AttemptHeartbeat {
            attempt_id: attempt.into(),
            heartbeat_at: at.to_string(),
        }
    }

    #[test]
    fn compaction_keeps_the_latest_heartbeat_per_attempt_and_the_same_projection() {
        let mut j = Journal::open_in_memory().unwrap();
        j.append(&Event::RunCreated { run: run() }).unwrap();
        for id in ["a1", "a2"] {
            j.append(&Event::AttemptCreated {
                attempt: attempt_of(id),
            })
            .unwrap();
        }
        for at in 0..10 {
            j.append(&heartbeat("a1", at)).unwrap();
            j.append(&heartbeat("a2", 100 + at)).unwrap();
        }
        let before = j.snapshot().unwrap();
        assert_eq!(j.compact_progress().unwrap(), 18);
        assert_eq!(j.count_events("attempt-heartbeat").unwrap(), 2);
        j.rebuild_projections().unwrap();
        let after = j.snapshot().unwrap();
        assert_eq!(
            serde_json::to_value(&after.attempts).unwrap(),
            serde_json::to_value(&before.attempts).unwrap()
        );
        let beat = |id: &str| {
            after
                .attempts
                .iter()
                .find(|a| a.id == id)
                .and_then(|a| a.heartbeat_at.clone())
        };
        assert_eq!(beat("a1").as_deref(), Some("9"));
        assert_eq!(beat("a2").as_deref(), Some("109"));
    }

    #[test]
    fn opening_an_older_journal_drops_the_outbox_and_superseded_heartbeats() {
        let dir = sambl_natives::scratch::TempGuard::unique("journal-v2");
        let path = dir.join("old.db");
        {
            let mut j = Journal::open(&path).unwrap();
            j.append(&Event::RunCreated { run: run() }).unwrap();
            j.append(&Event::AttemptCreated {
                attempt: attempt_of("a1"),
            })
            .unwrap();
            for at in 0..50 {
                j.append(&heartbeat("a1", at)).unwrap();
            }
            // What a schema-3 daemon (knowledge tables, still writing the
            // outbox) left behind: an outbox row per event.
            j.conn
                .execute_batch(
                    "CREATE TABLE outbox (seq INTEGER PRIMARY KEY, payload TEXT NOT NULL, delivered INTEGER NOT NULL DEFAULT 0);
                     INSERT INTO outbox (seq, payload) SELECT seq, payload FROM events;
                     UPDATE journal_meta SET value = '3' WHERE key = 'schema_version';",
                )
                .unwrap();
        }
        let expected_attempts = {
            let j = Journal::open(&path).unwrap();
            assert_eq!(j.schema_version().unwrap(), SCHEMA_VERSION);
            let outbox: i64 = j
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE name = 'outbox'",
                    [],
                    |row| row.get(0),
                )
                .unwrap();
            assert_eq!(outbox, 0, "the outbox is gone");
            assert_eq!(j.count_events("attempt-heartbeat").unwrap(), 1);
            assert_eq!(j.latest_seq().unwrap(), 52, "cursors keep their meaning");
            let attempts = j.attempts().unwrap();
            assert_eq!(attempts[0].heartbeat_at.as_deref(), Some("49"));
            serde_json::to_value(attempts).unwrap()
        };
        let mut j = Journal::open(&path).unwrap();
        j.rebuild_projections().unwrap();
        assert_eq!(
            serde_json::to_value(j.attempts().unwrap()).unwrap(),
            expected_attempts
        );
        drop(j);
    }

    #[test]
    fn stage_lookups_follow_the_projection_and_find_removed_stages() {
        let mut j = Journal::open_in_memory().unwrap();
        j.append(&Event::RunCreated { run: run() }).unwrap();
        let stage = Stage {
            id: StageId("s1".into()),
            kind: StageKind::Implementor,
            title: "one".into(),
            spec: String::new(),
            status: StageStatus::Queued,
            progress: 0.0,
            done_items: 0,
            total_items: 1,
            owner: None,
            gate: false,
            proposed_by: ProposedBy::Agent,
            accepted: false,
            auto_accepted: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: String::new(),
            test_level_set_by: None,
            risk_accepted: None,
            auto_added: false,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        };
        j.append(&Event::StageAdded {
            run_id: RunId("r1".into()),
            stage: stage.clone(),
            after: None,
        })
        .unwrap();
        j.append(&Event::StageAccepted {
            run_id: RunId("r1".into()),
            stage_id: stage.id.clone(),
            auto: false,
        })
        .unwrap();
        j.append(&Event::StageEdited {
            run_id: RunId("r1".into()),
            stage_id: stage.id.clone(),
            stage_kind: StageKind::Implementor,
            title: "one, edited".into(),
            spec: "edited spec".into(),
            parallel_group: None,
            repos: None,
            test_level: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })
        .unwrap();
        j.append(&Event::StageUpdated {
            run_id: RunId("r1".into()),
            stage_id: stage.id.clone(),
            status: StageStatus::Running,
            progress: 0.5,
            done_items: 1,
            total_items: 2,
        })
        .unwrap();
        let live = j.stage(&RunId("r1".into()), &stage.id).unwrap().unwrap();
        assert!(live.accepted);
        assert_eq!(live.status, StageStatus::Running);
        assert!(j.stage(&RunId("r2".into()), &stage.id).unwrap().is_none());
        assert_eq!(j.stage_owners(&stage.id).unwrap(), vec![RunId("r1".into())]);
        assert_eq!(j.stages_of_run(&RunId("r1".into())).unwrap().len(), 1);
        j.append(&Event::StageRemoved {
            run_id: RunId("r1".into()),
            stage_id: stage.id.clone(),
            verify_skip: None,
        })
        .unwrap();
        assert!(j.stage_owners(&stage.id).unwrap().is_empty());
        let (owner, removed) = j.removed_stage(&stage.id).unwrap().unwrap();
        assert_eq!(owner, RunId("r1".into()));
        assert!(removed.accepted);
        assert_eq!(removed.status, StageStatus::Running);
        assert_eq!(removed.progress, 0.5);
        assert_eq!(
            removed.spec, "edited spec",
            "edits replay like the projection"
        );
        assert!(j.removed_stage(&StageId("nope".into())).unwrap().is_none());
    }
    #[test]
    fn instance_id_is_stable_per_journal_and_differs_between_journals() {
        let dir = sambl_natives::scratch::TempGuard::unique("journal-id");
        let path = dir.join("journal.db");
        let first = Journal::open(&path).unwrap().instance_id().unwrap();
        assert_eq!(first.len(), 10);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        let reopened = Journal::open(&path).unwrap();
        assert_eq!(reopened.instance_id().unwrap(), first, "survives a restart");
        assert_eq!(reopened.instance_id().unwrap(), first);
        let other = Journal::open_in_memory().unwrap().instance_id().unwrap();
        assert_ne!(other, first);
        drop(reopened);
    }

    #[test]
    fn alive_stamp_is_overwritten_and_starts_unset() {
        let j = Journal::open_in_memory().unwrap();
        assert_eq!(j.alive_at().unwrap(), None);
        j.set_alive_at(5).unwrap();
        j.set_alive_at(7).unwrap();
        assert_eq!(j.alive_at().unwrap(), Some(7));
        assert_eq!(j.latest_seq().unwrap(), 0, "not an event");
    }

    #[test]
    fn question_attention_clears_when_its_attempt_ends_and_on_explicit_clear() {
        let mut j = Journal::open_in_memory().unwrap();
        let question = |attempt: &str| AttentionItem {
            id: question_attention_id(attempt),
            label: "Which module?".into(),
            kind: Some(ATTENTION_QUESTION.into()),
            attempt_id: Some(attempt.into()),
            ..Default::default()
        };
        for attempt in ["attempt-1", "attempt-2", "attempt-3"] {
            j.append(&Event::AttentionUpserted {
                item: question(attempt),
            })
            .unwrap();
        }
        j.append(&Event::AttemptFinished {
            attempt_id: "attempt-1".into(),
            status: AttemptStatus::Failed,
            finished_at: "1".into(),
            exit_reason: None,
        })
        .unwrap();
        j.append(&Event::AttemptCancelled {
            attempt_id: "attempt-2".into(),
            finished_at: "2".into(),
            reason: "paused".into(),
            worktree: None,
        })
        .unwrap();
        for rebuilt in [false, true] {
            if rebuilt {
                j.rebuild_projections().unwrap();
            }
            let ids: Vec<String> = j.attention().unwrap().into_iter().map(|i| i.id).collect();
            assert_eq!(ids, vec![question_attention_id("attempt-3")]);
        }
        j.append(&Event::AttentionCleared {
            id: question_attention_id("attempt-3"),
        })
        .unwrap();
        assert!(j.attention().unwrap().is_empty());
        j.rebuild_projections().unwrap();
        assert!(j.attention().unwrap().is_empty());
    }

    #[test]
    fn attention_upsert_replaces_same_id() {
        let mut j = Journal::open_in_memory().unwrap();
        let item = |label: &str| AttentionItem {
            id: "a1".into(),
            label: label.into(),
            cost_estimate: None,
            run_id: None,
            ..Default::default()
        };
        j.append(&Event::AttentionUpserted {
            item: item("first"),
        })
        .unwrap();
        j.append(&Event::AttentionUpserted {
            item: item("second"),
        })
        .unwrap();
        let q = j.attention().unwrap();
        assert_eq!(q.len(), 1);
        assert_eq!(q[0].label, "second");
    }

    #[test]
    fn lease_grant_release_tracks_holder() {
        let mut j = Journal::open_in_memory().unwrap();
        let a = AgentId("ag-1".into());
        assert_eq!(j.lease_holder("src/foo.ts").unwrap(), None);
        j.append(&Event::LeaseGranted {
            agent_id: a.clone(),
            path: "src/foo.ts".into(),
        })
        .unwrap();
        assert_eq!(j.lease_holder("src/foo.ts").unwrap(), Some("ag-1".into()));
        j.append(&Event::LeaseReleased {
            agent_id: a,
            path: "src/foo.ts".into(),
        })
        .unwrap();
        assert_eq!(j.lease_holder("src/foo.ts").unwrap(), None);
    }
    #[test]
    fn snapshot_assembles_runs_stages_attention() {
        let mut j = Journal::open_in_memory().unwrap();
        j.append(&Event::RunCreated { run: run() }).unwrap();
        let snap = j.snapshot().unwrap();
        assert_eq!(snap.cursor, 1);
        assert_eq!(snap.runs.len(), 1);
        assert!(snap.stages.is_empty());
        assert!(snap.attention.is_empty());
    }

    #[test]
    fn run_archive_is_durable_and_rebuilt_from_events() {
        let mut j = Journal::open_in_memory().unwrap();
        j.append(&Event::RunCreated { run: run() }).unwrap();
        j.append(&Event::RunArchived {
            run_id: RunId("r1".into()),
            archived: true,
        })
        .unwrap();
        assert!(j.snapshot().unwrap().runs[0].archived);
        j.rebuild_projections().unwrap();
        assert!(j.snapshot().unwrap().runs[0].archived);
    }
    #[test]
    fn attempt_lifecycle_projects_durably() {
        let mut j = Journal::open_in_memory().unwrap();
        let attempt = StageAttempt {
            briefed_knowledge: Vec::new(),
            start_commits: Vec::new(),
            cloud: None,
            handover: None,
            brief_sections: None,
            id: "attempt-1".into(),
            run_id: RunId("r1".into()),
            stage_id: StageId("s1".into()),
            number: 1,
            status: AttemptStatus::Created,
            agent_id: None,
            started_at: None,
            finished_at: None,
            heartbeat_at: None,
            stalled_since: None,
            exit_reason: None,
            worktree: None,
            setup: Vec::new(),
            test_level: None,
        };
        j.append(&Event::AttemptCreated { attempt }).unwrap();
        j.append(&Event::AttemptStarted {
            attempt_id: "attempt-1".into(),
            agent_id: Some(AgentId("agent-1".into())),
            started_at: "2026-09-16T22:00:00Z".into(),
            test_level: None,
        })
        .unwrap();
        j.append(&Event::AttemptHeartbeat {
            attempt_id: "attempt-1".into(),
            heartbeat_at: "2026-09-16T22:01:00Z".into(),
        })
        .unwrap();
        j.append(&Event::AttemptFinished {
            attempt_id: "attempt-1".into(),
            status: AttemptStatus::Succeeded,
            finished_at: "2026-09-16T22:02:00Z".into(),
            exit_reason: None,
        })
        .unwrap();
        let attempts = j.attempts().unwrap();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].status, AttemptStatus::Succeeded);
        assert_eq!(attempts[0].agent_id, Some(AgentId("agent-1".into())));
        assert_eq!(
            attempts[0].heartbeat_at.as_deref(),
            Some("2026-09-16T22:01:00Z")
        );
        assert_eq!(j.snapshot().unwrap().attempts.len(), 1);
    }

    #[test]
    fn agent_spawn_exit_projects_and_clears() {
        use sambl_wire::{Agent, AgentId, Pane, PaneId};
        let mut j = Journal::open_in_memory().unwrap();
        let agent = Agent {
            id: AgentId("ag-1".into()),
            profile: "stub".into(),
            run_id: RunId("r1".into()),
            pane_id: PaneId("p1".into()),
        };
        let pane = Pane {
            sleeping: None,
            trust_accepted: None,
            usage_limit: None,
            id: PaneId("p1".into()),
            run_id: RunId("r1".into()),
            title: "t".into(),
            restart: None,
            account_move: None,
        };
        j.append(&Event::AgentSpawned { agent, pane }).unwrap();
        assert_eq!(j.agents().unwrap().len(), 1);
        assert_eq!(j.panes().unwrap().len(), 1);
        assert_eq!(j.snapshot().unwrap().agents.len(), 1);
        j.append(&Event::AgentExited {
            agent_id: AgentId("ag-1".into()),
            code: 0,
        })
        .unwrap();
        assert!(j.agents().unwrap().is_empty());
        assert_eq!(j.panes().unwrap().len(), 1);
    }
    #[test]
    fn pane_resize_updates_restart_dimensions() {
        let mut journal = Journal::open_in_memory().unwrap();
        let pane_id = PaneId("p1".into());
        journal
            .append(&Event::AgentSpawned {
                agent: Agent {
                    id: AgentId("ag-1".into()),
                    profile: "shell".into(),
                    run_id: RunId("r1".into()),
                    pane_id: pane_id.clone(),
                },
                pane: Pane {
                    sleeping: None,
                    trust_accepted: None,
                    usage_limit: None,
                    id: pane_id.clone(),
                    run_id: RunId("r1".into()),
                    title: "shell".into(),
                    restart: Some(PaneRestart {
                        cwd: "/tmp/work".into(),
                        profile: AgentProfile {
                            name: "shell".into(),
                            binary: "/bin/sh".into(),
                            args: Vec::new(),
                            profile: String::new(),
                            native_session: None,
                            skip_permissions: None,
                            permission_mode: None,
                            allowed_tools: Vec::new(),
                            claude_account: None,
                            claude_fork_from: None,
                        },
                        cols: 80,
                        rows: 24,
                    }),
                    account_move: None,
                },
            })
            .unwrap();
        journal
            .append(&Event::PaneResized {
                pane_id,
                cols: 132,
                rows: 48,
            })
            .unwrap();
        let restart = journal.panes().unwrap()[0].restart.clone().unwrap();
        assert_eq!((restart.cols, restart.rows), (132, 48));
    }

    #[test]
    fn pipeline_order_tracks_stage_events() {
        let mut j = Journal::open_in_memory().unwrap();
        j.append(&Event::RunCreated { run: run() }).unwrap();
        let stage = |id: &str| sambl_wire::Stage {
            id: StageId(id.into()),
            kind: StageKind::Implementor,
            title: id.into(),
            spec: String::new(),
            status: StageStatus::Queued,
            progress: 0.0,
            done_items: 0,
            total_items: 1,
            owner: None,
            gate: false,
            proposed_by: ProposedBy::Human,
            accepted: true,
            auto_accepted: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: String::new(),
            test_level_set_by: None,
            risk_accepted: None,
            auto_added: false,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        };
        let order = |j: &Journal| {
            j.snapshot()
                .unwrap()
                .runs
                .into_iter()
                .next()
                .unwrap()
                .pipeline
                .stages
                .into_iter()
                .map(|s| s.0)
                .collect::<Vec<_>>()
        };
        j.append(&Event::StageAdded {
            run_id: RunId("r1".into()),
            stage: stage("a"),
            after: None,
        })
        .unwrap();
        j.append(&Event::StageAdded {
            run_id: RunId("r1".into()),
            stage: stage("b"),
            after: None,
        })
        .unwrap();
        assert_eq!(order(&j), vec!["a", "b"]);
        // Insert after `a`.
        j.append(&Event::StageAdded {
            run_id: RunId("r1".into()),
            stage: stage("c"),
            after: Some(StageId("a".into())),
        })
        .unwrap();
        assert_eq!(order(&j), vec!["a", "c", "b"]);
        // Move `b` to front; remove `c`; explicit reorder wins.
        j.append(&Event::StageMoved {
            run_id: RunId("r1".into()),
            stage_id: StageId("b".into()),
            to: 0,
        })
        .unwrap();
        assert_eq!(order(&j), vec!["b", "a", "c"]);
        j.append(&Event::StageRemoved {
            run_id: RunId("r1".into()),
            stage_id: StageId("c".into()),
            verify_skip: None,
        })
        .unwrap();
        assert_eq!(order(&j), vec!["b", "a"]);
        j.append(&Event::PlanReordered {
            run_id: RunId("r1".into()),
            order: vec![StageId("a".into()), StageId("b".into())],
        })
        .unwrap();
        assert_eq!(order(&j), vec!["a", "b"]);
        // Accept flips the row flag without touching order.
        j.append(&Event::StageAccepted {
            run_id: RunId("r1".into()),
            stage_id: StageId("a".into()),
            auto: false,
        })
        .unwrap();
        assert_eq!(order(&j), vec!["a", "b"]);
        assert!(j.snapshot().unwrap().stages.iter().all(|s| s.accepted));
        assert!(j
            .snapshot()
            .unwrap()
            .stages
            .iter()
            .all(|s| !s.auto_accepted));
    }

    #[test]
    fn checks_project_finish_and_rebuild() {
        let mut j = Journal::open_in_memory().unwrap();
        let check = Check {
            id: "check-1".into(),
            run_id: RunId("r1".into()),
            purpose: CheckPurpose::FinalVerification,
            stage_id: Some(StageId("verify".into())),
            attempt_id: None,
            level: None,
            mode: Some(FinalVerificationMode::FullSuites),
            commands: vec![CheckCommand {
                repo: String::new(),
                command: "cargo test".into(),
                dir: "C:/plan".into(),
                kind: CheckStepKind::Test,
                remote: false,
                unchanged_since: None,
                knowledge: None,
                limits: Default::default(),
                inputs: Vec::new(),
                light: false,
            }],
            skipped: Vec::new(),
            commit: Some("abc".into()),
            repo_commits: Vec::new(),
            trees: Vec::new(),
            full_requested: false,
            timeout_secs: 60,
            memory_limit: 0,
            log_path: "C:/logs/check-1.log".into(),
            started_at: "1".into(),
            started_by: "daemon".into(),
            waiting_for: None,
            no_slot: None,
            host_wait: None,
            status: CheckState::Running,
            finished_at: None,
            duration_ms: None,
            failing_command: None,
            last_lines: None,
            memory_limit_hit: None,
            checkout_changes: None,
            not_reusable: None,
            results: Vec::new(),
            remote: None,
        };
        j.append(&Event::CheckStarted {
            check: check.clone(),
        })
        .unwrap();
        assert_eq!(j.checks().unwrap(), vec![check.clone()]);
        let finish = CheckFinish {
            check_id: "check-1".into(),
            status: CheckState::Fail,
            finished_at: "9".into(),
            duration_ms: 8,
            failing_command: Some("cargo test".into()),
            last_lines: Some("test failed".into()),
            log_path: check.log_path.clone(),
            memory_limit_hit: None,
            checkout_changes: None,
            not_reusable: None,
            results: vec![CheckStepResult {
                index: 0,
                status: CheckState::Fail,
                duration_ms: 8,
                detail: Some("exited with code 101".into()),
                host: None,
                peak_commit: None,
            }],
            remote: None,
        };
        j.append(&Event::CheckFinished {
            finish: finish.clone(),
        })
        .unwrap();
        // The event reads back flat: status and log path next to the kind.
        let stored = j.read_after(0, 10).unwrap().pop().unwrap();
        let json = serde_json::to_value(&stored.event).unwrap();
        assert_eq!(json["kind"], "check-finished");
        assert_eq!(json["status"], "fail");
        assert_eq!(json["log_path"], "C:/logs/check-1.log");
        let finished = j.check("check-1").unwrap().unwrap();
        assert_eq!(finished.status, CheckState::Fail);
        assert_eq!(finished.last_lines.as_deref(), Some("test failed"));
        assert_eq!(finished.results.len(), 1);
        j.rebuild_projections().unwrap();
        assert_eq!(
            j.checks_of_run(&RunId("r1".into())).unwrap(),
            vec![finished]
        );
        assert_eq!(j.snapshot().unwrap().checks.len(), 1);
        assert!(j.checks_of_run(&RunId("r2".into())).unwrap().is_empty());
    }

    /// `sambl check status` without `--check` finds the newest check of
    /// the attempt (else the plan) through an index, under the daemon
    /// lock; it used to read and parse every check (2026-11-01: 4,688
    /// checks, 22 MB, minutes on a PC paging hard, the daemon killed).
    #[test]
    fn the_latest_check_of_an_attempt_or_plan_reads_through_an_index() {
        let mut j = Journal::open_in_memory().unwrap();
        let started = |id: &str, run: &str, attempt: Option<&str>| {
            let check: Check = serde_json::from_value(serde_json::json!({
                "id": id, "run_id": run, "purpose": "attempt",
                "attempt_id": attempt, "commands": [], "timeout_secs": 60,
                "memory_limit": 0, "log_path": "C:/logs/x.log", "started_at": "1",
                "started_by": "daemon", "status": "running",
            }))
            .unwrap();
            Event::CheckStarted { check }
        };
        j.append(&started("check-1", "r1", Some("attempt-1")))
            .unwrap();
        j.append(&started("check-2", "r1", Some("attempt-2")))
            .unwrap();
        j.append(&started("check-3", "r1", Some("attempt-1")))
            .unwrap();
        j.append(&started("check-4", "r2", None)).unwrap();
        let id = |found: Option<Check>| found.map(|check| check.id);
        assert_eq!(
            id(j.latest_check(Some("attempt-1"), None).unwrap()).as_deref(),
            Some("check-3")
        );
        assert_eq!(
            id(j.latest_check(Some("attempt-2"), Some("r2")).unwrap()).as_deref(),
            Some("check-2")
        );
        assert_eq!(
            id(j.latest_check(None, Some("r1")).unwrap()).as_deref(),
            Some("check-3")
        );
        assert_eq!(
            id(j.latest_check(None, Some("r2")).unwrap()).as_deref(),
            Some("check-4")
        );
        assert_eq!(j.latest_check(Some("attempt-9"), None).unwrap(), None);
        assert_eq!(j.latest_check(None, None).unwrap(), None);

        let plan = |sql: &str| -> String {
            let mut stmt = j
                .conn
                .prepare(&format!("EXPLAIN QUERY PLAN {sql}"))
                .unwrap();
            let rows = stmt.query_map([], |row| row.get::<_, String>(3)).unwrap();
            rows.map(Result::unwrap).collect::<Vec<_>>().join("; ")
        };
        let by_attempt = plan(
            "SELECT payload FROM checks
             WHERE CASE WHEN json_valid(payload) THEN json_extract(payload, '$.attempt_id') END = 'a'
             ORDER BY rowid DESC LIMIT 1",
        );
        assert!(by_attempt.contains("INDEX checks_attempt"), "{by_attempt}");
        let by_run =
            plan("SELECT payload FROM checks WHERE run_id = 'r' ORDER BY rowid DESC LIMIT 1");
        assert!(by_run.contains("INDEX checks_run"), "{by_run}");
    }
}
