//! Knowledge changes for live agents, as one digest
//! (docs/subplans-and-workspace-knowledge.md, "Live sessions").
//!
//! A knowledge change is never typed into a pane as a turn of its own:
//! accepting twenty proposals typed twenty user turns into every
//! orchestrator, each one answered, raising a waiting item and pushing the
//! user's conversation out of view. Instead the daemon keeps, per live
//! orchestrator and session agent, the entries changed since the agent last
//! saw them (one per entry however often it changes), and hands them over as
//! one line ([`digest_line`]), taken once by whichever comes first:
//! - Claude Code's UserPromptSubmit hook (`sambl agent digest`,
//!   `AgentDigest`): the line reaches the model as context of the prompt.
//! - The agent's next `sambl` command: the CLI sends its agent id
//!   (`sambl_wire::AGENT_HEADER`) and prints the notice the daemon answers
//!   with (`sambl_wire::NOTICE_HEADER`).
//! - For an omp pane, the next text the daemon types into it for another
//!   reason starts with it (`Daemon::submit`).
//!
//! In memory only: lost with a restart, when agents read knowledge afresh
//! at their start anyway.

use sambl_wire::{AgentId, KnowledgeEntry, KnowledgeStatus};
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Entries named in a digest; the rest are counted ("and N more").
const SHOWN: usize = 8;

/// Characters of a title shown in a digest.
const TITLE_CHARS: usize = 80;

/// The marker a digest starts with (the orchestrator prompt names it).
pub(crate) const DIGEST_MARK: &str = "[Sambl knowledge]";

/// One changed entry: its id, title, whether it was retired and who
/// released it workspace-wide by this change, if someone did.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Changed {
    id: String,
    title: String,
    retired: bool,
    released_by: Option<String>,
}

/// Agents with a pending digest, across the daemons of this process (one,
/// but for tests): while none has one, an agent's CLI command is answered
/// without looking under the daemon lock ([`any_pending`]).
static PENDING: AtomicUsize = AtomicUsize::new(0);

/// Whether some agent may have a pending digest.
pub(crate) fn any_pending() -> bool {
    PENDING.load(Ordering::Relaxed) > 0
}

/// Pending digests by agent id.
#[derive(Debug, Default)]
pub(crate) struct KnowledgeDigests {
    by_agent: HashMap<String, Vec<Changed>>,
}

impl KnowledgeDigests {
    /// `entries` changed for `agent`: an entry already pending is updated
    /// in place (its latest title and status), so it is named once.
    pub(crate) fn note(&mut self, agent: &AgentId, entries: &[&KnowledgeEntry]) {
        if entries.is_empty() {
            return;
        }
        if !self.by_agent.contains_key(&agent.0) {
            PENDING.fetch_add(1, Ordering::Relaxed);
        }
        let pending = self.by_agent.entry(agent.0.clone()).or_default();
        for entry in entries {
            let changed = Changed {
                id: entry.id.0.clone(),
                title: entry.title.clone(),
                retired: entry.status == KnowledgeStatus::Retired,
                released_by: entry
                    .released
                    .as_ref()
                    .filter(|released| released.at == entry.updated_at)
                    .map(|released| released.by.label()),
            };
            match pending.iter_mut().find(|known| known.id == changed.id) {
                Some(known) => *known = changed,
                None => pending.push(changed),
            }
        }
    }

    /// `agent`'s pending digest, left pending.
    pub(crate) fn line(&self, agent: &AgentId) -> Option<String> {
        self.by_agent
            .get(&agent.0)
            .filter(|changed| !changed.is_empty())
            .map(|changed| digest_line(changed))
    }

    /// `agent`'s pending digest, marked seen.
    pub(crate) fn take(&mut self, agent: &AgentId) -> Option<String> {
        let line = self.line(agent);
        if self.by_agent.remove(&agent.0).is_some() {
            PENDING.fetch_sub(1, Ordering::Relaxed);
        }
        line
    }

    /// Keep only the digests of agents `live` says still run.
    pub(crate) fn retain(&mut self, live: impl Fn(&AgentId) -> bool) {
        let before = self.by_agent.len();
        self.by_agent
            .retain(|agent, _| live(&AgentId(agent.clone())));
        PENDING.fetch_sub(before - self.by_agent.len(), Ordering::Relaxed);
    }
}

impl Drop for KnowledgeDigests {
    fn drop(&mut self) {
        PENDING.fetch_sub(self.by_agent.len(), Ordering::Relaxed);
    }
}

/// One line: how many entries changed, the first [`SHOWN`] by id and
/// title, the command that shows them, and that it needs no reply.
fn digest_line(changed: &[Changed]) -> String {
    let named: Vec<String> = changed
        .iter()
        .take(SHOWN)
        .map(|entry| {
            let mut title: String = entry
                .title
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .take(TITLE_CHARS)
                .collect();
            if entry.title.chars().count() > TITLE_CHARS {
                title.push('…');
            }
            let marks = match (&entry.released_by, entry.retired) {
                (_, true) => " (retired)".to_string(),
                (Some(by), false) => format!(" (released workspace-wide by {by})"),
                (None, false) => String::new(),
            };
            format!("[{}] {}{marks}", entry.id, title.trim())
        })
        .collect();
    let more = match changed.len().saturating_sub(SHOWN) {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let count = match changed.len() {
        1 => "1 workspace knowledge entry".to_string(),
        n => format!("{n} workspace knowledge entries"),
    };
    format!(
        "{DIGEST_MARK} {count} changed: {}{more}. Read them with sambl workspace knowledge show <kn-id>... when they matter to your work. Context only: no reply needed.",
        named.join(", ")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_wire::*;

    fn entry(id: &str, title: &str, status: KnowledgeStatus) -> KnowledgeEntry {
        KnowledgeEntry {
            pinned: false,
            id: KnowledgeId(id.into()),
            workspace_id: "root:c:/w".into(),
            section: KnowledgeSection::Test,
            title: title.into(),
            body: "body".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            status,
            version: 1,
            author: KnowledgeAuthor::user(),
            accepted_by: None,
            source: KnowledgeSource::default(),
            created_at: "0".into(),
            updated_at: "0".into(),
            verified_at: "0".into(),
            stale: None,
            test_commands: None,
            anchors: KnowledgeAnchors::default(),
            origin: None,
            landed_version: None,
            needs_review: None,
            retired_reason: None,
            verified_evidence: None,
            scope: None,
            verified_by: None,
            released: None,
            release_asked: None,
        }
    }

    #[test]
    fn a_digest_names_each_entry_once_and_is_taken_once() {
        let agent = AgentId("agent-1".into());
        let mut digests = KnowledgeDigests::default();
        assert_eq!(digests.line(&agent), None);
        let first = entry("kn-1", "Start the app", KnowledgeStatus::Active);
        let second = entry("kn-2", "Old\nrecipe", KnowledgeStatus::Active);
        digests.note(&agent, &[&first]);
        digests.note(&agent, &[&second]);
        // Changed again: still named once, as it is now.
        let retired = entry("kn-2", "Old recipe", KnowledgeStatus::Retired);
        digests.note(&agent, &[&retired]);
        let line = digests.take(&agent).unwrap();
        assert_eq!(
            line,
            "[Sambl knowledge] 2 workspace knowledge entries changed: [kn-1] Start the app, [kn-2] Old recipe (retired). Read them with sambl workspace knowledge show <kn-id>... when they matter to your work. Context only: no reply needed."
        );
        assert!(!line.contains('\n'));
        assert_eq!(digests.take(&agent), None);
        // Another agent's digest is its own.
        digests.note(&agent, &[&first]);
        assert_eq!(digests.take(&AgentId("agent-2".into())), None);
        assert!(digests
            .take(&agent)
            .unwrap()
            .contains("1 workspace knowledge entry changed: [kn-1]"));
    }

    #[test]
    fn a_long_digest_names_eight_and_counts_the_rest() {
        let agent = AgentId("agent-1".into());
        let mut digests = KnowledgeDigests::default();
        let entries: Vec<KnowledgeEntry> = (1..=20)
            .map(|n| {
                entry(
                    &format!("kn-{n}"),
                    &format!("Entry {n}"),
                    KnowledgeStatus::Active,
                )
            })
            .collect();
        for entry in &entries {
            digests.note(&agent, &[entry]);
        }
        let line = digests.line(&agent).unwrap();
        assert!(
            line.starts_with(
                "[Sambl knowledge] 20 workspace knowledge entries changed: [kn-1] Entry 1, "
            ),
            "{line}"
        );
        assert!(line.contains("[kn-8] Entry 8 and 12 more."), "{line}");
        assert!(!line.contains("kn-9]"), "{line}");
        assert!(line.contains("sambl workspace knowledge show"), "{line}");
        assert!(line.ends_with("no reply needed."), "{line}");
        // Long titles are cut.
        let long = entry("kn-99", &"x".repeat(200), KnowledgeStatus::Active);
        let mut one = KnowledgeDigests::default();
        one.note(&agent, &[&long]);
        assert!(one
            .line(&agent)
            .unwrap()
            .contains(&format!("{}…", "x".repeat(80))));
        // Ended agents' digests go.
        digests.retain(|_| false);
        assert_eq!(digests.line(&agent), None);
    }
}
