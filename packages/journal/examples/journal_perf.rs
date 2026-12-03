//! Time the journal reads the daemon makes under its lock, old way and new,
//! on a COPY of a journal (docs/verification/perf/README.md, "Journal
//! decoding, compaction and growth").
//!
//!   cargo run --release -p sambl-journal --example journal_perf -- <copy.db> [<report.json>]
//!
//! The copy is opened read-only (never migrated: run it on a copy that a
//! schema-5 daemon or `migrate_check` already opened to see the compacted
//! journal). Each measure is the fastest of `ROUNDS` rounds, in ms.
use sambl_journal::Journal;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::time::Instant;

const ROUNDS: usize = 15;

fn median(mut f: impl FnMut()) -> f64 {
    let mut samples: Vec<f64> = (0..ROUNDS)
        .map(|_| {
            let started = Instant::now();
            f();
            started.elapsed().as_secs_f64() * 1000.0
        })
        .collect();
    samples.sort_by(|a, b| a.total_cmp(b));
    // The fastest round: the least disturbed by the rest of the machine.
    (samples[0] * 100.0).round() / 100.0
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let copy = PathBuf::from(
        args.first()
            .expect("usage: journal_perf <copy.db> [<report.json>]"),
    );
    let live = std::env::var_os("APPDATA")
        .map(|appdata| PathBuf::from(appdata).join("sambl").join("journals"));
    if let (Some(live), Some(parent)) = (live, copy.parent()) {
        assert!(
            live.canonicalize().ok() != parent.canonicalize().ok(),
            "refusing to read a journal in the live journals folder"
        );
    }
    let j = Journal::open_reader(&copy).expect("open the copy read-only");
    let runs = j.runs().unwrap();
    let live_runs: Vec<_> = runs
        .iter()
        .filter(|run| {
            !(run.archived
                || run.parent.as_ref().is_some_and(|parent| {
                    runs.iter()
                        .any(|other| other.id == *parent && other.archived)
                }))
        })
        .collect();
    let panes = j.panes().unwrap();
    let attempts = j.attempts().unwrap();
    let latest = j.latest_seq().unwrap();
    let some_pane = panes.last().map(|pane| pane.id.clone());
    let some_attempt = attempts.last().map(|attempt| attempt.id.clone());

    let mut report = json!({
        "journal": copy.display().to_string(),
        "max_seq": latest,
        "runs": runs.len(),
        "live_runs": live_runs.len(),
        "panes": panes.len(),
        "attempts": attempts.len(),
    });
    let mut put = |key: &str, value: Value| {
        report[key] = value;
        println!("{key}: {}", report[key]);
    };

    // Item 3: GET /snapshot built from the full snapshot, then filtered,
    // against the targeted reads.
    put(
        "snapshot_recent",
        json!({
            "full_then_filtered_ms": median(|| {
                j.snapshot().unwrap().recent(sambl_wire::RECENT_MESSAGES_PER_RUN);
            }),
            "targeted_ms": median(|| {
                j.recent_snapshot(sambl_wire::RECENT_MESSAGES_PER_RUN).unwrap();
            }),
            "full_ms": median(|| {
                j.snapshot().unwrap();
            }),
        }),
    );

    // Where a full snapshot's time goes, table by table.
    put(
        "tables_ms",
        json!({
            "runs": median(|| { j.runs().unwrap(); }),
            "stages": median(|| { j.stages().unwrap(); }),
            "attempts": median(|| { j.attempts().unwrap(); }),
            "messages": median(|| { j.messages().unwrap(); }),
            "checks": median(|| { j.checks().unwrap(); }),
            "panes": median(|| { j.panes().unwrap(); }),
            "agents": median(|| { j.agents().unwrap(); }),
            "briefs": median(|| { j.briefs().unwrap(); }),
            "knowledge": median(|| { j.knowledge().unwrap(); }),
            "knowledge_proposals": median(|| { j.knowledge_proposals(true).unwrap(); }),
            "knowledge_reviews": median(|| { j.knowledge_reviews().unwrap(); }),
            "attention": median(|| { j.attention().unwrap(); }),
        }),
    );

    // Item 1: what one reconcile of every plan read. Before: a full
    // snapshot for the plan waits and one per plan (archived or not), plus
    // the attempts table twice per plan. Now: runs and attention for the
    // waits, then per plan that can start work its stages and attempts
    // (the Verify plan checks and the dispatch loop read them by run).
    put(
        "reconcile_all_reads",
        json!({
            "before_ms": median(|| {
                j.snapshot().unwrap();
                for _ in &runs {
                    j.snapshot().unwrap();
                    j.attempts().unwrap();
                    j.attempts().unwrap();
                }
            }),
            "after_ms": median(|| {
                j.runs().unwrap();
                j.attention().unwrap();
                j.runs().unwrap();
                for run in &live_runs {
                    j.runs().unwrap();
                    j.stages_of_run(&run.id).unwrap();
                    j.stages_of_run(&run.id).unwrap();
                    j.attempts_of_run(&run.id).unwrap();
                    j.attempts_of_run(&run.id).unwrap();
                }
            }),
        }),
    );

    // Item 2: finding one row.
    if let (Some(pane), Some(attempt)) = (some_pane, some_attempt) {
        put(
            "point_lookups",
            json!({
                "pane_by_scan_ms": median(|| {
                    j.panes().unwrap().into_iter().find(|p| p.id == pane);
                }),
                "pane_by_id_ms": median(|| {
                    j.pane(&pane).unwrap();
                }),
                "attempt_by_scan_ms": median(|| {
                    j.attempts().unwrap().into_iter().find(|a| a.id == attempt);
                }),
                "attempt_by_id_ms": median(|| {
                    j.attempt(&attempt).unwrap();
                }),
                "active_attempts_by_scan_ms": median(|| {
                    j.attempts().unwrap();
                }),
                "active_attempts_ms": median(|| {
                    j.active_attempts().unwrap();
                }),
            }),
        );
    }

    // Item 7: a stream catching up from cursor 0, read in batches.
    let replay = |batch: u64| {
        let mut cursor = 0;
        loop {
            let events = j.read_after(cursor, batch).unwrap();
            let Some(last) = events.last() else { break };
            cursor = last.seq;
            for event in &events {
                serde_json::to_string(event).unwrap();
            }
        }
    };
    put(
        "replay_reads",
        json!({
            "batch_100_reads_ms": median(|| replay(100)),
            "batch_100_ticks": j.read_after(0, u64::MAX).unwrap().len().div_ceil(100),
            "batch_2000_reads_ms": median(|| replay(2000)),
        }),
    );

    if let Some(path) = args.get(1) {
        std::fs::write(path, serde_json::to_string_pretty(&report).unwrap()).unwrap();
        println!("wrote {path}");
    }
}
