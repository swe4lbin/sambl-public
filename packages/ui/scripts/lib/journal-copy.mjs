// A byte copy of a journal, made safe to serve from a test daemon (docs/mobile/phone-diagnosis.md,
// docs/verification/perf/README.md). The live file is only ever copied, never opened as a database.
//
// `copyJournal` copies <source>/<key>.db (+ -wal) into <dataDir>/journals. `sanitizeJournal` then
// points everything the copy knows about the outside world at `nowhere`: a new journal id (another
// worktree namespace), every plan paused, run roots, plan and worker checkouts and pane folders at a
// folder that does not exist, workspace worktree roots at `worktreeRoot`. It drops phone push keys
// and subscriptions and rewrites the remote-access settings to `remote` (or turns remote access
// off), so a test daemon never binds the live remote port or pushes to a real phone.
import path from 'node:path';
import { copyFileSync, existsSync, readdirSync, statSync } from 'node:fs';
import { DatabaseSync } from 'node:sqlite';

/** The most recently written journal key in `dir` (`<key>.db`). */
export function newestJournalKey(dir) {
  return readdirSync(dir)
    .filter((f) => f.endsWith('.db'))
    .map((f) => {
      const wal = path.join(dir, `${f}-wal`);
      const at = Math.max(statSync(path.join(dir, f)).mtimeMs, existsSync(wal) ? statSync(wal).mtimeMs : 0);
      return { key: f.slice(0, -3), at };
    })
    .sort((a, b) => b.at - a.at)[0]?.key ?? null;
}

/** Copy `<source>/<key>.db` (+ `-wal`) to `<journals>/<as>.db` (the key the test daemon uses); returns the copy's path. */
export function copyJournal(source, key, journals, as = key) {
  const target = path.join(journals, `${as}.db`);
  copyFileSync(path.join(source, `${key}.db`), target);
  if (existsSync(path.join(source, `${key}.db-wal`))) copyFileSync(path.join(source, `${key}.db-wal`), `${target}-wal`);
  return target;
}

/**
 * Make the copy at `file` safe for a test daemon. `remote`: the remote settings the copy should
 * have (`{ enabled, listen, public_url }`), or null to turn remote access off.
 */
export function sanitizeJournal(file, { nowhere, worktreeRoot, remote = null }) {
  const db = new DatabaseSync(file);
  const away = nowhere.replace(/\\/g, '/');
  db.exec('PRAGMA journal_mode=WAL;');
  db.prepare("UPDATE journal_meta SET value = 'perf' || substr(value, 1, 6) WHERE key = 'journal_id'").run();
  const pushKeys = db.prepare("DELETE FROM journal_meta WHERE key LIKE 'push%'").run().changes;
  const runs = db.prepare('SELECT id, payload FROM runs').all();
  const setRun = db.prepare('UPDATE runs SET payload = ? WHERE id = ?');
  for (const { id, payload } of runs) {
    const run = JSON.parse(payload);
    run.root = `${away}/${id}`;
    run.paused = true;
    for (const plan of run.branches ?? []) plan.worktree = `${away}/plans/${id}/${plan.repo ?? ''}`;
    if (run.session) run.session.cwd = `${away}/sessions/${id}`;
    setRun.run(JSON.stringify(run), id);
  }
  const attempts = db.prepare('SELECT id, payload FROM attempts').all();
  const setAttempt = db.prepare('UPDATE attempts SET payload = ? WHERE id = ?');
  for (const { id, payload } of attempts) {
    const attempt = JSON.parse(payload);
    if (attempt.worktree) {
      attempt.worktree.path = `${away}/worktrees/${id}`;
      for (const repo of attempt.worktree.repos ?? []) repo.path = `${away}/worktrees/${id}/${repo.repo}`;
    }
    setAttempt.run(JSON.stringify(attempt), id);
  }
  const panes = db.prepare('SELECT id, payload FROM panes').all();
  const setPane = db.prepare('UPDATE panes SET payload = ? WHERE id = ?');
  for (const { id, payload } of panes) {
    const pane = JSON.parse(payload);
    if (pane.restart) pane.restart.cwd = `${away}/panes/${id}`;
    setPane.run(JSON.stringify(pane), id);
  }
  const settings = db.prepare("SELECT key, payload FROM settings WHERE key LIKE 'workspace:%'").all();
  const setSettings = db.prepare('UPDATE settings SET payload = ? WHERE key = ?');
  for (const { key, payload } of settings) {
    const value = JSON.parse(payload);
    if (value.worktree_root) value.worktree_root = worktreeRoot;
    setSettings.run(JSON.stringify(value), key);
  }
  // Remote access lives in the event log: every remote-settings-changed event gets the test's own.
  const wanted = remote ?? { enabled: false, listen: '127.0.0.1:1', public_url: '' };
  const remoteEvents = db.prepare("SELECT seq, payload FROM events WHERE kind = 'remote-settings-changed'").all();
  const setEvent = db.prepare('UPDATE events SET payload = ? WHERE seq = ?');
  for (const { seq, payload } of remoteEvents) {
    const event = JSON.parse(payload);
    event.settings = { ...event.settings, ...wanted };
    setEvent.run(JSON.stringify(event), seq);
  }
  let addedRemote = false;
  if (remote && !remoteEvents.length) {
    db.prepare("INSERT INTO events (kind, payload) VALUES ('remote-settings-changed', ?)").run(JSON.stringify({ kind: 'remote-settings-changed', settings: remote }));
    addedRemote = true;
  }
  db.exec('PRAGMA wal_checkpoint(TRUNCATE);');
  db.close();
  return { runs: runs.length, attempts: attempts.length, panes: panes.length, push_keys_dropped: pushKeys, remote_events: remoteEvents.length, remote_event_added: addedRemote };
}

/** Size, event count and schema version of a journal file (read only). */
export function journalFacts(file) {
  const size = (f) => (existsSync(f) ? statSync(f).size : 0);
  const db = new DatabaseSync(file, { readOnly: true });
  const events = db.prepare('SELECT COUNT(*) AS n FROM events').get().n;
  const maxSeq = db.prepare('SELECT MAX(seq) AS n FROM events').get().n;
  const version = db.prepare("SELECT value FROM journal_meta WHERE key = 'schema_version'").get()?.value;
  db.close();
  return { bytes: size(file) + size(`${file}-wal`), events, max_seq: maxSeq, schema_version: version };
}
