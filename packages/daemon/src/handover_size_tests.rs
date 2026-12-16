//! What the earlier-work sections (`earlier_work`) would have added to
//! real past briefs: for each attempt in `SAMBL_HANDOVER_ATTEMPTS`
//! (comma-separated), its handover section and plan branch file list,
//! built with this code from a byte copy of a live journal
//! (`SAMBL_LIVE_COPY`, with its `-wal` beside it). Ignored: run by hand
//! for docs/investigations/2026-12-step-handovers.md, e.g.
//!
//!   SAMBL_LIVE_COPY=<scratch>/<key>.db SAMBL_HANDOVER_ATTEMPTS=attempt-1,attempt-2 \
//!     SAMBL_HANDOVER_OUT=<scratch>/sections cargo test -p sambl-daemon --lib -- \
//!     --ignored --nocapture handover_sections_of_past_briefs
//!
//! Read-only: the copy is opened read-only and Git only reads
//! (`rev-list`, `diff --numstat`) in the plans' repos. The journal is as it
//! is now, so the target's earlier stages are taken as they stood when it
//! started: done when a succeeded attempt finished before it, later
//! attempts ignored. Attempts from before handovers existed have none;
//! their `worker done` summary stands in (counted as `stand_in`), cut to
//! the 1500-char handover limit. The file
//! list is `<base as it was at the start>...<the attempt's start commit>`
//! per repo, as the prepare thread reads it at launch.

use crate::earlier_work::*;
use crate::*;
use std::path::Path;

fn rows<T: serde::de::DeserializeOwned>(conn: &rusqlite::Connection, table: &str) -> Vec<T> {
    let mut stmt = conn
        .prepare(&format!("SELECT payload FROM {table}"))
        .unwrap();
    let payloads: Vec<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    payloads
        .iter()
        .filter_map(|payload| serde_json::from_str(payload).ok())
        .collect()
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    crate::worktrees::git_run_timed(dir, args, &[], std::time::Duration::from_secs(120))
        .map_err(|error| eprintln!("git {args:?} in {}: {error:?}", dir.display()))
        .ok()
}

#[test]
#[ignore]
fn handover_sections_of_past_briefs() {
    let Ok(copy) = std::env::var("SAMBL_LIVE_COPY") else {
        eprintln!("SAMBL_LIVE_COPY not set: nothing to measure");
        return;
    };
    let targets = std::env::var("SAMBL_HANDOVER_ATTEMPTS").unwrap_or_default();
    let out = std::env::var("SAMBL_HANDOVER_OUT").ok();
    let conn =
        rusqlite::Connection::open_with_flags(&copy, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let runs: Vec<Run> = rows(&conn, "runs");
    let stages: Vec<Stage> = rows(&conn, "stages");
    let attempts: Vec<StageAttempt> = rows(&conn, "attempts");
    for target in targets
        .split(',')
        .map(str::trim)
        .filter(|id| !id.is_empty())
    {
        let Some(attempt) = attempts.iter().find(|attempt| attempt.id == target) else {
            println!("{{\"attempt\":\"{target}\",\"error\":\"not in the journal\"}}");
            continue;
        };
        let started: u64 = attempt
            .started_at
            .as_deref()
            .and_then(|at| at.parse().ok())
            .unwrap_or(0);
        let run = runs.iter().find(|run| run.id == attempt.run_id).unwrap();
        // Earlier work as it stood when the attempt started.
        let mut stand_in = 0;
        let before: Vec<StageAttempt> = attempts
            .iter()
            .filter(|other| other.run_id == run.id)
            .filter(|other| {
                other
                    .finished_at
                    .as_deref()
                    .and_then(|at| at.parse::<u64>().ok())
                    .is_some_and(|at| at < started)
            })
            .cloned()
            .map(|mut other| {
                // A stand-in is cut to the handover limit, as `worker done`
                // would refuse a longer one.
                if other.handover.is_none() && other.status == AttemptStatus::Succeeded {
                    other.handover = other
                        .exit_reason
                        .as_deref()
                        .map(|summary| summary.trim().chars().take(MAX_HANDOVER_CHARS).collect());
                }
                other
            })
            .collect();
        let order: Vec<Stage> = run
            .pipeline
            .stages
            .iter()
            .filter_map(|id| stages.iter().find(|stage| stage.id == *id).cloned())
            .map(|mut stage| {
                let done = before.iter().any(|other| {
                    other.stage_id == stage.id && other.status == AttemptStatus::Succeeded
                });
                stage.status = if done {
                    StageStatus::Done
                } else {
                    StageStatus::Queued
                };
                stage
            })
            .collect();
        let Some(stage) = order.iter().find(|stage| stage.id == attempt.stage_id) else {
            continue;
        };
        let handovers = earlier_handovers(&order, &before, &run.id, stage);
        for handover in &handovers {
            let real = attempts.iter().any(|other| {
                other.stage_id == handover.stage_id
                    && other.handover.as_deref().map(str::trim) == Some(handover.text.as_str())
            });
            if !real {
                stand_in += 1;
            }
        }
        let (handover_text, shown, left) = handover_section(&handovers, &run.id);
        // The file list, per repo: the base as it was at the start ...
        // the attempt's start commit.
        let mut repos = Vec::new();
        for branch in &run.branches {
            let Some(start) = attempt
                .start_commits
                .iter()
                .find(|commit| commit.repo == branch.repo)
            else {
                continue;
            };
            let dir = crate::multirepo::join_rel(Path::new(&run.root), &branch.repo);
            let before_ts = format!("--before={}", started / 1000);
            let Some(base) = git(
                &dir,
                &[
                    "rev-list",
                    "-1",
                    "--first-parent",
                    &before_ts,
                    &branch.base_branch,
                ],
            ) else {
                continue;
            };
            let range = format!("{}...{}", base.trim(), start.commit);
            let Some(numstat) = git(
                &dir,
                &[
                    "-c",
                    "core.quotepath=false",
                    "diff",
                    "--numstat",
                    "-M",
                    &range,
                    "--",
                ],
            ) else {
                continue;
            };
            repos.push(RepoChanges {
                repo: branch.repo.clone(),
                base: branch.base_branch.clone(),
                plan_branch: branch.plan_branch.clone(),
                files: parse_numstat(&numstat),
            });
        }
        let files = files_section(&repos);
        let changed: usize = repos.iter().map(|repo| repo.files.len()).sum();
        if let Some(out) = &out {
            std::fs::create_dir_all(out).unwrap();
            std::fs::write(
                Path::new(out).join(format!("{target}.md")),
                format!("{handover_text}{files}"),
            )
            .unwrap();
        }
        println!(
            "{}",
            serde_json::json!({
                "attempt": target,
                "plan": run.id.0,
                "stage": stage.id.0,
                "handover_chars": handover_text.chars().count(),
                "handover_stages": shown,
                "handover_left_out": left,
                "stand_in": stand_in,
                "files_chars": files.chars().count(),
                "files_changed": changed,
            })
        );
    }
}
