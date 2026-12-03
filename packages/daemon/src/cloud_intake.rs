//! Cloud workers, build stage 5 (docs/adr/009-cloud-workers.md, section 2
//! "Getting the work back"): a cloud session's `done` lands its result on
//! the plan branch, and Sambl checks it here.
//!
//! When the status mailbox (`cloud_mailbox`) applies a succeeded `done`,
//! the attempt keeps running and its intake starts (`CloudIntakeChanged`,
//! phase `landing`). Each mailbox round then, Git between looks at the
//! daemon (the plan checkout and the merge under the Git operations lock):
//! 1. the `-result` branch is fetched into `refs/sambl/cloud/<attempt>`
//!    (never a local branch named like the remote one);
//! 2. it must descend from the brief commit, and no commit of its own may
//!    change `.sambl-cloud/` or `.github/`;
//! 3. its commits are copied without the brief ([`strip_brief`]): each tree
//!    loses `.sambl-cloud`, each brief commit becomes the plan commit it was
//!    built on, authors, dates and messages stay, so a copy made twice is
//!    the same commit (`refs/sambl/cloud-land/<attempt>`). For a straight
//!    line of commits this is `git rebase --onto <base> <brief> <result>`;
//!    merges (of a later round's base) are kept as merges;
//! 4. the copy is merged into the plan branch in the plan checkout
//!    (`land_cloud_result`, where `merge_done_attempt` sends a cloud
//!    attempt), the plan branch created first if no step made it yet;
//! 5. the intake check runs the stage's testing level there, as the
//!    daemon's own `CheckPurpose::Attempt` check of the attempt.
//!
//! A pass finishes the attempt and its stage as `worker done` does, the
//! report naming the landed commit and the check. A failed check, a
//! refused result (not based on the brief commit, touching `.sambl-cloud/`
//! or `.github/`, no commits, no result branch) and a conflict with the
//! plan branch go back to the session as a follow-up for another round,
//! at most [`CLOUD_INTAKE_ROUNDS`] rounds; then the attempt and its stage
//! fail with the check output or the reason. A conflict changes nothing
//! on the plan branch (as a local worker's conflicting `worker done`); the
//! session gets the plan's new tip with the same brief, pushed (preflight
//! and guarded push as for the first one) as `<branch>-base<round>`, and
//! is told to merge it and resolve the conflict itself: Sambl never
//! resolves one. Nothing deletes the remote branches or the local refs; the
//! attempt record keeps every branch name.
//!
//! Risky paths (build stage 6): a result whose files fall under a risky
//! path with a minimum above the attempt's level has its intake check run
//! at that minimum (`AttemptTestLevelRaised`, `raise_cloud_risky_level`),
//! and the report says so. No question is asked: nothing waits on a live
//! worker, and a failing check goes back to the session as any other.
//!
//! Left out on purpose: the risky-path hold (`hold_for_risky_paths` needs
//! a live worker to wait for the user's answer) and `record_pending_done`
//! (a merge whose record a crash lost is found again: the copy is the same
//! commit, already in the plan branch, and the intake goes on).

use crate::cloud_mailbox::{first_line, running_in_cloud};
use crate::cloud_push::{self, PreflightInput, Refusal};
use crate::prepare::Access;
use crate::worktrees::{self, quiet_command, MergeRefusal};
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::HashMap;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Where a fetched result branch is kept in the workspace repo.
pub(crate) const RESULT_REF_PREFIX: &str = "refs/sambl/cloud/";

/// Where its copy without the brief is kept.
pub(crate) const LANDED_REF_PREFIX: &str = "refs/sambl/cloud-land/";

/// `message_type` of the follow-up that sends a result back.
pub(crate) const RETURNED_MESSAGE_TYPE: &str = "cloud_returned";

/// Attention kind: a cloud result could not be merged for a reason other
/// than a conflict (a dirty plan checkout, a Git failure); retried.
pub(crate) const ATTENTION_LAND_HELD: &str = "cloud-land-held";

/// Top-level folders a result's own commits must leave as they were.
const GUARDED: [&str; 2] = [".sambl-cloud", ".github"];

/// Most commits a result may bring.
const MAX_COMMITS: usize = 2000;

/// Most characters of a check log tail sent to the session.
const LOG_TAIL_CHARS: usize = 6000;

fn git_with(
    dir: &Path,
    args: &[&str],
    env: &[(&str, String)],
    stdin: Option<&[u8]>,
) -> Result<String, String> {
    let mut command = quiet_command("git");
    command.arg("-C").arg(dir).args(args);
    for (key, value) in env {
        command.env(key, value);
    }
    command.stdout(Stdio::piped()).stderr(Stdio::piped());
    command.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    crate::background::progress();
    let mut child = command
        .spawn()
        .map_err(|error| format!("git {}: {error}", args.join(" ")))?;
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        pipe.write_all(bytes)
            .map_err(|error| format!("git {}: {error}", args.join(" ")))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| format!("git {}: {error}", args.join(" ")))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(format!(
            "git {} failed: {}",
            args.first().copied().unwrap_or_default(),
            stderr.lines().next().unwrap_or_default().trim()
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git(dir: &Path, args: &[&str]) -> Result<String, String> {
    git_with(dir, args, &[], None)
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

/// The tip of `branch` on origin; `None` when origin has no such branch.
fn remote_tip(dir: &Path, branch: &str) -> Result<Option<String>, String> {
    let out = crate::release::git_timed(
        dir,
        &["ls-remote", "origin", &format!("refs/heads/{branch}")],
        crate::release::NETWORK_TIMEOUT,
    )?;
    Ok(out
        .lines()
        .filter_map(|line| line.split_once('\t'))
        .find(|(_, name)| name.trim() == format!("refs/heads/{branch}"))
        .map(|(sha, _)| sha.trim().to_string()))
}

/// Fetch origin's `branch` into `refs/sambl/cloud/<attempt_id>`: its tip.
fn fetch_result(dir: &Path, branch: &str, attempt_id: &str) -> Result<String, String> {
    let local = format!("{RESULT_REF_PREFIX}{attempt_id}");
    crate::release::git_timed(
        dir,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "origin",
            &format!("+refs/heads/{branch}:{local}"),
        ],
        crate::release::NETWORK_TIMEOUT,
    )?;
    Ok(git(dir, &["rev-parse", "--verify", "-q", &local])?
        .trim()
        .to_string())
}

fn is_ancestor(dir: &Path, ancestor: &str, of: &str) -> bool {
    quiet_command("git")
        .arg("-C")
        .arg(dir)
        .args(["merge-base", "--is-ancestor", ancestor, of])
        .status()
        .is_ok_and(|status| status.success())
}

/// Why [`strip_brief`] made no copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Strip {
    /// The result breaks a rule: it goes back to the session.
    Refused(String),
    /// Git failed: tried again next round.
    Failed(String),
}

/// One commit's top-level entries by name (`<mode> <type> <sha>`).
fn top_entries(dir: &Path, commit: &str) -> Result<Vec<(String, String)>, String> {
    Ok(git(dir, &["ls-tree", "-z", commit])?
        .split('\0')
        .filter_map(|line| {
            let (meta, name) = line.split_once('\t')?;
            Some((name.to_string(), meta.to_string()))
        })
        .collect())
}

/// `GIT_AUTHOR_*` / `GIT_COMMITTER_*` variables and their values.
type IdentityEnv = Vec<(&'static str, String)>;

/// Author, committer and message of `commit`, as `commit-tree` needs them
/// to make the same commit again.
fn commit_meta(dir: &Path, commit: &str) -> Result<(IdentityEnv, String), String> {
    let raw = git(dir, &["cat-file", "commit", commit])?;
    let (headers, message) = raw.split_once("\n\n").unwrap_or((raw.as_str(), ""));
    let mut env = Vec::new();
    for line in headers.lines() {
        let (who, rest) = match line.split_once(' ') {
            Some(("author", rest)) => ("AUTHOR", rest),
            Some(("committer", rest)) => ("COMMITTER", rest),
            _ => continue,
        };
        // `Name <email> <seconds> <zone>`
        let (ident, date) = match rest.rfind('>') {
            Some(end) => (&rest[..=end], rest[end + 1..].trim()),
            None => return Err(format!("unreadable {line:?} in {commit}")),
        };
        let (name, email) = match ident.rfind('<') {
            Some(start) => (
                ident[..start].trim(),
                ident[start + 1..ident.len() - 1].trim(),
            ),
            None => return Err(format!("unreadable {line:?} in {commit}")),
        };
        let key = |part: &str| -> &'static str {
            match (who, part) {
                ("AUTHOR", "NAME") => "GIT_AUTHOR_NAME",
                ("AUTHOR", "EMAIL") => "GIT_AUTHOR_EMAIL",
                ("AUTHOR", _) => "GIT_AUTHOR_DATE",
                (_, "NAME") => "GIT_COMMITTER_NAME",
                (_, "EMAIL") => "GIT_COMMITTER_EMAIL",
                _ => "GIT_COMMITTER_DATE",
            }
        };
        env.push((key("NAME"), name.to_string()));
        env.push((key("EMAIL"), email.to_string()));
        env.push((key("DATE"), format!("@{date}")));
    }
    Ok((env, message.to_string()))
}

/// Copy `result`'s commits without the brief: every commit reachable from
/// it and not from a brief's base gets its tree without `.sambl-cloud`;
/// each brief commit (`briefs`: brief commit, the plan commit it was built
/// on) becomes its base. Refused when a commit of the session's own changes
/// `.sambl-cloud/` or `.github/` (its entry there matches none of its
/// parents'). The copy of `result`.
pub(crate) fn strip_brief(
    dir: &Path,
    result: &str,
    briefs: &[(String, String)],
) -> Result<String, Strip> {
    let failed = Strip::Failed;
    let mut args = vec![
        "rev-list".to_string(),
        "--topo-order".into(),
        "--reverse".into(),
        "--parents".into(),
        result.to_string(),
    ];
    args.extend(briefs.iter().map(|(_, base)| format!("^{base}")));
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let listed = git(dir, &args).map_err(failed)?;
    let lines: Vec<&str> = listed.lines().filter(|line| !line.is_empty()).collect();
    if lines.len() > MAX_COMMITS {
        return Err(Strip::Refused(format!(
            "it brings {} commits, more than the {MAX_COMMITS} Sambl takes",
            lines.len()
        )));
    }
    let mut copies: HashMap<String, String> = briefs
        .iter()
        .map(|(brief, base)| (brief.clone(), base.clone()))
        .collect();
    let mut entries: HashMap<String, Vec<(String, String)>> = HashMap::new();
    let mut entries_of = |commit: &str| -> Result<Vec<(String, String)>, Strip> {
        if let Some(found) = entries.get(commit) {
            return Ok(found.clone());
        }
        let found = top_entries(dir, commit).map_err(Strip::Failed)?;
        entries.insert(commit.to_string(), found.clone());
        Ok(found)
    };
    let entry = |all: &[(String, String)], name: &str| -> Option<String> {
        all.iter()
            .find(|(found, _)| found == name)
            .map(|(_, meta)| meta.clone())
    };
    for line in lines {
        let mut ids = line.split(' ');
        let Some(commit) = ids.next() else { continue };
        let parents: Vec<&str> = ids.collect();
        if copies.contains_key(commit) {
            continue;
        }
        let own = entries_of(commit)?;
        let mut theirs = Vec::new();
        for parent in &parents {
            theirs.push(entries_of(parent)?);
        }
        for guarded in GUARDED {
            let mine = entry(&own, guarded);
            let kept = if parents.is_empty() {
                mine.is_none()
            } else {
                theirs.iter().any(|parent| entry(parent, guarded) == mine)
            };
            if !kept {
                return Err(Strip::Refused(format!(
                    "commit {} changes {guarded}/, which the session must leave alone",
                    short(commit)
                )));
            }
        }
        let tree = if entry(&own, ".sambl-cloud").is_some() {
            let listing: String = own
                .iter()
                .filter(|(name, _)| name != ".sambl-cloud")
                .map(|(name, meta)| format!("{meta}\t{name}\0"))
                .collect();
            git_with(dir, &["mktree", "-z"], &[], Some(listing.as_bytes()))
                .map_err(failed)?
                .trim()
                .to_string()
        } else {
            git(dir, &["rev-parse", &format!("{commit}^{{tree}}")])
                .map_err(failed)?
                .trim()
                .to_string()
        };
        let (env, message) = commit_meta(dir, commit).map_err(failed)?;
        let mut args = vec!["commit-tree".to_string(), "--no-gpg-sign".into(), tree];
        for parent in &parents {
            args.push("-p".into());
            args.push(copies.get(*parent).cloned().unwrap_or(parent.to_string()));
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let copy = git_with(dir, &args, &env, Some(message.as_bytes()))
            .map_err(failed)?
            .trim()
            .to_string();
        copies.insert(commit.to_string(), copy);
    }
    copies
        .get(result)
        .cloned()
        .ok_or_else(|| Strip::Failed(format!("no copy of {result} was made")))
}

/// One cloud result to land, read under the lock.
pub(crate) struct Landing {
    attempt_id: String,
    run_id: RunId,
    repo: String,
    dir: PathBuf,
    /// The attempt's pushed branch, its result branch.
    branch: String,
    result_branch: String,
    brief_commit: String,
    /// Brief commits and the plan commits they were built on.
    briefs: Vec<(String, String)>,
    round: u32,
    approval: Option<CloudPushApproval>,
    /// The workspace's own extra secret paths (preflight rule 1).
    deny_paths: Vec<String>,
}

/// What a landing came to before the intake check.
enum Landed {
    /// Merged (or found merged already), or nothing left to land.
    Merged,
    Conflict(Vec<String>),
    /// Not merged; tried again next round.
    Held(String),
}

/// The intake work of one mailbox round: results to land, then intake
/// checks to start again or to read.
pub(crate) fn round<A: Access>(d: &mut A, force: bool) -> Result<Vec<u64>, DaemonError> {
    let (landings, rechecks) = d.with(|d| d.cloud_intake_work(force))?;
    let mut seqs = Vec::new();
    for attempt_id in rechecks {
        seqs.extend(d.with(|d| d.cloud_intake_recheck(&attempt_id))?);
    }
    for landing in landings {
        seqs.extend(land(d, &landing)?);
    }
    Ok(seqs)
}

/// Fetch, check, copy without the brief and merge one result; a conflict
/// pushes the plan's new tip for the session's next round.
fn land<A: Access>(d: &mut A, job: &Landing) -> Result<Vec<u64>, DaemonError> {
    let back = |d: &mut A, why: String, text: String| {
        d.with(|d| d.send_cloud_result_back(&job.attempt_id, &why, text, None))
    };
    let result = match remote_tip(&job.dir, &job.result_branch) {
        Ok(Some(_)) => match fetch_result(&job.dir, &job.result_branch, &job.attempt_id) {
            Ok(result) => result,
            Err(error) => {
                tracing::warn!(attempt = %job.attempt_id, %error, "cloud result fetch failed; trying again next round");
                return Ok(Vec::new());
            }
        },
        Ok(None) => {
            let why = format!("origin has no branch {}", job.result_branch);
            let text = format!(
                "Sambl found no result: {why}. Push your work with `git push origin HEAD:refs/heads/{}`, then push a new done event.",
                job.result_branch
            );
            return back(d, why, text);
        }
        Err(error) => {
            tracing::warn!(attempt = %job.attempt_id, %error, "cloud result branch unreadable; trying again next round");
            return Ok(Vec::new());
        }
    };
    if !is_ancestor(&job.dir, &job.brief_commit, &result) {
        let why = format!(
            "{} at {} is not based on the brief commit {}",
            job.result_branch,
            short(&result),
            short(&job.brief_commit)
        );
        let text = format!(
            "Sambl did not take your result: {why} (the tip of {}). Your work must build on that commit: fetch it, put your commits on top of it, push them with `git push origin HEAD:refs/heads/{}` (never force) and push a new done event.",
            job.branch, job.result_branch
        );
        return back(d, why, text);
    }
    let copy = match strip_brief(&job.dir, &result, &job.briefs) {
        Ok(copy) => copy,
        Err(Strip::Refused(why)) => {
            let text = format!(
                "Sambl did not take your result: {why}. Undo that in a new commit on top of your work (never rewrite pushed commits), push it with `git push origin HEAD:refs/heads/{}` and push a new done event.",
                job.result_branch
            );
            return back(d, why, text);
        }
        Err(Strip::Failed(error)) => {
            tracing::warn!(attempt = %job.attempt_id, %error, "cloud result copy failed; trying again next round");
            return Ok(Vec::new());
        }
    };
    if job.briefs.iter().any(|(_, base)| *base == copy) {
        let why = format!("{} holds no commits after the brief", job.result_branch);
        let text = format!(
            "Sambl found nothing to land: {why}. Commit your work, push it with `git push origin HEAD:refs/heads/{}` and push a new done event.",
            job.result_branch
        );
        return back(d, why, text);
    }
    if let Err(error) = git(
        &job.dir,
        &[
            "update-ref",
            &format!("{LANDED_REF_PREFIX}{}", job.attempt_id),
            &copy,
        ],
    ) {
        tracing::warn!(attempt = %job.attempt_id, %error, "cloud result copy not kept");
    }
    // The plan branch and its checkout (made if no step made them yet) and
    // the merge hold the Git operations lock, as a dispatch or worker done
    // does; the network does not.
    let ops = d.with(|d| d.git_ops());
    let held = ops.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let plan = if job.repo.is_empty() {
        crate::prepare::ensure_plan_branch(d, &job.run_id, Some(&job.attempt_id)).map(|plan| {
            plan.ok_or_else(|| {
                "the plan works in the user's checkout, not on a plan branch".to_string()
            })
        })
    } else {
        crate::prepare::ensure_repo_plan_branch(d, &job.run_id, &job.repo).map(Ok)
    };
    let plan = match plan {
        Ok(Ok(plan)) => plan,
        Ok(Err(error)) | Err(crate::disk::CheckoutError::Failed(error)) => {
            return d.with(|d| d.hold_cloud_landing(&job.attempt_id, &error));
        }
        Err(crate::disk::CheckoutError::LowDisk(shortage)) => {
            let why = format!(
                "too little free space for the plan checkout under {} ({} MiB free, {} MiB needed)",
                shortage.root.display(),
                shortage.free >> 20,
                shortage.needed >> 20
            );
            return d.with(|d| d.hold_cloud_landing(&job.attempt_id, &why));
        }
    };
    // What the result changes, for risky paths: from where it and the
    // plan commit its last brief was built on meet.
    let base = job
        .briefs
        .last()
        .map_or(job.brief_commit.as_str(), |(_, base)| base.as_str());
    let changed = match worktrees::changed_since_fork(&job.dir, base, &copy) {
        Ok(paths) => paths,
        Err(error) => {
            tracing::warn!(attempt = %job.attempt_id, %error, "risky paths: the cloud result's files not read");
            Vec::new()
        }
    };
    let landed =
        d.with(|d| d.merge_cloud_result(&job.attempt_id, &result, &copy, &plan, &changed))?;
    drop(held);
    match landed {
        (Landed::Merged, seqs) => Ok(seqs),
        (Landed::Held(why), _) => d.with(|d| d.hold_cloud_landing(&job.attempt_id, &why)),
        (Landed::Conflict(files), _) => conflict(d, job, &plan, &result, &files),
    }
}

/// The result conflicts with the plan branch: with a round left, the plan's
/// tip goes to origin with the same brief, and the session is asked to
/// merge it; else the attempt fails.
fn conflict<A: Access>(
    d: &mut A,
    job: &Landing,
    plan: &PlanRepoBranch,
    result: &str,
    files: &[String],
) -> Result<Vec<u64>, DaemonError> {
    let listed = files.join(", ");
    let why = format!(
        "{} conflicts with {} in {listed}",
        job.result_branch, plan.plan_branch
    );
    tracing::info!(attempt = %job.attempt_id, %why, "cloud result conflicts with the plan branch");
    let result_commit = result.to_string();
    let record = |d: &mut A| d.with(|d| d.note_cloud_result(&job.attempt_id, &result_commit));
    if job.round >= CLOUD_INTAKE_ROUNDS {
        let mut seqs = record(d)?;
        seqs.extend(
            d.with(|d| d.send_cloud_result_back(&job.attempt_id, &why, String::new(), None))?,
        );
        return Ok(seqs);
    }
    let next = job.round + 1;
    let rebase = match push_rebase(d, job, plan, next) {
        Ok(rebase) => rebase,
        Err(error) => {
            let mut seqs = record(d)?;
            let why =
                format!("{why}; the plan's new tip could not be pushed for another round: {error}");
            seqs.extend(d.with(|d| d.fail_cloud_intake(&job.attempt_id, &why, None))?);
            return Ok(seqs);
        }
    };
    let text = format!(
        concat!(
            "Sambl could not merge your result into the plan branch: it conflicts in {listed} with work merged there meanwhile. ",
            "Nothing of it was merged. Sambl pushed the plan's new tip with your brief as `{base}`. Merge it into your work and resolve the conflicts yourself, keeping both sides' intent:\n\n",
            "    git fetch origin {base}\n    git merge FETCH_HEAD\n\n",
            "Run what you can, commit the merge, push it with `git push origin HEAD:refs/heads/{result}` (never force) and push a new done event. ",
            "This is round {next} of {rounds}: if it conflicts again, the stage fails."
        ),
        listed = listed,
        base = rebase.branch,
        result = job.result_branch,
        next = next,
        rounds = CLOUD_INTAKE_ROUNDS,
    );
    let mut seqs = record(d)?;
    seqs.extend(d.with(|d| d.send_cloud_result_back(&job.attempt_id, &why, text, Some(rebase)))?);
    Ok(seqs)
}

/// Push the plan's tip plus the attempt's brief as `<branch>-base<round>`,
/// through the same preflight and guarded push as the first brief commit.
fn push_rebase<A: Access>(
    d: &mut A,
    job: &Landing,
    plan: &PlanRepoBranch,
    round: u32,
) -> Result<CloudRebase, String> {
    let dir = &job.dir;
    let tip = cloud_push::commit_of(dir, &format!("refs/heads/{}", plan.plan_branch))?;
    let brief = git(
        dir,
        &[
            "show",
            &format!("{}:{}", job.brief_commit, cloud_push::BRIEF_PATH),
        ],
    )?;
    let url = cloud_push::push_url(dir).ok_or("the repo has no origin remote")?;
    let test_mode = crate::test_mode::active();
    let fake_origin = cloud_push::is_fake_origin(&url);
    let branches = cloud_push::branches(&job.run_id.0, &job.attempt_id);
    let tree = cloud_push::look_at_tree(dir, &tip)
        .map_err(|error| format!("the preflight could not read the plan tip: {error}"))?;
    let triggers = crate::cloud::triggers(dir, &tip, &branches);
    cloud_push::cloud_preflight(&PreflightInput {
        origin: &url,
        test_mode,
        fake_origin,
        approval: job.approval.as_ref(),
        paths: &tree.paths,
        deny_paths: &job.deny_paths,
        registry_files: &tree.registry_files,
        new_files: &tree.new_files,
        scan_cut: tree.scan_cut,
        brief: &brief,
        triggers: &triggers,
    })
    .map_err(|refusal| match refusal {
        Refusal::NotApproved => "the push is not approved".to_string(),
        Refusal::Blocked(why) => why,
    })?;
    let tag = format!("{}-base{round}", job.attempt_id);
    let commit = cloud_push::brief_commit(dir, &tip, &tag, &brief)
        .map_err(|error| format!("the brief commit failed: {error}"))?;
    let branch = format!("{}-base{round}", job.branch);
    cloud_push::guarded_push(dir, &commit, &format!("refs/heads/{branch}"), test_mode)?;
    Ok(CloudRebase {
        branch,
        brief_commit: commit,
        base_commit: tip,
        pushed_at: d.with(|d| d.now()).to_string(),
    })
}

/// The last lines of `text`, at most `max` characters.
fn tail(text: &str, max: usize) -> &str {
    let count = text.chars().count();
    if count <= max {
        return text;
    }
    let skip = text.char_indices().nth(count - max).map_or(0, |(at, _)| at);
    &text[skip..]
}

/// What a cloud intake's report says about a level raised for risky
/// paths (` Level raised to full for risky paths: ...`); empty otherwise.
fn risky_note(attempt: &StageAttempt) -> String {
    match &attempt.test_level {
        Some(level) if level.source == TestingSource::RiskyPaths => {
            let files: Vec<String> = level
                .risky
                .iter()
                .take(3)
                .map(|risky| format!("{} (`{}`)", risky.path, risky.glob))
                .collect();
            let more = level.risky.len().saturating_sub(3);
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            format!(
                " Level raised to {} for risky paths: {}{more}.",
                level.level.as_str(),
                files.join(", ")
            )
        }
        _ => String::new(),
    }
}

fn attention_id(kind: &str, attempt_id: &str) -> String {
    format!("{kind}:{attempt_id}")
}

impl Daemon {
    /// A succeeded `done` of running cloud `attempt`: its result's intake
    /// begins (or its next round, after one sent back). A `done` while the
    /// result is being landed or checked changes nothing.
    pub(crate) fn cloud_result_done(
        &mut self,
        attempt: &StageAttempt,
        summary: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(cloud) = attempt.cloud.as_ref() else {
            return Ok(Vec::new());
        };
        let intake = match &cloud.intake {
            Some(intake) if intake.phase != CloudIntakePhase::Returned => {
                tracing::info!(attempt = %attempt.id, phase = ?intake.phase, "cloud done ignored: its result is being taken in");
                return Ok(Vec::new());
            }
            Some(intake) => CloudIntake {
                round: intake.round + 1,
                phase: CloudIntakePhase::Landing,
                summary: summary.to_string(),
                check_id: None,
                ..intake.clone()
            },
            None => CloudIntake {
                round: 1,
                phase: CloudIntakePhase::Landing,
                summary: summary.to_string(),
                result_commit: None,
                landed_commit: None,
                plan_branch: None,
                check_id: None,
                returned: None,
                rebases: Vec::new(),
            },
        };
        tracing::info!(attempt = %attempt.id, round = intake.round, "cloud result done; landing it");
        // A new round lands at once.
        self.cloud_mail.landing_tries.remove(&attempt.id);
        Ok(vec![self.journal.append(&Event::CloudIntakeChanged {
            attempt_id: attempt.id.clone(),
            intake,
        })?])
    }

    /// The running cloud attempt `attempt_id` and its intake, if it has one.
    fn intake_of(
        &self,
        attempt_id: &str,
    ) -> Result<Option<(StageAttempt, CloudIntake)>, DaemonError> {
        Ok(self
            .journal
            .attempt(attempt_id)?
            .filter(running_in_cloud)
            .and_then(|attempt| {
                let intake = attempt.cloud.as_ref()?.intake.clone()?;
                Some((attempt, intake))
            }))
    }

    fn set_intake(&mut self, attempt_id: &str, intake: CloudIntake) -> Result<u64, DaemonError> {
        Ok(self.journal.append(&Event::CloudIntakeChanged {
            attempt_id: attempt_id.to_string(),
            intake,
        })?)
    }

    /// Results to land now (a new one at once, a held one again a poll
    /// interval later, every one with `force`), and attempts whose intake
    /// check is not running (a restart interrupted it, or its end was not
    /// read yet).
    fn cloud_intake_work(
        &mut self,
        force: bool,
    ) -> Result<(Vec<Landing>, Vec<String>), DaemonError> {
        let mut landings = Vec::new();
        let mut rechecks = Vec::new();
        let now = self.now();
        let interval = u64::from(self.journal.global_settings()?.cloud_workers.poll_seconds)
            .max(crate::cloud_mailbox::MIN_POLL_SECONDS)
            * 1000;
        let active = self.journal.active_attempts()?;
        self.cloud_mail
            .landing_tries
            .retain(|id, _| active.iter().any(|attempt| attempt.id == *id));
        for attempt in active {
            if !running_in_cloud(&attempt) {
                continue;
            }
            let Some(cloud) = attempt.cloud.as_ref() else {
                continue;
            };
            let Some(intake) = cloud.intake.as_ref() else {
                continue;
            };
            match intake.phase {
                CloudIntakePhase::Landing => {
                    let tried = self.cloud_mail.landing_tries.get(&attempt.id).copied();
                    if !force && tried.is_some_and(|at| now.saturating_sub(at) < interval) {
                        continue;
                    }
                    self.cloud_mail
                        .landing_tries
                        .insert(attempt.id.clone(), now);
                    let Some(run) = self.run_by_id(&attempt.run_id) else {
                        continue;
                    };
                    let Some(dir) = Daemon::repo_dir(&run, &cloud.repo) else {
                        continue;
                    };
                    let own = self
                        .workspace_settings_of(&run)
                        .cloud_workers
                        .unwrap_or_default();
                    let mut briefs = vec![(cloud.brief_commit.clone(), cloud.base_commit.clone())];
                    briefs.extend(
                        intake.rebases.iter().map(|rebase| {
                            (rebase.brief_commit.clone(), rebase.base_commit.clone())
                        }),
                    );
                    landings.push(Landing {
                        attempt_id: attempt.id.clone(),
                        run_id: attempt.run_id.clone(),
                        repo: cloud.repo.clone(),
                        dir,
                        branch: cloud.branch.clone(),
                        result_branch: cloud.result_branch.clone(),
                        brief_commit: cloud.brief_commit.clone(),
                        briefs,
                        round: intake.round,
                        approval: own.push_approved,
                        deny_paths: own.deny_paths,
                    });
                }
                CloudIntakePhase::Checking => {
                    let running = match &intake.check_id {
                        Some(id) => self
                            .journal
                            .check(id)?
                            .is_some_and(|check| check.status == CheckState::Running),
                        None => false,
                    };
                    if !running {
                        rechecks.push(attempt.id.clone());
                    }
                }
                CloudIntakePhase::Returned => {}
            }
        }
        Ok((landings, rechecks))
    }

    /// The result commit fetched this round, kept on the intake.
    fn note_cloud_result(
        &mut self,
        attempt_id: &str,
        result: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some((_, intake)) = self.intake_of(attempt_id)? else {
            return Ok(Vec::new());
        };
        Ok(vec![self.set_intake(
            attempt_id,
            CloudIntake {
                result_commit: Some(result.to_string()),
                ..intake
            },
        )?])
    }

    /// Merge the copy into the plan branch (`land_cloud_result`); merged,
    /// the intake check starts.
    fn merge_cloud_result(
        &mut self,
        attempt_id: &str,
        result: &str,
        copy: &str,
        plan: &PlanRepoBranch,
        changed: &[String],
    ) -> Result<(Landed, Vec<u64>), DaemonError> {
        let Some((attempt, intake)) = self.intake_of(attempt_id)? else {
            return Ok((Landed::Merged, Vec::new()));
        };
        if intake.phase != CloudIntakePhase::Landing {
            return Ok((Landed::Merged, Vec::new()));
        }
        let mut landing = attempt.clone();
        if let Some(cloud) = landing.cloud.as_mut() {
            if let Some(intake) = cloud.intake.as_mut() {
                intake.landed_commit = Some(copy.to_string());
                intake.plan_branch = Some(plan.plan_branch.clone());
            }
        }
        match self.land_cloud_result(&landing) {
            Ok(()) => {}
            Err(MergeRefusal::Conflict(files)) => return Ok((Landed::Conflict(files), Vec::new())),
            Err(MergeRefusal::Failed(error)) => return Ok((Landed::Held(error), Vec::new())),
        }
        tracing::info!(attempt = attempt_id, copy, plan_branch = %plan.plan_branch, "cloud result merged into the plan branch");
        let mut seqs = self.clear_attention(&attention_id(ATTENTION_LAND_HELD, attempt_id))?;
        let intake = CloudIntake {
            phase: CloudIntakePhase::Checking,
            result_commit: Some(result.to_string()),
            landed_commit: Some(copy.to_string()),
            plan_branch: Some(plan.plan_branch.clone()),
            check_id: None,
            ..intake
        };
        seqs.push(self.set_intake(attempt_id, intake)?);
        seqs.extend(self.raise_cloud_risky_level(&attempt, changed)?);
        seqs.extend(self.start_intake_check(attempt_id)?);
        Ok((Landed::Merged, seqs))
    }

    /// Merge a cloud attempt's copy of its result (`CloudIntake::
    /// landed_commit`) into its plan branch, in the plan checkout: the
    /// cloud counterpart of `land_on_plan_branch`, landing a ref instead of
    /// a worker checkout. A conflict is aborted and changes nothing; a copy
    /// in the plan branch already (a crash lost the record) is merged.
    pub(crate) fn land_cloud_result(&self, attempt: &StageAttempt) -> Result<(), MergeRefusal> {
        let failed = MergeRefusal::Failed;
        let cloud = attempt
            .cloud
            .as_ref()
            .ok_or_else(|| failed(format!("{} is no cloud attempt", attempt.id)))?;
        let copy = cloud
            .intake
            .as_ref()
            .and_then(|intake| intake.landed_commit.clone())
            .ok_or_else(|| failed(format!("{} has no result to land", attempt.id)))?;
        let plan = self
            .run_by_id(&attempt.run_id)
            .and_then(|run| {
                run.branches
                    .into_iter()
                    .find(|plan| plan.repo == cloud.repo)
            })
            .ok_or_else(|| failed(format!("plan {} has no plan branch", attempt.run_id.0)))?;
        let worktree = Path::new(&plan.worktree);
        match worktrees::current_branch(worktree) {
            Some(current) if current == plan.plan_branch => {}
            other => {
                return Err(failed(format!(
                    "{} has {} checked out instead of {}",
                    plan.worktree,
                    other.as_deref().unwrap_or("a detached HEAD"),
                    plan.plan_branch
                )))
            }
        }
        if worktrees::is_merged_into(worktree, &copy, &plan.plan_branch) {
            return Ok(());
        }
        if worktrees::has_tracked_changes(worktree).map_err(failed)? {
            let owner = self
                .plan_worktree_owner(&attempt.run_id, Some(&attempt.id))
                .ok()
                .flatten()
                .map(|owner| format!(" (in use by {})", owner.id))
                .unwrap_or_default();
            return Err(failed(format!(
                "plan checkout {}{owner} has uncommitted changes",
                plan.worktree
            )));
        }
        worktrees::merge_rev_into(worktree, &copy, &format!("merge {}", cloud.result_branch))
    }

    /// The intake check of `attempt_id`'s merged result; none to run (no
    /// command at its level) passes the intake at once.
    fn start_intake_check(&mut self, attempt_id: &str) -> Result<Vec<u64>, DaemonError> {
        let Some((attempt, intake)) = self.intake_of(attempt_id)? else {
            return Ok(Vec::new());
        };
        let plan = attempt.cloud.as_ref().and_then(|cloud| {
            self.run_by_id(&attempt.run_id)?
                .branches
                .into_iter()
                .find(|plan| plan.repo == cloud.repo)
        });
        let Some(plan) = plan else {
            return self.fail_cloud_intake(attempt_id, "the plan branch is gone", None);
        };
        match self.start_cloud_intake_check(&attempt, &plan) {
            Ok(started) => match started.check_id {
                Some(check_id) => {
                    tracing::info!(attempt = attempt_id, check = %check_id, level = started.level.as_str(), "cloud intake check started");
                    // `started` is the check's level; a risky raise says why.
                    let mut seqs = started.seqs;
                    seqs.push(self.set_intake(
                        attempt_id,
                        CloudIntake {
                            check_id: Some(check_id.clone()),
                            ..intake
                        },
                    )?);
                    // Not serving, a check runs inline: it ended already.
                    if let Some(check) = self
                        .journal
                        .check(&check_id)?
                        .filter(|check| check.status != CheckState::Running)
                    {
                        seqs.extend(self.cloud_intake_checked(&check)?);
                    }
                    Ok(seqs)
                }
                None => {
                    let skipped = if started.skipped.is_empty() {
                        String::new()
                    } else {
                        format!(" (skipped: {})", started.skipped.join("; "))
                    };
                    let note = format!(
                        "No intake check ran: this workspace has no test commands Sambl can run at level {}{skipped}.",
                        started.level.as_str()
                    );
                    self.pass_cloud_intake(&attempt, &intake, &note)
                }
            },
            Err(error) => self.fail_cloud_intake(
                attempt_id,
                &format!("the intake check could not start: {error}"),
                None,
            ),
        }
    }

    /// The intake check of `attempt_id` is not running: start it again
    /// after an interruption, else act on how it ended.
    fn cloud_intake_recheck(&mut self, attempt_id: &str) -> Result<Vec<u64>, DaemonError> {
        let Some((_, intake)) = self.intake_of(attempt_id)? else {
            return Ok(Vec::new());
        };
        if intake.phase != CloudIntakePhase::Checking {
            return Ok(Vec::new());
        }
        let check = match &intake.check_id {
            Some(id) => self.journal.check(id)?,
            None => None,
        };
        match check {
            Some(check) if check.status == CheckState::Running => Ok(Vec::new()),
            Some(check) if check.status != CheckState::Interrupted => {
                self.cloud_intake_checked(&check)
            }
            _ => {
                tracing::info!(attempt = attempt_id, "cloud intake check (re)started");
                self.start_intake_check(attempt_id)
            }
        }
    }

    /// A finished check: when it is the intake check of a running cloud
    /// attempt, the attempt passes, goes another round, or fails.
    pub(crate) fn cloud_intake_checked(&mut self, check: &Check) -> Result<Vec<u64>, DaemonError> {
        let Some(attempt_id) = check.attempt_id.as_deref() else {
            return Ok(Vec::new());
        };
        let Some((attempt, intake)) = self.intake_of(attempt_id)? else {
            return Ok(Vec::new());
        };
        if intake.phase != CloudIntakePhase::Checking
            || intake.check_id.as_deref() != Some(check.id.as_str())
        {
            return Ok(Vec::new());
        }
        let level = check.level.map_or("its", TestLevel::as_str);
        match check.status {
            CheckState::Running | CheckState::Interrupted => Ok(Vec::new()),
            CheckState::Pass => {
                let note = format!(
                    "Intake check {} passed at level {level}.{}",
                    check.id,
                    risky_note(&attempt)
                );
                self.pass_cloud_intake(&attempt, &intake, &note)
            }
            status => {
                let failing = check
                    .failing_command
                    .as_deref()
                    .map(|command| format!(" at `{command}`"))
                    .unwrap_or_default();
                let lines = check.last_lines.as_deref().unwrap_or_default().trim();
                let lines = tail(lines, LOG_TAIL_CHARS);
                let why = format!(
                    "intake check {} {}{failing} (level {level}){}",
                    check.id,
                    match status {
                        CheckState::Timeout => "timed out",
                        CheckState::Cancelled => "was cancelled",
                        _ => "failed",
                    },
                    risky_note(&attempt).trim_end_matches('.').replacen(
                        " Level raised",
                        "; level raised",
                        1
                    )
                );
                let output = format!(
                    "{why}. The last lines of its log ({}):\n\n{lines}",
                    check.log_path
                );
                if status == CheckState::Cancelled {
                    return self.fail_cloud_intake(attempt_id, &why, Some(&output));
                }
                let next = intake.round + 1;
                let text = format!(
                    concat!(
                        "Sambl merged your result into the plan branch and ran the stage's checks on Windows: {why}. The last lines of its log:\n\n```\n{lines}\n```\n\n",
                        "Fix it on top of your work (your pushed commits are merged already: add commits, never rewrite them), push with `git push origin HEAD:refs/heads/{result}` and push a new done event. ",
                        "This is round {next} of {rounds}: if the checks fail again, the stage fails."
                    ),
                    why = why,
                    lines = lines,
                    result = attempt.cloud.as_ref().map_or("", |cloud| cloud.result_branch.as_str()),
                    next = next,
                    rounds = CLOUD_INTAKE_ROUNDS,
                );
                self.send_cloud_result_back_with(&attempt, intake, &why, text, None, Some(&output))
            }
        }
    }

    /// The intake passed: the attempt and its stage finish as `worker done`
    /// finishes them, the report naming what landed.
    fn pass_cloud_intake(
        &mut self,
        attempt: &StageAttempt,
        intake: &CloudIntake,
        note: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let cloud = attempt.cloud.as_ref().expect("a cloud attempt");
        let landed = format!(
            "Landed on {} as {} ({} without the Sambl brief; round {} of {}). {note}",
            intake.plan_branch.as_deref().unwrap_or("the plan branch"),
            intake.landed_commit.as_deref().map_or("", short),
            cloud.result_branch,
            intake.round,
            CLOUD_INTAKE_ROUNDS,
        );
        let summary = if intake.summary.trim().is_empty() {
            landed
        } else {
            format!("{}\n\n{landed}", intake.summary.trim_end())
        };
        tracing::info!(attempt = %attempt.id, "cloud intake passed");
        let mut seqs = self.clear_attention(&attention_id(ATTENTION_LAND_HELD, &attempt.id))?;
        seqs.extend(self.finish_cloud_attempt(
            attempt,
            AttemptStatus::Succeeded,
            &summary,
            None,
        )?);
        Ok(seqs)
    }

    /// The intake failed for good: the attempt and its stage fail with
    /// `why`, the report carrying `output` (the check's) when given.
    pub(crate) fn fail_cloud_intake(
        &mut self,
        attempt_id: &str,
        why: &str,
        output: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some((attempt, intake)) = self.intake_of(attempt_id)? else {
            return Ok(Vec::new());
        };
        let result_branch = attempt
            .cloud
            .as_ref()
            .map_or("its result branch", |cloud| cloud.result_branch.as_str());
        let landed = match (&intake.landed_commit, &intake.plan_branch) {
            (Some(copy), Some(plan_branch)) if intake.phase == CloudIntakePhase::Checking => format!(
                " Its result is merged on {plan_branch} ({}): fix it there, or revert that merge.",
                short(copy)
            ),
            (Some(copy), Some(plan_branch)) => format!(
                " Nothing of this round was merged; an earlier round's result is merged on {plan_branch} ({}). Its latest work is on {result_branch} at origin (fetched as {RESULT_REF_PREFIX}{attempt_id}).",
                short(copy)
            ),
            _ => format!(
                " Nothing of it was merged; its work is on {result_branch} at origin (fetched as {RESULT_REF_PREFIX}{attempt_id}): run the stage locally to take it over."
            ),
        };
        let summary = format!(
            "{}\n\nCloud intake failed in round {} of {}: {}.{landed}",
            intake.summary.trim_end(),
            intake.round,
            CLOUD_INTAKE_ROUNDS,
            output.unwrap_or(why).trim_end_matches('.'),
        );
        tracing::warn!(attempt = attempt_id, %why, "cloud intake failed");
        let mut seqs = self.clear_attention(&attention_id(ATTENTION_LAND_HELD, attempt_id))?;
        seqs.extend(self.finish_cloud_attempt(
            &attempt,
            AttemptStatus::Failed,
            summary.trim_start(),
            Some(format!("cloud intake failed: {}", first_line(why))),
        )?);
        Ok(seqs)
    }

    /// Send the result back to the session for another round with `text`
    /// as the follow-up; with no round left, fail the attempt instead.
    fn send_cloud_result_back(
        &mut self,
        attempt_id: &str,
        why: &str,
        text: String,
        rebase: Option<CloudRebase>,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some((attempt, intake)) = self.intake_of(attempt_id)? else {
            return Ok(Vec::new());
        };
        self.send_cloud_result_back_with(&attempt, intake, why, text, rebase, None)
    }

    fn send_cloud_result_back_with(
        &mut self,
        attempt: &StageAttempt,
        intake: CloudIntake,
        why: &str,
        text: String,
        rebase: Option<CloudRebase>,
        output: Option<&str>,
    ) -> Result<Vec<u64>, DaemonError> {
        if intake.round >= CLOUD_INTAKE_ROUNDS || text.is_empty() {
            return self.fail_cloud_intake(&attempt.id, why, output);
        }
        tracing::info!(attempt = %attempt.id, round = intake.round, %why, "cloud result sent back for another round");
        let mut rebases = intake.rebases.clone();
        rebases.extend(rebase);
        let mut seqs = vec![self.set_intake(
            &attempt.id,
            CloudIntake {
                phase: CloudIntakePhase::Returned,
                returned: Some(why.to_string()),
                rebases,
                ..intake
            },
        )?];
        seqs.extend(self.clear_attention(&attention_id(ATTENTION_LAND_HELD, &attempt.id))?);
        // The session works again: its stall clock starts now.
        self.cloud_mail_restart_track(&attempt.id);
        let message =
            self.daemon_message_to_stage(attempt, RETURNED_MESSAGE_TYPE, "Another round", text);
        seqs.push(self.journal.append(&Event::MessageCreated { message })?);
        Ok(seqs)
    }

    /// A result that could not be merged for now (not a conflict): shown,
    /// and tried again next round.
    fn hold_cloud_landing(&mut self, attempt_id: &str, why: &str) -> Result<Vec<u64>, DaemonError> {
        let Some((attempt, _)) = self.intake_of(attempt_id)? else {
            return Ok(Vec::new());
        };
        tracing::warn!(attempt = attempt_id, %why, "cloud result not merged yet");
        let id = attention_id(ATTENTION_LAND_HELD, attempt_id);
        let label = format!(
            "The cloud result of {attempt_id} is not merged yet: {why}. Sambl tries again every poll."
        );
        if self
            .journal
            .attention()?
            .iter()
            .any(|item| item.id == id && item.label == label)
        {
            return Ok(Vec::new());
        }
        Ok(vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id,
                label,
                run_id: Some(attempt.run_id.clone()),
                kind: Some(ATTENTION_LAND_HELD.into()),
                stage_id: Some(attempt.stage_id.clone()),
                attempt_id: Some(attempt.id.clone()),
                ..AttentionItem::default()
            },
        })?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tails_keep_the_last_characters() {
        assert_eq!(tail("abc", 5), "abc");
        assert_eq!(tail("abcdef", 3), "def");
        assert_eq!(tail("ååå", 2), "åå");
    }
}
