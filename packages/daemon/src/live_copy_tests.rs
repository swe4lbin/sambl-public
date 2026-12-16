//! This build on a byte copy of a live journal (`SAMBL_LIVE_COPY`): it
//! opens (migrating it), raises no restart-recovery item, skips no row,
//! keeps every plan, stage and attempt, and serves `GET /snapshot`,
//! `?full=1` and a `/stream` replay from cursor 0. Ignored: run by hand
//! before landing a change that may touch decoding, e.g.
//!
//!   SAMBL_LIVE_COPY=<scratch>/<key>.db cargo test -p sambl-daemon --lib -- \
//!     --ignored --nocapture a_live_journal_copy
//!
//! with the copy's `-wal` (and `-shm`) beside it, copied while the daemon
//! runs. Never point it at the live journal itself: the test works on a
//! clone next to the copy (`daemon-<key>.db`), whose run roots, checkout
//! and pane folders are first pointed at a folder that does not exist, and
//! whose plans are paused, so restart recovery cannot touch real
//! checkouts, and agents are test fakes. Whether the stored projections
//! equal a replay of the event log is `sambl-journal`'s `migrate_check`
//! example.

use super::*;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// Rows per projection table: what must survive the open.
fn counts(db: &Path) -> serde_json::Value {
    let conn = rusqlite::Connection::open(db).unwrap();
    let count = |table: &str| -> u64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |row| {
            row.get(0)
        })
        .unwrap()
    };
    let version: Option<String> = conn
        .query_row(
            "SELECT value FROM journal_meta WHERE key = 'schema_version'",
            [],
            |row| row.get(0),
        )
        .ok();
    serde_json::json!({
        "schema": version,
        "events": count("events"),
        "runs": count("runs"),
        "stages": count("stages"),
        "attempts": count("attempts"),
        "briefs": count("briefs"),
        "panes": count("panes"),
    })
}

/// Point every folder the copy knows at `nowhere` and pause its plans (as
/// `measure-daemon-perf.mjs` does), in a new worktree namespace.
pub(super) fn isolate(db: &Path, nowhere: &str, worktrees: &Path) {
    let conn = rusqlite::Connection::open(db).unwrap();
    conn.execute(
        "UPDATE journal_meta SET value = 'copy' || substr(value, 1, 6) WHERE key = 'journal_id'",
        [],
    )
    .unwrap();
    let rows = |table: &str| -> Vec<(String, String)> {
        let mut stmt = conn
            .prepare(&format!("SELECT id, payload FROM {table}"))
            .unwrap();
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    };
    let set = |table: &str, id: &str, value: &serde_json::Value| {
        conn.execute(
            &format!("UPDATE {table} SET payload = ?1 WHERE id = ?2"),
            rusqlite::params![value.to_string(), id],
        )
        .unwrap();
    };
    for (id, payload) in rows("runs") {
        let mut run: serde_json::Value = serde_json::from_str(&payload).unwrap();
        run["root"] = format!("{nowhere}/{id}").into();
        run["paused"] = true.into();
        if let Some(branches) = run.get_mut("branches").and_then(|b| b.as_array_mut()) {
            for plan in branches {
                let repo = plan["repo"].as_str().unwrap_or_default().to_string();
                plan["worktree"] = format!("{nowhere}/plans/{id}/{repo}").into();
            }
        }
        if run["session"].is_object() {
            run["session"]["cwd"] = format!("{nowhere}/sessions/{id}").into();
        }
        set("runs", &id, &run);
    }
    for (id, payload) in rows("attempts") {
        let mut attempt: serde_json::Value = serde_json::from_str(&payload).unwrap();
        if attempt["worktree"].is_object() {
            attempt["worktree"]["path"] = format!("{nowhere}/worktrees/{id}").into();
            if let Some(repos) = attempt["worktree"]
                .get_mut("repos")
                .and_then(|r| r.as_array_mut())
            {
                for repo in repos {
                    let name = repo["repo"].as_str().unwrap_or_default().to_string();
                    repo["path"] = format!("{nowhere}/worktrees/{id}/{name}").into();
                }
            }
        }
        set("attempts", &id, &attempt);
    }
    for (id, payload) in rows("panes") {
        let mut pane: serde_json::Value = serde_json::from_str(&payload).unwrap();
        if pane["restart"].is_object() {
            pane["restart"]["cwd"] = format!("{nowhere}/panes/{id}").into();
        }
        set("panes", &id, &pane);
    }
    let mut stmt = conn
        .prepare("SELECT key, payload FROM settings WHERE key LIKE 'workspace:%'")
        .unwrap();
    let settings: Vec<(String, String)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    drop(stmt);
    for (key, payload) in settings {
        let mut value: serde_json::Value = serde_json::from_str(&payload).unwrap();
        if value.get("worktree_root").is_some() {
            value["worktree_root"] = worktrees.to_string_lossy().into_owned().into();
            conn.execute(
                "UPDATE settings SET payload = ?1 WHERE key = ?2",
                rusqlite::params![value.to_string(), key],
            )
            .unwrap();
        }
    }
}

/// One request with the API token on its own connection: (head, body).
fn get(addr: std::net::SocketAddr, token: &str, target: &str) -> (String, String) {
    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(60)))
        .unwrap();
    let mut reader = BufReader::new(&stream);
    (&stream)
        .write_all(
            format!(
                "GET {target} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
    let mut head = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0, "closed: {head}");
        if line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    let mut body = String::new();
    std::io::Read::read_to_string(&mut reader, &mut body).unwrap();
    (head, body)
}

#[test]
#[ignore = "needs SAMBL_LIVE_COPY: a byte copy of a live journal"]
fn a_live_journal_copy_opens_serves_snapshots_and_replays_from_zero() {
    let source = PathBuf::from(std::env::var_os("SAMBL_LIVE_COPY").expect("SAMBL_LIVE_COPY"));
    let live = std::env::var_os("APPDATA")
        .map(|appdata| PathBuf::from(appdata).join("sambl").join("journals"));
    let folder = source.parent().unwrap().to_path_buf();
    assert!(
        live.is_none_or(|live| live.canonicalize().ok() != folder.canonicalize().ok()),
        "refusing to work in the live journals folder"
    );
    let name = source.file_name().unwrap().to_string_lossy().into_owned();
    let db = folder.join(format!("daemon-{name}"));
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
        let from = format!("{}{suffix}", source.display());
        if Path::new(&from).is_file() {
            std::fs::copy(&from, format!("{}{suffix}", db.display())).unwrap();
        }
    }
    let worktrees = folder.join("worktrees");
    let nowhere = folder.join("nowhere").to_string_lossy().replace('\\', "/");
    isolate(&db, &nowhere, &worktrees);
    let before = counts(&db);
    println!("before: {before}");

    crate::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    std::env::set_var("SAMBL_WORKTREE_ROOT", &worktrees);
    let token = "live-copy-token";
    let opened = std::time::Instant::now();
    let mut daemon =
        Daemon::open_http(&db, "http://127.0.0.1:1", Some(token.into())).expect("open the copy");
    let open_ms = opened.elapsed().as_millis();
    // Nothing woken while the stream polls.
    daemon.wake_tuning.concurrency = 0;
    let skipped = daemon.journal.take_skipped_rows();
    let recovery = daemon
        .journal
        .attention()
        .unwrap()
        .into_iter()
        .find(|item| item.id == crate::reconcile::RECOVERY_ATTENTION_ID);
    let latest = daemon.journal.latest_seq().unwrap();
    let after = counts(&db);
    println!("after open ({open_ms} ms): {after}");
    assert!(skipped.is_empty(), "rows skipped on open: {skipped:?}");
    assert!(recovery.is_none(), "restart recovery item: {recovery:?}");
    for table in ["runs", "stages", "attempts", "briefs"] {
        assert_eq!(before[table], after[table], "{table}");
    }
    assert_eq!(after["schema"], "5");

    let shared = Arc::new(Mutex::new(daemon));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    {
        let shared = Arc::clone(&shared);
        let wants: Arc<Option<String>> = Arc::new(Some(token.into()));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (shared, via) = (Arc::clone(&shared), Via::Local(Arc::clone(&wants), None));
                std::thread::spawn(move || handle(stream, shared, via));
            }
        });
    }
    let mut sizes = Vec::new();
    for target in ["/snapshot", "/snapshot?full=1"] {
        let started = std::time::Instant::now();
        let (head, body) = get(addr, token, target);
        assert!(head.starts_with("HTTP/1.1 200"), "{target}: {head} {body}");
        let snapshot: sambl_wire::Snapshot =
            serde_json::from_str(&body).unwrap_or_else(|e| panic!("{target}: {e}"));
        sizes.push(format!(
            "{target}: {} bytes in {} ms, {} runs, {} stages, {} attempts, {} briefs ({} dismissed)",
            body.len(),
            started.elapsed().as_millis(),
            snapshot.runs.len(),
            snapshot.stages.len(),
            snapshot.attempts.len(),
            snapshot.briefs.len(),
            snapshot
                .briefs
                .iter()
                .filter(|brief| brief.status == sambl_wire::BriefStatus::Dismissed)
                .count()
        ));
        if target.ends_with("full=1") {
            assert_eq!(serde_json::json!(snapshot.runs.len()), after["runs"]);
            assert_eq!(serde_json::json!(snapshot.stages.len()), after["stages"]);
            assert_eq!(
                serde_json::json!(snapshot.attempts.len()),
                after["attempts"]
            );
        }
    }
    for line in &sizes {
        println!("{line}");
    }

    // The stream from cursor 0 until the last event, every frame decoded.
    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(30)))
        .unwrap();
    (&stream)
        .write_all(
            format!(
                "GET /stream?cursor=0 HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {token}\r\n\r\n"
            )
            .as_bytes(),
        )
        .unwrap();
    let started = std::time::Instant::now();
    let mut reader = BufReader::new(&stream);
    let (mut frames, mut last) = (0u64, 0u64);
    while last < latest {
        let mut line = String::new();
        assert!(
            reader.read_line(&mut line).unwrap() > 0,
            "stream closed at seq {last} of {latest}"
        );
        if let Some(json) = line.strip_prefix("data: ") {
            let event: sambl_wire::SequencedEvent = serde_json::from_str(json.trim())
                .unwrap_or_else(|e| panic!("frame after seq {last}: {e}"));
            assert!(event.seq > last, "out of order");
            last = event.seq;
            frames += 1;
        }
    }
    println!(
        "stream replay: {frames} events up to seq {latest} in {} ms",
        started.elapsed().as_millis()
    );
    drop(stream);
    let skipped = shared.lock().unwrap().journal.take_skipped_rows();
    assert!(
        skipped.is_empty(),
        "rows skipped while serving: {skipped:?}"
    );
}

/// `tick_briefs` on a copy of a live journal, its parts timed: run by hand
/// like the test above (same `SAMBL_LIVE_COPY`) when the poll logs it slow.
/// The copy is opened isolated, then its plans get their own folders and
/// paused flags back (plan tips are read from the real checkouts' ref
/// files, read only). Land previews stay queued (serving), never run.
#[test]
#[ignore = "needs SAMBL_LIVE_COPY: a byte copy of a live journal"]
fn a_live_journal_copy_times_tick_briefs() {
    let source = PathBuf::from(std::env::var_os("SAMBL_LIVE_COPY").expect("SAMBL_LIVE_COPY"));
    let live = std::env::var_os("APPDATA")
        .map(|appdata| PathBuf::from(appdata).join("sambl").join("journals"));
    let folder = source.parent().unwrap().to_path_buf();
    assert!(
        live.is_none_or(|live| live.canonicalize().ok() != folder.canonicalize().ok()),
        "refusing to work in the live journals folder"
    );
    let name = source.file_name().unwrap().to_string_lossy().into_owned();
    let db = folder.join(format!("ticks-{name}"));
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
        let from = format!("{}{suffix}", source.display());
        if Path::new(&from).is_file() {
            std::fs::copy(&from, format!("{}{suffix}", db.display())).unwrap();
        }
    }
    let original: Vec<(String, String)> = {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let mut stmt = conn.prepare("SELECT id, payload FROM runs").unwrap();
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    };
    let worktrees = folder.join("worktrees");
    let nowhere = folder.join("nowhere").to_string_lossy().replace('\\', "/");
    isolate(&db, &nowhere, &worktrees);
    crate::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    std::env::set_var("SAMBL_WORKTREE_ROOT", &worktrees);
    let mut daemon = Daemon::open_http(&db, "http://127.0.0.1:1", Some("t".into())).unwrap();
    daemon.wake_tuning.concurrency = 0;
    daemon.serving = true;
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        for (id, payload) in &original {
            conn.execute(
                "UPDATE runs SET payload = ?1 WHERE id = ?2",
                rusqlite::params![payload, id],
            )
            .unwrap();
        }
    }
    let clock = Arc::new(std::sync::atomic::AtomicU64::new(Daemon::now_millis()));
    let read = Arc::clone(&clock);
    daemon.set_clock(Arc::new(move || {
        read.load(std::sync::atomic::Ordering::SeqCst)
    }));
    let open = daemon.journal.open_briefs().unwrap().len();
    println!("open briefs: {open}");
    let mut totals = Vec::new();
    for round in 0..8 {
        // Every other round something was journaled, as on a busy daemon.
        if round % 2 == 1 {
            daemon
                .journal
                .append(&sambl_wire::Event::AttemptHeartbeat {
                    attempt_id: "attempt-bench".into(),
                    heartbeat_at: "0".into(),
                })
                .unwrap();
        }
        clock.fetch_add(5_001, std::sync::atomic::Ordering::SeqCst);
        let started = std::time::Instant::now();
        let seqs = daemon.tick_briefs().unwrap();
        let ms = started.elapsed().as_secs_f64() * 1000.0;
        println!(
            "tick {round}: {ms:.1} ms, {} events: {}",
            seqs.len(),
            crate::briefs::laps_text(&daemon.briefs.last_tick)
        );
        totals.push(ms);
        if let Some(job) = daemon.take_plan_tips() {
            let started = std::time::Instant::now();
            let read = job.run();
            println!(
                "  plan tips read outside the lock: {:.1} ms",
                started.elapsed().as_secs_f64() * 1000.0
            );
            daemon.apply_plan_tips(read);
        }
    }
    // Ticks between the 5-s daemon brief syncs.
    for round in 0..3 {
        clock.fetch_add(500, std::sync::atomic::Ordering::SeqCst);
        let started = std::time::Instant::now();
        daemon.tick_briefs().unwrap();
        println!(
            "between syncs {round}: {:.1} ms: {}",
            started.elapsed().as_secs_f64() * 1000.0,
            crate::briefs::laps_text(&daemon.briefs.last_tick)
        );
    }
    println!("ticks (ms): {totals:?}");
}

/// `sambl plan archive` on a copy of a live journal, every lock hold of
/// it timed: run by hand like the tests above (same `SAMBL_LIVE_COPY`).
/// Archives `SAMBL_ARCHIVE_RUNS` (comma-separated), else the three newest
/// open plans of the workspace with the most open plans, one by one, then
/// restores them, then all at once. The copy is opened isolated, then its
/// plans get their workspace roots back (so workspaces are whole again and
/// the Git of held merges and knowledge reads the real repos, read only);
/// plans stay paused (nothing dispatches), their checkouts point nowhere,
/// no agent runs and nothing is swept (serving, the sweep is left owed).
#[test]
#[ignore = "needs SAMBL_LIVE_COPY: a byte copy of a live journal"]
fn a_live_journal_copy_times_archive() {
    let source = PathBuf::from(std::env::var_os("SAMBL_LIVE_COPY").expect("SAMBL_LIVE_COPY"));
    let live = std::env::var_os("APPDATA")
        .map(|appdata| PathBuf::from(appdata).join("sambl").join("journals"));
    let folder = source.parent().unwrap().to_path_buf();
    assert!(
        live.is_none_or(|live| live.canonicalize().ok() != folder.canonicalize().ok()),
        "refusing to work in the live journals folder"
    );
    let name = source.file_name().unwrap().to_string_lossy().into_owned();
    let db = folder.join(format!("archive-{name}"));
    for suffix in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{suffix}", db.display()));
        let from = format!("{}{suffix}", source.display());
        if Path::new(&from).is_file() {
            std::fs::copy(&from, format!("{}{suffix}", db.display())).unwrap();
        }
    }
    let original: Vec<(String, String)> = {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let mut stmt = conn.prepare("SELECT id, payload FROM runs").unwrap();
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap();
        rows.collect::<Result<_, _>>().unwrap()
    };
    let worktrees = folder.join("worktrees");
    let nowhere = folder.join("nowhere").to_string_lossy().replace('\\', "/");
    isolate(&db, &nowhere, &worktrees);
    crate::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    std::env::set_var("SAMBL_WORKTREE_ROOT", &worktrees);
    let mut daemon = Daemon::open_http(&db, "http://127.0.0.1:1", Some("t".into())).unwrap();
    daemon.wake_tuning.concurrency = 0;
    daemon.serving = true;
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        for (id, payload) in &original {
            let before: serde_json::Value = serde_json::from_str(payload).unwrap();
            let now: String = conn
                .query_row("SELECT payload FROM runs WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .unwrap();
            let mut run: serde_json::Value = serde_json::from_str(&now).unwrap();
            run["root"] = before["root"].clone();
            conn.execute(
                "UPDATE runs SET payload = ?1 WHERE id = ?2",
                rusqlite::params![run.to_string(), id],
            )
            .unwrap();
        }
    }
    let runs = daemon.journal.runs().unwrap();
    let chosen: Vec<sambl_wire::RunId> = match std::env::var("SAMBL_ARCHIVE_RUNS") {
        Ok(list) => list
            .split(',')
            .map(|id| sambl_wire::RunId(id.trim().into()))
            .collect(),
        Err(_) => {
            let mut open: std::collections::HashMap<String, Vec<&sambl_wire::Run>> =
                std::collections::HashMap::new();
            for run in runs.iter().filter(|run| !run.archived && !run.is_session()) {
                open.entry(sambl_wire::workspace_key(&run.root, &run.id))
                    .or_default()
                    .push(run);
            }
            let busiest = open.values().max_by_key(|runs| runs.len()).unwrap();
            busiest
                .iter()
                .rev()
                .take(3)
                .map(|run| run.id.clone())
                .collect()
        }
    };
    println!(
        "{} runs, archiving {:?}",
        runs.len(),
        chosen.iter().map(|id| &id.0).collect::<Vec<_>>()
    );
    let shared = Arc::new(Mutex::new(daemon));
    let report =
        |what: &str, access: &crate::archive::TimedAccess, laps: &[(&'static str, u64)]| {
            let held: u128 = access.holds.iter().map(|(_, ms, _)| ms).sum();
            println!(
                "{what}: {} ms in all, {held} ms held in {} looks, longest {} ms; steps {}",
                access.started.elapsed().as_millis(),
                access.holds.len(),
                access.longest(),
                crate::briefs::laps_text(laps)
            );
            for (at, ms, caller) in &access.holds {
                println!("  at {at:>6} ms held {ms:>6} ms {caller}");
            }
        };
    // One by one, as `sambl plan archive --run <id>` each, then together
    // (`--run a,b,c`), and restored the same ways.
    for archived in [true, false] {
        for run_id in &chosen {
            let mut access = crate::archive::TimedAccess::new(&shared);
            let done = crate::archive::set_archived_many(
                &mut access,
                std::slice::from_ref(run_id),
                archived,
            )
            .unwrap();
            let verb = if archived { "archive" } else { "restore" };
            report(&format!("{verb} {}", run_id.0), &access, &done.laps);
        }
    }
    for archived in [true, false] {
        let mut access = crate::archive::TimedAccess::new(&shared);
        let done = crate::archive::set_archived_many(&mut access, &chosen, archived).unwrap();
        assert!(done.plans.iter().all(|plan| plan.refused.is_none()));
        let verb = if archived { "archive" } else { "restore" };
        report(
            &format!("{verb} all {} at once", chosen.len()),
            &access,
            &done.laps,
        );
    }
}
