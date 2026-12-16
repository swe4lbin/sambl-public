//! The keep pin (`Run::kept`, `RunSetKept`) and archive suggestions
//! (`PlanArchiveSuggestions`).
//!
//! **Keep.** The user pins a plan to keep it as it is: archive suggestions
//! never list it, and the daemon's own cleanup that acts on a whole plan
//! skips it:
//! - `Sweep::sweep_landed_plan_worktrees` (`disk`): a landed plan's
//!   worktree;
//! - `Sweep::sweep_archived_plans`: an archived plan's worktree, plan root
//!   and landed branch (a kept plan archived keeps them until unpinned);
//! - `Daemon::remove_landed_plan_worktrees`: the plan worktree right after
//!   a landing;
//! - `chat_files::prune`: its chat files older than 30 days.
//!
//! Build caches are not pinned: `Sweep::trim_caches` trims a kept plan's
//! plan worktree caches as any plan's (finished, idle or short of space).
//!
//! Cleanup of one attempt, pane or check stays as it is: merged worker
//! checkouts, mirrors and branches (the sweep, `prune_worker_branches`),
//! scratch folders, dead panes of archived plans, check output, the check
//! host's remote checkouts, journal compaction (no state lost). Moving an
//! abandoned plan root at dispatch (`tidy_abandoned_plan_root`) and `git
//! worktree prune` remove only what no longer belongs to the plan.
//!
//! **Suggestions.** Nothing is archived automatically; the query only lists
//! the plans worth archiving, each with why. A plan is listed when it is
//! all of:
//! - a plan (not a session), not archived (nor hidden with its archived
//!   parent) and not kept;
//! - done: its approved stages all done or skipped, no attempt active,
//!   its subplans that are not archived too (`family::plan_finished`);
//! - landed: every plan branch landed (or never changed), and no attempt
//!   finished after the newest landing; a parent without branches of its
//!   own counts as landed when its subplans that are not archived did;
//! - released, when its workspace has a release train: the workspace has a
//!   repo with an origin in the daemon's release state (`release`), or a
//!   release push was journaled for it. A landing is released when a
//!   journaled push of its repo lists the plan (`ReleasePushed::plans`), or
//!   when the release state of its repo and base branch, read without
//!   error, does not list the plan among the landed work waiting for a push
//!   (`RepoRelease::plans`). Anything else (a landing into another branch,
//!   no state read yet) is not released;
//! - no user contact in the last N days (`WorkspaceSettings::
//!   archive_suggest_after_days`, default 14, or the `days` asked for).
//!   No recorded contact (never, or unknown for older plans) counts as
//!   old: the rule is "not opened recently".
//!
//! The query reads the journal on a reader of its own, off the daemon lock
//! (like `app_api`); only the release states and the user's contacts not
//! journaled yet are taken under it.

use crate::{family, knowledge_sync, Daemon, DaemonError};
use sambl_journal::{Journal, JournalError};
use sambl_wire::*;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

const DAY_MS: u64 = 86_400_000;

/// Most days `WorkspaceSetArchiveSuggest` takes (ten years).
const MAX_DAYS: u32 = 3_650;

/// What a suggestion read needs besides the journal, taken under the lock.
pub(crate) struct SuggestLive {
    journal: Option<PathBuf>,
    releases: Vec<RepoRelease>,
    contacts: HashMap<String, UserContact>,
    now: u64,
}

/// What [`suggest`] decides on.
pub(crate) struct SuggestInputs {
    /// Runs, stages and attempts (`Journal::plans_snapshot`), contacts
    /// overlaid and unchanged repos marked.
    pub snapshot: Snapshot,
    pub settings: Vec<WorkspaceSettings>,
    pub releases: Vec<RepoRelease>,
    pub pushes: Vec<ReleasePushRecord>,
    /// Epoch ms.
    pub now: u64,
}

impl Daemon {
    /// `RunSetKept`: journal the pin; nothing when it is so already.
    pub(crate) fn set_run_kept(
        &mut self,
        run_id: &RunId,
        kept: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(run) = self.journal.run(run_id)? else {
            return Err(DaemonError::Rejected(format!("unknown run {}", run_id.0)));
        };
        if run.kept == kept {
            return Ok(Vec::new());
        }
        Ok(vec![self.journal.append(&Event::RunKept {
            run_id: run_id.clone(),
            kept,
        })?])
    }

    /// `WorkspaceSetArchiveSuggest`: 1 to [`MAX_DAYS`] days, `None` the
    /// default.
    pub(crate) fn set_archive_suggest_days(
        &mut self,
        workspace_id: String,
        days: Option<u32>,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(days) = days.filter(|days| !(1..=MAX_DAYS).contains(days)) {
            return Err(DaemonError::Rejected(format!(
                "archive suggestions take 1 to {MAX_DAYS} days, not {days}"
            )));
        }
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
        if settings.archive_suggest_after_days == days {
            return Ok(Vec::new());
        }
        settings.archive_suggest_after_days = days;
        Ok(vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?])
    }

    fn suggest_live(&self) -> SuggestLive {
        SuggestLive {
            journal: self.journal_file(),
            releases: self.release_states(),
            contacts: self
                .contact_mirror()
                .read()
                .unwrap_or_else(|p| p.into_inner())
                .clone(),
            now: self.now(),
        }
    }

    /// `PlanArchiveSuggestions` on the daemon's own journal (direct
    /// callers; serving uses [`archive_suggestions_shared`]).
    pub(crate) fn archive_suggestions(
        &self,
        workspace_id: Option<&str>,
        days: Option<u32>,
    ) -> Result<ArchiveSuggestions, DaemonError> {
        let live = self.suggest_live();
        Ok(read(&self.journal, &live, workspace_id, days)?)
    }
}

/// `PlanArchiveSuggestions`, serving: the release states and contacts
/// under the lock, the journal read without it.
pub(crate) fn archive_suggestions_shared(
    daemon: &Arc<Mutex<Daemon>>,
    workspace_id: Option<&str>,
    days: Option<u32>,
) -> Result<ArchiveSuggestions, DaemonError> {
    let live = crate::http::lock(daemon, |d| d.suggest_live());
    let reader = live
        .journal
        .as_deref()
        .and_then(|path| Journal::open_reader(path).ok());
    Ok(match reader {
        Some(reader) => {
            reader.read_consistent(|journal| read(journal, &live, workspace_id, days))?
        }
        None => crate::http::lock(daemon, |d| read(&d.journal, &live, workspace_id, days))?,
    })
}

fn read(
    journal: &Journal,
    live: &SuggestLive,
    workspace_id: Option<&str>,
    days: Option<u32>,
) -> Result<ArchiveSuggestions, JournalError> {
    let mut snapshot = journal.plans_snapshot()?;
    crate::contact::overlay(&live.contacts, &mut snapshot.runs);
    // Ref files only, for the plans that landed somewhere.
    crate::mark_unchanged_repos(&mut snapshot.runs);
    let inputs = SuggestInputs {
        snapshot,
        settings: journal.workspace_settings()?,
        releases: live.releases.clone(),
        pushes: journal.release_pushes()?,
        now: live.now,
    };
    Ok(suggest(&inputs, workspace_id, days))
}

/// The plans worth archiving (see the module docs), no recorded contact
/// first, then the oldest contact.
pub(crate) fn suggest(
    inputs: &SuggestInputs,
    workspace_id: Option<&str>,
    days: Option<u32>,
) -> ArchiveSuggestions {
    let runs = &inputs.snapshot.runs;
    let mut suggestions: Vec<ArchiveSuggestion> = runs
        .iter()
        .filter(|run| run.kind == RunKind::Plan && !run.kept)
        .filter(|run| !family::effectively_archived(runs, run))
        .filter_map(|run| {
            let workspace = workspace_key(&run.root, &run.id);
            if workspace_id.is_some_and(|wanted| wanted != workspace) {
                return None;
            }
            if !family::plan_finished(&inputs.snapshot, &run.id) {
                return None;
            }
            let landed_at = plan_landed_at(&inputs.snapshot, run)?;
            let released = release_of(inputs, &workspace, run)?;
            let after_days = days.unwrap_or_else(|| {
                inputs
                    .settings
                    .iter()
                    .find(|settings| settings.workspace_id == workspace)
                    .map(WorkspaceSettings::archive_suggest_days)
                    .unwrap_or(DEFAULT_ARCHIVE_SUGGEST_AFTER_DAYS)
            });
            let cutoff = inputs
                .now
                .saturating_sub(u64::from(after_days).saturating_mul(DAY_MS));
            if run
                .last_user_contact
                .as_ref()
                .is_some_and(|contact| contact.at_ms() > cutoff)
            {
                return None;
            }
            Some(ArchiveSuggestion {
                run_id: run.id.clone(),
                title: run.title.clone(),
                workspace_id: workspace,
                root: run.root.clone(),
                after_days,
                last_user_contact: run.last_user_contact.clone(),
                contact_recorded: run.contact_recorded,
                landed_at: landed_at.to_string(),
                released,
            })
        })
        .collect();
    suggestions.sort_by_key(|suggestion| {
        (
            suggestion
                .last_user_contact
                .as_ref()
                .map(UserContact::at_ms),
            suggestion.landed_at.parse::<u64>().unwrap_or(0),
        )
    });
    ArchiveSuggestions { days, suggestions }
}

fn millis(text: &str) -> Option<u64> {
    text.trim().parse().ok()
}

/// When `run` landed for good: every plan branch landed (or never
/// changed) and no attempt of it finished after its newest landing; a
/// parent without branches of its own, when its subplans that are not
/// archived did (their newest landing).
fn plan_landed_at(snapshot: &Snapshot, run: &Run) -> Option<u64> {
    if run.branches.is_empty() {
        let children = family::children_of(&snapshot.runs, &run.id);
        let landed: Vec<Option<u64>> = children
            .iter()
            .filter(|child| !child.archived)
            .map(|child| own_landed_at(snapshot, child))
            .collect();
        if landed.is_empty() {
            return None;
        }
        return landed
            .into_iter()
            .collect::<Option<Vec<u64>>>()?
            .into_iter()
            .max();
    }
    own_landed_at(snapshot, run)
}

fn own_landed_at(snapshot: &Snapshot, run: &Run) -> Option<u64> {
    if !knowledge_sync::landed_everywhere(run) {
        return None;
    }
    let latest = run
        .branches
        .iter()
        .filter_map(|branch| branch.landed.as_ref())
        .filter_map(|landed| millis(&landed.at))
        .max()?;
    let worked_since = snapshot.attempts.iter().any(|attempt| {
        attempt.run_id == run.id
            && attempt
                .finished_at
                .as_deref()
                .and_then(millis)
                .is_some_and(|at| at > latest)
    });
    (!worked_since).then_some(latest)
}

/// Whether `run`'s landings were released, or that does not apply (the
/// workspace has no release train); `None`: not released.
fn release_of(inputs: &SuggestInputs, workspace: &str, run: &Run) -> Option<SuggestionRelease> {
    let states: Vec<&RepoRelease> = inputs
        .releases
        .iter()
        .filter(|state| state.workspace_id == workspace)
        .collect();
    let pushes: Vec<&ReleasePushRecord> = inputs
        .pushes
        .iter()
        .filter(|push| push.workspace_id == workspace)
        .collect();
    if !states.iter().any(|state| state.has_origin) && pushes.is_empty() {
        return Some(SuggestionRelease::NotApplicable);
    }
    let mut released_at: Option<String> = None;
    // A parent without branches: its subplans' landings.
    let children = family::children_of(&inputs.snapshot.runs, &run.id)
        .into_iter()
        .filter(|child| run.branches.is_empty() && !child.archived);
    let landings = std::iter::once(run)
        .chain(children)
        .flat_map(|plan| plan.branches.iter().map(move |branch| (plan, branch)))
        .filter(|(_, branch)| branch.landed.is_some());
    for (plan, branch) in landings {
        if let Some(at) = pushes
            .iter()
            .filter(|push| push.repo == branch.repo && push.plans.contains(&plan.id))
            .map(|push| push.at.clone())
            .max_by_key(|at| millis(at).unwrap_or(0))
        {
            if released_at
                .as_deref()
                .is_none_or(|known| millis(known) < millis(&at))
            {
                released_at = Some(at);
            }
            continue;
        }
        let on_remote = states.iter().any(|state| {
            state.repo == branch.repo
                && state.base_branch == branch.base_branch
                && state.has_origin
                && state.error.is_none()
                && !state.plans.iter().any(|waiting| waiting.run_id == plan.id)
        });
        if !on_remote {
            return None;
        }
    }
    Some(SuggestionRelease::Released { at: released_at })
}
