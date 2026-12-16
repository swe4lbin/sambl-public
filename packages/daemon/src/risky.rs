//! Risky paths at merge time (docs/subplans-and-workspace-knowledge.md, "Risky
//! paths"). The workspace knowledge's `risky-paths` entries give a glob and a
//! minimum level. At worker done, before anything merges, the daemon diffs the
//! attempt's own changes (outside its lock when serving: `DiffJob`): per repo,
//! from the merge base of HEAD and the current plan branch tip, so what the
//! worker merged in from the plan branch (main included, when the plan branch
//! merged it) is not its change; from the checkout's `forked_from` when the
//! plan branch is gone or the worker runs on it. Files from a merge of any
//! other branch still count, and the hold names that merge. A changed file
//! under a glob whose minimum is above the attempt's level holds the merge:
//!
//! - within the plan's max level, the attempt is raised to that minimum
//!   (`AttemptTestLevelRaised`, with the files and reasons) and the worker
//!   is told what to run before finishing again;
//! - above it (hotfix plans), the user is asked to allow the level for the
//!   stage or accept the risk (`risky-ceiling`), never raised silently;
//! - a worker that has exited leaves its stage blocked with "Rerun at level
//!   X" (`risky-rerun`).
//!
//! `AttemptRiskyResolve` answers both items. `KnowledgeProposeRiskyMiss`
//! records a failure traced to a stage run at a low level as a proposal.

use crate::knowledge::ProposedKnowledge;
use crate::*;

/// A file an attempt changed, relative to its repo (`repo` = "" in a
/// single-repo workspace).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ChangedFile {
    pub repo: String,
    pub path: String,
}

/// One `git diff` of an attempt's diff.
#[derive(Debug, Clone)]
struct DiffPart {
    repo: String,
    dir: PathBuf,
    /// The plan branch the attempt merges into: the diff starts at its
    /// merge base with `head`, so files the worker merged in from the plan
    /// branch (and whatever the plan branch merged, main included) are not
    /// its changes. `None` for a worker on the plan branch itself and for a
    /// legacy attempt.
    plan_branch: Option<String>,
    /// The base when there is no plan branch to diff against: the commit
    /// the checkout started from.
    forked_from: String,
    head: String,
    /// A legacy attempt's branch: none at all means nothing to diff.
    head_may_be_missing: bool,
}

impl DiffPart {
    /// Where the attempt's own changes start.
    fn base(&self) -> String {
        self.plan_branch
            .as_deref()
            .and_then(|branch| {
                worktrees::rev_parse(&self.dir, &format!("refs/heads/{branch}")).ok()
            })
            .unwrap_or_else(|| self.forked_from.clone())
    }
}

/// The diffs of an attempt's changes, taken without the daemon lock.
#[derive(Debug, Clone)]
pub(crate) struct DiffJob {
    attempt_id: String,
    parts: Vec<DiffPart>,
}

/// An attempt's changes: its files, and the branches it merged other than
/// its plan branch, whose files count as its changes too.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct AttemptDiff {
    pub files: Vec<ChangedFile>,
    /// `main`, or `main (api)` in a multi-repo checkout.
    pub merged: Vec<String>,
}

/// What a finished [`DiffJob`] found: the attempt and its changes.
pub(crate) type DiffResult = (String, Result<AttemptDiff, String>);

impl DiffJob {
    pub(crate) fn run(&self) -> DiffResult {
        let mut diff = AttemptDiff::default();
        for part in &self.parts {
            if part.head_may_be_missing && !worktrees::branch_exists(&part.dir, &part.head) {
                continue;
            }
            let base = part.base();
            match worktrees::changed_since_fork(&part.dir, &base, &part.head) {
                Ok(paths) => diff.files.extend(paths.into_iter().map(|path| ChangedFile {
                    repo: part.repo.clone(),
                    path,
                })),
                Err(error) => return (self.attempt_id.clone(), Err(error)),
            }
            match worktrees::merges_since(&part.dir, &base, &part.head) {
                Ok(names) => diff.merged.extend(names.into_iter().map(|name| {
                    if part.repo.is_empty() {
                        name
                    } else {
                        format!("{name} ({})", part.repo)
                    }
                })),
                Err(error) => {
                    tracing::warn!(attempt = %self.attempt_id, %error, "risky paths: merges not read")
                }
            }
        }
        (self.attempt_id.clone(), Ok(diff))
    }
}

/// Changed files under a risky path whose minimum is above `floor`, one
/// match per file (its highest minimum), in diff order.
pub(crate) fn risky_matches(
    entries: &[KnowledgeEntry],
    files: &[ChangedFile],
    floor: TestLevel,
) -> Vec<RiskyMatch> {
    let mut out = Vec::new();
    for file in files {
        let best = entries
            .iter()
            .filter(|entry| entry.repos.is_empty() || entry.repos.contains(&file.repo))
            .filter_map(|entry| entry.risky.as_ref().map(|risky| (entry, risky)))
            .filter(|(_, risky)| risky.min_level > floor)
            .filter(|(_, risky)| risky_glob_matches(&risky.glob, &file.path))
            .max_by_key(|(_, risky)| risky.min_level);
        if let Some((entry, risky)) = best {
            out.push(RiskyMatch {
                repo: file.repo.clone(),
                path: file.path.clone(),
                glob: risky.glob.clone(),
                min_level: risky.min_level,
                reason: entry.body.trim().to_string(),
                knowledge_id: entry.id.clone(),
            });
        }
    }
    out
}

fn shown_path(risky: &RiskyMatch) -> String {
    if risky.repo.is_empty() {
        risky.path.clone()
    } else {
        format!("{}/{}", risky.repo, risky.path)
    }
}

/// One line per match: `- path matches `glob` (min full): reason`.
fn match_lines(matches: &[RiskyMatch]) -> String {
    matches
        .iter()
        .map(|risky| {
            format!(
                "- {} matches `{}` (min {}, {}): {}",
                shown_path(risky),
                risky.glob,
                risky.min_level.as_str(),
                risky.knowledge_id.0,
                risky.reason
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The first few files, for a one-line label.
fn short_files(matches: &[RiskyMatch]) -> String {
    let mut shown: Vec<String> = matches.iter().take(3).map(shown_path).collect();
    if matches.len() > 3 {
        shown.push(format!("and {} more", matches.len() - 3));
    }
    shown.join(", ")
}

/// The globs of `matches`, each once.
fn globs(matches: &[RiskyMatch]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for risky in matches {
        if !out.contains(&risky.glob) {
            out.push(risky.glob.clone());
        }
    }
    out
}

/// The stage reason a risky raise gives (at most `TEST_LEVEL_REASON_MAX`).
fn raise_reason(matches: &[RiskyMatch]) -> String {
    let reason = format!("risky paths: {}", globs(matches).join(", "));
    if reason.chars().count() <= TEST_LEVEL_REASON_MAX {
        reason
    } else {
        let cut: String = reason.chars().take(TEST_LEVEL_REASON_MAX - 3).collect();
        format!("{cut}...")
    }
}

/// How a hold names the merges the diff includes ([`AttemptDiff::merged`]).
struct MergedNote {
    /// For a one-line label: `; includes files from a merge of main`.
    label: String,
    /// A line after the matches, for the worker and the orchestrator.
    line: String,
}

fn merged_note(merged: &[String]) -> MergedNote {
    if merged.is_empty() {
        return MergedNote {
            label: String::new(),
            line: String::new(),
        };
    }
    let names = merged.join(", ");
    MergedNote {
        label: format!("; includes files from a merge of {names}"),
        line: format!(
            "\nThis diff includes files from a merge of {names}: what a merge of anything but your plan branch brings in counts as your changes. To bring in main, merge the plan branch after the orchestrator updated it."
        ),
    }
}

fn required_level(matches: &[RiskyMatch]) -> TestLevel {
    matches
        .iter()
        .map(|risky| risky.min_level)
        .max()
        .unwrap_or(TestLevel::Hotfix)
}

impl Daemon {
    /// Active `risky-paths` entries of `run`'s workspace, as `run` sees them:
    /// another plan's unlanded paths don't raise levels here.
    pub(crate) fn risky_entries(&self, run: &Run) -> Result<Vec<KnowledgeEntry>, DaemonError> {
        let workspace_id = workspace_key(&run.root, &run.id);
        let mut entries = self.journal.knowledge()?;
        entries.retain(|entry| entry.workspace_id == workspace_id);
        let mut seen = self.knowledge_seen_by(run, &entries)?;
        seen.retain(|entry| entry.risky.is_some());
        Ok(seen)
    }

    /// The diff worker done checks for `attempt_id`, or `None` when nothing
    /// needs checking (no risky paths in the workspace, or no checkout).
    pub(crate) fn risky_diff_job(&self, attempt_id: &str) -> Option<DiffJob> {
        let attempt = self.journal.attempt(attempt_id).ok()??;
        let run = self.run_by_id(&attempt.run_id)?;
        let entries = self.risky_entries(&run).ok()?;
        if entries.is_empty() {
            return None;
        }
        // A worker on the plan branch itself has no other base than where
        // it started: the plan branch's tip is its own HEAD.
        let plan_branch = |repo: &str| -> Option<String> {
            let checkout = Self::plan_checkout(&attempt)?;
            if checkout.in_plan_worktree() {
                return None;
            }
            run.branches
                .iter()
                .find(|plan| plan.repo == repo)
                .map(|plan| plan.plan_branch.clone())
                .or_else(|| checkout.plan_branch.clone())
        };
        let parts = match Self::plan_checkout(&attempt) {
            Some(checkout) if checkout.repos.is_empty() => vec![DiffPart {
                repo: String::new(),
                dir: PathBuf::from(&checkout.path),
                plan_branch: plan_branch(""),
                forked_from: checkout
                    .forked_from
                    .clone()
                    .or_else(|| checkout.plan_branch.clone())?,
                head: "HEAD".into(),
                head_may_be_missing: false,
            }],
            Some(checkout) => checkout
                .repos
                .iter()
                .map(|repo| DiffPart {
                    repo: repo.repo.clone(),
                    dir: PathBuf::from(&repo.path),
                    plan_branch: plan_branch(&repo.repo),
                    forked_from: repo.forked_from.clone(),
                    head: "HEAD".into(),
                    head_may_be_missing: false,
                })
                .collect(),
            // A legacy attempt's branch forks from the user's checkout.
            None => {
                let (_, branch) = self.attempt_checkout(&attempt);
                vec![DiffPart {
                    repo: String::new(),
                    dir: PathBuf::from(self.cwd_for_run(&run.id)),
                    plan_branch: None,
                    forked_from: "HEAD".into(),
                    head: branch,
                    head_may_be_missing: true,
                }]
            }
        };
        Some(DiffJob {
            attempt_id: attempt.id,
            parts,
        })
    }

    /// Hand worker done the diff taken outside the lock (`http::rpc`).
    pub(crate) fn set_risky_diff(&mut self, diff: Option<DiffResult>) {
        self.risky_diff = diff;
    }

    /// Worker done's risky-path check, before anything merges. `Ok(None)`:
    /// go ahead. `Ok(Some(error))`: the merge is held (events journaled);
    /// worker done returns `error`, which tells the worker what to do.
    pub(crate) fn hold_for_risky_paths(
        &mut self,
        attempt: &StageAttempt,
    ) -> Result<Option<DaemonError>, DaemonError> {
        let diff = match self.risky_diff.take() {
            Some((id, files)) if id == attempt.id => Some(files),
            _ => None,
        };
        // Taken outside the lock when serving; inline otherwise (tests).
        let diff = match diff {
            Some(diff) => diff,
            None => match self.risky_diff_job(&attempt.id) {
                Some(job) => job.run().1,
                None => return Ok(None),
            },
        };
        let diff = match diff {
            Ok(diff) => diff,
            Err(error) => {
                tracing::warn!(attempt = %attempt.id, %error, "risky paths not checked: the attempt's diff failed");
                return Ok(None);
            }
        };
        let run = self
            .run_by_id(&attempt.run_id)
            .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", attempt.run_id.0)))?;
        let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
        let plan = self.effective_testing_of(&run)?;
        let level = attempt
            .test_level
            .as_ref()
            .map(|fixed| fixed.level)
            .unwrap_or_else(|| AttemptTestLevel::of(&stage, &plan).level);
        let floor = level.max(stage.risk_accepted.unwrap_or(TestLevel::Hotfix));
        let entries = self.risky_entries(&run)?;
        let matches = risky_matches(&entries, &diff.files, floor);
        if matches.is_empty() {
            return Ok(None);
        }
        let required = required_level(&matches);
        let max = plan.max_test_level;
        let live = attempt
            .agent_id
            .as_ref()
            .is_some_and(|agent| self.live_pty(agent).is_some());
        tracing::info!(attempt = %attempt.id, level = required.as_str(), files = matches.len(), live, "merge held for risky paths");
        let merged = merged_note(&diff.merged);
        let lines = format!("{}{}", match_lines(&matches), merged.line);
        if required > max.value {
            let label = format!(
                "{}: its changes touch risky paths that need level {}, above the plan's max level {} ({}): {}{}. Allow level {} for this step, or accept the risk. Nothing was merged",
                stage.title,
                required.as_str(),
                max.value.as_str(),
                max.source.label(),
                short_files(&matches),
                merged.label,
                required.as_str(),
            );
            let mut seqs = self.upsert_risky_item(
                attempt,
                ATTENTION_RISKY_CEILING,
                label.clone(),
                required,
                &matches,
            )?;
            let body = format!(
                "Nothing was merged: your changes touch risky paths that need testing level {} (you ran at {}), above this plan's max level {}:\n{lines}\nThe user was asked to allow level {} for this step or accept the risk. Stay in your session and wait for their answer: you will get a message. Do not call `sambl worker done` again before it.",
                required.as_str(),
                level.as_str(),
                max.value.as_str(),
                required.as_str(),
            );
            if live {
                self.risky_message(
                    attempt,
                    "Merge held: risky paths above the plan's max level",
                    &body,
                )?;
            } else {
                seqs.extend(self.risky_worker_gone(
                    attempt,
                    &format!("held: risky paths need level {}", required.as_str()),
                )?);
            }
            self.daemon_notice(
                &attempt.run_id,
                "risky_paths",
                format!("{}: merge held for risky paths", stage.title),
                format!("{label}. The user decides in the attention item (Allow level {} / Accept the risk).", required.as_str()),
            )?;
            return Ok(Some(DaemonError::Rejected(body)));
        }
        let raised = AttemptTestLevel {
            level: required,
            source: TestingSource::RiskyPaths,
            reason: raise_reason(&matches),
            risky: matches.clone(),
        };
        let section = self.testing_brief(attempt, &stage, Some(raised.clone()))?;
        self.journal.append(&Event::AttemptTestLevelRaised {
            attempt_id: attempt.id.clone(),
            test_level: raised,
        })?;
        let body = format!(
            "Nothing was merged: your changes touch risky paths that need testing level {} (you ran at {}):\n{lines}\nYour level is now {}. Test as the regenerated section below says (it replaces the testing section of your brief), fix what fails and commit, then call `sambl worker done` again.\n\n{section}",
            required.as_str(),
            level.as_str(),
            required.as_str(),
        );
        if live {
            self.risky_message(
                attempt,
                &format!("Merge held: risky paths need level {}", required.as_str()),
                &body,
            )?;
        } else {
            let label = format!(
                "{}: nothing was merged, its changes touch risky paths that need level {} ({}{}), and its worker has exited. Rerun at level {}",
                stage.title,
                required.as_str(),
                short_files(&matches),
                merged.label,
                required.as_str(),
            );
            self.upsert_risky_item(attempt, ATTENTION_RISKY_RERUN, label, required, &matches)?;
            self.risky_worker_gone(
                attempt,
                &format!("held: risky paths need level {}", required.as_str()),
            )?;
        }
        self.daemon_notice(
            &attempt.run_id,
            "risky_paths",
            format!(
                "{}: merge held, level raised to {}",
                stage.title,
                required.as_str()
            ),
            format!(
                "Worker done of {} was held: the diff touches risky paths that need level {} (it ran at {}):\n{lines}\n{}",
                attempt.id,
                required.as_str(),
                level.as_str(),
                if live {
                    "The worker was told to test at that level and finish again."
                } else {
                    "Its worker has exited; the user can rerun the step at that level."
                }
            ),
        )?;
        Ok(Some(DaemonError::Rejected(body)))
    }

    /// A cloud attempt's merged result whose `changed` files (relative to
    /// its repo) fall under a risky path with a minimum above its level:
    /// its intake check runs at that minimum (`AttemptTestLevelRaised`,
    /// like a local worker's raise), without asking anyone, even above the
    /// plan's max level (a check costs no worker). Nothing when none does.
    pub(crate) fn raise_cloud_risky_level(
        &mut self,
        attempt: &StageAttempt,
        changed: &[String],
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(cloud) = attempt.cloud.as_ref() else {
            return Ok(Vec::new());
        };
        if changed.is_empty() {
            return Ok(Vec::new());
        }
        let Some(run) = self.run_by_id(&attempt.run_id) else {
            return Ok(Vec::new());
        };
        let entries = self.risky_entries(&run)?;
        if entries.is_empty() {
            return Ok(Vec::new());
        }
        let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
        let plan = self.effective_testing_of(&run)?;
        let level = attempt
            .test_level
            .as_ref()
            .map(|fixed| fixed.level)
            .unwrap_or_else(|| AttemptTestLevel::of(&stage, &plan).level);
        let files: Vec<ChangedFile> = changed
            .iter()
            .map(|path| ChangedFile {
                repo: cloud.repo.clone(),
                path: path.clone(),
            })
            .collect();
        let matches = risky_matches(&entries, &files, level);
        if matches.is_empty() {
            return Ok(Vec::new());
        }
        let required = required_level(&matches);
        tracing::info!(attempt = %attempt.id, level = required.as_str(), files = matches.len(), "cloud intake check raised for risky paths");
        Ok(vec![self.journal.append(
            &Event::AttemptTestLevelRaised {
                attempt_id: attempt.id.clone(),
                test_level: AttemptTestLevel {
                    level: required,
                    source: TestingSource::RiskyPaths,
                    reason: raise_reason(&matches),
                    risky: matches,
                },
            },
        )?])
    }

    fn upsert_risky_item(
        &mut self,
        attempt: &StageAttempt,
        kind: &str,
        label: String,
        level: TestLevel,
        matches: &[RiskyMatch],
    ) -> Result<Vec<u64>, DaemonError> {
        Ok(vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: risky_attention_id(&attempt.id),
                label,
                run_id: Some(attempt.run_id.clone()),
                kind: Some(kind.into()),
                stage_id: Some(attempt.stage_id.clone()),
                attempt_id: Some(attempt.id.clone()),
                agent_id: attempt.agent_id.clone(),
                test_level: Some(level),
                risky: matches.to_vec(),
                ..Default::default()
            },
        })?])
    }

    fn risky_message(
        &mut self,
        attempt: &StageAttempt,
        subject: &str,
        body: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(agent) = attempt.agent_id.clone() else {
            return Ok(Vec::new());
        };
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: attempt.run_id.clone(),
            from: "daemon".into(),
            to: agent.0.clone(),
            message_type: "risky_paths".into(),
            subject: subject.into(),
            body: body.into(),
            stage_id: Some(attempt.stage_id.clone()),
            attempt_id: Some(attempt.id.clone()),
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        let mut seqs = vec![self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?];
        seqs.extend(self.deliver_message(&message));
        Ok(seqs)
    }

    /// A held attempt whose worker is gone: cancelled with its checkout kept
    /// (the rerun continues from it), and its stage blocked until the user
    /// answers the attention item, so it never reruns at the old level.
    fn risky_worker_gone(
        &mut self,
        attempt: &StageAttempt,
        reason: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        let (stage, _) = self.stop_attempt_worker(attempt, reason.to_string(), &mut seqs)?;
        if !matches!(stage.status, StageStatus::Done | StageStatus::Skipped) {
            let stage = self.stage_for_run(&attempt.run_id, &stage.id)?;
            seqs.push(self.journal.append(&Event::StageUpdated {
                run_id: attempt.run_id.clone(),
                stage_id: stage.id.clone(),
                status: StageStatus::Blocked,
                progress: stage.progress,
                done_items: stage.done_items,
                total_items: stage.total_items,
            })?);
        }
        Ok(seqs)
    }

    /// `poll_exits`: a held attempt's worker exited before finishing again.
    /// Returns `None` when the attempt is not held.
    pub(crate) fn risky_worker_exited(
        &mut self,
        attempt: &StageAttempt,
    ) -> Result<Option<Vec<u64>>, DaemonError> {
        let item_id = risky_attention_id(&attempt.id);
        let open = self
            .journal
            .attention()?
            .into_iter()
            .any(|item| item.id == item_id);
        let raised = attempt
            .test_level
            .as_ref()
            .filter(|fixed| fixed.source == TestingSource::RiskyPaths);
        let mut seqs = Vec::new();
        match (open, raised) {
            (true, _) => {}
            (false, Some(fixed)) => {
                let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
                let label = format!(
                    "{}: nothing was merged, its changes touch risky paths that need level {} ({}), and its worker exited before finishing at that level. Rerun at level {}",
                    stage.title,
                    fixed.level.as_str(),
                    short_files(&fixed.risky),
                    fixed.level.as_str(),
                );
                let (level, risky) = (fixed.level, fixed.risky.clone());
                seqs.extend(self.upsert_risky_item(
                    attempt,
                    ATTENTION_RISKY_RERUN,
                    label,
                    level,
                    &risky,
                )?);
            }
            (false, None) => return Ok(None),
        }
        seqs.extend(self.risky_worker_gone(attempt, "held for risky paths; worker exited")?);
        Ok(Some(seqs))
    }

    /// `AttemptRiskyResolve`: the user's answer to a held merge.
    pub(crate) fn resolve_risky(
        &mut self,
        attempt_id: &str,
        accept_risk: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let item_id = risky_attention_id(attempt_id);
        let item = self
            .journal
            .attention()?
            .into_iter()
            .find(|item| item.id == item_id)
            .ok_or_else(|| {
                DaemonError::Rejected(format!(
                    "attempt {attempt_id} has no merge held for risky paths"
                ))
            })?;
        let level = item
            .test_level
            .ok_or_else(|| DaemonError::Rejected(format!("{item_id} names no level")))?;
        let attempt = self
            .journal
            .attempt(attempt_id)?
            .ok_or_else(|| DaemonError::Rejected(format!("unknown attempt {attempt_id}")))?;
        let stage = self.stage_for_run(&attempt.run_id, &attempt.stage_id)?;
        let mut seqs = Vec::new();
        if accept_risk {
            seqs.push(self.journal.append(&Event::StageRiskAccepted {
                run_id: attempt.run_id.clone(),
                stage_id: stage.id.clone(),
                level,
            })?);
        } else {
            seqs.push(self.journal.append(&Event::StageEdited {
                run_id: attempt.run_id.clone(),
                stage_id: stage.id.clone(),
                stage_kind: stage.kind,
                title: stage.title.clone(),
                spec: stage.spec.clone(),
                parallel_group: stage.parallel_group.clone(),
                repos: None,
                test_level: Some(StageTestLevel {
                    level: Some(level),
                    reason: raise_reason(&item.risky),
                    set_by: Some(TestLevelSetter::User),
                }),
                runs_on: None,
                cloud_primary: None,
                local_reason: None,
            })?);
        }
        seqs.extend(self.clear_attention(&item_id)?);
        let running = matches!(
            attempt.status,
            AttemptStatus::Created | AttemptStatus::Running
        );
        let live = running
            && attempt
                .agent_id
                .as_ref()
                .is_some_and(|agent| self.live_pty(agent).is_some());
        if live {
            let body = if accept_risk {
                format!(
                    "The user accepted the risk: your risky paths merge at your current level without testing at {}. Call `sambl worker done` again.",
                    level.as_str()
                )
            } else {
                let raised = AttemptTestLevel {
                    level,
                    source: TestingSource::RiskyPaths,
                    reason: raise_reason(&item.risky),
                    risky: item.risky.clone(),
                };
                let section = self.testing_brief(&attempt, &stage, Some(raised.clone()))?;
                seqs.push(self.journal.append(&Event::AttemptTestLevelRaised {
                    attempt_id: attempt.id.clone(),
                    test_level: raised,
                })?);
                format!(
                    "The user allowed level {} for this step. Your level is now {}. Test as the regenerated section below says (it replaces the testing section of your brief), fix what fails and commit, then call `sambl worker done` again.\n\n{section}",
                    level.as_str(),
                    level.as_str(),
                )
            };
            seqs.extend(self.risky_message(&attempt, "Risky paths: the user answered", &body)?);
            return Ok(seqs);
        }
        // Rerun: the new attempt continues from the kept checkout.
        if running {
            seqs.extend(self.risky_worker_gone(&attempt, "held for risky paths; worker gone")?);
        }
        let stage = self.stage_for_run(&attempt.run_id, &stage.id)?;
        if matches!(stage.status, StageStatus::Done | StageStatus::Skipped) {
            return Ok(seqs);
        }
        seqs.push(self.journal.append(&Event::StageUpdated {
            run_id: attempt.run_id.clone(),
            stage_id: stage.id.clone(),
            status: StageStatus::Queued,
            progress: stage.progress,
            done_items: stage.done_items,
            total_items: stage.total_items,
        })?);
        let stage = self.stage_for_run(&attempt.run_id, &stage.id)?;
        seqs.extend(self.dispatch_stage(&attempt.run_id, &stage)?);
        Ok(seqs)
    }

    /// `KnowledgeProposeRiskyMiss`: a normal knowledge proposal for a
    /// risky path, from a failure traced to a stage run at a low level.
    pub(crate) fn propose_risky_miss(
        &mut self,
        cmd: Command,
    ) -> Result<ProposedKnowledge, DaemonError> {
        let Command::KnowledgeProposeRiskyMiss {
            run_id,
            stage_id,
            level,
            check,
            files,
            repo,
            glob,
            min_level,
            agent_id,
        } = cmd
        else {
            return Err(DaemonError::Rejected("not a risky-path miss".into()));
        };
        let check = check.split_whitespace().collect::<Vec<_>>().join(" ");
        if check.is_empty() {
            return Err(DaemonError::Rejected(
                "name the failing check (--check)".into(),
            ));
        }
        let files: Vec<String> = files
            .iter()
            .map(|file| file.trim().replace('\\', "/"))
            .filter(|file| !file.is_empty())
            .collect();
        if files.is_empty() {
            return Err(DaemonError::Rejected(
                "name the files the failure traced to (--file)".into(),
            ));
        }
        let stage = self.stage_for_run(&run_id, &stage_id)?;
        let ran_at = match level {
            Some(level) => level,
            None => self
                .journal
                .attempts()?
                .into_iter()
                .filter(|attempt| attempt.run_id == run_id && attempt.stage_id == stage_id)
                .filter_map(|attempt| {
                    attempt
                        .test_level
                        .map(|fixed| (attempt.number, fixed.level))
                })
                .max_by_key(|(number, _)| *number)
                .map(|(_, level)| level)
                .ok_or_else(|| {
                    DaemonError::Rejected(format!(
                        "no attempt of {} recorded its level; give the level it ran at (--level)",
                        stage_id.0
                    ))
                })?,
        };
        let min_level = match min_level {
            Some(level) => level,
            None => next_test_level(ran_at).ok_or_else(|| {
                DaemonError::Rejected(format!(
                    "{} already ran at full, the highest level; a risky path cannot ask for more",
                    stage_id.0
                ))
            })?,
        };
        if min_level <= ran_at {
            return Err(DaemonError::Rejected(format!(
                "a risky path from this miss needs a level above {} (the level {} ran at)",
                ran_at.as_str(),
                stage_id.0
            )));
        }
        let glob = glob.unwrap_or_else(|| glob_for_files(&files));
        let mut shown = files.iter().take(5).cloned().collect::<Vec<_>>().join(", ");
        if files.len() > 5 {
            shown.push_str(&format!(" and {} more", files.len() - 5));
        }
        let body = format!(
            "Missed at {}: step \"{}\" ({}) ran at {} and {check} failed later in {shown}.",
            ran_at.as_str(),
            stage.title,
            stage_id.0,
            ran_at.as_str(),
        );
        let reason = format!(
            "Recorded from a miss in plan {}: a failure of {check} traced to step {} run at level {}; changes there need {}.",
            run_id.0,
            stage_id.0,
            ran_at.as_str(),
            min_level.as_str()
        );
        self.propose_knowledge(Command::KnowledgePropose {
            run_id,
            agent_id,
            attempt_id: None,
            target: None,
            retire: false,
            section: KnowledgeSection::RiskyPaths,
            title: String::new(),
            body,
            paths: Vec::new(),
            repos: repo.into_iter().collect(),
            risky: Some(RiskyPath { glob, min_level }),
            test_commands: None,
            reason,
            anchors: Default::default(),
            scope: None,
        })
    }
}
