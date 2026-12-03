//! Cloud workers (docs/adr/009-cloud-workers.md). Build stage 1 (sections 5
//! and 6): a stage chosen to run in the cloud (`Stage::runs_on`) never
//! starts as a local pane. Dispatch holds it behind a waiting attempt whose
//! reason says why (cloud workers off, more than one repo, no GitHub origin)
//! and how to run it locally instead. Local stages are not touched.
//!
//! Build stage 2 (sections 1, 4 and 8): once nothing of that holds, the
//! user's once-per-workspace push approval is asked (an approval brief), the
//! preflight runs (`cloud_push::cloud_preflight`), and the brief commit is
//! pushed as `sambl/cloud/<run>/<attempt>`, all between looks at the daemon.
//!
//! Build stage 3 (section 3, "Start and the session id"): the pushed
//! attempt's session is started once (`cloud_start`); the attempt then runs
//! in the cloud with no local agent.
//!
//! Build stage 6 (section 6, "Caps"): at most `cloud_workers.max_parallel`
//! cloud attempts are pushed and not yet ended at once, machine wide (usage
//! limits are per account); others wait for a free cloud slot. They never
//! count against a plan's local `worker_cap`. A preflight refusal raises a
//! `cloud-preflight-refused` item with "Run locally" (`StageRunLocally`).

use crate::cloud_push::{self, CloudBranches, PreflightInput, Refusal};
use crate::prepare::Access;
use crate::{worktrees, BaseResolution, Daemon, DaemonError};
use sambl_wire::{
    workspace_key, AttemptStatus, AttentionItem, Brief, BriefAction, BriefAnswerKind, BriefBlock,
    BriefStatus, BriefTarget, BriefUrgency, CloudAttempt, CloudPushApproval, Command, Event,
    PushTrigger, RunId, RunsOn, Stage, StageAttempt, StageId, StageStatus, WorkspaceSettings,
    ATTENTION_CLOUD_PREFLIGHT_REFUSED, ATTENTION_CLOUD_START_FAILED, ATTENTION_CLOUD_USAGE_LIMIT,
    BRIEF_FROM_DAEMON, BRIEF_KIND_APPROVAL,
};
use std::path::Path;

/// Start of the reason a held cloud stage's attempt records; the snapshot
/// shows it as `cloud: <why> (...)` (`waits::recorded_reason`).
pub(crate) const CLOUD_WAIT: &str = "Waiting for cloud";

/// What a cloud stage over `cloud_workers.max_parallel` waits for (after
/// [`CLOUD_WAIT`]).
pub(crate) const CLOUD_SLOT_WAIT: &str = "a free cloud slot";

/// `CloudPushApprove` sent other than as the answer to its brief.
pub(crate) const DIRECT_APPROVE_REFUSED: &str = "pushing sambl/cloud/* branches is approved only by the user's answer to the push approval brief (a cloud step raises it)";

/// The push approval brief's Allow action.
const ALLOW: &str = "allow";

/// Whether `stage` is to run as a cloud session.
pub(crate) fn is_cloud(stage: &Stage) -> bool {
    stage.runs_on == Some(RunsOn::Cloud)
}

/// The repo a cloud stage would run in, as dispatch found it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum CloudRepo {
    /// One repo (`""` = the workspace's own) and its `origin` URL, if any.
    One {
        repo: String,
        origin: Option<String>,
    },
    /// The stage works in several repos of a multi-repo workspace.
    Several(Vec<String>),
    /// The plan root is no Git repository and holds none.
    NotGit,
}

/// Whether a cloud step may use `url` as its origin: github.com, or in test
/// mode a local bare repo standing in for it (`cloud_push::is_fake_origin`).
fn origin_usable(url: &str) -> bool {
    is_github(url) || (crate::test_mode::active() && cloud_push::is_fake_origin(url))
}

/// Why a cloud stage does not go on to its push: the first rule it breaks,
/// in the order a person would fix them (scope first, then the setting).
/// `None` when nothing of that holds.
pub(crate) fn refusal(enabled: bool, repo: &CloudRepo) -> Option<String> {
    let name = |repo: &str| {
        if repo.is_empty() {
            "the repo".to_string()
        } else {
            format!("repo {repo}")
        }
    };
    Some(match repo {
        CloudRepo::Several(repos) => format!(
            "a cloud step works in one GitHub repo, this one in {}: {}",
            repos.len(),
            repos.join(", ")
        ),
        CloudRepo::NotGit => "the plan folder is not a Git repository".into(),
        CloudRepo::One { repo, origin: None } => {
            format!("{} has no origin remote on github.com", name(repo))
        }
        CloudRepo::One {
            repo,
            origin: Some(url),
        } if !origin_usable(url) => match origin_host(url) {
            Some(host) => format!("the origin of {} is on {host}, not github.com", name(repo)),
            None => format!("the origin of {} is not on github.com", name(repo)),
        },
        CloudRepo::One { .. } if !enabled => "cloud workers are off".into(),
        CloudRepo::One { .. } => return None,
    })
}

/// The reason a held cloud stage's attempt records: why, and the way out.
pub(crate) fn wait_reason(run_id: &RunId, root: &str, stage_id: &StageId, why: &str) -> String {
    let locally = format!(
        "run it locally with sambl plan edit --run {} --stage {} --runs-on local",
        run_id.0, stage_id.0
    );
    if why == "cloud workers are off" {
        return format!(
            "{CLOUD_WAIT}: {why} ({locally}, or turn them on with sambl workspace settings --root \"{root}\" --cloud-workers on)"
        );
    }
    format!("{CLOUD_WAIT}: {why} ({locally})")
}

/// The host of a remote URL (`https://host/...`, `ssh://user@host:22/...`,
/// `user@host:path`), lower-cased, without any user or password.
pub(crate) fn origin_host(url: &str) -> Option<String> {
    let url = url.trim();
    let bytes = url.as_bytes();
    let drive = bytes.len() > 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && matches!(bytes[2], b'/' | b'\\');
    let rest = match url.split_once("://") {
        Some((_, rest)) => rest,
        // scp-like `user@host:path`; a local path has no host.
        None if url.contains(':') && !drive && !Path::new(url).is_absolute() => url,
        None => return None,
    };
    let authority = rest.split('/').next().unwrap_or(rest);
    let host = authority.rsplit('@').next().unwrap_or(authority);
    let host = host.split(':').next().unwrap_or(host);
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Whether a remote URL points at github.com.
pub(crate) fn is_github(url: &str) -> bool {
    origin_host(url).is_some_and(|host| host == "github.com" || host == "www.github.com")
}

/// `git remote get-url origin` in `dir`; `None` without one.
fn origin_url(dir: &Path) -> Option<String> {
    let output = worktrees::quiet_command("git")
        .arg("-C")
        .arg(dir)
        .args(["remote", "get-url", "origin"])
        .output()
        .ok()?;
    let url = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.status.success() && !url.is_empty()).then_some(url)
}

/// What dispatch reads, under the lock, to judge a cloud stage.
struct Look {
    run: sambl_wire::Run,
    stage: Stage,
    enabled: bool,
    approval: Option<CloudPushApproval>,
    /// The workspace's own extra secret paths (preflight rule 1).
    deny_paths: Vec<String>,
    /// The stage's repos in a multi-repo workspace; `None` = single-repo.
    repos: Option<Vec<String>>,
}

/// What dispatch found for a stage.
enum Looked {
    /// A local stage (or the plan is gone): dispatch as always.
    Local,
    /// Its attempt runs in the cloud.
    Running,
    Cloud(Box<Look>),
}

/// Hold `stage_id` when it is a cloud stage: its attempt waits with the
/// reason, after pushing its brief commit when everything allows it. `None`
/// for a local stage, which dispatches as it always did. Git (the origin,
/// the plan tip, the preflight's reads, the brief commit and the push) runs
/// between looks.
pub(crate) fn hold_cloud_stage<A: Access>(
    d: &mut A,
    run_id: &RunId,
    stage_id: &StageId,
) -> Result<Option<Vec<u64>>, DaemonError> {
    let look = d.with(|d| -> Result<Looked, DaemonError> {
        let Some(run) = d.run_by_id(run_id) else {
            return Ok(Looked::Local);
        };
        let stage = d.stage_for_run(run_id, stage_id)?;
        if !is_cloud(&stage) {
            return Ok(Looked::Local);
        }
        // Running in the cloud: nothing to dispatch, nothing to wait for.
        if d.active_attempt(run_id, stage_id)?.is_some_and(|attempt| {
            attempt.status == sambl_wire::AttemptStatus::Running && attempt.cloud.is_some()
        }) {
            return Ok(Looked::Running);
        }
        let settings = d.workspace_settings_of(&run);
        let enabled = settings.cloud_workers_enabled(&d.journal.global_settings()?);
        let own = settings.cloud_workers.unwrap_or_default();
        let repos = d.is_multi_repo(&run).then(|| d.stage_repos(&run, &stage));
        Ok(Looked::Cloud(Box::new(Look {
            run,
            stage,
            enabled,
            approval: own.push_approved,
            deny_paths: own.deny_paths,
            repos,
        })))
    })?;
    let look = match look {
        Looked::Local => return Ok(None),
        Looked::Running => return Ok(Some(Vec::new())),
        Looked::Cloud(look) => *look,
    };
    let repo = match &look.repos {
        Some(repos) if repos.len() != 1 => CloudRepo::Several(repos.clone()),
        Some(repos) => {
            let rel = repos[0].clone();
            match Daemon::repo_dir(&look.run, &rel) {
                Some(dir) => CloudRepo::One {
                    origin: origin_url(&dir),
                    repo: rel,
                },
                None => CloudRepo::One {
                    repo: rel,
                    origin: None,
                },
            }
        }
        None => match Daemon::repo_dir(&look.run, "") {
            Some(dir) => CloudRepo::One {
                repo: String::new(),
                origin: origin_url(&dir),
            },
            None => CloudRepo::NotGit,
        },
    };
    let root = look.run.root.clone();
    let wait = |d: &mut A, why: &str| -> Result<Vec<u64>, DaemonError> {
        let reason = wait_reason(run_id, &root, stage_id, why);
        tracing::info!(run = %run_id.0, stage = %stage_id.0, %reason, "cloud stage held");
        d.with(|d| d.wait_with_reason(run_id, stage_id, reason))
    };
    let (rel, url) = match (refusal(look.enabled, &repo), repo) {
        (
            None,
            CloudRepo::One {
                repo,
                origin: Some(url),
            },
        ) => (repo, url),
        (why, _) => {
            return wait(d, why.as_deref().unwrap_or("the repo has no usable origin")).map(Some)
        }
    };
    // The plan tip needs a settled base, as a local step's checkout does.
    if let Some(seqs) = crate::prepare::wait_for_base_branch(d, run_id, stage_id)? {
        return Ok(Some(seqs));
    }
    let (attempt, mut seqs, slot) = d.with(|d| -> Result<_, DaemonError> {
        let reason = wait_reason(run_id, &root, stage_id, "preparing the push");
        let seqs = d.ensure_attempt(run_id, stage_id, Some(reason))?;
        let attempt = d.active_attempt(run_id, stage_id)?.ok_or_else(|| {
            DaemonError::Rejected("attempt was not projected after creation".into())
        })?;
        let slot = d.cloud_slot_wait(&attempt)?;
        Ok((attempt, seqs, slot))
    })?;
    if attempt.agent_id.is_some() {
        return Ok(Some(seqs));
    }
    // Over the cap: nothing is pushed until a cloud slot is free.
    if let Some(why) = slot {
        seqs.extend(wait(d, &why)?);
        return Ok(Some(seqs));
    }
    // Pushed already: never again for this attempt. Its session is started
    // once (`cloud_start`); a start begun is never begun again.
    if let Some(cloud) = attempt.cloud.clone() {
        if cloud.start_begun_at.is_none() {
            seqs.extend(crate::cloud_start::start_session(
                d,
                &look.run,
                &look.stage,
                &attempt,
                &cloud,
            )?);
        }
        return Ok(Some(seqs));
    }
    match push_attempt(d, &look, &attempt, &rel, &url)? {
        Pushed::Done(cloud) => {
            seqs.push(d.with(|d| {
                d.journal.append(&Event::CloudAttemptPushed {
                    attempt_id: attempt.id.clone(),
                    cloud: (*cloud).clone(),
                })
            })?);
            seqs.extend(d.with(|d| {
                d.clear_cloud_stage_items(run_id, stage_id, &[ATTENTION_CLOUD_PREFLIGHT_REFUSED])
            })?);
            let pushed = StageAttempt {
                cloud: Some((*cloud).clone()),
                ..attempt
            };
            seqs.extend(crate::cloud_start::start_session(
                d,
                &look.run,
                &look.stage,
                &pushed,
                &cloud,
            )?);
        }
        Pushed::Held(why, raised) => {
            seqs.extend(raised);
            seqs.extend(wait(d, &why)?);
        }
        Pushed::Refused(why) => {
            seqs.extend(wait(d, &why)?);
            let stage = look.stage.clone();
            seqs.extend(d.with(|d| d.raise_preflight_refused(&attempt, &stage, &why))?);
        }
    }
    Ok(Some(seqs))
}

/// What [`push_attempt`] came to.
enum Pushed {
    Done(Box<CloudAttempt>),
    /// Nothing pushed, and why; the events of an approval brief raised.
    Held(String, Vec<u64>),
    /// The preflight refused the push (rules 1-5): nothing pushed, and why.
    Refused(String),
}

/// The approval, the preflight, the brief commit and the push of `attempt`,
/// Git between looks.
fn push_attempt<A: Access>(
    d: &mut A,
    look: &Look,
    attempt: &StageAttempt,
    rel: &str,
    url: &str,
) -> Result<Pushed, DaemonError> {
    let held = |why: String| Ok(Pushed::Held(format!("nothing pushed: {why}"), Vec::new()));
    let refused = |why: String| Ok(Pushed::Refused(format!("nothing pushed: {why}")));
    let Some(dir) = Daemon::repo_dir(&look.run, rel) else {
        return held("the repo is missing from the workspace".into());
    };
    let test_mode = crate::test_mode::active();
    let fake_origin = cloud_push::is_fake_origin(url);
    let branches = cloud_push::branches(&look.run.id.0, &attempt.id);
    let tip = match plan_tip(d, &look.run, rel, &dir) {
        Ok(tip) => tip,
        Err(error) => return held(error),
    };
    match cloud_push::origin_rules(url, test_mode, fake_origin, look.approval.as_ref()) {
        Ok(()) => {}
        Err(Refusal::Blocked(why)) => return refused(why),
        Err(Refusal::NotApproved) => {
            let triggers = triggers(&dir, &tip, &branches);
            let (why, seqs) =
                d.with(|d| d.ask_push_approval(look, rel, &dir, url, &branches, &triggers))?;
            return Ok(Pushed::Held(why, seqs));
        }
    }
    let brief = d.with(|d| d.cloud_brief(attempt, &look.stage, &branches))?;
    let tree = match cloud_push::look_at_tree(&dir, &tip) {
        Ok(tree) => tree,
        Err(error) => {
            return held(format!(
                "the preflight could not read the plan tip: {error}"
            ))
        }
    };
    let triggers = triggers(&dir, &tip, &branches);
    let checked = cloud_push::cloud_preflight(&PreflightInput {
        origin: url,
        test_mode,
        fake_origin,
        approval: look.approval.as_ref(),
        paths: &tree.paths,
        deny_paths: &look.deny_paths,
        registry_files: &tree.registry_files,
        new_files: &tree.new_files,
        scan_cut: tree.scan_cut,
        brief: &brief,
        triggers: &triggers,
    });
    match checked {
        Ok(()) => {}
        Err(Refusal::Blocked(why)) => return refused(why),
        Err(Refusal::NotApproved) => return held("the push is not approved".into()),
    }
    let commit = match cloud_push::brief_commit(&dir, &tip, &attempt.id, &brief) {
        Ok(commit) => commit,
        Err(error) => return held(format!("the brief commit failed: {error}")),
    };
    let dest = format!("refs/heads/{}", branches.base);
    if let Err(error) = cloud_push::guarded_push(&dir, &commit, &dest, test_mode) {
        return held(error);
    }
    let pushed_at = d.with(|d| d.now()).to_string();
    Ok(Pushed::Done(Box::new(CloudAttempt {
        repo: rel.to_string(),
        origin: cloud_push::redact_origin(url),
        branch: branches.base,
        result_branch: branches.result,
        status_branch: branches.status,
        brief_commit: commit,
        base_commit: tip,
        pushed_at,
        start_begun_at: None,
        started_at: None,
        session: None,
        url: None,
        status_commit: None,
        status_at: None,
        status_note: None,
        start_held: None,
        wake_sent_at: None,
        intake: None,
    })))
}

/// The commit a cloud attempt builds on: the plan branch's tip, else (no
/// step made it yet) the base it will start from.
fn plan_tip<A: Access>(
    d: &mut A,
    run: &sambl_wire::Run,
    rel: &str,
    dir: &Path,
) -> Result<String, String> {
    if let Some(plan) = run.branches.iter().find(|plan| plan.repo == rel) {
        return cloud_push::commit_of(dir, &format!("refs/heads/{}", plan.plan_branch));
    }
    match crate::prepare::resolve_base(d, run, rel, dir)? {
        BaseResolution::Chosen(base) => cloud_push::commit_of(dir, &base),
        BaseResolution::Needed { reason, .. } => Err(reason),
    }
}

/// Workflows a push of the attempt's branch or its result branch runs, read
/// at `tip` (the status branch is an orphan with an empty tree).
pub(crate) fn triggers(dir: &Path, tip: &str, branches: &CloudBranches) -> Vec<PushTrigger> {
    let mut all: Vec<PushTrigger> = Vec::new();
    for branch in [&branches.base, &branches.result] {
        for found in crate::deploy::push_triggers(dir, tip, branch) {
            if !all.iter().any(|seen| seen.file == found.trigger.file) {
                all.push(found.trigger);
            }
        }
    }
    all
}

/// Whether `brief` is a push approval brief: the daemon's, with an Allow
/// action carrying `CloudPushApprove`.
pub(crate) fn is_push_approval(brief: &Brief) -> bool {
    approval_command(brief).is_some()
}

/// The `CloudPushApprove` of a push approval brief's Allow action.
fn approval_command(brief: &Brief) -> Option<&Command> {
    if brief.from != BRIEF_FROM_DAEMON || brief.kind.as_deref() != Some(BRIEF_KIND_APPROVAL) {
        return None;
    }
    brief
        .actions
        .iter()
        .find(|action| action.id == ALLOW)?
        .command
        .as_ref()
        .filter(|command| matches!(command, Command::CloudPushApprove { .. }))
}

/// Whether a push approval brief was declined: dismissed, or answered with
/// anything but Allow.
pub(crate) fn is_declined(brief: &Brief) -> bool {
    match brief.status {
        BriefStatus::Dismissed => true,
        BriefStatus::Answered => brief
            .answer
            .as_ref()
            .is_none_or(|answer| answer.action.as_deref() != Some(ALLOW)),
        _ => false,
    }
}

/// The commands a push approval brief's answer runs: its Allow only.
pub(crate) fn approval_effects(brief: &Brief, action: Option<&str>) -> Vec<Command> {
    match action {
        Some(ALLOW) => approval_command(brief).cloned().into_iter().collect(),
        _ => Vec::new(),
    }
}

/// The text of the push approval brief.
fn approval_text(
    look: &Look,
    rel: &str,
    dir: &Path,
    origin: &str,
    branches: &CloudBranches,
    triggers: &[PushTrigger],
) -> String {
    let repo = if rel.is_empty() {
        "the workspace's repo".to_string()
    } else {
        format!("repo {rel}")
    };
    format!(
        concat!(
            "Cloud workers are on for this workspace, and step '{step}' of plan {run} is to run as a Claude Code cloud session. ",
            "The session clones from GitHub, so Sambl pushes one branch per cloud attempt there, and the session pushes its result and status branches back.\n\n",
            "- Repo: {repo} (`{dir}`)\n",
            "- Origin: {origin}\n",
            "- Branches: `{base}` (Sambl: the plan tip plus the brief `{brief}`), `{result}` and `{status}` (the session). ",
            "Other cloud steps of this workspace push their own `sambl/cloud/<plan>/<attempt>` branches. ",
            "Only `sambl/cloud/*`, never forced; Sambl pushes no other branch and deletes none: delete them on GitHub when done.\n",
            "- CI: {ci}.\n",
            "- What reaches GitHub: the plan's commits that origin lacks. Before each push Sambl refuses secret files, credential-looking text in new files and workflows that may deploy.\n\n",
            "The repo needs the Claude GitHub App (https://github.com/apps/claude, \"Only select repositories\"): Sambl cannot check that beforehand, ",
            "and without it a cloud start uploads a bundle or fails (\"Repo is too large to teleport\").\n\n",
            "Allow asks once for this workspace and origin; another origin asks again. ",
            "Not now keeps cloud steps waiting: run them locally with `sambl plan edit --run {run} --stage {stage} --runs-on local`."
        ),
        step = look.stage.title,
        run = look.run.id.0,
        stage = look.stage.id.0,
        repo = repo,
        dir = dir.display(),
        origin = origin,
        base = branches.base,
        brief = cloud_push::BRIEF_PATH,
        result = branches.result,
        status = branches.status,
        ci = cloud_push::ci_line(triggers),
    )
}

/// A local worker's testing section for a cloud brief: without the lines
/// that send the worker to `sambl` (it has no such command there).
pub(crate) fn cloud_testing(section: &str) -> String {
    section
        .lines()
        .filter(|line| !line.contains("`sambl "))
        .collect::<Vec<_>>()
        .join("\n")
}

/// A local worker's knowledge block for a cloud brief: without the lines
/// that tell it to run `sambl workspace knowledge` (propose, show).
pub(crate) fn cloud_knowledge(block: &str) -> String {
    block
        .lines()
        .filter(|line| {
            *line != crate::knowledge::WORKER_PROPOSE_LINE
                && *line != crate::knowledge::INDEX_SHOW_LINE
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The worker brief a cloud session reads from the brief commit (ADR-009
/// section 8): the stage, the plan notes, and how it pushes and reports.
/// No `sambl` commands: the session cannot reach this PC.
fn cloud_brief_text(
    attempt: &StageAttempt,
    stage: &Stage,
    notes: &str,
    testing: &str,
    knowledge: &str,
    branches: &CloudBranches,
) -> String {
    let spec = if stage.spec.trim().is_empty() {
        "No additional specification."
    } else {
        stage.spec.trim()
    };
    let notes = if notes.trim().is_empty() {
        String::new()
    } else {
        format!("## Plan notes\n\n{}\n\n", notes.trim())
    };
    let testing = if testing.trim().is_empty() {
        String::new()
    } else {
        format!(
            "What the PC runs after you finish (the intake check), from the stage's testing level and the workspace's test commands. Run what of it works on Linux; you have no `sambl` command:\n\n{}\n\n",
            testing.trim()
        )
    };
    let knowledge = if knowledge.trim().is_empty() {
        String::new()
    } else {
        format!(
            "## Workspace knowledge\n\nAccepted by the user or orchestrators. Entries named but not shown in full are not available to you.\n\n{}\n\n",
            knowledge.trim()
        )
    };
    format!(
        r#"# Sambl cloud worker brief

You are Sambl cloud worker {attempt} for stage '{title}' of plan {run}, running as a Claude Code cloud session on Linux. You cannot reach Sambl or the user's PC: you talk to Sambl only through the two Git branches below.

## Acceptance specification

{spec}

{notes}## Pushing your work

Your work tree is on a branch the cloud harness made (`claude/...`). Never run a bare `git push`: it would publish that branch. Push your work only with this exact command, at every milestone (WIP commits are fine; a reclaimed VM loses what is not pushed):

    git push origin HEAD:refs/heads/{result}

Never push to any other branch, never force-push (`--force`, `+` refspecs) and never delete a branch. Leave `.sambl-cloud/` and `.github/` alone: a result that changes them is sent back. Never write credentials or other secret values into a commit, a file or a status message.

If origin has `{result}` and your work tree lacks its commits (your VM was reclaimed), fetch it first: `git fetch origin {result}`, then `git merge --ff-only FETCH_HEAD`.

## Reporting to Sambl: the status branch

Report through the orphan branch `{status}`: one empty-tree commit per event, each on top of the previous one, pushed with an explicit refspec. Your work tree stays where it is. Write the event's message to /tmp/sambl-event.txt, then run:

    parent=$(git rev-parse -q --verify refs/sambl/status) && p="-p $parent" || p=""
    c=$(git commit-tree {empty_tree} $p -F /tmp/sambl-event.txt)
    git update-ref refs/sambl/status "$c"
    git push origin "$c:refs/heads/{status}"

The message is one line, a blank line, then trailers:

- First, before anything else: `started`, then `Sambl-Event: started` and `Sambl-Session: ` followed by the value of CLAUDE_CODE_REMOTE_SESSION_ID.
- As work advances: `progress`, then `Sambl-Event: progress` and `Sambl-Progress: 0.4` (0 to 1).
- When you need a decision: the question as the line, details in the body, then `Sambl-Event: ask` and one `Sambl-Choice: <option>` per option. Then end your turn; the answer arrives as a message.
- At the end, after your last push of `{result}`: a one-line summary, the full summary in the body (what you ran, what you could not), then `Sambl-Event: done` and `Sambl-Outcome: succeeded` (or `failed`).

## Testing

You run on Linux: run what works there (formatting, type checks, unit tests of portable code) and say in your done summary what you ran. The Windows checks run on the PC after you finish, at the stage's testing level.

{testing}{knowledge}Begin by pushing the `started` event, then implement the stage.
"#,
        attempt = attempt.id,
        title = stage.title,
        run = attempt.run_id.0,
        spec = spec,
        notes = notes,
        testing = testing,
        knowledge = knowledge,
        result = branches.result,
        status = branches.status,
        empty_tree = cloud_push::EMPTY_TREE,
    )
}

impl Daemon {
    /// `WorkspaceSetCloudWorkers`: the workspace's own on/off (`None`
    /// follows the machine's), its push approval kept. Held cloud stages
    /// then show the reason that holds now.
    pub(crate) fn set_workspace_cloud_workers(
        &mut self,
        workspace_id: String,
        enabled: Option<bool>,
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
        let mut own = settings.cloud_workers.take().unwrap_or_default();
        own.enabled = enabled;
        settings.cloud_workers = (!own.is_empty()).then_some(own);
        let mut seqs = vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?];
        seqs.extend(self.reconcile_waiting_stages()?);
        Ok(seqs)
    }

    /// `CloudPushApprove`, run only by the user's Allow on the push approval
    /// brief that carries it (that brief still open): the workspace's push
    /// approval for `origin` is recorded, and held cloud stages go on.
    pub(crate) fn approve_cloud_push(
        &mut self,
        workspace_id: &str,
        repo: &str,
        origin: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let asked = self.journal.open_briefs()?.iter().any(|brief| {
            matches!(approval_command(brief), Some(Command::CloudPushApprove { workspace_id: w, repo: r, origin: o })
                if w == workspace_id && r == repo && o == origin)
        });
        if !asked {
            return Err(DaemonError::Rejected(DIRECT_APPROVE_REFUSED.into()));
        }
        let mut settings = self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id: workspace_id.to_string(),
                ..Default::default()
            });
        let mut own = settings.cloud_workers.take().unwrap_or_default();
        own.push_approved = Some(CloudPushApproval {
            origin: origin.to_string(),
            approved_at: self.now().to_string(),
        });
        settings.cloud_workers = Some(own);
        tracing::info!(
            workspace = workspace_id,
            repo,
            origin,
            "cloud pushes approved"
        );
        let mut seqs = vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?];
        seqs.extend(self.reconcile_waiting_stages()?);
        Ok(seqs)
    }

    /// The push approval brief for the workspace of `look.run` and `url`,
    /// raised once: an open one is reused, a declined one is not asked
    /// again. The step's wait, and the events of a brief raised.
    fn ask_push_approval(
        &mut self,
        look: &Look,
        rel: &str,
        dir: &Path,
        url: &str,
        branches: &CloudBranches,
        triggers: &[PushTrigger],
    ) -> Result<(String, Vec<u64>), DaemonError> {
        let workspace_id = workspace_key(&look.run.root, &look.run.id);
        let origin = cloud_push::redact_origin(url);
        let mine = |brief: &Brief| {
            matches!(approval_command(brief), Some(Command::CloudPushApprove { workspace_id: w, repo: r, origin: o })
                if *w == workspace_id && r == rel && *o == origin)
        };
        let briefs: Vec<Brief> = self.journal.briefs()?.into_iter().filter(mine).collect();
        if let Some(open) = briefs.iter().find(|brief| brief.is_open()) {
            return Ok((
                format!(
                    "waiting for your approval to push sambl/cloud/* branches to {origin} ({})",
                    open.id
                ),
                Vec::new(),
            ));
        }
        // "Ask again" forgets the declines before it.
        let asked_again: u64 = self
            .workspace_settings_of(&look.run)
            .cloud_workers
            .and_then(|own| own.push_asked_again_at)
            .and_then(|at| at.parse().ok())
            .unwrap_or(0);
        let declined = briefs
            .iter()
            .rev()
            .filter(|brief| brief.updated_at.parse::<u64>().unwrap_or(0) > asked_again)
            .find(|brief| is_declined(brief));
        if let Some(declined) = declined {
            let root = &look.run.root;
            return Ok((
                format!(
                    "you said Not now to pushing sambl/cloud/* branches to {origin} ({}); ask again with sambl workspace cloud --root \"{root}\" --ask-again",
                    declined.id
                ),
                Vec::new(),
            ));
        }
        let name = if rel.is_empty() {
            self.workspace_settings_of(&look.run)
                .display_name
                .filter(|name| !name.trim().is_empty())
                .unwrap_or_else(|| {
                    let root = look.run.root.replace('\\', "/");
                    root.trim_end_matches('/')
                        .rsplit('/')
                        .next()
                        .unwrap_or_default()
                        .to_string()
                })
        } else {
            rel.to_string()
        };
        let (id, seqs) = self.create_brief(
            crate::briefs::NewBrief {
                run_id: look.run.id.clone(),
                from: BRIEF_FROM_DAEMON.into(),
                attempt_id: None,
                stage_id: Some(look.stage.id.clone()),
                to: Some(BriefTarget::User),
                urgency: BriefUrgency::Soon,
                title: format!("Let Sambl push sambl/cloud/* branches of {name} to GitHub?"),
                blocks: vec![BriefBlock::Markdown {
                    text: approval_text(look, rel, dir, &origin, branches, triggers),
                }],
                answer_spec: Some(BriefAnswerKind::Action),
                default_answer: None,
                timeout_secs: None,
                needs_desk: false,
                kind: Some(BRIEF_KIND_APPROVAL.into()),
                permission: None,
                actions: vec![
                    BriefAction {
                        id: ALLOW.into(),
                        label: "Allow pushes".into(),
                        command: Some(Command::CloudPushApprove {
                            workspace_id: workspace_id.clone(),
                            repo: rel.to_string(),
                            origin: origin.clone(),
                        }),
                        recommended: false,
                    },
                    BriefAction {
                        id: "not-now".into(),
                        label: "Not now".into(),
                        command: None,
                        recommended: false,
                    },
                ],
            },
            None,
        )?;
        tracing::info!(brief = %id, workspace = %workspace_id, %origin, "cloud push approval asked");
        Ok((
            format!("waiting for your approval to push sambl/cloud/* branches to {origin} ({id})"),
            seqs,
        ))
    }

    /// The cloud brief of `attempt` (`.sambl-cloud/brief.md`).
    fn cloud_brief(
        &self,
        attempt: &StageAttempt,
        stage: &Stage,
        branches: &CloudBranches,
    ) -> Result<String, DaemonError> {
        let notes = self.worker_notes(attempt)?;
        let testing = cloud_testing(&self.testing_brief(attempt, stage, None)?);
        let (knowledge, _) = self.worker_knowledge(attempt, stage, None)?;
        let knowledge = cloud_knowledge(&knowledge);
        Ok(cloud_brief_text(
            attempt, stage, &notes, &testing, &knowledge, branches,
        ))
    }

    /// Whether `attempt` waits as a cloud stage whose stage now runs
    /// locally: dispatch may go ahead. A stage gone meanwhile lifts nothing
    /// (the sweep over every waiting attempt must not fail on it).
    pub(crate) fn cloud_wait_lifted(&self, attempt: &StageAttempt) -> Result<bool, DaemonError> {
        if !attempt
            .exit_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with(CLOUD_WAIT))
        {
            return Ok(false);
        }
        if self
            .stage_for_run(&attempt.run_id, &attempt.stage_id)
            .is_ok_and(|stage| !is_cloud(&stage))
        {
            return Ok(true);
        }
        // Over the cap before: a slot is free now.
        let slot_wait = format!("{CLOUD_WAIT}: {CLOUD_SLOT_WAIT}");
        if attempt
            .exit_reason
            .as_deref()
            .is_some_and(|reason| reason.starts_with(&slot_wait))
        {
            return Ok(self.cloud_slot_wait(attempt)?.is_none());
        }
        Ok(false)
    }

    /// The other cloud attempts holding a cloud slot: pushed and not ended,
    /// in any plan (usage limits are per account), oldest first.
    pub(crate) fn cloud_slots_held(&self, except: &str) -> Result<Vec<String>, DaemonError> {
        Ok(self
            .journal
            .active_attempts()?
            .into_iter()
            .filter(|attempt| attempt.id != except && attempt.cloud.is_some())
            .map(|attempt| attempt.id)
            .collect())
    }

    /// Why `attempt` (a cloud stage's, not pushed yet) waits for a cloud
    /// slot; `None` when one is free, or it holds one already.
    pub(crate) fn cloud_slot_wait(
        &self,
        attempt: &StageAttempt,
    ) -> Result<Option<String>, DaemonError> {
        if attempt.cloud.is_some() {
            return Ok(None);
        }
        let max = self
            .journal
            .global_settings()?
            .cloud_workers
            .max_parallel
            .max(1);
        let held = self.cloud_slots_held(&attempt.id)?;
        if held.len() < max as usize {
            return Ok(None);
        }
        Ok(Some(format!(
            "{CLOUD_SLOT_WAIT}: {} of {max} cloud sessions at once run or start ({}); it starts when one ends (cloud_workers.max_parallel, sambl settings --cloud-max-parallel)",
            held.len(),
            held.join(", ")
        )))
    }

    /// Whether `attempt` is a cloud attempt: pushed, or waiting as a cloud
    /// stage's. It counts against `cloud_workers.max_parallel`, never
    /// against its plan's local worker cap.
    pub(crate) fn is_cloud_attempt(&self, attempt: &StageAttempt) -> bool {
        attempt.cloud.is_some()
            || (attempt.agent_id.is_none()
                && self
                    .stage_for_run(&attempt.run_id, &attempt.stage_id)
                    .is_ok_and(|stage| is_cloud(&stage)))
    }

    /// The `cloud-preflight-refused` item of a cloud stage whose push the
    /// preflight refused: the reason (kinds and paths, never a value) and
    /// "Run locally". Raised again only when the reason changed.
    fn raise_preflight_refused(
        &mut self,
        attempt: &StageAttempt,
        stage: &Stage,
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let id = preflight_item_id(&attempt.run_id, &stage.id);
        let label = format!(
            "Cloud step '{}' was not pushed: {}. Run it locally, or fix that and it is pushed at its next dispatch.",
            stage.title,
            why.strip_prefix("nothing pushed: ").unwrap_or(why)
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
                kind: Some(ATTENTION_CLOUD_PREFLIGHT_REFUSED.into()),
                stage_id: Some(stage.id.clone()),
                attempt_id: Some(attempt.id.clone()),
                ..Default::default()
            },
        })?])
    }

    /// Clear the cloud items of `stage_id` of `run_id` (refused preflight,
    /// failed or held starts): it was pushed, or runs locally now.
    pub(crate) fn clear_cloud_stage_items(
        &mut self,
        run_id: &RunId,
        stage_id: &StageId,
        kinds: &[&str],
    ) -> Result<Vec<u64>, DaemonError> {
        let stale: Vec<String> = self
            .journal
            .attention()?
            .into_iter()
            .filter(|item| {
                item.kind
                    .as_deref()
                    .is_some_and(|kind| kinds.contains(&kind))
                    && item.run_id.as_ref() == Some(run_id)
                    && item.stage_id.as_ref() == Some(stage_id)
            })
            .map(|item| item.id)
            .collect();
        let mut seqs = Vec::new();
        for id in stale {
            seqs.extend(self.clear_attention(&id)?);
        }
        Ok(seqs)
    }

    /// The workspace record of `workspace_id`, known from a plan of it.
    fn cloud_workspace_record(&self, workspace_id: &str) -> Result<WorkspaceSettings, DaemonError> {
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
        Ok(self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id: workspace_id.to_string(),
                ..Default::default()
            }))
    }

    /// `CloudPushAskAgain`: the workspace's declined push approvals stop
    /// holding its cloud steps, so the next one asks again. Only on the
    /// user's request (CLI or settings), never on its own.
    pub(crate) fn ask_cloud_push_again(
        &mut self,
        workspace_id: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut settings = self.cloud_workspace_record(workspace_id)?;
        let mut own = settings.cloud_workers.take().unwrap_or_default();
        // Brief times are wall-clock milliseconds.
        own.push_asked_again_at = Some(Self::now_millis().to_string());
        settings.cloud_workers = Some(own);
        tracing::info!(
            workspace = workspace_id,
            "cloud push approval to be asked again"
        );
        let mut seqs = vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?];
        seqs.extend(self.reconcile_waiting_stages()?);
        Ok(seqs)
    }

    /// `WorkspaceSetCloudDenyPaths`: the workspace's own deny paths,
    /// trimmed, blank and repeated ones dropped. A path must be relative
    /// to the repo root.
    pub(crate) fn set_workspace_cloud_deny_paths(
        &mut self,
        workspace_id: &str,
        deny_paths: Vec<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut paths: Vec<String> = Vec::new();
        for path in deny_paths {
            let path = path.trim().replace('\\', "/");
            if path.is_empty() || paths.contains(&path) {
                continue;
            }
            let bytes = path.as_bytes();
            let drive = bytes.len() > 1 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
            if drive || path.split('/').any(|part| part == "..") {
                return Err(DaemonError::Rejected(format!(
                    "deny path '{path}' must be relative to the repo root (like config/prod.yml, *.secret or private/)"
                )));
            }
            paths.push(path);
        }
        let mut settings = self.cloud_workspace_record(workspace_id)?;
        let mut own = settings.cloud_workers.take().unwrap_or_default();
        own.deny_paths = paths;
        settings.cloud_workers = (!own.is_empty()).then_some(own);
        let mut seqs = vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?];
        seqs.extend(self.reconcile_waiting_stages()?);
        Ok(seqs)
    }

    /// `StageRunLocally`: the stage runs here from now on. A cloud attempt
    /// of it that has not started (held, over the cap, its start held by a
    /// usage limit) is cancelled, its cloud items cleared, and a failed
    /// stage is started again (as Retry does). A running cloud session is not touched: stop
    /// it first (fail or skip the step).
    pub(crate) fn stage_run_locally(
        &mut self,
        run_id: &RunId,
        stage_id: &StageId,
    ) -> Result<Vec<u64>, DaemonError> {
        let stage = self.stage_for_run(run_id, stage_id)?;
        let active = self.active_attempt(run_id, stage_id)?;
        if active
            .as_ref()
            .is_some_and(|attempt| attempt.status == AttemptStatus::Running)
        {
            return Err(DaemonError::Rejected(format!(
                "step {} runs already; fail or skip it first to run it locally",
                stage_id.0
            )));
        }
        if matches!(stage.status, StageStatus::Done | StageStatus::Skipped) {
            return Err(DaemonError::Rejected(format!(
                "step {} is finished: nothing to run",
                stage_id.0
            )));
        }
        let mut seqs = Vec::new();
        if let Some(attempt) = active.filter(|attempt| attempt.agent_id.is_none()) {
            seqs.push(self.journal.append(&Event::AttemptFinished {
                attempt_id: attempt.id.clone(),
                status: AttemptStatus::Cancelled,
                finished_at: Self::now_millis().to_string(),
                exit_reason: Some("run locally instead of in the cloud".into()),
            })?);
        }
        seqs.extend(self.clear_cloud_stage_items(
            run_id,
            stage_id,
            &[
                ATTENTION_CLOUD_PREFLIGHT_REFUSED,
                ATTENTION_CLOUD_START_FAILED,
                ATTENTION_CLOUD_USAGE_LIMIT,
                crate::cloud_start::ATTENTION_START_UNCONFIRMED,
            ],
        )?);
        seqs.extend(self.execute(Command::PlanEditStage {
            run_id: run_id.clone(),
            stage_id: stage_id.clone(),
            stage_kind: None,
            title: None,
            spec: None,
            parallel_group: None,
            repos: None,
            test_level: None,
            clear_test_level: false,
            test_level_reason: None,
            runs_on: Some(RunsOn::Local),
            by: None,
        })?);
        // As the step view's Retry does: it starts (or waits) again.
        if stage.status == StageStatus::Failed {
            let stage = self.stage_for_run(run_id, stage_id)?;
            seqs.extend(self.execute(Command::PlanUpdateStage {
                run_id: run_id.clone(),
                stage_id: stage_id.clone(),
                status: StageStatus::Running,
                progress: stage.progress,
                done_items: stage.done_items,
                total_items: stage.total_items,
            })?);
        }
        tracing::info!(run = %run_id.0, stage = %stage_id.0, "cloud step to run locally");
        Ok(seqs)
    }

    /// `CloudStartRetry`: start the session of an attempt whose start a
    /// usage limit held, at its next dispatch.
    pub(crate) fn retry_cloud_start(&mut self, attempt_id: &str) -> Result<Vec<u64>, DaemonError> {
        let attempt = self
            .journal
            .attempt(attempt_id)?
            .filter(|attempt| attempt.status == AttemptStatus::Created)
            .filter(|attempt| {
                attempt
                    .cloud
                    .as_ref()
                    .is_some_and(|cloud| cloud.start_held.is_some())
            })
            .ok_or_else(|| {
                DaemonError::Rejected(format!(
                    "{attempt_id} is no cloud attempt whose start waits after a usage limit"
                ))
            })?;
        let mut seqs = vec![self.journal.append(&Event::CloudStartHeld {
            attempt_id: attempt.id.clone(),
            reason: None,
        })?];
        seqs.extend(
            self.clear_attention(&format!("{ATTENTION_CLOUD_USAGE_LIMIT}:{}", attempt.id))?,
        );
        tracing::info!(attempt = attempt_id, "cloud start to be tried again");
        seqs.extend(self.reconcile_runnable_stage(&attempt.run_id)?);
        Ok(seqs)
    }
}

/// The id of a stage's `cloud-preflight-refused` item.
fn preflight_item_id(run_id: &RunId, stage_id: &StageId) -> String {
    format!(
        "{ATTENTION_CLOUD_PREFLIGHT_REFUSED}:{}:{}",
        run_id.0, stage_id.0
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn one(origin: Option<&str>) -> CloudRepo {
        CloudRepo::One {
            repo: String::new(),
            origin: origin.map(str::to_owned),
        }
    }

    #[test]
    fn hosts_of_remote_urls() {
        for (url, host) in [
            ("https://github.com/swe4lbin/sambl.git", Some("github.com")),
            ("https://user:secret@GitHub.com/o/r", Some("github.com")),
            ("git@github.com:o/r.git", Some("github.com")),
            ("ssh://git@github.com:22/o/r.git", Some("github.com")),
            ("https://gitlab.com/o/r.git", Some("gitlab.com")),
            ("git@bitbucket.org:o/r.git", Some("bitbucket.org")),
            ("C:\\repos\\bare.git", None),
            ("/srv/git/r.git", None),
        ] {
            assert_eq!(origin_host(url).as_deref(), host, "{url}");
        }
        assert!(is_github("git@github.com:o/r.git"));
        assert!(!is_github("https://github.com.evil.example/o/r"));
        assert!(!is_github("C:\\repos\\github.com"));
    }

    #[test]
    fn refusal_reasons_name_the_first_rule_broken() {
        let github = Some("https://github.com/o/r.git");
        assert_eq!(
            refusal(false, &one(github)).as_deref(),
            Some("cloud workers are off")
        );
        assert_eq!(refusal(true, &one(github)), None);
        // Scope comes first: turning cloud workers on would not help.
        let several = CloudRepo::Several(vec!["acme-web".into(), "acme-api".into()]);
        for enabled in [false, true] {
            assert_eq!(
                refusal(enabled, &several).as_deref(),
                Some("a cloud step works in one GitHub repo, this one in 2: acme-web, acme-api")
            );
            assert_eq!(
                refusal(enabled, &one(None)).as_deref(),
                Some("the repo has no origin remote on github.com")
            );
            assert_eq!(
                refusal(enabled, &one(Some("https://tok:x@gitlab.com/o/r.git"))).as_deref(),
                Some("the origin of the repo is on gitlab.com, not github.com")
            );
            assert_eq!(
                refusal(enabled, &one(Some("D:/mirror/r.git"))).as_deref(),
                Some("the origin of the repo is not on github.com")
            );
            assert_eq!(
                refusal(enabled, &CloudRepo::NotGit).as_deref(),
                Some("the plan folder is not a Git repository")
            );
        }
        let named = CloudRepo::One {
            repo: "acme-web".into(),
            origin: None,
        };
        assert_eq!(
            refusal(true, &named).as_deref(),
            Some("repo acme-web has no origin remote on github.com")
        );
    }

    #[test]
    fn wait_reasons_offer_running_locally() {
        let run = RunId("run-1".into());
        let stage = StageId("stage-2".into());
        let off = wait_reason(&run, "C:/repo", &stage, "cloud workers are off");
        assert_eq!(
            off,
            "Waiting for cloud: cloud workers are off (run it locally with sambl plan edit --run run-1 --stage stage-2 --runs-on local, or turn them on with sambl workspace settings --root \"C:/repo\" --cloud-workers on)"
        );
        let starting = wait_reason(&run, "C:/repo", &stage, "starting the cloud session");
        assert_eq!(
            starting,
            "Waiting for cloud: starting the cloud session (run it locally with sambl plan edit --run run-1 --stage stage-2 --runs-on local)"
        );
        // No credentials of the origin ever reach a reason.
        let reason = wait_reason(
            &run,
            "C:/repo",
            &stage,
            &refusal(true, &one(Some("https://tok:secret@gitlab.com/o/r.git"))).unwrap(),
        );
        assert!(
            !reason.contains("secret") && !reason.contains("tok"),
            "{reason}"
        );
    }
}
