//! Check the schema-5 journal migration on a COPY of a journal.
//!
//!   cargo run -p sambl-journal --example migrate_check -- <copy.db> [<report.json>]
//!
//! `<copy.db>` (with its `-wal` beside it) is changed in place: never pass the
//! live journal. The tool works on two scratch clones next to it:
//! - `baseline`: stamped as schema 5 (the current one) so `Journal::open` skips the migration,
//!   then its projections are rebuilt from the full event log;
//! - the copy itself: opened with `Journal::open`, which migrates it (timed),
//!   then its projections are rebuilt from the compacted event log.
//!
//! It prints (and writes as JSON) the file sizes, event counts per kind before
//! and after, the migration time, and, per plan, whether the two rebuilt
//! snapshots and the copy's stored projections agree.
use rusqlite::Connection;
use sambl_journal::Journal;
use sambl_wire::Snapshot;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let copy = PathBuf::from(
        args.first()
            .expect("usage: migrate_check <copy.db> [<report.json>]"),
    );
    let report_path = args.get(1).map(PathBuf::from);
    assert!(copy.is_file(), "{} is not a file", copy.display());
    let live = std::env::var_os("APPDATA")
        .map(|appdata| PathBuf::from(appdata).join("sambl").join("journals"));
    if let (Some(live), Some(parent)) = (live, copy.parent()) {
        assert!(
            !same_dir(&live, parent),
            "refusing to touch a journal in the live journals folder"
        );
    }

    // Before: sizes of the untouched copy, then counts from a byte clone of
    // it, so the copy is first opened by the migration itself.
    let sizes_before = sizes(&copy);
    let baseline = sibling(&copy, "baseline");
    clone_db(&copy, &baseline);
    let counts_before = counts(&baseline);
    let version_before = meta(&baseline, "schema_version");

    // Baseline: skip the migration, rebuild from every event.
    {
        let conn = Connection::open(&baseline).unwrap();
        conn.execute(
            "INSERT INTO journal_meta (key, value) VALUES ('schema_version', '5')
               ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [],
        )
        .unwrap();
    }
    let mut base = Journal::open(&baseline).expect("open baseline");
    let stored_before = base.snapshot().expect("stored snapshot");
    base.rebuild_projections().expect("rebuild baseline");
    let rebuilt_before = base.snapshot().expect("baseline snapshot");
    drop(base);

    // The migration itself, timed like a daemon start would see it.
    let started = Instant::now();
    let mut migrated = Journal::open(&copy).expect("open (migrates)");
    let migration_ms = started.elapsed().as_secs_f64() * 1000.0;
    let version_after = migrated.schema_version().unwrap();
    let stored_after = migrated.snapshot().expect("stored snapshot after");
    let started = Instant::now();
    migrated.rebuild_projections().expect("rebuild migrated");
    let rebuild_ms = started.elapsed().as_secs_f64() * 1000.0;
    let rebuilt_after = migrated.snapshot().expect("migrated snapshot");
    drop(migrated);
    let sizes_after = sizes(&copy);
    let counts_after = counts(&copy);

    let plans = compare_plans(&rebuilt_before, &rebuilt_after);
    let stored_equal = normalized(&stored_before) == normalized(&stored_after);
    let rebuilt_equal = normalized(&rebuilt_before) == normalized(&rebuilt_after);
    let stored_vs_rebuilt = normalized(&stored_before) == normalized(&rebuilt_before);
    let differing: Vec<&Value> = plans.iter().filter(|plan| plan["equal"] != true).collect();

    let report = json!({
        "copy": copy.display().to_string(),
        "schema_before": version_before,
        "schema_after": version_after,
        "sizes_before": sizes_before,
        "sizes_after": sizes_after,
        "events_before": counts_before,
        "events_after": counts_after,
        "migration_ms": migration_ms,
        "rebuild_after_ms": rebuild_ms,
        "stored_projections_unchanged": stored_equal,
        "rebuilt_snapshots_equal": rebuilt_equal,
        "stored_matches_full_rebuild": stored_vs_rebuilt,
        "plans_compared": plans.len(),
        "plans_differing": differing,
        "plans": plans,
    });
    println!(
        "schema {version_before:?} -> {version_after}; migration {migration_ms:.0} ms; events {} -> {}; bytes {} -> {}",
        counts_before["total"], counts_after["total"], sizes_before["total"], sizes_after["total"]
    );
    println!(
        "rebuilt snapshots equal: {rebuilt_equal}; stored projections unchanged: {stored_equal}; stored = full rebuild: {stored_vs_rebuilt}; plans {} ({} differ)",
        report["plans_compared"],
        report["plans_differing"].as_array().map_or(0, Vec::len)
    );
    if let Some(path) = report_path {
        std::fs::write(&path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
        println!("report: {}", path.display());
    }
    let _ = std::fs::remove_file(&baseline);
    let _ = std::fs::remove_file(format!("{}-wal", baseline.display()));
    let _ = std::fs::remove_file(format!("{}-shm", baseline.display()));
    if !rebuilt_equal {
        std::process::exit(1);
    }
}

fn same_dir(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => false,
    }
}

fn sibling(path: &Path, tag: &str) -> PathBuf {
    let name = path.file_name().unwrap().to_string_lossy();
    path.with_file_name(format!("{tag}-{name}"))
}

/// A byte clone of the database and its WAL (the shared-memory index is
/// rebuilt from the WAL on open).
fn clone_db(from: &Path, to: &Path) {
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", to.display()));
    }
    std::fs::copy(from, to).unwrap();
    let wal = format!("{}-wal", from.display());
    if Path::new(&wal).is_file() {
        std::fs::copy(&wal, format!("{}-wal", to.display())).unwrap();
    }
}

fn file_len(path: String) -> u64 {
    std::fs::metadata(path).map(|meta| meta.len()).unwrap_or(0)
}

fn sizes(db: &Path) -> Value {
    let base = db.display().to_string();
    let (main, wal) = (file_len(base.clone()), file_len(format!("{base}-wal")));
    json!({ "db": main, "wal": wal, "total": main + wal })
}

fn counts(db: &Path) -> Value {
    let conn = Connection::open(db).unwrap();
    let mut stmt = conn
        .prepare("SELECT kind, COUNT(*) FROM events GROUP BY kind ORDER BY 2 DESC")
        .unwrap();
    let mut kinds = BTreeMap::new();
    let mut total = 0u64;
    for row in stmt
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?))
        })
        .unwrap()
    {
        let (kind, n) = row.unwrap();
        total += n;
        kinds.insert(kind, n);
    }
    let outbox: Option<u64> = conn
        .query_row("SELECT COUNT(*) FROM outbox", [], |row| row.get(0))
        .ok();
    let max_seq: Option<u64> = conn
        .query_row("SELECT MAX(seq) FROM events", [], |row| row.get(0))
        .ok();
    json!({ "total": total, "max_seq": max_seq, "outbox_rows": outbox, "by_kind": kinds })
}

fn meta(db: &Path, key: &str) -> Option<String> {
    let conn = Connection::open(db).unwrap();
    conn.query_row(
        "SELECT value FROM journal_meta WHERE key = ?1",
        [key],
        |row| row.get(0),
    )
    .ok()
}

/// A snapshot as JSON with the cursor left out (it is the latest seq, which
/// the migration keeps anyway) and every table sorted by id.
fn normalized(snapshot: &Snapshot) -> Value {
    let mut value = serde_json::to_value(snapshot).unwrap();
    value.as_object_mut().unwrap().remove("cursor");
    if let Some(object) = value.as_object_mut() {
        for (_, table) in object.iter_mut() {
            if let Some(rows) = table.as_array_mut() {
                rows.sort_by_key(|row| row.get("id").map(Value::to_string).unwrap_or_default());
            }
        }
    }
    value
}

/// Per plan: its run row, stages, attempts, messages, panes and attention,
/// before and after.
fn compare_plans(before: &Snapshot, after: &Snapshot) -> Vec<Value> {
    let (before, after) = (normalized(before), normalized(after));
    let empty = Vec::new();
    let rows = |snapshot: &Value, table: &str, run: &str| -> Vec<Value> {
        snapshot[table]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .filter(|row| row["run_id"] == run || (table == "runs" && row["id"] == run))
            .cloned()
            .collect()
    };
    let stages = |snapshot: &Value, run: &Value| -> Vec<Value> {
        let ids: Vec<&Value> = run["pipeline"]["stages"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .collect();
        snapshot["stages"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .filter(|stage| ids.contains(&&stage["id"]))
            .cloned()
            .collect()
    };
    let mut out = Vec::new();
    for run in before["runs"].as_array().unwrap_or(&empty) {
        let id = run["id"].as_str().unwrap_or_default();
        let mut differs = Vec::new();
        for table in [
            "runs",
            "attempts",
            "messages",
            "panes",
            "attention",
            "artifacts",
        ] {
            if rows(&before, table, id) != rows(&after, table, id) {
                differs.push(table.to_string());
            }
        }
        let run_after = after["runs"]
            .as_array()
            .unwrap_or(&empty)
            .iter()
            .find(|row| row["id"] == id)
            .cloned()
            .unwrap_or(Value::Null);
        if stages(&before, run) != stages(&after, &run_after) {
            differs.push("stages".into());
        }
        out.push(json!({
            "run_id": id,
            "title": run["title"],
            "archived": run["archived"],
            "stages": stages(&before, run).len(),
            "attempts": rows(&before, "attempts", id).len(),
            "messages": rows(&before, "messages", id).len(),
            "equal": differs.is_empty(),
            "differs": differs,
        }));
    }
    out
}
