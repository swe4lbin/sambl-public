//! Releasing a closed plan's knowledge workspace-wide
//! (docs/subplans-and-workspace-knowledge.md, "Releasing a closed plan's
//! knowledge"; ADR-008): an entry scoped to a plan, or pending its landing,
//! is seen only by that plan's family. Once the plan is closed (every stage
//! done, archived, landed or discarded) and it never landed the entry,
//! `KnowledgeRelease` makes it workspace-wide, or retires it as the close
//! would have (`retire`). The user, a role of the workspace and the
//! orchestrator of that plan or a plan above it may; workers and other
//! agents may not.
//!
//! A plan closing without landing asks the Coordinator to decide
//! (`knowledge_sync` marks the entries `release_asked`; `knowledge_orphaned`
//! sends the Coordinator one digest for the plans that closed within a few
//! minutes).

use crate::family::{effectively_archived, find_run};
use crate::knowledge::{author_for, author_role, refuse_secrets};
use crate::knowledge_sync::{in_family, landed_everywhere};
use crate::{Daemon, DaemonError};
use sambl_wire::*;

/// Characters of a release reason.
const REASON_MAX: usize = 1_000;

/// `None` when plan `run_id` is closed: gone, a landed or discarded
/// session, landed everywhere, archived (or its parent is), or every
/// accepted stage done or skipped. Else its state, for a refusal.
pub(crate) fn plan_open_state(snapshot: &Snapshot, run_id: &RunId) -> Option<String> {
    let run = find_run(&snapshot.runs, run_id)?;
    if let Some(session) = &run.session {
        if matches!(
            session.state,
            SessionState::Landed | SessionState::Discarded
        ) {
            return None;
        }
    }
    if landed_everywhere(run) || effectively_archived(&snapshot.runs, run) {
        return None;
    }
    let stages: Vec<&Stage> = run
        .pipeline
        .stages
        .iter()
        .filter_map(|id| snapshot.stages.iter().find(|stage| stage.id == *id))
        .collect();
    let done = stages
        .iter()
        .filter(|stage| matches!(stage.status, StageStatus::Done | StageStatus::Skipped))
        .count();
    if !stages.is_empty() && done == stages.len() {
        return None;
    }
    let what = if run.is_session() { "session" } else { "plan" };
    Some(if stages.is_empty() {
        format!("{what} \"{}\" is open with no stages", run.title)
    } else {
        format!(
            "{what} \"{}\" is open: {done}/{} stages done, not archived, not landed",
            run.title,
            stages.len()
        )
    })
}

/// The plans whose closing `entry` waits for: its scope's and, pending
/// landing, its origin's. Empty for a workspace-wide entry.
fn entry_plans(entry: &KnowledgeEntry) -> Vec<RunId> {
    let mut plans: Vec<RunId> = Vec::new();
    if let Some(scope) = &entry.scope {
        plans.push(scope.run_id.clone());
    }
    if let Some(origin) = entry.origin.as_ref().filter(|origin| origin.pending()) {
        if !plans.contains(&origin.run_id) {
            plans.push(origin.run_id.clone());
        }
    }
    if plans.is_empty() {
        if let Some(asked) = &entry.release_asked {
            plans.push(asked.run_id.clone());
        }
    }
    plans
}

impl Daemon {
    /// `KnowledgeRelease`: every entry is checked first, so a refusal
    /// changes none. Returns the seqs and one line per entry.
    pub(crate) fn release_knowledge(
        &mut self,
        entry_ids: Vec<KnowledgeId>,
        reason: String,
        retire: bool,
        by: Option<AgentId>,
    ) -> Result<(Vec<u64>, Vec<String>), DaemonError> {
        let reject = DaemonError::Rejected;
        let reason = reason.trim().to_string();
        if reason.is_empty() {
            return Err(reject(
                "a release needs --reason: why other plans need it (or why it goes)".into(),
            ));
        }
        if reason.chars().count() > REASON_MAX {
            return Err(reject(format!(
                "the reason is longer than {REASON_MAX} characters"
            )));
        }
        refuse_secrets(&[&reason])?;
        if entry_ids.is_empty() {
            return Err(reject("name the entries to release (kn-...)".into()));
        }
        let snapshot = self.journal.lean_snapshot()?;
        let (author, source) = author_for(&snapshot, by.as_ref(), None);
        if matches!(author.role, KnowledgeRole::Worker | KnowledgeRole::Agent) {
            return Err(reject(
                "only the user, a role of the workspace or the orchestrator of the plan (or a plan above it) releases a plan's knowledge".into(),
            ));
        }
        let role = author_role(&snapshot, &author);
        let now = Self::now_millis().to_string();
        let mut entries: Vec<KnowledgeEntry> = Vec::new();
        let mut lines = Vec::new();
        for id in &entry_ids {
            let entry = snapshot
                .knowledge
                .iter()
                .find(|entry| entry.id == *id)
                .ok_or_else(|| reject(format!("unknown knowledge entry {}", id.0)))?;
            let plans = entry_plans(entry);
            let Some(plan) = plans.first().cloned() else {
                return Err(reject(format!(
                    "{} is workspace-wide already: nothing to release",
                    id.0
                )));
            };
            // Retired undecided after its plan closed: a release brings
            // it back; anything else retired stays retired.
            if entry.status == KnowledgeStatus::Retired && (retire || entry.release_asked.is_none())
            {
                return Err(reject(format!("{} is retired", id.0)));
            }
            for run_id in &plans {
                if let Some(state) = plan_open_state(&snapshot, run_id) {
                    return Err(reject(format!(
                        "{} belongs to plan {} and that {state}: a plan's knowledge is released once the plan is closed (every stage done, archived or landed)",
                        id.0, run_id.0
                    )));
                }
            }
            match author.role {
                KnowledgeRole::Role => {
                    let role = role.ok_or_else(|| reject("role without a workspace".into()))?;
                    if role.workspace_id != entry.workspace_id {
                        return Err(reject(format!(
                            "{} is knowledge of another workspace than {}",
                            id.0, role.id
                        )));
                    }
                }
                KnowledgeRole::Orchestrator => {
                    let own = source
                        .run_id
                        .as_ref()
                        .ok_or_else(|| reject("orchestrator without a plan".into()))?;
                    let owns = plans.iter().all(|run_id| {
                        find_run(&snapshot.runs, run_id)
                            .is_some_and(|plan| in_family(&snapshot.runs, plan, own))
                    });
                    if !owns {
                        return Err(reject(format!(
                            "{} belongs to plan {}: its orchestrator, the orchestrator of a plan above it, a role of the workspace or the user releases it",
                            id.0, plan.0
                        )));
                    }
                }
                _ => {}
            }
            let who = author.label();
            let title = find_run(&snapshot.runs, &plan)
                .map(|run| format!("\"{}\" ({})", run.title, run.id.0))
                .unwrap_or_else(|| plan.0.clone());
            let written = if retire {
                lines.push(format!("{} retired (plan {title} closed)", id.0));
                match entry.landed_version.as_deref() {
                    // As the close would: the version it replaced comes back.
                    Some(previous) if entry.status == KnowledgeStatus::Active => KnowledgeEntry {
                        version: entry.version + 1,
                        updated_at: now.clone(),
                        origin: None,
                        landed_version: None,
                        ..previous.clone()
                    },
                    _ => KnowledgeEntry {
                        status: KnowledgeStatus::Retired,
                        version: entry.version + 1,
                        updated_at: now.clone(),
                        retired_reason: Some(format!(
                            "retired by {who} after plan {title} closed without landing it: {reason}"
                        )),
                        origin: None,
                        landed_version: None,
                        needs_review: None,
                        release_asked: None,
                        ..entry.clone()
                    },
                }
            } else {
                let was = match (&entry.scope, knowledge_pending_landing(entry)) {
                    (Some(_), _) => "scoped to",
                    (None, true) => "pending landing on",
                    (None, false) => "retired after",
                };
                lines.push(format!(
                    "{} released workspace-wide (was {was} plan {title})",
                    id.0
                ));
                KnowledgeEntry {
                    status: KnowledgeStatus::Active,
                    version: entry.version + 1,
                    updated_at: now.clone(),
                    scope: None,
                    origin: None,
                    landed_version: None,
                    retired_reason: None,
                    release_asked: None,
                    released: Some(KnowledgeReleased {
                        by: author.clone(),
                        at: now.clone(),
                        reason: reason.clone(),
                        run_id: plan.clone(),
                    }),
                    ..entry.clone()
                }
            };
            entries.push(written);
        }
        let mut seqs = Vec::new();
        for entry in &entries {
            seqs.push(self.journal.append(&Event::KnowledgeEntryWritten {
                entry: Box::new(entry.clone()),
            })?);
        }
        let mut workspaces: Vec<String> = entries
            .iter()
            .map(|entry| entry.workspace_id.clone())
            .collect();
        workspaces.sort();
        workspaces.dedup();
        for workspace_id in workspaces {
            let changed: Vec<KnowledgeEntry> = entries
                .iter()
                .filter(|entry| entry.workspace_id == workspace_id)
                .cloned()
                .collect();
            seqs.extend(self.knowledge_size_attention(&workspace_id)?);
            self.notify_knowledge_updated(&workspace_id, &changed);
        }
        Ok((seqs, lines))
    }
}
