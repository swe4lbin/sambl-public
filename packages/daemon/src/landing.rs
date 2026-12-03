//! Landing with its Git work outside the daemon lock.
//!
//! [`land_run`] validates every repo, brings each base into its plan branch
//! and moves each base to its plan tip: several Git calls per repo, many
//! seconds for a large multi-repo plan or on a loaded machine. Like worker
//! dispatch (`prepare`), it is written against [`Access`]: journal reads
//! and appends are short looks, Git runs between them. Direct callers pass
//! the daemon; serving, `RunLand` and the session commands run on the
//! request thread with the lock taken per look (`http`), holding the Git
//! operations lock so no other landing, dispatch or worker merge overlaps.

use crate::disk::CheckoutError;
use crate::prepare::Access;
use crate::reconcile;
use crate::sessions::HeldMerge;
use crate::{
    landing_conflict_attention_id, session_dirty_checkout_attention_id, worktrees, Daemon,
    DaemonError, LandingCheck,
};
use sambl_wire::*;
use std::path::Path;

/// Append `event` under a look.
fn append<A: Access>(d: &mut A, event: Event) -> Result<u64, DaemonError> {
    d.with(|d| Ok(d.journal.append(&event)?))
}

fn clear_attention<A: Access>(d: &mut A, id: &str) -> Result<Vec<u64>, DaemonError> {
    d.with(|d| d.clear_attention(id))
}

fn notify_land_failed<A: Access>(
    d: &mut A,
    run_id: &RunId,
    subject: String,
    body: String,
) -> Result<u64, DaemonError> {
    d.with(|d| d.notify_land_failed(run_id, subject, body))
}

fn record_pending_landings<A: Access>(d: &mut A, pending: &[crate::reconcile::PendingLanding]) {
    d.with(|d| d.record_pending_landings(pending));
}

/// `RunLand`: land the plan's repos (`repos`, else every repo with
/// commits to land) into their base branches, locally and without
/// pushing. Every repo is validated first (preview blocking reasons, the
/// confirmed SHAs, the plan worktree) and nothing moves if any fails.
/// Then each base is brought into its plan branch; a conflict in any repo
/// resets the plan branches merged so far, so still nothing has changed.
/// Finally each base is fast-forwarded (or moved by compare-and-swap) to
/// its plan tip. A repo that fails there leaves the plan partially
/// landed: repos already landed stay landed, and landing again retries
/// only the rest. After landing the plan worktrees are removed (or left
/// for the sweep); the plan branches stay, so the plan can continue.
///
/// `expect` must carry the base and plan SHAs the preview showed
/// ([`Self::land_preview`]); landing is refused when either moved since.
/// `keep_worktrees` leaves the plan worktrees for the caller to remove
/// (a session's, once its panes are closed).
pub(crate) fn land_run<A: Access>(
    d: &mut A,
    run_id: &RunId,
    repos: Option<&[String]>,
    expect: &[LandExpectation],
    keep_worktrees: bool,
) -> Result<Vec<u64>, DaemonError> {
    let landed = land_run_steps(d, run_id, repos, expect, keep_worktrees);
    // Whatever happened is recorded now; only a crash leaves the pending
    // landings for the restart (`settle_pending_landings`).
    d.with(|d| d.clear_pending_landings(run_id));
    landed
}

fn land_run_steps<A: Access>(
    d: &mut A,
    run_id: &RunId,
    repos: Option<&[String]>,
    expect: &[LandExpectation],
    keep_worktrees: bool,
) -> Result<Vec<u64>, DaemonError> {
    let reject = DaemonError::Rejected;
    let checks = d.with(|d| d.landing_inputs(run_id, repos))?.checks()?;
    let multi = checks.iter().any(|check| !check.plan.repo.is_empty());
    let named = |check: &LandingCheck, text: &str| {
        if multi {
            format!("{}: {text}", check.plan.repo)
        } else {
            text.to_string()
        }
    };
    let todo: Vec<&LandingCheck> = checks
        .iter()
        .filter(|check| !check.nothing_to_land)
        .collect();
    if todo.is_empty() {
        if checks.len() > 1 {
            return Err(reject(
                "every repo of the plan is already landed; nothing to land".into(),
            ));
        }
        let check = &checks[0];
        let reason = check
            .blocking
            .iter()
            .find(|reason| reason.contains("nothing to land"))
            .or(check.blocking.first())
            .cloned()
            .unwrap_or_else(|| "nothing to land".into());
        return Err(reject(reason));
    }

    // A base checked out where an open main-mode session left changes
    // waits for that session instead of moving under it.
    for check in &todo {
        if let Some(holder) = &check.holder {
            let runs = d.with(|d| d.journal.runs())?;
            if let Some(session) = Daemon::session_dirtying_in(&runs, holder) {
                return Err(d.with(|d| d.hold_merge(run_id, &session, HeldMerge::Landing))?);
            }
        }
    }

    // 1. Validate every repo before anything moves.
    let mut problems: Vec<String> = Vec::new();
    let note = |problem: String, problems: &mut Vec<String>| {
        if !problems.contains(&problem) {
            problems.push(problem);
        }
    };
    for check in &todo {
        for reason in &check.blocking {
            // The in-flight reason is the plan's, not the repo's.
            let reason = if reason.starts_with("plan ") {
                reason.clone()
            } else {
                named(check, reason)
            };
            note(reason, &mut problems);
        }
        let (base, plan_branch) = (&check.plan.base_branch, &check.plan.plan_branch);
        match expect.iter().find(|expect| expect.repo == check.plan.repo) {
            None => note(
                named(check, &format!(
                    "landing needs the base and plan SHAs the landing preview showed (run-land-preview, `sambl plan preview --run {}`); nothing was changed",
                    run_id.0
                )),
                &mut problems,
            ),
            Some(confirmed)
                if confirmed.base_sha != check.base_sha
                    || confirmed.plan_sha != check.plan_sha =>
            {
                note(
                    named(check, &format!(
                        "{base} is at {} and {plan_branch} at {}, but the confirmed preview showed {} and {}; preview again and confirm what you see. Nothing was changed",
                        check.base_sha, check.plan_sha, confirmed.base_sha, confirmed.plan_sha
                    )),
                    &mut problems,
                );
            }
            Some(_) => {}
        }
    }
    if problems.is_empty() {
        for check in &todo {
            // A plan worktree removed after an earlier landing comes back clean.
            if !Path::new(&check.plan.worktree).exists() {
                crate::prepare::ensure_disk_space(
                    d,
                    run_id,
                    Some((&check.repo, &check.plan.plan_branch)),
                )
                .map_err(|shortage| {
                    reject(named(check, &CheckoutError::LowDisk(shortage).to_string()))
                })?;
            }
            if let Err(error) = Daemon::attach_plan_worktree(&check.repo, &check.plan) {
                note(named(check, &error), &mut problems);
                continue;
            }
            if let Some(reason) = Daemon::plan_worktree_blocking(
                Path::new(&check.plan.worktree),
                &check.plan.plan_branch,
            ) {
                note(named(check, &reason), &mut problems);
            }
        }
    }
    if !problems.is_empty() {
        return Err(reject(if multi {
            format!(
                "{}. No repo was landed; nothing was changed",
                problems.join("; ")
            )
        } else {
            problems.swap_remove(0)
        }));
    }

    // What each repo starts from, durable before Git moves, so a crash
    // in the steps below is finished or undone at restart.
    record_pending_landings(
        d,
        &todo
            .iter()
            .map(|check| reconcile::PendingLanding {
                run_id: run_id.clone(),
                repo: check.plan.repo.clone(),
                repo_dir: check.repo.to_string_lossy().into_owned(),
                worktree: check.plan.worktree.clone(),
                base_branch: check.plan.base_branch.clone(),
                base_sha: check.base_sha.clone(),
                plan_branch: check.plan.plan_branch.clone(),
                plan_sha: check.plan_sha.clone(),
            })
            .collect::<Vec<_>>(),
    );

    // 2. Bring each base into its plan branch, in the plan worktree.
    let mut seqs = Vec::new();
    let mut merged: Vec<&LandingCheck> = Vec::new();
    // Put plan branches back where they were; returns what could not be.
    let roll_back = |merged: &[&LandingCheck]| -> Vec<String> {
        let mut failed = Vec::new();
        for check in merged {
            if let Err(error) =
                worktrees::reset_hard(Path::new(&check.plan.worktree), &check.plan_sha)
            {
                tracing::warn!(repo = %check.plan.repo, %error, "could not reset the plan branch after a failed landing");
                failed.push(format!(
                    "{} still has {} merged in (reset to {} failed: {error})",
                    check.plan.plan_branch, check.plan.base_branch, check.plan_sha
                ));
            }
        }
        failed
    };
    for check in &todo {
        let (base, plan_branch) = (&check.plan.base_branch, &check.plan.plan_branch);
        if worktrees::is_merged_into(&check.repo, &check.base_sha, plan_branch) {
            continue;
        }
        let plan_worktree = Path::new(&check.plan.worktree);
        let message = format!("sambl: bring {base} into {plan_branch}");
        match worktrees::merge_rev_into(plan_worktree, &check.base_sha, &message) {
            Ok(()) => merged.push(check),
            Err(worktrees::MergeRefusal::Conflict(files)) => {
                let _ = roll_back(&merged);
                seqs.push(append(
                    d,
                    Event::RunLandFailed {
                        run_id: run_id.clone(),
                        repo: check.plan.repo.clone(),
                        reason: "conflict".into(),
                        conflict_files: files.clone(),
                        at: Daemon::now_millis().to_string(),
                        base_branch: base.to_string(),
                        base_sha: check.base_sha.clone(),
                        plan_branch: plan_branch.to_string(),
                        plan_sha: check.plan_sha.clone(),
                    },
                )?);
                let mut shown = files.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
                if files.len() > 8 {
                    shown.push_str(&format!(" and {} more", files.len() - 8));
                }
                let into = if multi {
                    format!("{base} of {}", check.plan.repo)
                } else {
                    base.to_string()
                };
                let label = format!(
                    "Landing {} into {into} conflicts in {shown}. Nothing was changed; merge {base} into {plan_branch} in {} and resolve, then land again.",
                    check.run.title, check.plan.worktree
                );
                // A resolution stage that hasn't finished yet still
                // answers the conflict: keep the link so it isn't added twice.
                let resolution = d.with(|d| d.open_resolution_stage(run_id, &check.plan.repo))?;
                let mut item = AttentionItem {
                    id: landing_conflict_attention_id(run_id),
                    label: label.clone(),
                    run_id: Some(run_id.clone()),
                    kind: Some(ATTENTION_LANDING_CONFLICT.into()),
                    repo: multi.then(|| check.plan.repo.clone()),
                    stage_id: resolution.map(|stage| stage.id),
                    ..Default::default()
                };
                // The orchestrator hears of it below (land_failed); the
                // user once it escalates or the escalation time passes.
                d.with(|d| d.route_attention(&mut item, |_, _| String::new(), false))?;
                seqs.push(append(d, Event::AttentionUpserted { item })?);
                let listed: Vec<String> = files.iter().map(|file| format!("  - {file}")).collect();
                let body = format!(
                    "{}\nConflicting files ({}):\n{}\nReason: merging {base} at {} into {plan_branch} conflicts; the merge was aborted and nothing was changed.\nTo add a stage that merges {base} into the plan branch and resolves these files, run: {}\nOnce it is done, the plan can be landed again.",
                    Daemon::landing_facts(check),
                    files.len(),
                    listed.join("\n"),
                    check.base_sha,
                    Daemon::resolve_command(run_id, &check.plan.repo),
                );
                seqs.push(notify_land_failed(
                    d,
                    run_id,
                    format!("Landing {} into {into} conflicts", check.run.title),
                    body,
                )?);
                return Err(reject(label));
            }
            Err(worktrees::MergeRefusal::Failed(error)) => {
                let _ = roll_back(&merged);
                return Err(reject(named(
                    check,
                    &format!(
                        "could not bring {base} into {plan_branch}: {error}; nothing was changed"
                    ),
                )));
            }
        }
    }

    // 3. Move each base to its plan tip.
    let mut landed: Vec<&LandingCheck> = Vec::new();
    for check in &todo {
        let (base, plan_branch) = (&check.plan.base_branch, &check.plan.plan_branch);
        let plan_worktree = Path::new(&check.plan.worktree);
        let moved = worktrees::rev_parse(plan_worktree, &format!("refs/heads/{plan_branch}"))
            .and_then(|tip| {
                match &check.holder {
                    Some(holder) => worktrees::fast_forward(holder, &tip),
                    None => worktrees::update_branch(&check.repo, base, &tip, &check.base_sha),
                }
                .map(|()| tip)
            });
        let tip = match moved {
            Ok(tip) => tip,
            Err(error) => {
                // The base-into-plan merges of the repos that did not
                // land are undone, so "unchanged" holds for them too.
                let unlanded: Vec<&LandingCheck> = merged
                    .iter()
                    .copied()
                    .filter(|merged| {
                        !landed
                            .iter()
                            .any(|landed| landed.plan.repo == merged.plan.repo)
                    })
                    .collect();
                let kept = roll_back(&unlanded);
                let failure = if kept.is_empty() {
                    format!(
                        "{base} could not be fast-forwarded to {plan_branch} ({error}); {base} and {plan_branch} are unchanged"
                    )
                } else {
                    format!(
                        "{base} could not be fast-forwarded to {plan_branch} ({error}); {base} is unchanged, but {}",
                        kept.join("; ")
                    )
                };
                if multi {
                    seqs.push(append(
                        d,
                        Event::RunLandFailed {
                            run_id: run_id.clone(),
                            repo: check.plan.repo.clone(),
                            reason: failure.clone(),
                            conflict_files: Vec::new(),
                            at: Daemon::now_millis().to_string(),
                            base_branch: base.to_string(),
                            base_sha: check.base_sha.clone(),
                            plan_branch: plan_branch.to_string(),
                            plan_sha: check.plan_sha.clone(),
                        },
                    )?);
                }
                if !landed.is_empty() {
                    let done: Vec<&str> = landed
                        .iter()
                        .map(|check| check.plan.repo.as_str())
                        .collect();
                    let body = format!(
                        "{}\nConflicting files: none\nReason: {failure}.\nThe plan is partially landed: {} landed; {} and the repos after it did not. Once the cause is fixed, landing again lands only the rest (preview with `sambl plan preview --run {}`).",
                        Daemon::landing_facts(check),
                        done.join(", "),
                        check.plan.repo,
                        run_id.0,
                    );
                    seqs.push(notify_land_failed(
                        d,
                        run_id,
                        format!("{} is partially landed", check.run.title),
                        body,
                    )?);
                }
                if !keep_worktrees {
                    Daemon::remove_landed_plan_worktrees(&landed);
                }
                return Err(reject(if landed.is_empty() {
                    format!("{}, land again", named(check, &failure))
                } else {
                    let done: Vec<&str> = landed
                        .iter()
                        .map(|check| check.plan.repo.as_str())
                        .collect();
                    format!(
                        "{}. The plan is partially landed ({} landed); land again to retry the rest",
                        named(check, &failure),
                        done.join(", ")
                    )
                }));
            }
        };
        tracing::info!(run = %run_id.0, repo = %check.plan.repo, %base, from = %check.base_sha, to = %tip, "plan landed");
        seqs.push(append(
            d,
            Event::RunLanded {
                run_id: run_id.clone(),
                repo: check.plan.repo.clone(),
                base_branch: base.to_string(),
                from: check.base_sha.clone(),
                to: tip,
                at: Daemon::now_millis().to_string(),
            },
        )?);
        landed.push(check);
    }
    seqs.extend(clear_attention(d, &landing_conflict_attention_id(run_id))?);
    seqs.extend(clear_attention(
        d,
        &session_dirty_checkout_attention_id(run_id),
    )?);
    if !keep_worktrees {
        Daemon::remove_landed_plan_worktrees(&landed);
    }
    Ok(seqs)
}

/// `RunLand`: refused while the Verify plan checks run; a landing past a
/// stale verification is recorded, not refused. After landing, dependent
/// plans are reconciled, final verification starts in the background and
/// the plan's knowledge is reviewed against what landed.
pub(crate) fn run_land<A: Access>(
    d: &mut A,
    run_id: &RunId,
    repos: Option<&[String]>,
    expect: &[LandExpectation],
) -> Result<Vec<u64>, DaemonError> {
    let (since, tips, unverified) = d.with(|d| -> Result<_, DaemonError> {
        if let Some(check) = d.running_final_check(run_id)? {
            return Err(DaemonError::Rejected(format!(
                "the Verify plan checks are running ({}); land once they pass, or stop them with `sambl check cancel --check {}`",
                check.id, check.id
            )));
        }
        let since = d.journal.latest_seq()?;
        let tips = d.plan_tips(run_id);
        // Landing past a stale verification is the user's call; it is
        // recorded, not refused.
        let unverified = match (d.run_by_id(run_id), d.last_verification(run_id)?) {
            (Some(run), Some(check)) => {
                let stale = Daemon::stale_verification(&run, &check);
                (!stale.is_empty()).then_some((check.id, stale))
            }
            _ => None,
        };
        Ok((since, tips, unverified))
    })?;
    let mut seqs = land_run(d, run_id, repos, expect, false)?;
    d.with(|d| -> Result<(), DaemonError> {
        if let Some((check_id, stale)) = unverified {
            seqs.extend(d.land_unverified_notice(run_id, &check_id, &stale)?);
        }
        seqs.extend(d.reconcile_dependents(run_id)?);
        // Final verification after landing runs in the background.
        seqs.extend(d.check_after_landing(run_id, since)?);
        seqs.extend(d.notify_plan_landed(run_id, since)?);
        Ok(())
    })?;
    // Knowledge of the plan becomes workspace-wide (Git per entry pending
    // landing, outside the lock), and every entry is reviewed against what
    // landed.
    seqs.extend(
        Daemon::sync_knowledge_origins_stepwise(d).unwrap_or_else(|error| {
            tracing::warn!(%error, "could not settle knowledge origins after landing");
            Vec::new()
        }),
    );
    seqs.extend(d.with(|d| d.knowledge_after_landing(run_id, since, &tips)));
    Ok(seqs)
}

/// Commands served by stepwise functions here and in `sessions` (and
/// `disk::prune`, `multirepo::worker_repo_add`), which a serving daemon runs with the lock taken per look
/// (`http`), a brief's answer that carries one out included.
pub(crate) fn runs_outside_lock(cmd: &Command) -> bool {
    matches!(
        cmd,
        Command::RunLand { .. }
            | Command::SessionLand { .. }
            | Command::SessionDiscard { .. }
            | Command::SessionPromote { .. }
            | Command::RunFork { .. }
            | Command::ReleasePush { .. }
            | Command::ReleasePushSha { .. }
            | Command::WorktreePrune { .. }
            | Command::WorkerRepoAdd { .. }
    )
}

/// Run one of [`runs_outside_lock`]'s commands, as [`Daemon::execute`]
/// would (the landing-conflict rescan included).
pub(crate) fn execute<A: Access>(d: &mut A, cmd: Command) -> Result<Vec<u64>, DaemonError> {
    let mut seqs = match cmd {
        Command::RunLand {
            run_id,
            repos,
            expect,
        } => run_land(d, &run_id, repos.as_deref(), &expect)?,
        Command::SessionLand { run_id } => crate::sessions::land_session(d, &run_id)?,
        Command::SessionDiscard { run_id } => crate::sessions::discard_session(d, &run_id)?,
        Command::SessionPromote { run_id, title } => {
            crate::sessions::promote_session(d, &run_id, &title)?
        }
        Command::RunFork {
            run_id,
            title,
            include_unfinished,
            by,
        } => crate::fork::fork_run(d, &run_id, title, include_unfinished, by)?,
        Command::ReleasePush {
            workspace_id,
            repo,
            base_branch,
            from,
            to,
        } => crate::release::push(d, &workspace_id, &repo, &base_branch, &from, &to)?,
        Command::ReleasePushSha {
            workspace_id,
            steps,
        } => crate::prod::push_sha(d, &workspace_id, &steps)?,
        // A stale-worktrees brief's Remove: big checkouts take minutes.
        Command::WorktreePrune { paths } => return crate::disk::prune(d, &paths),
        // Its plan branch, worktree add and any low-space sweep: seconds,
        // minutes on a loaded machine short of space.
        Command::WorkerRepoAdd {
            run_id,
            attempt_id,
            agent_id,
            repo,
        } => {
            let mut seqs =
                crate::multirepo::worker_repo_add(d, &run_id, &attempt_id, &agent_id, &repo)?;
            seqs.extend(d.with(|d| d.note_worker_progress(&agent_id.0))?);
            return Ok(seqs);
        }
        other => return d.with(|d| d.execute(other)),
    };
    seqs.extend(d.with(|d| d.note_resolved_landing_conflicts())?);
    Ok(seqs)
}
