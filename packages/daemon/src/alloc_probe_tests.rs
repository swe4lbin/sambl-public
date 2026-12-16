//! The largest single allocation of each daemon read and upkeep path on a
//! byte copy of a live journal (`SAMBL_LIVE_COPY`, as in
//! `live_copy_tests.rs`), measured with the test-only counting allocator
//! (`crate::alloc_probe`). Ignored; run by hand from Git Bash:
//!
//!   SAMBL_LIVE_COPY=<scratch>/<key>.db cargo test -p sambl-daemon --lib \
//!     --features alloc-probe -j 2 -- --ignored --nocapture \
//!     a_live_journal_copy_alloc_probe
//!
//! The copy (with its `-wal`) goes in SAMBL_SCRATCH_DIR, never next to the
//! live journal; the test works on a clone of it (`probe-<key>.db`),
//! isolated like the live-copy tests (folders pointed nowhere, plans
//! paused, fake agents). `SAMBL_PROBE_CHECK_LOG=<check id>` picks the
//! check whose log `CheckLog` reads (default: the largest log on disk).
//! Findings: `docs/investigations/daemon-big-allocations.md`.

use super::live_copy_tests::isolate;
use super::*;
use crate::alloc_probe::{self, measure, Report};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};

/// One request on its own connection; the body is counted and dropped, so
/// the client side allocates no buffer as big as the answer.
fn fetch(addr: std::net::SocketAddr, method: &str, target: &str, body: &str) -> (String, u64) {
    let stream = TcpStream::connect(addr).unwrap();
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(300)))
        .unwrap();
    (&stream)
        .write_all(
            format!(
                "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .unwrap();
    let mut reader = BufReader::new(&stream);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        assert!(reader.read_line(&mut line).unwrap() > 0, "closed: {head}");
        if line == "\r\n" {
            break;
        }
        head.push_str(&line);
    }
    let len = std::io::copy(&mut reader, &mut std::io::sink()).unwrap();
    (head, len)
}

const TOKEN: &str = "alloc-probe-token";

fn rpc(command: serde_json::Value) -> String {
    serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "cmd", "params": command}).to_string()
}

#[test]
#[ignore = "needs SAMBL_LIVE_COPY and --features alloc-probe"]
fn a_live_journal_copy_alloc_probe() {
    assert!(
        alloc_probe::installed(),
        "build with --features alloc-probe: the counting allocator is off"
    );
    let source = PathBuf::from(std::env::var_os("SAMBL_LIVE_COPY").expect("SAMBL_LIVE_COPY"));
    let live = std::env::var_os("APPDATA")
        .map(|appdata| PathBuf::from(appdata).join("sambl").join("journals"));
    let folder = source.parent().unwrap().to_path_buf();
    assert!(
        live.is_none_or(|live| live.canonicalize().ok() != folder.canonicalize().ok()),
        "refusing to work in the live journals folder"
    );
    let name = source.file_name().unwrap().to_string_lossy().into_owned();
    let db = folder.join(format!("probe-{name}"));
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

    // What the reads below pick: the plan with the most messages, the
    // largest check log still on disk.
    let (busiest_run, check_id) = {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let run: String = conn
            .query_row(
                "SELECT run_id FROM messages GROUP BY run_id ORDER BY COUNT(*) DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .unwrap();
        let mut stmt = conn
            .prepare("SELECT id, json_extract(payload, '$.log_path') FROM checks")
            .unwrap();
        let logs: Vec<(String, Option<String>)> = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let largest = logs
            .into_iter()
            .filter_map(|(id, path)| Some((std::fs::metadata(path?).ok()?.len(), id)))
            .max();
        let check = std::env::var("SAMBL_PROBE_CHECK_LOG")
            .ok()
            .or(largest.map(|(len, id)| {
                println!("largest check log: {id}, {len} bytes");
                id
            }));
        (run, check)
    };

    crate::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    std::env::set_var("SAMBL_WORKTREE_ROOT", &worktrees);
    let mut reports: Vec<Report> = Vec::new();

    let (daemon, report) = measure("open + replay (Daemon::open_http)", || {
        Daemon::open_http(&db, "http://127.0.0.1:1", Some(TOKEN.into())).expect("open the copy")
    });
    reports.push(report);
    let mut daemon = daemon;
    daemon.wake_tuning.concurrency = 0;
    daemon.serving = true;
    let latest = daemon.journal.latest_seq().unwrap();
    // Each step of `poll_exits_once` on its own, first thing after the
    // open (a step's first round after a change is its costly one), stacks
    // from 1 MiB: which one asks for the 4259840 B block (oom-2026-12-04.md,
    // stage 5 point 3).
    let threshold = alloc_probe::set_big_block(1 << 20);
    macro_rules! step {
        ($label:expr, $op:expr) => {{
            let ((), report) = measure(concat!("poll step: ", $label), || {
                let _ = $op;
            });
            reports.push(report);
        }};
    }
    step!("apply_setup_results", daemon.apply_setup_results());
    step!("report_memory_limits", daemon.report_memory_limits());
    step!("stop_orphaned_checks", daemon.stop_orphaned_checks());
    step!("apply_check_results", daemon.apply_check_results());
    step!("sweep_soon", daemon.sweep_soon());
    step!("check_stalls", daemon.check_stalls());
    step!("tick_briefs", daemon.tick_briefs());
    step!("pump_wakes", daemon.pump_wakes());
    // The rest of a maintenance round under the lock (`http::maintain`).
    step!("watch_low_memory", daemon.watch_low_memory());
    step!("stop_orphaned_setups", daemon.stop_orphaned_setups());
    step!("resize_memory_budget", daemon.resize_memory_budget());
    step!("retry_memory_waits", daemon.retry_memory_waits());
    step!("sync_memory_wait_brief", daemon.sync_memory_wait_brief());
    step!("retry_lifted_waits", daemon.retry_lifted_waits());
    step!("poll_exits (all steps, after them)", daemon.poll_exits());
    step!("Journal::lean_snapshot", daemon.journal.lean_snapshot());
    step!("Journal::stages", daemon.journal.stages());
    alloc_probe::set_big_block(threshold);

    // The journal reads alone, then their JSON, without HTTP.
    let (full, report) = measure("Journal::snapshot (full, decoded)", || {
        daemon.journal.snapshot().unwrap()
    });
    reports.push(report);
    let (json, report) = measure("serde_json::to_string(full snapshot)", || {
        serde_json::to_string(&full).unwrap()
    });
    reports.push(report);
    println!("full snapshot JSON: {} bytes", json.len());
    drop((full, json));
    // The `/cmd` Snapshot answer as the daemon built it before run-350782
    // streamed it (read, `to_string`, `format!` around it, one response
    // buffer): the "before" column of the report, on this same copy.
    let (len, report) = measure(
        "before: /cmd Snapshot as built until run-350782 (to_string + format! + response copy)",
        || {
            let payload = {
                let result = {
                    let snapshot = daemon.snapshot().unwrap();
                    serde_json::to_string(&snapshot).unwrap()
                };
                format!("{{\"jsonrpc\":\"2.0\",\"id\":1,\"result\":{result}}}")
            };
            let mut response = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
            response.extend_from_slice(payload.as_bytes());
            response.len()
        },
    );
    println!("old /cmd snapshot response: {len} bytes");
    reports.push(report);
    let (_, report) = measure("Journal::recent_snapshot (decoded)", || {
        daemon
            .journal
            .recent_snapshot(sambl_wire::RECENT_MESSAGES_PER_RUN)
            .unwrap()
    });
    reports.push(report);
    // A paired device's `/cmd` Snapshot: answered through `handle_rpc` as
    // a JSON tree, then serialized (http.rs `rpc`).
    let (len, report) = measure("remote /cmd Snapshot (handle_rpc tree + to_string)", || {
        let req: sambl_wire::RpcRequest =
            serde_json::from_str(&rpc(serde_json::json!({"kind": "snapshot"}))).unwrap();
        let res = daemon.handle_rpc(req);
        serde_json::to_string(&res).unwrap().len()
    });
    println!("remote snapshot answer: {len} bytes");
    reports.push(report);

    let shared = Arc::new(Mutex::new(daemon));
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    {
        let shared = Arc::clone(&shared);
        let wants: Arc<Option<String>> = Arc::new(Some(TOKEN.into()));
        std::thread::Builder::new()
            .name("probe-listener".into())
            .spawn(move || {
                for stream in listener.incoming().flatten() {
                    let (shared, via) = (Arc::clone(&shared), Via::Local(Arc::clone(&wants), None));
                    let _ = std::thread::Builder::new()
                        .name("probe-connection".into())
                        .spawn(move || handle(stream, shared, via));
                }
            })
            .unwrap();
    }

    let mut over_http = vec![
        (
            "GET /snapshot (recent)",
            "GET",
            "/snapshot".to_owned(),
            String::new(),
        ),
        (
            "GET /snapshot?full=1",
            "GET",
            "/snapshot?full=1".into(),
            String::new(),
        ),
        (
            "POST /cmd Snapshot (CLI: plan list, settings, check host, fork)",
            "POST",
            "/cmd".into(),
            rpc(serde_json::json!({"kind": "snapshot"})),
        ),
        (
            "POST /cmd SnapshotLean (CLI: plan list, settings, check host, fork)",
            "POST",
            "/cmd".into(),
            rpc(serde_json::json!({"kind": "snapshot-lean"})),
        ),
        (
            "POST /cmd SnapshotLean with briefs (CLI: brief list)",
            "POST",
            "/cmd".into(),
            rpc(serde_json::json!({"kind": "snapshot-lean", "briefs": true})),
        ),
        (
            "POST /cmd MessageList (busiest plan, all)",
            "POST",
            "/cmd".into(),
            rpc(serde_json::json!({"kind": "message-list", "run_id": busiest_run})),
        ),
        (
            "POST /cmd CheckStatus (busiest plan)",
            "POST",
            "/cmd".into(),
            rpc(serde_json::json!({"kind": "check-status", "run_id": busiest_run})),
        ),
    ];
    if let Some(check) = &check_id {
        for (label, max) in [
            ("POST /cmd CheckLog (default tail)", None),
            ("POST /cmd CheckLog (max_bytes 1 GiB)", Some(1u64 << 30)),
        ] {
            over_http.push((
                label,
                "POST",
                "/cmd".into(),
                rpc(serde_json::json!({"kind": "check-log", "check_id": check, "max_bytes": max})),
            ));
        }
    }
    for (label, method, target, body) in over_http {
        // Each snapshot read builds afresh: one finished build answers
        // requests at the same journal position for `KEEP` (snapshot_flight).
        if label.contains("napshot") {
            std::thread::sleep(crate::snapshot_flight::KEEP + std::time::Duration::from_secs(1));
        }
        let ((head, len), mut report) = measure(label, || fetch(addr, method, &target, &body));
        assert!(head.starts_with("HTTP/1.1 200"), "{label}: {head}");
        report.label = format!("{label} -> {len} bytes");
        reports.push(report);
    }

    std::thread::sleep(crate::snapshot_flight::KEEP + std::time::Duration::from_secs(1));
    // A slow `/cmd` Snapshot is resent by the CLI every 8 s (its read
    // timeout) with the same request id; the resend shares the first one's
    // build (snapshot_flight). Until run-350782 it built one more beside it:
    // two at once, as after one resend.
    let ((), report) = measure(
        "2 x POST /cmd Snapshot at once, one request id (a CLI resend)",
        || {
            let body = serde_json::json!({
                "jsonrpc": "2.0", "id": 1, "method": "cmd",
                "params": {"kind": "snapshot"}, "request_id": "probe-resend",
            })
            .to_string();
            let both: Vec<_> = (0..2)
                .map(|_| {
                    let body = body.clone();
                    std::thread::spawn(move || fetch(addr, "POST", "/cmd", &body))
                })
                .collect();
            for one in both {
                let (head, _) = one.join().unwrap();
                assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            }
        },
    );
    reports.push(report);

    // `/stream` from cursor 0 until the last event.
    let ((), report) = measure("GET /stream?cursor=0 catch-up", || {
        let stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(120)))
            .unwrap();
        (&stream)
            .write_all(
                format!("GET /stream?cursor=0 HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TOKEN}\r\n\r\n")
                    .as_bytes(),
            )
            .unwrap();
        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        let mut last = 0u64;
        while last < latest {
            line.clear();
            assert!(
                reader.read_line(&mut line).unwrap() > 0,
                "stream closed at {last}"
            );
            if let Some(json) = line.strip_prefix("data: ") {
                // Only the seq: decoding every frame would be the client's
                // allocation, not the daemon's.
                if let Some(seq) = json
                    .strip_prefix("{\"seq\":")
                    .and_then(|rest| rest.split(|c: char| !c.is_ascii_digit()).next())
                    .and_then(|seq| seq.parse().ok())
                {
                    last = seq;
                }
            }
        }
        drop(reader);
        let _ = stream.shutdown(std::net::Shutdown::Both);
    });
    reports.push(report);

    // Work of the exit poll and the maintenance thread, under the lock.
    let mut d = shared.lock().unwrap();
    let ((), report) = measure("poll_exits", || {
        let _ = d.poll_exits();
    });
    reports.push(report);
    for round in 0..2 {
        let ((), report) = measure(
            &format!("tick_briefs round {round} (incl. sync_plans)"),
            || {
                d.tick_briefs().unwrap();
            },
        );
        println!("  laps: {}", crate::briefs::laps_text(&d.briefs.last_tick));
        reports.push(report);
    }
    let ((), report) = measure("check_stalls", || {
        let _ = d.check_stalls();
    });
    reports.push(report);
    let ((), report) = measure("interrupt_checks scan (journal.checks())", || {
        let _ = d.journal.checks().unwrap().len();
    });
    reports.push(report);
    let ((), report) = measure("Journal::messages (every message)", || {
        let _ = d.journal.messages().unwrap().len();
    });
    reports.push(report);
    let ((), report) = measure("Journal::lean_snapshot (knowledge, family checks)", || {
        let _ = d.journal.lean_snapshot().unwrap();
    });
    reports.push(report);
    let ((), report) = measure(
        "maintain_journal (dead panes, compaction, checkpoint)",
        || {
            d.journal_upkeep = None;
            d.maintain_journal();
        },
    );
    reports.push(report);
    let ((), report) = measure("read_after(0, REPLAY_BATCH)", || {
        let _ = d.journal.read_after(0, 2000).unwrap();
    });
    reports.push(report);
    drop(d);

    println!(
        "\nlatest seq {latest}; big block threshold {}",
        alloc_probe::bytes(alloc_probe::BIG_BLOCK)
    );
    for report in &reports {
        report.print();
    }
}
