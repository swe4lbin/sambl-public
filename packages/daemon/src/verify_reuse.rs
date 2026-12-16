//! Reuse of passed check commands by tree: a command is not run again when
//! an earlier check of the same workspace, in this plan or another, passed
//! it at the same trees, with the same test-commands version and at the
//! same or a higher level. The skipped step passes with that evidence
//! ("unchanged since check-12 (passed at full, 2 h ago)"). A 44-minute
//! browser QA of a repo nobody changed since its last pass no longer runs
//! again, in a stage check, a Verify plan check or the release train.
//!
//! The key of a command is the tree of every repo it reads: its own repo's,
//! or for a command at the workspace root every repo's of the workspace
//! (a single-repo workspace has one, ""). A repo whose tree Git cannot
//! give is unknown, and every command reading it runs. A stage check's
//! trees are its checkout's work trees as checked, uncommitted and
//! untracked files included (`work_tree::work_tree`, the same tree
//! the check host syncs, so passes here and there stand for each other); a
//! Verify plan check's are its plan repos' HEAD trees after the base merge
//! (its checkout is clean) and the linked checkouts' work trees.
//!
//! A command that declares the paths it reads (`[sambl inputs=...]`,
//! `CheckCommand::inputs`, `check_inputs`) keys on their Git ids in those
//! trees instead: a change elsewhere leaves its pass standing, and its step
//! names them ("unchanged since check-12: packages/ui, packages/wire
//! (passed at full, 2 h ago)"). Inputs without ids key on whole trees.
//!
//! A release is evidence too ([`ReleaseEvidence`]): a repo whose tree is
//! its last-released tree (`ReleaseRecorded`) counts as passed at full for
//! the commands of that repo that passed in the check that released it
//! (`ReleaseRecord::check_id`), however old: "unchanged since release
//! brief-9 (check-12)". A release with no passing check stands for nothing.
//!
//! The evidence is [`PassIndex`], derived from the journal's checks
//! (`Check::trees`, `Check::results`): loaded once from the recent checks,
//! then fed every check that ends. Only a step that ran and passed counts,
//! in a check that passed or failed (not interrupted, cancelled or timed
//! out), with no memory cap hit and an unchanged checkout
//! (`Check::not_reusable`). Everything runs when the run is full: `sambl
//! check run --no-reuse`, `final_verification.scope` full, or the user asked
//! for it (`CheckRerun` with `full`).

use std::collections::HashMap;
use std::sync::Arc;

use crate::check_inputs::{self, Listing};
use sambl_wire::{
    Check, CheckCommand, CheckPurpose, CheckState, CheckStepKind, CheckedTree, TestLevel,
};

/// Passes kept per command (and workspace and repo), newest.
const PASSES_PER_KEY: usize = 4;
/// Commands kept in all; the one whose newest pass is oldest goes first.
const KEYS_MAX: usize = 4000;
/// A pass older than this stands for nothing (toolchains and dependencies
/// outside the tree move on).
pub(crate) const MAX_AGE_MS: u64 = 14 * 24 * 60 * 60 * 1000;
/// What an evidence note of a release starts with (`Decided::evidence`).
const RELEASE_NOTE: &str = "release ";
/// How many of the newest checks the index is loaded from.
pub(crate) const LOAD_CHECKS_MAX: usize = 1500;

/// A repo of the workspace as a check reads it.
#[derive(Clone, Debug)]
pub(crate) struct RepoNow {
    /// Relative to the workspace root; "" = a single-repo workspace.
    pub repo: String,
    /// Its tree as checked; `None` = Git could not say.
    pub tree: Option<String>,
    /// The base branch, when a Verify plan check's merge of it changed the
    /// repo's tree.
    pub merged: Option<String>,
    /// Every path of `tree` (`check_inputs::list_tree`), when a command
    /// declares inputs; `None` = not listed (they key on whole trees).
    pub entries: Option<Arc<Listing>>,
}

impl RepoNow {
    pub(crate) fn known(repo: &str, tree: &str) -> Self {
        RepoNow {
            repo: repo.into(),
            tree: Some(tree.into()),
            merged: None,
            entries: None,
        }
    }
}

/// The reuse key of `step`: its inputs' ids when it keys on them
/// (`check_inputs::by_inputs`; true), else the trees of the repos it reads
/// (`key_trees`; false).
fn step_key(step: &CheckCommand, repos: &[RepoNow]) -> Option<(Vec<(String, String)>, bool)> {
    if check_inputs::by_inputs(step) {
        let key = step
            .inputs
            .iter()
            .map(|input| (input.path.clone(), input.id.clone()))
            .collect();
        return Some((key, true));
    }
    key_trees(&step.repo, repos).map(|trees| (trees, false))
}

/// The first 10 characters of a Git id.
pub(crate) fn short(id: &str) -> &str {
    id.get(..10).unwrap_or(id)
}

/// The repos `step` touches, by `RepoNow::repo`: its own repo, or for a
/// command at the root every repo (in a single-repo workspace, its only one).
fn touches(step: &CheckCommand, repos: &[RepoNow]) -> Vec<String> {
    if step.repo.is_empty() {
        repos.iter().map(|repo| repo.repo.clone()).collect()
    } else {
        vec![step.repo.clone()]
    }
}

/// The trees a command in `repo` reads, by repo: its repo's, or for the
/// root ("") every repo's. `None` when one of them is unknown (or `repo`
/// is not one of `repos`): such a command always runs.
pub(crate) fn key_trees(repo: &str, repos: &[RepoNow]) -> Option<Vec<(String, String)>> {
    let mut trees = Vec::new();
    for now in repos {
        if repo.is_empty() || now.repo == repo {
            trees.push((now.repo.clone(), now.tree.clone()?));
        }
    }
    if trees.is_empty() {
        return None;
    }
    trees.sort();
    Some(trees)
}

/// One passed command: the evidence for a later check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Pass {
    pub check_id: String,
    /// The check's level (`Check::level`; full for a Verify plan check).
    pub level: TestLevel,
    /// `CheckCommand::knowledge` when it ran.
    pub knowledge: Option<String>,
    /// `key_trees` when it ran, or its inputs' ids (`by_inputs`).
    pub trees: Vec<(String, String)>,
    /// `trees` are the ids of its declared inputs, not repo trees.
    pub by_inputs: bool,
    /// Epoch ms the check ended.
    pub at: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct Key {
    workspace: String,
    repo: String,
    command: String,
}

/// The passes later checks may reuse, by workspace, repo and command text.
#[derive(Default)]
pub(crate) struct PassIndex {
    /// Read from the journal's recent checks yet (`Daemon::pass_index`).
    pub(crate) loaded: bool,
    keys: HashMap<Key, Vec<Pass>>,
}

/// The steps of `check` that later checks may reuse, each with its pass;
/// empty unless the check counts as evidence at all.
pub(crate) fn passes(check: &Check) -> Vec<(&CheckCommand, Pass)> {
    let counts = !check.trees.is_empty()
        && check.purpose != CheckPurpose::AfterLanding
        && matches!(check.status, CheckState::Pass | CheckState::Fail)
        && check.memory_limit_hit.is_none()
        && check.not_reusable.is_none();
    if !counts {
        return Vec::new();
    }
    let repos: Vec<RepoNow> = check
        .trees
        .iter()
        .map(|tree| RepoNow::known(&tree.repo, &tree.tree))
        .collect();
    let at = check
        .finished_at
        .as_deref()
        .unwrap_or(&check.started_at)
        .parse()
        .unwrap_or(0);
    check
        .results
        .iter()
        .filter(|result| result.status == CheckState::Pass)
        .filter_map(|result| {
            let step = check.commands.get(result.index as usize)?;
            if step.kind != CheckStepKind::Test || step.unchanged_since.is_some() {
                return None;
            }
            let (trees, by_inputs) = step_key(step, &repos)?;
            Some((
                step,
                Pass {
                    check_id: check.id.clone(),
                    level: check.level.unwrap_or(TestLevel::Full),
                    knowledge: step.knowledge.clone(),
                    trees,
                    by_inputs,
                    at,
                },
            ))
        })
        .collect()
}

impl PassIndex {
    /// Record the passes of `check`, a check of `workspace` that ended.
    pub(crate) fn add(&mut self, workspace: &str, check: &Check) {
        for (step, pass) in passes(check) {
            let key = Key {
                workspace: workspace.to_string(),
                repo: step.repo.clone(),
                command: step.command.clone(),
            };
            let list = self.keys.entry(key).or_default();
            list.retain(|known| known.check_id != pass.check_id);
            list.push(pass);
            // Oldest first; a stable sort keeps the later of a tie last.
            list.sort_by_key(|known| known.at);
            if list.len() > PASSES_PER_KEY {
                list.drain(..list.len() - PASSES_PER_KEY);
            }
        }
        while self.keys.len() > KEYS_MAX {
            let oldest = self
                .keys
                .iter()
                .min_by_key(|(_, list)| list.last().map_or(0, |pass| pass.at))
                .map(|(key, _)| key.clone());
            match oldest {
                Some(key) => self.keys.remove(&key),
                None => break,
            };
        }
    }

    /// The newest pass that stands for `step` at `trees` (its key: input
    /// ids when `by_inputs`) and `level`: same command text and repo, same
    /// test-commands version, the same key, a level the same or higher,
    /// not older than `MAX_AGE_MS`.
    pub(crate) fn find(
        &self,
        workspace: &str,
        step: &CheckCommand,
        (trees, by_inputs): (&[(String, String)], bool),
        level: TestLevel,
        now: u64,
    ) -> Option<&Pass> {
        let key = Key {
            workspace: workspace.to_string(),
            repo: step.repo.clone(),
            command: step.command.clone(),
        };
        self.keys.get(&key)?.iter().rev().find(|pass| {
            pass.trees == trees
                && pass.by_inputs == by_inputs
                && pass.knowledge == step.knowledge
                && pass.level >= level
                && now.saturating_sub(pass.at) <= MAX_AGE_MS
        })
    }
}

/// How long ago `then` was, at `now` (epoch ms): "just now", "5 min ago",
/// "3 h ago", "2 days ago".
pub(crate) fn ago(then: u64, now: u64) -> String {
    let minutes = now.saturating_sub(then) / 60_000;
    match minutes {
        0 => "just now".into(),
        1..=59 => format!("{minutes} min ago"),
        60..=2879 => format!("{} h ago", minutes / 60),
        _ => format!("{} days ago", minutes / (24 * 60)),
    }
}

/// What a check may reuse.
pub(crate) struct Reuse<'a> {
    pub index: &'a PassIndex,
    pub workspace: &'a str,
    /// The level this check runs at (full for a Verify plan check).
    pub level: TestLevel,
    /// Epoch ms.
    pub now: u64,
    /// Why every command runs, if they all must.
    pub full: Option<&'a str>,
    /// A Verify plan check: the plan's latest passing one, which its repo
    /// lines compare with.
    pub verify: Option<Option<&'a Check>>,
    /// The last release of each repo of the workspace that had a passing
    /// check.
    pub releases: &'a [ReleaseEvidence],
}

/// A repo's last release, as evidence for its commands.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReleaseEvidence {
    /// Relative to the workspace root; "" = a single-repo workspace.
    pub repo: String,
    /// The released tree.
    pub tree: String,
    /// How people name the release (`ReleaseRecord::label`).
    pub label: String,
    /// The passing check that released it.
    pub check_id: String,
    /// Its test commands that passed: (repo, command, test-commands
    /// version).
    pub passed: Vec<(String, String, Option<String>)>,
}

impl ReleaseEvidence {
    /// The evidence of `record`, from `check` (its `check_id`): `None`
    /// unless that check passed.
    pub(crate) fn of(record: &sambl_wire::ReleaseRecord, check: &Check) -> Option<Self> {
        if check.status != CheckState::Pass || record.check_id.as_deref() != Some(&check.id) {
            return None;
        }
        let passed = check
            .results
            .iter()
            .filter(|result| result.status == CheckState::Pass)
            .filter_map(|result| check.commands.get(result.index as usize))
            .filter(|step| step.kind == CheckStepKind::Test)
            .map(|step| {
                (
                    step.repo.clone(),
                    step.command.clone(),
                    step.knowledge.clone(),
                )
            })
            .collect();
        Some(ReleaseEvidence {
            repo: record.repo.clone(),
            tree: record.tree.clone(),
            label: record.label(),
            check_id: check.id.clone(),
            passed,
        })
    }
}

/// The release that stands for `step` at `trees`: every repo it reads is
/// at its last-released tree, all released by one check, and that check
/// passed the same command (same repo, same test-commands version).
fn released_pass<'a>(
    step: &CheckCommand,
    trees: &[(String, String)],
    releases: &'a [ReleaseEvidence],
) -> Option<&'a ReleaseEvidence> {
    let mut found: Option<&ReleaseEvidence> = None;
    for (repo, tree) in trees {
        let release = releases
            .iter()
            .find(|release| release.repo == *repo && release.tree == *tree)?;
        if found.is_some_and(|first| first.check_id != release.check_id) {
            return None;
        }
        found = Some(release);
    }
    found.filter(|release| {
        release.passed.iter().any(|(repo, command, knowledge)| {
            *repo == step.repo && *command == step.command && *knowledge == step.knowledge
        })
    })
}

/// What `decide` found.
#[derive(Debug, Default)]
pub(crate) struct Decided {
    /// Each repo's tree with why its commands run or not (`Check::trees`).
    pub trees: Vec<CheckedTree>,
    /// Each evidence check, as the steps it stands for say it: "passed at
    /// full, 2 h ago", or for a release "release brief-9".
    pub evidence: HashMap<String, String>,
}

/// Decide what a check runs. `steps` are its setup and test steps (no
/// merge); `repos` every repo of the workspace as it reads them. Marks the
/// steps that are not run (`CheckCommand::unchanged_since`) and returns
/// each repo's tree with why its commands run or not.
pub(crate) fn decide(steps: &mut [CheckCommand], repos: &[RepoNow], reuse: &Reuse) -> Decided {
    let mut evidence = HashMap::new();
    // The steps a pass at the same input ids stands for.
    let mut kept_by_inputs = vec![false; steps.len()];
    if reuse.full.is_none() {
        for (at, step) in steps.iter_mut().enumerate() {
            if step.kind != CheckStepKind::Test {
                continue;
            }
            let found = step_key(step, repos).and_then(|(key, inputs)| {
                reuse
                    .index
                    .find(
                        reuse.workspace,
                        step,
                        (&key, inputs),
                        reuse.level,
                        reuse.now,
                    )
                    .map(|pass| (pass, inputs))
            });
            let trees = key_trees(&step.repo, repos);
            if let Some((pass, inputs)) = found {
                kept_by_inputs[at] = inputs;
                evidence.insert(
                    pass.check_id.clone(),
                    format!(
                        "passed at {}, {}",
                        pass.level.as_str(),
                        ago(pass.at, reuse.now)
                    ),
                );
                step.unchanged_since = Some(pass.check_id.clone());
            } else if let Some(release) = trees
                .as_deref()
                .and_then(|trees| released_pass(step, trees, reuse.releases))
            {
                // Counts as passed at full, however old the release.
                evidence
                    .entry(release.check_id.clone())
                    .or_insert_with(|| format!("{RELEASE_NOTE}{}", release.label));
                step.unchanged_since = Some(release.check_id.clone());
            }
        }
        // A setup step only serves the commands that run in its repos.
        let tests: Vec<(Vec<String>, Option<String>)> = steps
            .iter()
            .filter(|step| step.kind == CheckStepKind::Test)
            .map(|step| (touches(step, repos), step.unchanged_since.clone()))
            .collect();
        for step in steps.iter_mut() {
            if step.kind != CheckStepKind::Setup {
                continue;
            }
            let mine = touches(step, repos);
            let overlaps = |touched: &Vec<String>| touched.iter().any(|repo| mine.contains(repo));
            let needed = tests
                .iter()
                .any(|(touched, since)| since.is_none() && overlaps(touched));
            if !needed {
                step.unchanged_since = tests
                    .iter()
                    .find(|(touched, since)| since.is_some() && overlaps(touched))
                    .and_then(|(_, since)| since.clone());
            }
        }
    }
    let single = repos.len() == 1;
    let trees = repos
        .iter()
        .filter_map(|now| {
            let tree = now.tree.clone()?;
            let reads = |step: &CheckCommand| {
                step.kind == CheckStepKind::Test
                    && step.unchanged_since.is_some()
                    && (step.repo == now.repo || step.repo.is_empty())
            };
            let own = steps
                .iter()
                .zip(&kept_by_inputs)
                .find(|(step, inputs)| {
                    !**inputs && reads(step) && (step.repo == now.repo || single)
                })
                .map(|(step, _)| step);
            // Kept by their own inputs, whatever the tree did.
            let by_inputs = steps
                .iter()
                .zip(&kept_by_inputs)
                .filter(|(step, inputs)| **inputs && reads(step))
                .count();
            let (unchanged_since, reason) = if let Some(why) = reuse.full {
                (None, format!("full run: {why}"))
            } else if let Some(since) = own.and_then(|step| step.unchanged_since.clone()) {
                let reason = match evidence
                    .get(&since)
                    .and_then(|note| note.strip_prefix(RELEASE_NOTE))
                {
                    Some(release) => {
                        format!(
                            "unchanged since release {release} ({since}, tree {})",
                            short(&tree)
                        )
                    }
                    None => format!("unchanged since {since} (tree {})", short(&tree)),
                };
                (Some(since), reason)
            } else if by_inputs > 0 {
                let kept = if by_inputs == 1 {
                    "1 command is".to_string()
                } else {
                    format!("{by_inputs} commands are")
                };
                (
                    None,
                    format!(
                        "{}; {kept} not run: their own inputs are unchanged since an earlier pass",
                        why_it_runs(now, &tree, reuse.verify)
                    ),
                )
            } else {
                (None, why_it_runs(now, &tree, reuse.verify))
            };
            Some(CheckedTree {
                repo: now.repo.clone(),
                tree,
                unchanged_since,
                reason,
            })
        })
        .collect();
    Decided { trees, evidence }
}

/// Why the commands of a repo at `tree` run: for a Verify plan check,
/// compared with the plan's latest passing one.
fn why_it_runs(now: &RepoNow, tree: &str, verify: Option<Option<&Check>>) -> String {
    let Some(previous) = verify else {
        return format!("no earlier pass at tree {}", short(tree));
    };
    if let Some(base) = &now.merged {
        return format!("the merge of {base} brought changes");
    }
    let Some(previous) = previous else {
        return "no earlier passing verification of this plan".into();
    };
    match previous.trees.iter().find(|then| then.repo == now.repo) {
        None => format!("{} recorded no tree for it", previous.id),
        Some(then) if then.tree == tree => format!(
            "unchanged since {} (tree {}), but no earlier pass of its commands counts",
            previous.id,
            short(tree)
        ),
        Some(then) => format!(
            "changed since {} (tree {} -> {})",
            previous.id,
            short(&then.tree),
            short(tree)
        ),
    }
}

/// The result text of a step that is not run: "unchanged since check-12
/// (passed at full, 2 h ago)"; for a setup step, that no command that runs
/// needs it.
pub(crate) fn detail(
    step: &CheckCommand,
    since: &str,
    evidence: &HashMap<String, String>,
) -> String {
    if step.kind == CheckStepKind::Setup {
        return format!(
            "not needed: no command that runs needs it (its commands are unchanged since {since})"
        );
    }
    // Kept by its inputs: name them, so a reader sees why it did not run.
    let inputs = if check_inputs::by_inputs(step) {
        format!(": {}", check_inputs::named(step))
    } else {
        String::new()
    };
    match evidence.get(since) {
        Some(note) => match note.strip_prefix(RELEASE_NOTE) {
            Some(release) => format!("unchanged since release {release} ({since})"),
            None => format!("unchanged since {since}{inputs} ({note})"),
        },
        None => format!("unchanged since {since}{inputs}"),
    }
}

/// Why the passes of a check stand for nothing: a tree it read when it
/// started (`before`) is not what it is now (`after`, the repos looked at
/// again). `None` = all the same.
pub(crate) fn moved(before: &[CheckedTree], after: &[RepoNow]) -> Option<String> {
    let changed: Vec<String> = before
        .iter()
        .filter_map(|then| {
            // Only the repos looked at again.
            let now = after.iter().find(|now| now.repo == then.repo)?;
            let name = if then.repo.is_empty() {
                "the checkout"
            } else {
                &then.repo
            };
            match now.tree.as_deref() {
                Some(tree) if tree == then.tree => None,
                Some(tree) => Some(format!(
                    "{name} (tree {} -> {})",
                    short(&then.tree),
                    short(tree)
                )),
                None => Some(format!("{name} (its tree is unknown now)")),
            }
        })
        .collect();
    (!changed.is_empty()).then(|| {
        format!(
            "changed while the check ran, so its passes stand for no later check: {}",
            changed.join(", ")
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_wire::{CheckPurpose, CheckStepResult, RunId};

    fn step(repo: &str, command: &str) -> CheckCommand {
        CheckCommand {
            repo: repo.into(),
            command: command.into(),
            dir: format!("/plan/{repo}"),
            kind: CheckStepKind::Test,
            remote: false,
            unchanged_since: None,
            knowledge: Some("kn-1 v1".into()),
            limits: Default::default(),
            inputs: Vec::new(),
            light: false,
        }
    }

    fn setup(repo: &str) -> CheckCommand {
        CheckCommand {
            kind: CheckStepKind::Setup,
            knowledge: None,
            ..step(repo, "npm ci")
        }
    }

    fn now(repo: &str, tree: &str) -> RepoNow {
        RepoNow::known(repo, tree)
    }

    /// A passing check `id` that ran `commands` on `trees`.
    fn passed(id: &str, commands: Vec<CheckCommand>, trees: &[(&str, &str)]) -> Check {
        let results = (0..commands.len())
            .map(|index| CheckStepResult {
                index: index as u32,
                status: CheckState::Pass,
                duration_ms: 1,
                detail: None,
                host: None,
                peak_commit: None,
            })
            .collect();
        Check {
            id: id.into(),
            run_id: RunId("run-1".into()),
            purpose: CheckPurpose::FinalVerification,
            stage_id: None,
            attempt_id: None,
            level: None,
            mode: None,
            commands,
            skipped: Vec::new(),
            commit: None,
            repo_commits: Vec::new(),
            trees: trees
                .iter()
                .map(|(repo, tree)| CheckedTree {
                    repo: repo.to_string(),
                    tree: tree.to_string(),
                    unchanged_since: None,
                    reason: String::new(),
                })
                .collect(),
            full_requested: false,
            timeout_secs: 60,
            memory_limit: 0,
            log_path: String::new(),
            started_at: "1000".into(),
            started_by: "daemon".into(),
            status: CheckState::Pass,
            waiting_for: None,
            no_slot: None,
            host_wait: None,
            finished_at: Some("2000".into()),
            duration_ms: None,
            failing_command: None,
            last_lines: None,
            memory_limit_hit: None,
            checkout_changes: None,
            not_reusable: None,
            results,
            remote: None,
        }
    }

    fn index_of(checks: &[&Check]) -> PassIndex {
        let mut index = PassIndex::default();
        for check in checks {
            index.add("ws", check);
        }
        index
    }

    /// A Verify plan check's reuse with `previous` as the plan's last pass.
    fn verify<'a>(index: &'a PassIndex, previous: Option<&'a Check>) -> Reuse<'a> {
        Reuse {
            index,
            workspace: "ws",
            level: TestLevel::Full,
            now: 2000 + 3 * 60_000,
            full: None,
            verify: Some(previous),
            releases: &[],
        }
    }

    /// A stage check's reuse at `level`.
    fn stage(index: &PassIndex, level: TestLevel) -> Reuse<'_> {
        Reuse {
            index,
            workspace: "ws",
            level,
            now: 2000,
            full: None,
            verify: None,
            releases: &[],
        }
    }

    fn skipped(steps: &[CheckCommand]) -> Vec<(&str, Option<&str>)> {
        steps
            .iter()
            .map(|step| (step.command.as_str(), step.unchanged_since.as_deref()))
            .collect()
    }

    #[test]
    fn an_unchanged_repo_is_skipped_with_evidence_and_a_changed_one_runs() {
        let earlier = vec![
            setup("app"),
            step("app", "ng test"),
            step("site", "npm run qa:browsers"),
        ];
        let previous = passed(
            "check-1",
            earlier.clone(),
            &[("app", "aaaa"), ("site", "ssss")],
        );
        let index = index_of(&[&previous]);
        let mut steps = earlier;
        let repos = [now("app", "aaab"), now("site", "ssss")];
        let decided = decide(&mut steps, &repos, &verify(&index, Some(&previous)));
        assert_eq!(
            skipped(&steps),
            [
                ("npm ci", None),
                ("ng test", None),
                ("npm run qa:browsers", Some("check-1")),
            ]
        );
        let trees = &decided.trees;
        assert_eq!(trees[0].unchanged_since, None);
        assert_eq!(trees[0].reason, "changed since check-1 (tree aaaa -> aaab)");
        assert_eq!(trees[1].unchanged_since.as_deref(), Some("check-1"));
        assert_eq!(trees[1].reason, "unchanged since check-1 (tree ssss)");
        assert_eq!(
            detail(&steps[2], "check-1", &decided.evidence),
            "unchanged since check-1 (passed at full, 3 min ago)"
        );
    }

    #[test]
    fn a_setup_step_is_skipped_only_when_nothing_that_runs_needs_it() {
        let earlier = vec![setup("app"), step("app", "ng test"), step("", "stack e2e")];
        let previous = passed(
            "check-1",
            earlier.clone(),
            &[("app", "aaaa"), ("api", "pppp")],
        );
        let index = index_of(&[&previous]);
        // Nothing changed: every step, setup included, is skipped.
        let mut steps = earlier.clone();
        decide(
            &mut steps,
            &[now("app", "aaaa"), now("api", "pppp")],
            &verify(&index, Some(&previous)),
        );
        assert!(steps.iter().all(|step| step.unchanged_since.is_some()));
        // Another repo changed: the stack e2e at the root runs, and needs
        // app's dependencies although app is unchanged.
        let mut steps = earlier;
        decide(
            &mut steps,
            &[now("app", "aaaa"), now("api", "ppp2")],
            &verify(&index, Some(&previous)),
        );
        assert_eq!(
            skipped(&steps),
            [
                ("npm ci", None),
                ("ng test", Some("check-1")),
                ("stack e2e", None)
            ]
        );
    }

    #[test]
    fn a_command_at_the_root_runs_while_a_repo_it_reaches_is_unknown() {
        let earlier = vec![step("app", "ng test"), step("", "stack e2e")];
        let previous = passed("check-1", earlier.clone(), &[("app", "aaaa")]);
        let index = index_of(&[&previous]);
        let mut steps = earlier;
        let linked = RepoNow {
            repo: "user-repo".into(),
            tree: None,
            merged: None,
            entries: None,
        };
        let decided = decide(
            &mut steps,
            &[now("app", "aaaa"), linked],
            &verify(&index, Some(&previous)),
        );
        assert_eq!(
            skipped(&steps),
            [("ng test", Some("check-1")), ("stack e2e", None)]
        );
        assert_eq!(decided.trees.len(), 1);
    }

    #[test]
    fn the_evidence_is_the_check_that_ran_the_command() {
        let first = passed("check-1", vec![step("", "cargo test")], &[("", "tttt")]);
        let mut kept = vec![step("", "cargo test")];
        kept[0].unchanged_since = Some("check-1".into());
        let second = passed("check-2", kept, &[("", "tttt")]);
        let index = index_of(&[&first, &second]);
        let mut steps = vec![step("", "cargo test"), step("", "new suite")];
        let decided = decide(
            &mut steps,
            &[now("", "tttt")],
            &verify(&index, Some(&second)),
        );
        // The new command did not pass in check-2: it runs.
        assert_eq!(
            skipped(&steps),
            [("cargo test", Some("check-1")), ("new suite", None)]
        );
        assert_eq!(decided.trees[0].unchanged_since.as_deref(), Some("check-1"));
    }

    #[test]
    fn full_runs_merges_and_unknown_trees_run_everything_they_touch() {
        let earlier = vec![step("app", "ng test"), step("site", "qa")];
        let previous = passed(
            "check-1",
            earlier.clone(),
            &[("app", "aaaa"), ("site", "ssss")],
        );
        let index = index_of(&[&previous]);
        let repos = [now("app", "aaaa"), now("site", "ssss")];

        let mut steps = earlier.clone();
        let full = Reuse {
            full: Some("the user asked for it"),
            ..verify(&index, Some(&previous))
        };
        let decided = decide(&mut steps, &repos, &full);
        assert!(steps.iter().all(|step| step.unchanged_since.is_none()));
        assert_eq!(decided.trees[0].reason, "full run: the user asked for it");

        let mut steps = earlier.clone();
        let decided = decide(&mut steps, &repos, &verify(&PassIndex::default(), None));
        assert!(steps.iter().all(|step| step.unchanged_since.is_none()));
        assert_eq!(
            decided.trees[1].reason,
            "no earlier passing verification of this plan"
        );

        let mut merged = repos.clone();
        merged[0].merged = Some("main".into());
        merged[0].tree = Some("aaa2".into());
        merged[1].tree = None;
        let mut steps = earlier;
        let decided = decide(&mut steps, &merged, &verify(&index, Some(&previous)));
        assert!(steps.iter().all(|step| step.unchanged_since.is_none()));
        assert_eq!(decided.trees.len(), 1);
        assert_eq!(decided.trees[0].reason, "the merge of main brought changes");
    }

    /// (a) A stage check reuses another plan's pass at the same tree and a
    /// higher level.
    #[test]
    fn a_stage_check_reuses_a_pass_of_another_plan_at_a_higher_level() {
        let mut other = passed("check-7", vec![step("", "cargo test")], &[("", "tttt")]);
        other.run_id = RunId("run-other".into());
        other.purpose = CheckPurpose::Attempt;
        other.level = Some(TestLevel::Affected);
        let index = index_of(&[&other]);
        let mut steps = vec![step("", "cargo test")];
        let decided = decide(
            &mut steps,
            &[now("", "tttt")],
            &stage(&index, TestLevel::ChangeOnly),
        );
        assert_eq!(skipped(&steps), [("cargo test", Some("check-7"))]);
        assert_eq!(
            detail(&steps[0], "check-7", &decided.evidence),
            "unchanged since check-7 (passed at affected, just now)"
        );
        assert_eq!(
            decided.trees[0].reason,
            "unchanged since check-7 (tree tttt)"
        );
    }

    /// (b) No reuse at a lower level, at another tree, for another command
    /// text or test-commands version, nor from a pass that does not count.
    #[test]
    fn a_pass_stands_only_for_the_same_command_tree_version_and_a_level_not_higher() {
        let mut low = passed("check-1", vec![step("", "cargo test")], &[("", "tttt")]);
        low.purpose = CheckPurpose::Attempt;
        low.level = Some(TestLevel::ChangeOnly);
        let index = index_of(&[&low]);
        let runs = |command: CheckCommand, tree: &str, level: TestLevel| {
            let mut steps = vec![command];
            decide(&mut steps, &[now("", tree)], &stage(&index, level));
            steps[0].unchanged_since.clone()
        };
        let same = step("", "cargo test");
        assert_eq!(
            runs(same.clone(), "tttt", TestLevel::ChangeOnly).as_deref(),
            Some("check-1")
        );
        assert_eq!(
            runs(same.clone(), "tttt", TestLevel::Hotfix).as_deref(),
            Some("check-1")
        );
        assert_eq!(runs(same.clone(), "tttt", TestLevel::Affected), None);
        assert_eq!(runs(same.clone(), "ttt2", TestLevel::ChangeOnly), None);
        assert_eq!(
            runs(step("", "cargo test -j 2"), "tttt", TestLevel::ChangeOnly),
            None
        );
        let newer = CheckCommand {
            knowledge: Some("kn-1 v2".into()),
            ..same.clone()
        };
        assert_eq!(runs(newer, "tttt", TestLevel::ChangeOnly), None);
        // Too old.
        let mut steps = vec![same.clone()];
        let late = Reuse {
            now: 2000 + MAX_AGE_MS + 1,
            ..stage(&index, TestLevel::Hotfix)
        };
        decide(&mut steps, &[now("", "tttt")], &late);
        assert_eq!(steps[0].unchanged_since, None);
        // --no-reuse.
        let mut steps = vec![same.clone()];
        let full = Reuse {
            full: Some("sambl check run --no-reuse"),
            ..stage(&index, TestLevel::Hotfix)
        };
        let decided = decide(&mut steps, &[now("", "tttt")], &full);
        assert_eq!(steps[0].unchanged_since, None);
        assert_eq!(
            decided.trees[0].reason,
            "full run: sambl check run --no-reuse"
        );

        // Passes that do not count.
        let failed = {
            let mut check = passed("check-2", vec![same.clone()], &[("", "tttt")]);
            check.status = CheckState::Fail;
            check.results[0].status = CheckState::Fail;
            check
        };
        let interrupted = {
            let mut check = passed("check-3", vec![same.clone()], &[("", "tttt")]);
            check.status = CheckState::Interrupted;
            check
        };
        let oom = {
            let mut check = passed("check-4", vec![same.clone()], &[("", "tttt")]);
            check.memory_limit_hit = Some("`node.exe` hit the check's memory cap".into());
            check
        };
        let moved_on = {
            let mut check = passed("check-5", vec![same.clone()], &[("", "tttt")]);
            check.not_reusable = Some("changed while the check ran".into());
            check
        };
        let timed_out = {
            let mut check = passed("check-6", vec![same.clone()], &[("", "tttt")]);
            check.status = CheckState::Timeout;
            check
        };
        let cancelled = {
            let mut check = passed("check-8", vec![same.clone()], &[("", "tttt")]);
            check.status = CheckState::Cancelled;
            check
        };
        for check in [
            &failed,
            &interrupted,
            &oom,
            &moved_on,
            &timed_out,
            &cancelled,
        ] {
            assert!(passes(check).is_empty(), "{}", check.id);
            let index = index_of(&[check]);
            let mut steps = vec![same.clone()];
            decide(
                &mut steps,
                &[now("", "tttt")],
                &stage(&index, TestLevel::Hotfix),
            );
            assert_eq!(steps[0].unchanged_since, None, "{}", check.id);
        }
        // A step that passed before a later one failed counts.
        let mut partly = passed(
            "check-9",
            vec![same.clone(), step("", "cargo clippy")],
            &[("", "tttt")],
        );
        partly.status = CheckState::Fail;
        partly.results[1].status = CheckState::Fail;
        assert_eq!(passes(&partly).len(), 1);
    }

    /// (c) A command at the root reads every repo: reused only while all of
    /// them are as they were.
    #[test]
    fn a_root_command_is_reused_only_when_every_repo_tree_matches() {
        let earlier = vec![step("", "stack e2e"), step("api", "npm test")];
        let mut first = passed(
            "check-1",
            earlier.clone(),
            &[("api", "zzzz"), ("web-app", "bbbb"), ("local-dev", "llll")],
        );
        first.level = Some(TestLevel::Full);
        let index = index_of(&[&first]);
        let same = [
            now("web-app", "bbbb"),
            now("api", "zzzz"),
            now("local-dev", "llll"),
        ];
        let mut steps = earlier.clone();
        decide(&mut steps, &same, &stage(&index, TestLevel::Full));
        assert_eq!(
            skipped(&steps),
            [
                ("stack e2e", Some("check-1")),
                ("npm test", Some("check-1"))
            ]
        );
        // local-dev changed: the root command runs, api's keeps its pass.
        let mut steps = earlier.clone();
        let changed = [
            now("web-app", "bbbb"),
            now("api", "zzzz"),
            now("local-dev", "lll2"),
        ];
        decide(&mut steps, &changed, &stage(&index, TestLevel::Full));
        assert_eq!(
            skipped(&steps),
            [("stack e2e", None), ("npm test", Some("check-1"))]
        );
        // A repo more than then: the root command runs.
        let mut steps = earlier;
        let mut more = same.to_vec();
        more.push(now("directus-do", "dddd"));
        decide(&mut steps, &more, &stage(&index, TestLevel::Full));
        assert_eq!(skipped(&steps)[0], ("stack e2e", None));
    }

    #[test]
    fn the_index_keeps_the_newest_passes_per_command() {
        let mut index = PassIndex::default();
        for n in 0..10u64 {
            let mut check = passed(
                &format!("check-{n}"),
                vec![step("", "cargo test")],
                &[("", &format!("tree-{n}"))],
            );
            check.finished_at = Some((1000 + n).to_string());
            index.add("ws", &check);
        }
        let list = index.keys.values().next().unwrap();
        assert_eq!(list.len(), PASSES_PER_KEY);
        assert_eq!(list.last().unwrap().check_id, "check-9");
        assert_eq!(list.first().unwrap().check_id, "check-6");
        // Another workspace sees none of them.
        assert!(index
            .find(
                "other",
                &step("", "cargo test"),
                (&[(String::new(), "tree-9".into())], false),
                TestLevel::Hotfix,
                2000
            )
            .is_none());
    }

    #[test]
    fn a_tree_that_moved_while_the_check_ran_is_named() {
        let before = passed("check-1", Vec::new(), &[("app", "aaaa"), ("site", "ssss")]).trees;
        assert_eq!(
            moved(&before, &[now("app", "aaaa"), now("site", "ssss")]),
            None
        );
        assert_eq!(
            moved(&before, &[now("app", "aaab"), now("site", "ssss")]).as_deref(),
            Some(
                "changed while the check ran, so its passes stand for no later check: app (tree aaaa -> aaab)"
            )
        );
    }

    fn record(repo: &str, tree: &str, check: Option<&str>) -> sambl_wire::ReleaseRecord {
        sambl_wire::ReleaseRecord {
            workspace_id: "ws".into(),
            repo: repo.into(),
            branch: "main".into(),
            from: String::new(),
            commit: "c0ffee1234".into(),
            tree: tree.into(),
            at: "1000".into(),
            by: "user".into(),
            brief_id: Some("brief-9".into()),
            check_id: check.map(str::to_string),
        }
    }

    #[test]
    fn a_repo_unchanged_since_its_release_reuses_the_releasing_check_at_any_age_and_level() {
        // check-7 released app and site; long gone from the index.
        let released = passed(
            "check-7",
            vec![step("app", "ng test"), step("site", "npm run qa:browsers")],
            &[("app", "aaaa"), ("site", "ssss")],
        );
        let releases: Vec<ReleaseEvidence> = [
            record("app", "aaaa", Some("check-7")),
            record("site", "ssss", Some("check-7")),
        ]
        .iter()
        .filter_map(|record| ReleaseEvidence::of(record, &released))
        .collect();
        assert_eq!(releases.len(), 2);
        let index = PassIndex::default();
        let reuse = Reuse {
            now: 2000 + 100 * MAX_AGE_MS,
            releases: &releases,
            ..stage(&index, TestLevel::Full)
        };
        let mut steps = vec![
            step("app", "ng test"),
            step("site", "npm run qa:browsers"),
            // Never part of the releasing check.
            step("app", "npm run lint"),
        ];
        // app is unchanged since the release, site changed.
        let decided = decide(
            &mut steps,
            &[now("app", "aaaa"), now("site", "s2s2")],
            &reuse,
        );
        assert_eq!(
            skipped(&steps),
            [
                ("ng test", Some("check-7")),
                ("npm run qa:browsers", None),
                ("npm run lint", None),
            ]
        );
        assert_eq!(
            detail(&steps[0], "check-7", &decided.evidence),
            "unchanged since release brief-9 (check-7)"
        );
        assert_eq!(
            decided.trees[0].reason,
            "unchanged since release brief-9 (check-7, tree aaaa)"
        );
        assert_eq!(decided.trees[1].reason, "no earlier pass at tree s2s2");

        // Another test-commands version, or a full run: it runs.
        let mut steps = vec![CheckCommand {
            knowledge: Some("kn-1 v2".into()),
            ..step("app", "ng test")
        }];
        decide(&mut steps, &[now("app", "aaaa")], &reuse);
        assert_eq!(steps[0].unchanged_since, None);
        let mut steps = vec![step("app", "ng test")];
        let full = Reuse {
            full: Some("sambl check run --no-reuse"),
            ..reuse
        };
        decide(&mut steps, &[now("app", "aaaa")], &full);
        assert_eq!(steps[0].unchanged_since, None);
    }

    #[test]
    fn a_release_without_a_passing_check_stands_for_nothing() {
        let mut failed = passed("check-8", vec![step("", "npm test")], &[("", "tttt")]);
        failed.status = CheckState::Fail;
        assert_eq!(
            ReleaseEvidence::of(&record("", "tttt", Some("check-8")), &failed),
            None
        );
        let ok = passed("check-9", vec![step("", "npm test")], &[("", "tttt")]);
        assert_eq!(ReleaseEvidence::of(&record("", "tttt", None), &ok), None);
        assert_eq!(
            ReleaseEvidence::of(&record("", "tttt", Some("check-8")), &ok),
            None
        );
        // A step that failed in the releasing check is no evidence for it.
        let mut partly = passed(
            "check-10",
            vec![step("", "npm test"), step("", "npm run e2e")],
            &[("", "tttt")],
        );
        partly.results[1].status = CheckState::Fail;
        let releases =
            vec![ReleaseEvidence::of(&record("", "tttt", Some("check-10")), &partly).unwrap()];
        let index = PassIndex::default();
        let reuse = Reuse {
            releases: &releases,
            ..stage(&index, TestLevel::Full)
        };
        let mut steps = vec![step("", "npm test"), step("", "npm run e2e")];
        decide(&mut steps, &[now("", "tttt")], &reuse);
        assert_eq!(
            skipped(&steps),
            [("npm test", Some("check-10")), ("npm run e2e", None)]
        );
    }

    #[test]
    fn ages_read_plainly() {
        assert_eq!(ago(0, 59_000), "just now");
        assert_eq!(ago(0, 5 * 60_000), "5 min ago");
        assert_eq!(ago(0, 3 * 3_600_000), "3 h ago");
        assert_eq!(ago(0, 3 * 86_400_000), "3 days ago");
    }
}
