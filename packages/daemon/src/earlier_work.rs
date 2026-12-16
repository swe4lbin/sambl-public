//! What a fresh worker's brief carries about its plan's work so far, local
//! and cloud alike (one builder, [`Daemon::earlier_work`]): the handovers
//! of the plan's earlier done stages ("Handover from earlier steps") and
//! the files the plan branch changed against the plan's base.
//!
//! Handovers are worker-reported: shown with "verify before relying on
//! it", never treated as fact. The file list runs Git, so it is read
//! outside the daemon lock ([`ChangedFilesJob`]: by the prepare thread
//! before a local worker starts, by the cloud push before the brief
//! commit), with a deadline; any Git failure leaves it out. Both sections
//! are optional on the command line (`cmdline::Optional`): they go before a
//! brief is relocated to a file.

use crate::cmdline::Optional;
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Longest "Handover from earlier steps" section, in characters.
pub(crate) const HANDOVER_SECTION_MAX: usize = 4000;

/// Most file lines in the changed-files list, and its longest text.
pub(crate) const FILES_MAX_LINES: usize = 40;
pub(crate) const FILES_MAX_CHARS: usize = 1500;

/// How long reading the file list may take, all repos together.
const FILES_DEADLINE: Duration = Duration::from_secs(15);

const HANDOVER_HEADING: &str =
    "Handover from earlier steps (worker-reported; verify before relying on it), newest first:\n";

/// One earlier stage's handover.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct EarlierHandover {
    pub title: String,
    pub stage_id: StageId,
    pub text: String,
}

/// The handovers a fresh worker of `stage` gets, newest first: those of
/// the done stages before it in plan order (`order`), not of its own
/// parallel group, each from the stage's latest succeeded attempt (as the
/// orchestrator last left it). Failed and skipped stages have none.
pub(crate) fn earlier_handovers(
    order: &[Stage],
    attempts: &[StageAttempt],
    run_id: &RunId,
    stage: &Stage,
) -> Vec<EarlierHandover> {
    let Some(at) = order.iter().position(|other| other.id == stage.id) else {
        return Vec::new();
    };
    let mut found: Vec<(u64, usize, EarlierHandover)> = order[..at]
        .iter()
        .enumerate()
        .filter(|(_, earlier)| earlier.status == StageStatus::Done)
        .filter(|(_, earlier)| {
            stage.parallel_group.is_none() || earlier.parallel_group != stage.parallel_group
        })
        .filter_map(|(index, earlier)| {
            let attempt = attempts
                .iter()
                .filter(|attempt| attempt.run_id == *run_id && attempt.stage_id == earlier.id)
                .filter(|attempt| attempt.status == AttemptStatus::Succeeded)
                .max_by_key(|attempt| attempt.number)?;
            let text = attempt.handover.as_deref().map(str::trim)?;
            if text.is_empty() {
                return None;
            }
            let finished = attempt
                .finished_at
                .as_deref()
                .and_then(|at| at.parse::<u64>().ok())
                .unwrap_or(0);
            Some((
                finished,
                index,
                EarlierHandover {
                    title: earlier.title.clone(),
                    stage_id: earlier.id.clone(),
                    text: text.to_string(),
                },
            ))
        })
        .collect();
    // Newest first; a tie goes to the later stage in plan order.
    found.sort_by(|a, b| (b.0, b.1).cmp(&(a.0, a.1)));
    found.into_iter().map(|(_, _, handover)| handover).collect()
}

/// The "Handover from earlier steps" section of `handovers` (newest
/// first) and how many it shows and left out: at most
/// [`HANDOVER_SECTION_MAX`] characters, the oldest entries dropped whole
/// (never one cut mid-text), saying how many and where they are. Empty
/// without handovers.
pub(crate) fn handover_section(
    handovers: &[EarlierHandover],
    run_id: &RunId,
) -> (String, u32, u32) {
    if handovers.is_empty() {
        return (String::new(), 0, 0);
    }
    let entries: Vec<String> = handovers
        .iter()
        .map(|handover| {
            format!(
                "- '{}' ({}):\n{}\n",
                handover.title, handover.stage_id.0, handover.text
            )
        })
        .collect();
    let left_out_line = |count: usize| {
        format!(
            "{count} older handover{} left out for length: `sambl plan status --run {}` shows {}.\n",
            if count == 1 { "" } else { "s" },
            run_id.0,
            if count == 1 { "it" } else { "them" },
        )
    };
    let chars = |text: &str| text.chars().count();
    let mut shown = entries.len();
    loop {
        let left = entries.len() - shown;
        let total = chars(HANDOVER_HEADING)
            + entries[..shown]
                .iter()
                .map(|entry| chars(entry))
                .sum::<usize>()
            + if left > 0 {
                chars(&left_out_line(left))
            } else {
                0
            };
        if total <= HANDOVER_SECTION_MAX || shown == 0 {
            break;
        }
        shown -= 1;
    }
    let left = entries.len() - shown;
    let mut text = String::from(HANDOVER_HEADING);
    text.extend(entries[..shown].iter().cloned());
    if left > 0 {
        text.push_str(&left_out_line(left));
    }
    (text, shown as u32, left as u32)
}

/// One file of a repo's diff.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ChangedFile {
    pub path: String,
    /// Lines added and removed; `None` for a binary file.
    pub lines: Option<(u64, u64)>,
}

/// The files one repo's plan branch changed against its base.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct RepoChanges {
    /// "" in a single-repo workspace.
    pub repo: String,
    pub base: String,
    pub plan_branch: String,
    pub files: Vec<ChangedFile>,
}

/// Parse `git diff --numstat` output.
pub(crate) fn parse_numstat(out: &str) -> Vec<ChangedFile> {
    out.lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, '\t');
            let (added, removed, path) = (parts.next()?, parts.next()?, parts.next()?);
            let lines = added.parse().ok().zip(removed.parse().ok());
            Some(ChangedFile {
                path: path.to_string(),
                lines,
            })
        })
        .collect()
}

/// The list of files changed on the plan branch so far, like `git diff
/// --stat` (per repo in a multi-repo workspace): at most
/// [`FILES_MAX_LINES`] file lines and about [`FILES_MAX_CHARS`], then
/// "+N more files". Empty when no repo changed anything.
pub(crate) fn files_section(repos: &[RepoChanges]) -> String {
    let changed: Vec<&RepoChanges> = repos.iter().filter(|repo| !repo.files.is_empty()).collect();
    let Some(first) = changed.first() else {
        return String::new();
    };
    let mut text = if repos.len() == 1 && first.repo.is_empty() {
        format!(
            "Files changed on the plan branch so far (`git diff --stat {}...{}`):\n",
            first.base, first.plan_branch
        )
    } else {
        "Files changed on the plan branches so far (`git diff --stat <base>...<plan branch>` per repo):\n"
            .to_string()
    };
    let total: usize = changed.iter().map(|repo| repo.files.len()).sum();
    // Room kept for the "+N more files" line.
    const MORE_ROOM: usize = 40;
    let mut shown = 0;
    'repos: for repo in &changed {
        if !repo.repo.is_empty() {
            let heading = format!("{} ({}...{}):\n", repo.repo, repo.base, repo.plan_branch);
            if text.chars().count() + heading.chars().count() + MORE_ROOM > FILES_MAX_CHARS {
                break;
            }
            text.push_str(&heading);
        }
        for file in &repo.files {
            let line = match file.lines {
                Some((added, removed)) => format!(" {} | +{added} -{removed}\n", file.path),
                None => format!(" {} | binary\n", file.path),
            };
            if shown == FILES_MAX_LINES
                || text.chars().count() + line.chars().count() + MORE_ROOM > FILES_MAX_CHARS
            {
                break 'repos;
            }
            text.push_str(&line);
            shown += 1;
        }
    }
    if shown < total {
        text.push_str(&format!(" +{} more files\n", total - shown));
    }
    text
}

/// Reading the plan branches' changed files outside the lock.
#[derive(Debug, Clone)]
pub(crate) struct ChangedFilesJob {
    repos: Vec<RepoDiff>,
}

#[derive(Debug, Clone)]
struct RepoDiff {
    repo: String,
    dir: PathBuf,
    base: String,
    plan_branch: String,
}

impl ChangedFilesJob {
    /// For `run`'s plan branches; `None` for a plan without any (legacy,
    /// or not dispatched yet).
    pub(crate) fn of(run: &Run) -> Option<Self> {
        let repos: Vec<RepoDiff> = run
            .branches
            .iter()
            .map(|branch| {
                // Any checkout of the repo has its refs: the plan worktree,
                // else the repo in the workspace.
                let worktree = PathBuf::from(&branch.worktree);
                let dir = if !branch.worktree.is_empty() && worktree.is_dir() {
                    worktree
                } else {
                    crate::multirepo::join_rel(std::path::Path::new(&run.root), &branch.repo)
                };
                RepoDiff {
                    repo: branch.repo.clone(),
                    dir,
                    base: branch.base_branch.clone(),
                    plan_branch: branch.plan_branch.clone(),
                }
            })
            .collect();
        (!repos.is_empty()).then_some(Self { repos })
    }

    /// The file list section; `None` when Git failed or ran out of time
    /// for any repo (the list is left out, never half-shown).
    pub(crate) fn run(&self) -> Option<String> {
        let started = Instant::now();
        let mut found = Vec::new();
        for repo in &self.repos {
            let left = FILES_DEADLINE.checked_sub(started.elapsed())?;
            let range = format!("{}...{}", repo.base, repo.plan_branch);
            let out = crate::worktrees::git_run_timed(
                &repo.dir,
                &[
                    "-c",
                    "core.quotepath=false",
                    "diff",
                    "--numstat",
                    "-M",
                    &range,
                    "--",
                ],
                &[],
                left,
            )
            .map_err(|error| {
                tracing::debug!(
                    repo = %repo.repo,
                    dir = %repo.dir.display(),
                    "changed files for the brief left out: {}",
                    error.unwrap_or_else(|| "timed out".into())
                );
            })
            .ok()?;
            found.push(RepoChanges {
                repo: repo.repo.clone(),
                base: repo.base.clone(),
                plan_branch: repo.plan_branch.clone(),
                files: parse_numstat(&out),
            });
        }
        Some(files_section(&found))
    }
}

/// The earlier-work sections of one fresh brief.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct EarlierWork {
    pub handover: String,
    pub files: String,
    pub handover_stages: u32,
    pub handover_left_out: u32,
}

impl EarlierWork {
    /// Both sections as the brief carries them; empty when there is
    /// nothing to hand over.
    pub(crate) fn text(&self) -> String {
        format!("{}{}", self.handover, self.files)
    }

    /// What the brief may lose on the command line, handovers
    /// first: each section and the short line that replaces it.
    pub(crate) fn optional(&self, run_id: &RunId) -> Vec<Optional> {
        let mut optional = Vec::new();
        if !self.handover.is_empty() {
            optional.push(Optional {
                what: "earlier handovers",
                text: self.handover.clone(),
                replacement: format!(
                    "Earlier steps' handovers left out (command-line limit): `sambl plan status --run {}` shows them.\n",
                    run_id.0
                ),
            });
        }
        if !self.files.is_empty() {
            optional.push(Optional {
                what: "plan branch file list",
                text: self.files.clone(),
                replacement: "Plan branch file list left out (command-line limit).\n".into(),
            });
        }
        optional
    }

    /// Its sizes for `AttemptBriefSections`; `None` when it carries nothing.
    pub(crate) fn sections(&self) -> Option<BriefSections> {
        if self.handover.is_empty() && self.files.is_empty() {
            return None;
        }
        Some(BriefSections {
            handover_chars: self.handover.chars().count() as u32,
            handover_stages: self.handover_stages,
            handover_left_out: self.handover_left_out,
            changed_files_chars: self.files.chars().count() as u32,
        })
    }
}

impl Daemon {
    /// The earlier-work sections of a fresh brief for `attempt` of `stage`:
    /// its plan's earlier handovers, and `files` (the file list read off
    /// the lock; `None` = not read or Git failed).
    pub(crate) fn earlier_work(
        &self,
        attempt: &StageAttempt,
        stage: &Stage,
        files: Option<&str>,
    ) -> Result<EarlierWork, DaemonError> {
        let run_id = &attempt.run_id;
        let mut work = EarlierWork {
            files: files.unwrap_or_default().to_string(),
            ..EarlierWork::default()
        };
        let Some(run) = self.journal.run(run_id)? else {
            return Ok(work);
        };
        let all = self.journal.stages_of_run(run_id)?;
        let order: Vec<Stage> = run
            .pipeline
            .stages
            .iter()
            .filter_map(|id| all.iter().find(|stage| stage.id == *id).cloned())
            .collect();
        let attempts = self.journal.attempts_of_run(run_id)?;
        let handovers = earlier_handovers(&order, &attempts, run_id, stage);
        let (text, shown, left) = handover_section(&handovers, run_id);
        work.handover = text;
        work.handover_stages = shown;
        work.handover_left_out = left;
        Ok(work)
    }

    /// The earlier-work sections of a local worker's fresh brief (its file
    /// list as the prepare thread read it).
    pub(crate) fn local_earlier_work(
        &self,
        attempt: &StageAttempt,
        stage: &Stage,
    ) -> Result<EarlierWork, DaemonError> {
        let files = self.changed_files.get(&attempt.id).map(String::as_str);
        self.earlier_work(attempt, stage, files)
    }

    /// The optional sections of `attempt_id`'s fresh brief, for fitting
    /// its command line.
    pub(crate) fn launch_optional(&self, attempt_id: &str) -> Vec<Optional> {
        let Ok(Some(attempt)) = self.journal.attempt(attempt_id) else {
            return Vec::new();
        };
        let Ok(stage) = self.stage_for_run(&attempt.run_id, &attempt.stage_id) else {
            return Vec::new();
        };
        self.local_earlier_work(&attempt, &stage)
            .map(|work| work.optional(&attempt.run_id))
            .unwrap_or_default()
    }

    /// Reading `run_id`'s changed files, outside the lock.
    pub(crate) fn changed_files_job(&self, run_id: &RunId) -> Option<ChangedFilesJob> {
        ChangedFilesJob::of(&self.run_by_id(run_id)?)
    }

    /// Keep the file list read for `attempt_id`'s brief (`None`: Git
    /// failed, so none). Lists of attempts that are no longer waiting to
    /// start go.
    pub(crate) fn set_changed_files(&mut self, attempt_id: &str, files: Option<String>) {
        let active = self.journal.active_attempts().unwrap_or_default();
        self.changed_files.retain(|id, _| {
            id != attempt_id
                && active
                    .iter()
                    .any(|attempt| attempt.id == *id && attempt.agent_id.is_none())
        });
        if let Some(files) = files.filter(|files| !files.is_empty()) {
            self.changed_files.insert(attempt_id.to_string(), files);
        }
    }

    /// Record the sizes of `work` on `attempt_id`; nothing when it carries
    /// nothing or the same sizes are recorded already.
    pub(crate) fn record_brief_sections(
        &mut self,
        attempt_id: &str,
        work: &EarlierWork,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(sections) = work.sections() else {
            return Ok(Vec::new());
        };
        if self
            .journal
            .attempt(attempt_id)?
            .is_some_and(|attempt| attempt.brief_sections == Some(sections))
        {
            return Ok(Vec::new());
        }
        Ok(vec![self.journal.append(&Event::AttemptBriefSections {
            attempt_id: attempt_id.to_string(),
            sections,
        })?])
    }
}
