//! A closed plan's knowledge reaches the Coordinator
//! (docs/coordinator-like-orchestrator.md, part 4): entries scoped to a
//! plan, or pending its landing, that the plan never landed are seen by
//! nobody else until someone releases or retires them
//! (`knowledge_release`).
//!
//! - A plan closing unlanded (archived, discarded, its branch deleted)
//!   marks its entries `release_asked` (`knowledge_sync`). The marks wait
//!   [`ORPHANED_DIGEST_WAIT_MS`] for more, then the workspace's Coordinator
//!   gets one `knowledge_orphaned` message for all of them, grouped by
//!   plan, so plans archived by the dozen make one digest. An entry is
//!   listed once: digests live on the Coordinator's role run, and the
//!   newest one's time is the cut-off. After a restart the first pump
//!   sends what waited.
//! - The Coordinator's daily summary lists plans whose stages are all
//!   done, not landed [`DONE_UNLANDED_MS`] after their last attempt
//!   finished and not archived, that hold such entries (run-107723: done
//!   81/81, never landed), and entries still waiting for its decision.
//! - A landed plan sends nothing: the landing sync makes its entries
//!   workspace-wide or retires them.

use crate::family::{effectively_archived, find_run};
use crate::knowledge_sync::landed_everywhere;
use crate::role_panes::role_run_id;
use crate::{Daemon, DaemonError};
use sambl_wire::*;

/// How long the digest waits after the first plan closed unlanded.
pub(crate) const ORPHANED_DIGEST_WAIT_MS: u64 = 3 * 60_000;

/// How long a plan with every stage done may stay unlanded before the
/// daily summary lists its knowledge.
pub(crate) const DONE_UNLANDED_MS: u64 = 24 * 3_600_000;

/// The digest's message type.
pub(crate) const KNOWLEDGE_ORPHANED: &str = "knowledge_orphaned";

/// In-memory digest state (in `DutyRuntime`).
#[derive(Default)]
pub(crate) struct OrphanedRuntime {
    /// When the waiting marks are sent; `None` = nothing waits.
    due: Option<u64>,
    /// Whether the first pump after open looked for marks that waited
    /// across a restart.
    recovered: bool,
}

/// The decision commands, for a message or summary.
fn commands(ids: &[&str]) -> String {
    format!(
        "Read them: sambl workspace knowledge show {}\nRelease workspace-wide (holds on the base: rules, process, environment): sambl workspace knowledge release <kn-id>... --reason '<why other plans need it>'\nRetire (only held on the branch that never landed): sambl workspace knowledge release <kn-id>... --retire --reason '<why>'\nAsk the user when unsure.",
        ids.join(" ")
    )
}

/// `- [kn-1] test · Title (scoped to the plan)`.
fn entry_line(entry: &KnowledgeEntry) -> String {
    let how = if entry.scope.is_some() {
        "scoped to the plan"
    } else {
        "pending its landing"
    };
    format!(
        "- [{}] {} · {} ({how})",
        entry.id.0,
        entry.section.as_str(),
        entry.title
    )
}

/// The plan `entry` is limited to: its scope, else its unlanded origin.
fn held_by(entry: &KnowledgeEntry) -> Option<&RunId> {
    if let Some(scope) = &entry.scope {
        return Some(&scope.run_id);
    }
    entry
        .origin
        .as_ref()
        .filter(|origin| origin.pending())
        .map(|origin| &origin.run_id)
}

/// `"Title" (run-1)`, or the bare ID of a plan that is gone.
fn plan_name(runs: &[Run], run_id: &RunId) -> String {
    find_run(runs, run_id)
        .map(|run| format!("\"{}\" ({})", run.title, run.id.0))
        .unwrap_or_else(|| run_id.0.clone())
}

impl Daemon {
    /// `entries` were just marked `release_asked` (their plan closed
    /// unlanded): the digest goes out [`ORPHANED_DIGEST_WAIT_MS`] after the
    /// first mark that waits.
    pub(crate) fn ask_release(
        &mut self,
        entries: &[KnowledgeEntry],
    ) -> Result<Vec<u64>, DaemonError> {
        if entries.iter().any(|entry| entry.release_asked.is_some()) {
            let at = self.now().saturating_add(ORPHANED_DIGEST_WAIT_MS);
            let state = &mut self.sleep.roles.duty.orphaned;
            state.due = Some(state.due.map_or(at, |due| due.min(at)));
        }
        Ok(Vec::new())
    }

    /// Send the digest once it is due (from the duty pump, at `now`).
    pub(crate) fn pump_orphaned_knowledge(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        let state = &mut self.sleep.roles.duty.orphaned;
        if !state.recovered {
            state.recovered = true;
            state.due = Some(state.due.map_or(now, |due| due.min(now)));
        }
        match state.due {
            Some(due) if now >= due => state.due = None,
            _ => return Ok(Vec::new()),
        }
        self.send_orphaned_digests(now)
    }

    /// One `knowledge_orphaned` message per workspace for the active
    /// entries marked `release_asked` since its last one.
    pub(crate) fn send_orphaned_digests(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        let knowledge: Vec<KnowledgeEntry> = self
            .journal
            .knowledge()?
            .into_iter()
            .filter(|entry| entry.status == KnowledgeStatus::Active)
            .filter(|entry| entry.release_asked.is_some())
            .collect();
        let mut workspaces: Vec<String> = knowledge
            .iter()
            .map(|entry| entry.workspace_id.clone())
            .collect();
        workspaces.sort();
        workspaces.dedup();
        let mut seqs = Vec::new();
        for workspace_id in workspaces {
            let role_run = role_run_id(&workspace_id, COORDINATOR_ROLE);
            let since = self
                .journal
                .messages_of_run(&role_run)?
                .into_iter()
                .filter(|message| message.message_type == KNOWLEDGE_ORPHANED)
                .filter_map(|message| message.created_at.parse::<u64>().ok())
                .max()
                .unwrap_or(0);
            let asked_at = |entry: &KnowledgeEntry| {
                entry
                    .release_asked
                    .as_ref()
                    .and_then(|asked| asked.at.parse::<u64>().ok())
                    .unwrap_or(0)
            };
            let listed: Vec<&KnowledgeEntry> = knowledge
                .iter()
                .filter(|entry| entry.workspace_id == workspace_id && asked_at(entry) > since)
                .collect();
            if listed.is_empty() {
                continue;
            }
            seqs.extend(self.ensure_coordinator(&workspace_id)?);
            let message = self.orphaned_message(&role_run, &listed, now);
            seqs.push(self.journal.append(&Event::MessageCreated {
                message: message.clone(),
            })?);
            seqs.extend(self.deliver_message(&message));
            tracing::info!(workspace = %workspace_id, entries = listed.len(), "knowledge_orphaned digest queued for the Coordinator");
        }
        Ok(seqs)
    }

    fn orphaned_message(
        &mut self,
        role_run: &RunId,
        listed: &[&KnowledgeEntry],
        now: u64,
    ) -> OrchestrationMessage {
        let runs = self.journal.runs().unwrap_or_default();
        let mut plans: Vec<&RunId> = Vec::new();
        for entry in listed {
            let asked = entry.release_asked.as_ref().expect("filtered on the mark");
            if !plans.contains(&&asked.run_id) {
                plans.push(&asked.run_id);
            }
        }
        let mut sections = Vec::new();
        for run_id in &plans {
            let entries: Vec<&&KnowledgeEntry> = listed
                .iter()
                .filter(|entry| {
                    entry.release_asked.as_ref().map(|asked| &asked.run_id) == Some(*run_id)
                })
                .collect();
            let why = &entries[0].release_asked.as_ref().expect("filtered").reason;
            let stages = self.journal.stages_of_run(run_id).unwrap_or_default();
            let done = stages
                .iter()
                .filter(|stage| matches!(stage.status, StageStatus::Done | StageStatus::Skipped))
                .count();
            // The reason names the plan ("plan \"x\" (run-1) was archived
            // before it landed").
            let mut why = why.clone();
            if let Some(first) = why.get(..1) {
                why.replace_range(..1, &first.to_uppercase());
            }
            let mut lines = vec![if stages.is_empty() {
                format!("{why}.")
            } else {
                format!("{why}; {done}/{} stages done.", stages.len())
            }];
            lines.extend(entries.iter().map(|entry| entry_line(entry)));
            sections.push(lines.join("\n"));
        }
        let ids: Vec<&str> = listed.iter().map(|entry| entry.id.0.as_str()).collect();
        let count =
            |n: usize, one: &str, many: &str| format!("{n} {}", if n == 1 { one } else { many });
        let subject = if plans.len() == 1 {
            format!(
                "Plan {} closed unlanded: release or retire its {}",
                plan_name(&runs, plans[0]),
                count(listed.len(), "knowledge entry", "knowledge entries")
            )
        } else {
            format!(
                "{} closed unlanded: release or retire their {}",
                count(plans.len(), "plan", "plans"),
                count(listed.len(), "knowledge entry", "knowledge entries")
            )
        };
        let body = format!(
            "This knowledge is hidden from every other plan until you decide, per entry, whether other plans need it:\n\n{}\n\n{}\nUndecided after {KNOWLEDGE_RELEASE_WAIT_DAYS} days, each is retired as the plan's close retires it (a replaced entry gets its old version back); it stays listed with `show --all` and a release still brings it back.",
            sections.join("\n\n"),
            commands(&ids),
        );
        // Later than every mark it lists: the next digest's cut-off.
        let newest = listed
            .iter()
            .filter_map(|entry| entry.release_asked.as_ref()?.at.parse::<u64>().ok())
            .max()
            .unwrap_or(0);
        OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: role_run.clone(),
            from: "daemon".into(),
            to: COORDINATOR_ROLE.into(),
            message_type: KNOWLEDGE_ORPHANED.into(),
            subject,
            body,
            stage_id: None,
            attempt_id: None,
            created_at: now.max(newest).to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        }
    }

    /// The Coordinator's daily summary lines on knowledge closed plans
    /// hold: plans done but unlanded for [`DONE_UNLANDED_MS`] with scoped or
    /// pending-landing entries, and entries still waiting for a release
    /// decision. Empty when there are none.
    pub(crate) fn orphaned_knowledge_lines(
        &self,
        workspace: &str,
        now: u64,
    ) -> Result<Vec<String>, DaemonError> {
        let knowledge: Vec<KnowledgeEntry> = self
            .journal
            .knowledge()?
            .into_iter()
            .filter(|entry| entry.workspace_id == workspace)
            .filter(|entry| entry.status == KnowledgeStatus::Active)
            .collect();
        if knowledge.is_empty() {
            return Ok(Vec::new());
        }
        let runs = self.journal.runs()?;
        let mut lines = Vec::new();
        let mut ids: Vec<&str> = Vec::new();
        let mut done_lines = Vec::new();
        for run in &runs {
            if run.is_session() || effectively_archived(&runs, run) || landed_everywhere(run) {
                continue;
            }
            let held: Vec<&KnowledgeEntry> = knowledge
                .iter()
                .filter(|entry| entry.release_asked.is_none() && held_by(entry) == Some(&run.id))
                .collect();
            if held.is_empty() {
                continue;
            }
            let stages = self.journal.stages_of_run(&run.id)?;
            let all_done = !stages.is_empty()
                && stages
                    .iter()
                    .all(|stage| matches!(stage.status, StageStatus::Done | StageStatus::Skipped));
            if !all_done {
                continue;
            }
            let Some(finished) = self
                .journal
                .attempts_of_run(&run.id)?
                .iter()
                .filter_map(|attempt| attempt.finished_at.as_deref()?.parse::<u64>().ok())
                .max()
            else {
                continue;
            };
            if now.saturating_sub(finished) < DONE_UNLANDED_MS {
                continue;
            }
            done_lines.push(format!(
                "Plan \"{}\" ({}): {n}/{n} stages done {} h ago, not landed, not archived.",
                run.title,
                run.id.0,
                now.saturating_sub(finished) / 3_600_000,
                n = stages.len(),
            ));
            done_lines.extend(held.iter().map(|entry| entry_line(entry)));
            ids.extend(held.iter().map(|entry| entry.id.0.as_str()));
        }
        if !done_lines.is_empty() {
            lines.push(
                "Done plans not landed after 24 h that hold plan knowledge (land or archive them, or decide the knowledge now):"
                    .to_string(),
            );
            lines.extend(done_lines);
        }
        let waiting: Vec<&KnowledgeEntry> = knowledge
            .iter()
            .filter(|entry| entry.release_asked.is_some())
            .collect();
        if !waiting.is_empty() {
            lines.push(
                "Closed plans' knowledge still waiting for your release decision:".to_string(),
            );
            for entry in &waiting {
                let asked = entry.release_asked.as_ref().expect("filtered on the mark");
                lines.push(format!(
                    "{} (plan {})",
                    entry_line(entry),
                    plan_name(&runs, &asked.run_id)
                ));
            }
            ids.extend(waiting.iter().map(|entry| entry.id.0.as_str()));
        }
        if !ids.is_empty() {
            lines.push(commands(&ids));
        }
        Ok(lines)
    }
}
