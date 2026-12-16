//! Knowledge follows its code (docs/subplans-and-workspace-knowledge.md,
//! "Knowledge and the base branch"): an entry accepted from a proposal made
//! on a plan branch records its origin `{run_id, commit}`. Until the base of
//! a plan contains that commit, only the origin plan and its subplans see
//! the entry (marked pending landing); other plans see the version they had
//! (`landed_version`) or nothing. Landing makes it workspace-wide; a
//! discarded plan, or a plan branch deleted unlanded, retires it (or brings
//! back the version it replaced). A fork of the plan (`RunFork`) carries the
//! entries whose commit its plan branch started with: it sees them like the
//! origin family, and takes them over if the origin plan's branch is gone.
//!
//! Plan-scoped entries (`KnowledgeEntry::scope`) are seen only by their
//! plan and its subplans. When the plan lands they are retired (`on_land:
//! retire`) or listed in its landing review (`on_land: review`).
//!
//! A plan that closes without landing (archived, discarded, its branch
//! deleted) hands its scoped and pending-landing entries to the workspace's
//! Coordinator (`KnowledgeEntry::release_asked`, one `knowledge_orphaned`
//! digest for the plans closed within a few minutes): it releases them
//! workspace-wide or retires them (`knowledge_release`).
//! Until then they stay hidden from other plans; after
//! `KNOWLEDGE_RELEASE_WAIT_DAYS` undecided they are retired (or the version
//! they replaced comes back) as the close did before, still marked, so a
//! later release brings them back.

use crate::family::find_run;
use crate::{worktrees, Daemon, DaemonError};
use sambl_wire::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How often `poll_exits` checks unlanded origins.
const SYNC_EVERY: Duration = Duration::from_secs(120);

/// Whether `run` is `origin` or one of its subplans (any depth).
pub(crate) fn in_origin_family(snapshot: &Snapshot, run: &Run, origin: &RunId) -> bool {
    in_family(&snapshot.runs, run, origin)
}

/// [`in_origin_family`] over a list of runs.
pub(crate) fn in_family(runs: &[Run], run: &Run, origin: &RunId) -> bool {
    let mut current = Some(run);
    // Parents form no cycles, but a corrupt journal must not hang a render.
    for _ in 0..32 {
        let Some(plan) = current else {
            return false;
        };
        if plan.id == *origin {
            return true;
        }
        current = plan
            .parent
            .as_ref()
            .and_then(|parent| find_run(runs, parent));
    }
    false
}

/// Whether `run` (or its parent) is a fork whose copied plan tip contains
/// the origin commit, forked from the origin family or from such a fork.
fn fork_carries(
    runs: &[Run],
    run: &Run,
    origin: &KnowledgeOrigin,
    contains: &mut HashMap<(String, String), bool>,
    depth: usize,
) -> bool {
    if depth > 8 {
        return false;
    }
    let mut current = Some(run);
    for _ in 0..32 {
        let Some(plan) = current else {
            return false;
        };
        if let Some(fork) = &plan.forked_from {
            let copied = fork
                .commits
                .iter()
                .find(|copied| copied.repo == origin.repo);
            let source = find_run(runs, &fork.run_id);
            if let (Some(copied), Some(source)) = (copied, source) {
                if (in_family(runs, source, &origin.run_id)
                    || fork_carries(runs, source, origin, contains, depth + 1))
                    && *contains
                        .entry((
                            format!("fork {} {}", origin.repo, copied.commit),
                            origin.commit.clone(),
                        ))
                        .or_insert_with(|| {
                            Daemon::repo_dir(plan, &origin.repo).is_some_and(|repo| {
                                worktrees::is_merged_into(&repo, &origin.commit, &copied.commit)
                            })
                        })
                {
                    return true;
                }
            }
        }
        current = plan
            .parent
            .as_ref()
            .and_then(|parent| find_run(runs, parent));
    }
    false
}

/// The top-level plan above `run` (itself when it has no parent): its base
/// is where a subplan's work lands in the end.
fn top_plan<'a>(snapshot: &'a Snapshot, run: &'a Run) -> &'a Run {
    let mut current = run;
    for _ in 0..32 {
        match current
            .parent
            .as_ref()
            .and_then(|parent| find_run(&snapshot.runs, parent))
        {
            Some(parent) => current = parent,
            None => break,
        }
    }
    current
}

/// The user's checkout of `rel` for `run` and the base branch `run` works
/// against there: its plan branch's base, else its override, else the
/// branch checked out.
pub(crate) fn plan_base(run: &Run, rel: &str) -> Option<(PathBuf, String)> {
    let repo = Daemon::repo_dir(run, rel)?;
    let base = run
        .branches
        .iter()
        .find(|plan| plan.repo == rel)
        .map(|plan| plan.base_branch.clone())
        .or_else(|| {
            run.base_branches
                .iter()
                .find(|base| base.repo == rel)
                .map(|base| base.base_branch.clone())
        })
        .or_else(|| {
            worktrees::current_branch_from_files(&repo).or_else(|| worktrees::current_branch(&repo))
        })?;
    Some((repo, base))
}

/// Whether the base `run` works against contains the origin commit.
/// Remembered per base tip ([`worktrees::contained_in_base`]): asking
/// again runs no git until the base moves.
pub(crate) fn base_contains(run: &Run, origin: &KnowledgeOrigin) -> bool {
    plan_base(run, &origin.repo)
        .is_some_and(|(repo, base)| worktrees::base_has(&repo, &base, &origin.commit))
}

/// Looks up whether each base contains each origin, for many at once: one
/// git process per base for the answers not remembered yet, where
/// [`base_contains`] one by one took one per entry pending landing (100+
/// in a busy workspace). The later `base_contains` calls find them.
fn prefetch_base_contains<'a>(pairs: impl IntoIterator<Item = (&'a Run, &'a KnowledgeOrigin)>) {
    let mut bases: HashMap<(PathBuf, String), Vec<&str>> = HashMap::new();
    let mut seen: HashMap<(&RunId, &str), Option<(PathBuf, String)>> = HashMap::new();
    for (run, origin) in pairs {
        let base = seen
            .entry((&run.id, origin.repo.as_str()))
            .or_insert_with(|| plan_base(run, &origin.repo));
        if let Some(base) = base {
            bases
                .entry(base.clone())
                .or_default()
                .push(origin.commit.as_str());
        }
    }
    for ((repo, base), commits) in bases {
        worktrees::contained_in_base(&repo, &base, &commits);
    }
}

/// Whether `run` may see `entry` by its scope: workspace-wide entries, and
/// entries scoped to `run` or one of its ancestors.
pub(crate) fn scope_visible(snapshot: &Snapshot, run: &Run, entry: &KnowledgeEntry) -> bool {
    scope_visible_in(&snapshot.runs, run, entry)
}

/// [`scope_visible`] over a list of runs.
fn scope_visible_in(runs: &[Run], run: &Run, entry: &KnowledgeEntry) -> bool {
    entry
        .scope
        .as_ref()
        .is_none_or(|scope| in_family(runs, run, &scope.run_id))
}

/// The versions of `entries` that `run` sees, in order: nothing for an
/// entry scoped to another plan; else an entry pending landing as itself
/// (marked) for the origin family, without its origin when the run's base
/// already has the commit, else the version it replaced (or nothing).
/// `runs` is only read for entries pending landing or scoped to a plan;
/// each origin commit's ancestry is checked once per call.
pub(crate) fn versions_for<'a>(
    runs: &[Run],
    run: &Run,
    entries: impl IntoIterator<Item = &'a KnowledgeEntry>,
) -> Vec<KnowledgeEntry> {
    let entries: Vec<&KnowledgeEntry> = entries.into_iter().collect();
    prefetch_base_contains(
        entries
            .iter()
            .filter_map(|entry| entry.origin.as_ref().filter(|origin| origin.pending()))
            .filter(|origin| !in_family(runs, run, &origin.run_id))
            .map(|origin| (run, origin)),
    );
    let mut contains = HashMap::new();
    entries
        .into_iter()
        .filter_map(|entry| version_cached(runs, run, entry, &mut contains))
        .collect()
}

fn version_cached(
    runs: &[Run],
    run: &Run,
    entry: &KnowledgeEntry,
    contains: &mut HashMap<(String, String), bool>,
) -> Option<KnowledgeEntry> {
    let Some(origin) = entry.origin.as_ref().filter(|origin| origin.pending()) else {
        return scope_visible_in(runs, run, entry).then(|| entry.clone());
    };
    let version =
        if in_family(runs, run, &origin.run_id) || fork_carries(runs, run, origin, contains, 0) {
            Some(entry.clone())
        } else if *contains
            .entry((origin.repo.clone(), origin.commit.clone()))
            .or_insert_with(|| base_contains(run, origin))
        {
            Some(KnowledgeEntry {
                origin: None,
                landed_version: None,
                ..entry.clone()
            })
        } else {
            entry.landed_version.as_deref().cloned()
        };
    version.filter(|version| scope_visible_in(runs, run, version))
}

/// How the plan a scoped entry belongs to ended, once it has: landed (all
/// its repos), or archived, discarded or gone before landing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ScopeEnd {
    /// Every plan branch landed (a session: landed). `session` = it has no
    /// landing review.
    Landed { title: String, session: bool },
    /// It can never land; the reason.
    Abandoned(String),
}

/// Whether every repo of `run` landed: each plan branch has a landing (or
/// the plan never changed it), and at least one landed.
pub(crate) fn landed_everywhere(run: &Run) -> bool {
    run.branches
        .iter()
        .all(|plan| plan.landed.is_some() || plan.unchanged)
        && run.branches.iter().any(|plan| plan.landed.is_some())
}

/// How `scope`'s plan ended; `None` while it is still open.
pub(crate) fn scope_end(snapshot: &Snapshot, scope: &KnowledgeScope) -> Option<ScopeEnd> {
    let Some(run) = find_run(&snapshot.runs, &scope.run_id) else {
        return Some(ScopeEnd::Abandoned(format!(
            "plan {} is gone",
            scope.run_id.0
        )));
    };
    let name = format!("\"{}\" ({})", run.title, run.id.0);
    let session = run.session.as_ref().map(|session| session.state);
    if session == Some(SessionState::Discarded) {
        return Some(ScopeEnd::Abandoned(format!("session {name} was discarded")));
    }
    if session == Some(SessionState::Landed) || landed_everywhere(run) {
        return Some(ScopeEnd::Landed {
            title: run.title.clone(),
            session: run.is_session(),
        });
    }
    crate::family::effectively_archived(&snapshot.runs, run)
        .then(|| ScopeEnd::Abandoned(format!("plan {name} was archived before it landed")))
}

/// Why `entry` (active and scoped) is retired now that its plan ended:
/// an abandoned plan retires all its scoped entries, a landed one those
/// with `on_land: retire` (and all of a session's, which has no landing
/// review). `None` = it stays: its plan is open, or the plan's landing
/// review decides.
pub(crate) fn scope_retire_reason(snapshot: &Snapshot, entry: &KnowledgeEntry) -> Option<String> {
    let scope = entry.scope.as_ref()?;
    match scope_end(snapshot, scope)? {
        ScopeEnd::Abandoned(reason) => Some(format!(
            "scoped to plan {}, which ended unlanded: {reason}",
            scope.run_id.0
        )),
        ScopeEnd::Landed { title, session } => {
            let plan = format!("\"{title}\" ({})", scope.run_id.0);
            match (scope.on_land, session) {
                (KnowledgeOnLand::Retire, _) => Some(format!(
                    "scoped to plan {plan} until it landed (on-land retire)"
                )),
                (KnowledgeOnLand::Review, true) => Some(format!(
                    "scoped to session {plan}, which landed (sessions have no landing review)"
                )),
                (KnowledgeOnLand::Review, false) => None,
            }
        }
    }
}

impl Daemon {
    /// The active entries among `entries` (of `run`'s workspace) as `run`
    /// sees them (`versions_for`). Reads the plans only when an entry is
    /// pending landing or scoped to a plan.
    pub(crate) fn knowledge_seen_by(
        &self,
        run: &Run,
        entries: &[KnowledgeEntry],
    ) -> Result<Vec<KnowledgeEntry>, DaemonError> {
        let runs = if entries
            .iter()
            .any(|entry| knowledge_pending_landing(entry) || entry.scope.is_some())
        {
            self.journal.runs()?
        } else {
            Vec::new()
        };
        Ok(versions_for(&runs, run, entries)
            .into_iter()
            .filter(|entry| entry.status == KnowledgeStatus::Active)
            .collect())
    }

    /// The origin of a proposal from `source`: the proposer's checkout HEAD
    /// (the attempt's checkout, else the plan worktree), in the first repo
    /// where the plan's base does not contain it. `None` for the root
    /// checkout (legacy plans, main-mode sessions, the user) and when the
    /// base already has the commit.
    pub(crate) fn proposal_origin(
        &self,
        snapshot: &Snapshot,
        source: &KnowledgeSource,
    ) -> Option<KnowledgeOrigin> {
        let run = find_run(&snapshot.runs, source.run_id.as_ref()?)?;
        let checkout = source
            .attempt_id
            .as_ref()
            .and_then(|id| snapshot.attempts.iter().find(|attempt| attempt.id == *id))
            .and_then(|attempt| attempt.worktree.as_ref());
        for plan in &run.branches {
            let Some(repo) = Self::repo_dir(run, &plan.repo) else {
                continue;
            };
            let dir = match checkout {
                Some(checkout) if checkout.repos.is_empty() => PathBuf::from(&checkout.path),
                Some(checkout) => checkout
                    .repos
                    .iter()
                    .find(|attempt_repo| attempt_repo.repo == plan.repo)
                    .map_or_else(
                        || PathBuf::from(&plan.worktree),
                        |attempt_repo| PathBuf::from(&attempt_repo.path),
                    ),
                None => PathBuf::from(&plan.worktree),
            };
            // From Git's files first, and the ancestry memo: under the lock,
            // each git process took 0.3-1 s on a loaded machine.
            let commit = worktrees::head_tip_from_files(&dir)
                .or_else(|| worktrees::branch_tip_from_files(&repo, &plan.plan_branch))
                .ok_or(())
                .or_else(|_| worktrees::rev_parse(&dir, "HEAD"))
                .or_else(|_| {
                    worktrees::rev_parse(&repo, &format!("refs/heads/{}", plan.plan_branch))
                });
            let Ok(commit) = commit else {
                continue;
            };
            if worktrees::base_has(&repo, &plan.base_branch, &commit) {
                continue;
            }
            return Some(KnowledgeOrigin {
                run_id: run.id.clone(),
                repo: plan.repo.clone(),
                commit,
                landed_at: None,
            });
        }
        None
    }

    /// `origin` as an accepted entry records it: landed already when the
    /// base of the origin's top-level plan contains the commit.
    pub(crate) fn accepted_origin(
        &self,
        snapshot: &Snapshot,
        origin: Option<KnowledgeOrigin>,
    ) -> Option<KnowledgeOrigin> {
        let mut origin = origin?;
        if origin.pending() {
            if let Some(run) = find_run(&snapshot.runs, &origin.run_id) {
                if base_contains(top_plan(snapshot, run), &origin) {
                    origin.landed_at = Some(Self::now_millis().to_string());
                }
            }
        }
        Some(origin)
    }

    /// Settle unlanded origins: an entry whose commit reached the base of
    /// its plan's top-level plan becomes workspace-wide; one whose plan was
    /// discarded, or whose plan branch is gone unlanded, is retired with a
    /// reason (or goes back to the version it replaced). Journals one
    /// `KnowledgeEntryWritten` per settled entry and tells live
    /// orchestrators.
    pub(crate) fn sync_knowledge_origins(&mut self) -> Result<Vec<u64>, DaemonError> {
        self.sync_knowledge_origins_of(None)
    }

    /// [`Self::sync_knowledge_origins`], of the entries of `only`'s plans
    /// when given ([`OriginSync::only`]).
    fn sync_knowledge_origins_of(
        &mut self,
        only: Option<Vec<RunId>>,
    ) -> Result<Vec<u64>, DaemonError> {
        let snapshot = sync_snapshot(&self.journal, only.as_deref())?;
        let written = origin_sync(&snapshot, &Self::now_millis().to_string());
        self.write_synced_knowledge(written.into_iter().map(|(_, entry)| entry).collect())
    }

    fn write_synced_knowledge(
        &mut self,
        written: Vec<KnowledgeEntry>,
    ) -> Result<Vec<u64>, DaemonError> {
        let before = self.journal.knowledge()?;
        // Only the release question changed: nobody's knowledge did.
        let quiet = |entry: &KnowledgeEntry| {
            before.iter().any(|known| {
                known.id == entry.id
                    && KnowledgeEntry {
                        release_asked: entry.release_asked.clone(),
                        ..known.clone()
                    } == *entry
            })
        };
        let asked: Vec<KnowledgeEntry> = written
            .iter()
            .filter(|entry| entry.status == KnowledgeStatus::Active && quiet(entry))
            .filter(|entry| entry.release_asked.is_some())
            .cloned()
            .collect();
        let mut seqs = Vec::new();
        for entry in &written {
            seqs.push(self.journal.append(&Event::KnowledgeEntryWritten {
                entry: Box::new(entry.clone()),
            })?);
        }
        seqs.extend(self.ask_release(&asked)?);
        let written: Vec<KnowledgeEntry> =
            written.into_iter().filter(|entry| !quiet(entry)).collect();
        let mut workspaces: Vec<&str> = written
            .iter()
            .map(|entry| entry.workspace_id.as_str())
            .collect();
        workspaces.sort();
        workspaces.dedup();
        for workspace_id in workspaces {
            let entries: Vec<KnowledgeEntry> = written
                .iter()
                .filter(|entry| entry.workspace_id == workspace_id)
                .cloned()
                .collect();
            seqs.extend(self.knowledge_size_attention(workspace_id)?);
            self.notify_knowledge_updated(workspace_id, &entries);
        }
        Ok(seqs)
    }

    /// Whether the periodic origin sync is due: at most every two minutes
    /// and only while some entry waits for its plan to land or is scoped to
    /// a plan (a plan branch deleted by hand, or a scoped plan archived, is
    /// noticed this way). Also raises the size items it owes.
    fn origin_sync_due(&mut self) -> Result<(Vec<u64>, bool), DaemonError> {
        if self
            .knowledge_synced
            .is_some_and(|at| at.elapsed() < SYNC_EVERY)
        {
            return Ok((Vec::new(), false));
        }
        self.knowledge_synced = Some(Instant::now());
        // Also notices a pool already over the size limit at startup.
        let seqs = self.knowledge_size_attention_all()?;
        let due = self.journal.knowledge()?.iter().any(|entry| {
            knowledge_pending_landing(entry)
                || (entry.status == KnowledgeStatus::Active && entry.scope.is_some())
        });
        Ok((seqs, due))
    }

    /// `sync_knowledge_origins` from `poll_exits` when not serving, when
    /// [due](Self::origin_sync_due).
    pub(crate) fn sync_knowledge_origins_periodically(&mut self) -> Result<Vec<u64>, DaemonError> {
        let (mut seqs, due) = self.origin_sync_due()?;
        if due {
            seqs.extend(self.sync_knowledge_origins()?);
        }
        Ok(seqs)
    }

    /// The periodic origin sync of a serving daemon (maintenance thread):
    /// when due, a reader of the journal for [`OriginSync::run`], which
    /// takes the snapshot and runs the Git checks (one or more per entry
    /// pending landing) without the daemon lock. An in-memory journal has
    /// no second reader: it syncs here.
    pub(crate) fn take_origin_sync(&mut self) -> Result<Option<OriginSync>, DaemonError> {
        let (_, due) = self.origin_sync_due()?;
        if !due {
            return Ok(None);
        }
        match self.journal.reader()? {
            Some(reader) => Ok(Some(OriginSync { reader, only: None })),
            None => {
                self.sync_knowledge_origins()?;
                Ok(None)
            }
        }
    }

    /// [`Self::sync_knowledge_origins`] for a stepwise command (landing,
    /// session land): the snapshot and the Git checks (one or more per
    /// entry pending landing, tens of seconds on a busy machine) without the
    /// daemon lock when `d` releases it between looks. Under the lock they
    /// stalled every wake, delivery and UI request after each landing.
    pub(crate) fn sync_knowledge_origins_stepwise<A: crate::prepare::Access>(
        d: &mut A,
    ) -> Result<Vec<u64>, DaemonError> {
        Self::sync_knowledge_origins_stepwise_of(d, None)
    }

    /// [`Self::sync_knowledge_origins_stepwise`] of the entries scoped to
    /// or proposed in `plans` (and their subplans) only, when given: what
    /// archiving them settles. The others wait for the periodic sync; their
    /// Git (a branch check per entry pending landing) took most of the
    /// 10 s an archive took in a busy workspace.
    pub(crate) fn sync_knowledge_origins_stepwise_of<A: crate::prepare::Access>(
        d: &mut A,
        plans: Option<&[RunId]>,
    ) -> Result<Vec<u64>, DaemonError> {
        let only = plans.map(<[RunId]>::to_vec);
        if !d.outside_lock() {
            return d.with(|d| d.sync_knowledge_origins_of(only));
        }
        match d.with(|d| d.journal.reader())? {
            Some(reader) => {
                let settled = OriginSync { reader, only }.run()?;
                d.with(|d| d.apply_origin_sync(settled))
            }
            None => d.with(|d| d.sync_knowledge_origins_of(only)),
        }
    }

    /// Journal what an [`OriginSync`] settled, except entries that changed
    /// meanwhile (the next sync looks at them again).
    pub(crate) fn apply_origin_sync(
        &mut self,
        settled: Vec<(KnowledgeEntry, KnowledgeEntry)>,
    ) -> Result<Vec<u64>, DaemonError> {
        if settled.is_empty() {
            return Ok(Vec::new());
        }
        let current = self.journal.knowledge()?;
        let written = settled
            .into_iter()
            .filter(|(before, _)| current.contains(before))
            .map(|(_, entry)| entry)
            .collect();
        self.write_synced_knowledge(written)
    }
}

/// A periodic origin sync's own journal reader ([`Daemon::take_origin_sync`]).
pub(crate) struct OriginSync {
    reader: sambl_journal::Journal,
    /// Settle only the entries scoped to or proposed in these plans and
    /// their subplans (an archive's); `None`: every entry.
    only: Option<Vec<RunId>>,
}

impl OriginSync {
    /// Snapshot and Git, without the daemon lock: each settled entry as the
    /// snapshot had it, and its new version.
    pub(crate) fn run(self) -> Result<Vec<(KnowledgeEntry, KnowledgeEntry)>, DaemonError> {
        let snapshot = sync_snapshot(&self.reader, self.only.as_deref())?;
        Ok(origin_sync(&snapshot, &Daemon::now_millis().to_string()))
    }
}

/// `journal`'s plans and knowledge for an origin sync (all it reads), with
/// the plan branch records archiving drops after a landing put back from
/// the journal's landings: a plan archived after it landed stays landed,
/// so its scoped entries are not taken for a plan that closed unlanded.
/// With `only`, the knowledge of those plans and their subplans alone.
fn sync_snapshot(
    journal: &sambl_journal::Journal,
    only: Option<&[RunId]>,
) -> Result<Snapshot, DaemonError> {
    let mut snapshot = journal.knowledge_snapshot()?;
    if let Some(plans) = only {
        let mut family: Vec<RunId> = plans.to_vec();
        let mut at = 0;
        while at < family.len() {
            let children = crate::family::children_of(&snapshot.runs, &family[at]);
            for child in children {
                if !family.contains(&child.id) {
                    family.push(child.id.clone());
                }
            }
            at += 1;
        }
        snapshot.knowledge.retain(|entry| {
            entry
                .scope
                .as_ref()
                .is_some_and(|scope| family.contains(&scope.run_id))
                || entry
                    .origin
                    .as_ref()
                    .is_some_and(|origin| family.contains(&origin.run_id))
        });
    }
    for landing in journal.run_landings()? {
        let Some(run) = snapshot
            .runs
            .iter_mut()
            .find(|run| run.id == landing.run_id)
        else {
            continue;
        };
        if run.branches.iter().any(|plan| plan.repo == landing.repo) {
            continue;
        }
        run.branches.push(PlanRepoBranch {
            repo: landing.repo,
            base_branch: landing.base_branch,
            plan_branch: String::new(),
            worktree: String::new(),
            forked_from: String::new(),
            landed: Some(PlanLanding {
                from: String::new(),
                to: landing.to,
                at: landing.at,
                overrides: Vec::new(),
            }),
            unchanged: false,
        });
    }
    Ok(snapshot)
}

/// What a sync of unlanded origins writes ([`Daemon::sync_knowledge_origins`]),
/// from `snapshot` alone: each settled entry as `snapshot` has it, and its
/// new version. Runs Git per entry pending landing.
pub(crate) fn origin_sync(snapshot: &Snapshot, now: &str) -> Vec<(KnowledgeEntry, KnowledgeEntry)> {
    let now = now.to_string();
    let mut written: Vec<(KnowledgeEntry, KnowledgeEntry)> = Vec::new();
    let mut branches = HashMap::new();
    // Plan-scoped entries whose plan ended expire; the retirement holds
    // for every plan, like the user's.
    let retired = |entry: &KnowledgeEntry, reason: String| KnowledgeEntry {
        status: KnowledgeStatus::Retired,
        version: entry.version + 1,
        updated_at: now.clone(),
        retired_reason: Some(reason),
        origin: None,
        landed_version: None,
        needs_review: None,
        ..entry.clone()
    };
    for entry in snapshot
        .knowledge
        .iter()
        .filter(|entry| entry.status == KnowledgeStatus::Active && entry.scope.is_some())
    {
        let scope = entry.scope.as_ref().expect("filtered on scope");
        let end = scope_end(snapshot, scope);
        if let Some(ScopeEnd::Abandoned(why)) = &end {
            // The Coordinator decides; undecided, it expires as before.
            let reason = format!(
                "scoped to plan {}, which ended unlanded: {why}",
                scope.run_id.0
            );
            match release_step(entry, &scope.run_id, why, &now) {
                ReleaseStep::Ask(asked) => written.push((entry.clone(), *asked)),
                ReleaseStep::Wait => {}
                ReleaseStep::Expire(note) => {
                    written.push((entry.clone(), retired(entry, format!("{reason}; {note}"))))
                }
            }
            continue;
        }
        if end.is_none() && entry.release_asked.is_some() {
            // Its plan was opened again: no decision needed any more.
            written.push((
                entry.clone(),
                KnowledgeEntry {
                    release_asked: None,
                    ..entry.clone()
                },
            ));
            continue;
        }
        if let Some(reason) = scope_retire_reason(snapshot, entry) {
            written.push((entry.clone(), retired(entry, reason)));
        }
    }
    let expired: Vec<KnowledgeId> = written.iter().map(|(entry, _)| entry.id.clone()).collect();
    prefetch_base_contains(
        snapshot
            .knowledge
            .iter()
            .filter(|entry| knowledge_pending_landing(entry))
            .filter_map(|entry| {
                let origin = entry.origin.as_ref()?;
                let run = find_run(&snapshot.runs, &origin.run_id)?;
                Some((top_plan(snapshot, run), origin))
            }),
    );
    for entry in snapshot
        .knowledge
        .iter()
        .filter(|entry| knowledge_pending_landing(entry))
        .filter(|entry| !expired.contains(&entry.id))
    {
        let origin = entry.origin.as_ref().expect("pending has an origin");
        let run = find_run(&snapshot.runs, &origin.run_id);
        if let Some(run) = run {
            if base_contains(top_plan(snapshot, run), origin) {
                written.push((
                    entry.clone(),
                    KnowledgeEntry {
                        origin: Some(KnowledgeOrigin {
                            landed_at: Some(now.clone()),
                            ..origin.clone()
                        }),
                        landed_version: None,
                        ..entry.clone()
                    },
                ));
                continue;
            }
        }
        let orphan = orphan_reason(run, origin, &mut branches);
        // Archived unlanded with its branch kept: it may still land, so it
        // stays pending landing, but the Coordinator may release it now.
        let archived = run
            .filter(|run| {
                orphan.is_none() && crate::family::effectively_archived(&snapshot.runs, run)
            })
            .map(|run| {
                format!(
                    "plan \"{}\" ({}) was archived before it landed",
                    run.title, run.id.0
                )
            });
        let Some(reason) = orphan.clone().or(archived) else {
            if entry.release_asked.is_some() {
                // Its plan was restored: it may land after all.
                written.push((
                    entry.clone(),
                    KnowledgeEntry {
                        release_asked: None,
                        ..entry.clone()
                    },
                ));
            }
            continue;
        };
        // A fork that still has the commit takes the entry over.
        let mut contains = HashMap::new();
        let heir = orphan.as_ref().and_then(|_| {
            snapshot.runs.iter().find(|candidate| {
                candidate.id != origin.run_id
                    && !candidate.archived
                    && !candidate.is_session()
                    && orphan_reason(Some(candidate), origin, &mut branches).is_none()
                    && fork_carries(&snapshot.runs, candidate, origin, &mut contains, 0)
            })
        });
        if let Some(heir) = heir {
            tracing::info!(entry = %entry.id.0, from = %origin.run_id.0, to = %heir.id.0, "knowledge follows its commit into a fork");
            written.push((
                entry.clone(),
                KnowledgeEntry {
                    origin: Some(KnowledgeOrigin {
                        run_id: heir.id.clone(),
                        ..origin.clone()
                    }),
                    ..entry.clone()
                },
            ));
            continue;
        }
        if entry.status == KnowledgeStatus::Retired && entry.landed_version.is_none() {
            // Retired already, with nothing to bring back: settled.
            continue;
        }
        let reason = match release_step(entry, &origin.run_id, &reason, &now) {
            ReleaseStep::Ask(asked) => {
                written.push((entry.clone(), *asked));
                continue;
            }
            ReleaseStep::Wait => continue,
            // Undecided: an orphan settles as before; an archived plan's
            // entry keeps waiting for its landing.
            ReleaseStep::Expire(_) if orphan.is_none() => continue,
            ReleaseStep::Expire(note) => format!("{reason}; {note}"),
        };
        written.push((
            entry.clone(),
            match entry.landed_version.as_deref() {
                // The version the plan replaced comes back for everyone.
                Some(previous) => KnowledgeEntry {
                    version: entry.version + 1,
                    updated_at: now.clone(),
                    origin: None,
                    landed_version: None,
                    ..previous.clone()
                },
                None => KnowledgeEntry {
                    status: KnowledgeStatus::Retired,
                    version: entry.version + 1,
                    updated_at: now.clone(),
                    retired_reason: Some(reason),
                    needs_review: None,
                    ..entry.clone()
                },
            },
        ));
    }
    written
}

/// What the sync does with an entry whose plan `run_id` closed unlanded
/// (`why`): ask the Coordinator, keep waiting for its decision, or expire
/// it (the note says why) as the close would have.
enum ReleaseStep {
    Ask(Box<KnowledgeEntry>),
    Wait,
    Expire(String),
}

fn release_step(entry: &KnowledgeEntry, run_id: &RunId, why: &str, now: &str) -> ReleaseStep {
    let Some(asked) = &entry.release_asked else {
        return ReleaseStep::Ask(Box::new(KnowledgeEntry {
            release_asked: Some(KnowledgeReleaseAsked {
                run_id: run_id.clone(),
                reason: why.to_string(),
                at: now.to_string(),
            }),
            ..entry.clone()
        }));
    };
    let waited = now
        .parse::<u64>()
        .unwrap_or(0)
        .saturating_sub(asked.at.parse::<u64>().unwrap_or(0));
    if waited < KNOWLEDGE_RELEASE_WAIT_DAYS * 86_400_000 {
        ReleaseStep::Wait
    } else {
        ReleaseStep::Expire(format!(
            "the Coordinator made no release decision within {KNOWLEDGE_RELEASE_WAIT_DAYS} days (`sambl workspace knowledge release {}` still brings it back)",
            entry.id.0
        ))
    }
}

/// Why an unlanded origin can never land: its plan is gone or discarded, or
/// its plan branch was deleted. `None` while it still can. `branches`
/// remembers each branch looked up in Git during one sync: many entries
/// share a plan, and each lookup is a git process.
fn orphan_reason(
    run: Option<&Run>,
    origin: &KnowledgeOrigin,
    branches: &mut HashMap<(PathBuf, String), bool>,
) -> Option<String> {
    let Some(run) = run else {
        return Some(format!(
            "plan {} is gone and never landed the commit it was proposed on",
            origin.run_id.0
        ));
    };
    if run
        .session
        .as_ref()
        .is_some_and(|session| session.state == SessionState::Discarded)
    {
        return Some(format!(
            "plan \"{}\" ({}) was discarded before landing",
            run.title, run.id.0
        ));
    }
    let branch = run.branches.iter().find(|plan| plan.repo == origin.repo);
    let gone = match branch {
        None => true,
        Some(plan) => Daemon::repo_dir(run, &plan.repo).is_some_and(|repo| {
            let key = (repo, plan.plan_branch.clone());
            let exists = match branches.get(&key) {
                Some(known) => *known,
                None => {
                    let found = worktrees::branch_exists(&key.0, &key.1);
                    branches.insert(key, found);
                    found
                }
            };
            !exists && !Path::new(&plan.worktree).exists()
        }),
    };
    gone.then(|| {
        format!(
            "the branch of plan \"{}\" ({}) was deleted before it landed",
            run.title, run.id.0
        )
    })
}
