//! `KnowledgeSearch` (`sambl workspace knowledge search <words>...`): the
//! active entries a caller sees that share words with the query in title,
//! body or paths, best first. A cut knowledge index points here for the
//! entries it does not list. Scores with the word weighting of the similar
//! tier ([`crate::knowledge_rank::similarity`]), the query standing in for
//! the stage; the tier itself is untouched. Read-only, and run off the
//! daemon lock from the HTTP thread (a read connection of the journal).

use crate::family::find_run;
use crate::knowledge_rank::{similarity, words, Rarity};
use crate::DaemonError;
use sambl_journal::Journal;
use sambl_wire::*;

/// Hits a search returns when the caller gives no limit.
pub(crate) const SEARCH_DEFAULT_LIMIT: usize = 10;

/// Longest first body line a hit carries, in characters.
const FIRST_LINE_MAX: usize = 160;

/// What to search for: `Command::KnowledgeSearch`'s fields.
pub(crate) struct SearchQuery<'a> {
    pub workspace_id: &'a str,
    pub words: &'a [String],
    pub section: Option<KnowledgeSection>,
    pub limit: Option<usize>,
    pub run_id: Option<&'a RunId>,
}

impl<'a> SearchQuery<'a> {
    /// The query of `command`, when it is a `KnowledgeSearch`.
    pub(crate) fn of(command: &'a Command) -> Option<Self> {
        match command {
            Command::KnowledgeSearch {
                workspace_id,
                words,
                section,
                limit,
                run_id,
            } => Some(SearchQuery {
                workspace_id,
                words,
                section: *section,
                limit: *limit,
                run_id: run_id.as_ref(),
            }),
            _ => None,
        }
    }
}

/// The versions of a workspace's `entries` a caller sees, as `show` lists
/// them: with a plan, what its briefs get
/// ([`crate::knowledge_sync::versions_for`]: its own and its ancestors'
/// scoped entries, entries pending landing on its family); without one
/// (the user, a role), workspace-wide entries only, an entry pending
/// landing as the version it replaced.
fn visible(
    runs: &[Run],
    run_id: Option<&RunId>,
    entries: &[KnowledgeEntry],
) -> Result<Vec<KnowledgeEntry>, DaemonError> {
    match run_id {
        Some(run_id) => {
            let run = find_run(runs, run_id)
                .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", run_id.0)))?;
            Ok(crate::knowledge_sync::versions_for(runs, run, entries))
        }
        None => Ok(entries
            .iter()
            .filter_map(|entry| {
                if knowledge_pending_landing(entry) {
                    entry.landed_version.as_deref().cloned()
                } else {
                    Some(entry.clone())
                }
            })
            .filter(|entry| entry.scope.is_none())
            .collect()),
    }
}

/// [`search_entries`] over `journal`'s knowledge (`journal` may be a read
/// connection, off the daemon lock).
pub(crate) fn search(
    journal: &Journal,
    query: &SearchQuery,
) -> Result<serde_json::Value, DaemonError> {
    let entries: Vec<KnowledgeEntry> = journal
        .knowledge()?
        .into_iter()
        .filter(|entry| entry.workspace_id == query.workspace_id)
        .collect();
    let runs = if query.run_id.is_some() {
        journal.runs()?
    } else {
        Vec::new()
    };
    let seen = visible(&runs, query.run_id, &entries)?;
    search_entries(&seen, query)
}

/// The active entries of `entries` (of `query.section`, when given) that
/// share a word with the query, best first, at most `query.limit`:
/// `{hits: [{id, section, title, first_line, score}], matched}`.
pub(crate) fn search_entries(
    entries: &[KnowledgeEntry],
    query: &SearchQuery,
) -> Result<serde_json::Value, DaemonError> {
    let wanted = words(&query.words.join(" "));
    if wanted.is_empty() {
        return Err(DaemonError::Rejected(
            "knowledge search needs words of 3 or more letters (not only stopwords or numbers)"
                .into(),
        ));
    }
    // Paths count as body words; the entries' own text is untouched.
    let searched: Vec<KnowledgeEntry> = entries
        .iter()
        .filter(|entry| entry.status == KnowledgeStatus::Active)
        .filter(|entry| query.section.is_none_or(|section| entry.section == section))
        .map(|entry| KnowledgeEntry {
            body: format!("{}\n{}", entry.body, entry.paths.join("\n")),
            ..entry.clone()
        })
        .collect();
    let all: Vec<&KnowledgeEntry> = searched.iter().collect();
    let rarity = Rarity::of(&all);
    let mut scored: Vec<(&KnowledgeEntry, f64)> = searched
        .iter()
        .map(|entry| (entry, similarity(entry, &wanted, &rarity)))
        .filter(|(_, found)| found.shared > 0)
        .map(|(entry, found)| (entry, found.score))
        .collect();
    scored.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.id.0.cmp(&b.0.id.0)));
    let matched = scored.len();
    let hits: Vec<serde_json::Value> = scored
        .into_iter()
        .take(query.limit.unwrap_or(SEARCH_DEFAULT_LIMIT))
        .map(|(entry, score)| {
            let original = entries.iter().find(|e| e.id == entry.id).unwrap_or(entry);
            let first_line = original
                .body
                .lines()
                .map(str::trim)
                .find(|line| !line.is_empty())
                .unwrap_or_default();
            serde_json::json!({
                "id": entry.id,
                "section": entry.section,
                "title": entry.title,
                "first_line": crate::knowledge::shortened(first_line, FIRST_LINE_MAX),
                "score": (score * 1000.0).round() / 1000.0,
                "scope": entry.scope.as_ref().map(|scope| &scope.run_id),
                "pending_landing": knowledge_pending_landing(entry),
            })
        })
        .collect();
    Ok(serde_json::json!({ "hits": hits, "matched": matched }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, section: KnowledgeSection, title: &str, body: &str) -> KnowledgeEntry {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "workspace_id": "root:c:/w",
            "section": section,
            "title": title,
            "body": body,
            "status": "active",
            "version": 1,
            "author": KnowledgeAuthor::user(),
            "created_at": "0",
            "updated_at": "0",
            "verified_at": "0",
        }))
        .unwrap()
    }

    fn query<'a>(
        words: &'a [String],
        section: Option<KnowledgeSection>,
        limit: Option<usize>,
    ) -> SearchQuery<'a> {
        SearchQuery {
            workspace_id: "root:c:/w",
            words,
            section,
            limit,
            run_id: None,
        }
    }

    fn ids(found: &serde_json::Value) -> Vec<&str> {
        found["hits"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hit| hit["id"].as_str().unwrap())
            .collect()
    }

    fn words(text: &str) -> Vec<String> {
        text.split(' ').map(str::to_string).collect()
    }

    fn entries() -> Vec<KnowledgeEntry> {
        let mut path = entry("kn-4", KnowledgeSection::Run, "Start the api", "pnpm dev");
        path.paths = vec!["apps/acme-api/README.md".into()];
        let mut retired = entry(
            "kn-5",
            KnowledgeSection::Test,
            "Old cargo test",
            "cargo test",
        );
        retired.status = KnowledgeStatus::Retired;
        vec![
            entry(
                "kn-1",
                KnowledgeSection::Test,
                "Cargo test in a checkout",
                "Run cargo test -p web with -j 2.\nThen the rest.",
            ),
            entry(
                "kn-2",
                KnowledgeSection::Environment,
                "Swedish Windows",
                "Locale sv-SE breaks dates in tests.",
            ),
            entry("kn-3", KnowledgeSection::Git, "Rebase", "git pull --rebase"),
            path,
            retired,
        ]
    }

    #[test]
    fn search_finds_body_and_path_words_best_first() {
        let entries = entries();
        let found = search_entries(&entries, &query(&words("cargo test"), None, None)).unwrap();
        assert_eq!(ids(&found), vec!["kn-1", "kn-2"]);
        assert_eq!(found["matched"], 2);
        let hit = &found["hits"][0];
        assert_eq!(hit["section"], "test");
        assert_eq!(hit["title"], "Cargo test in a checkout");
        assert_eq!(hit["first_line"], "Run cargo test -p web with -j 2.");
        // A body word only; a path word.
        let found = search_entries(&entries, &query(&words("locale"), None, None)).unwrap();
        assert_eq!(ids(&found), vec!["kn-2"]);
        let found = search_entries(&entries, &query(&words("readme"), None, None)).unwrap();
        assert_eq!(ids(&found), vec!["kn-4"]);
        assert_eq!(found["hits"][0]["first_line"], "pnpm dev");
    }

    #[test]
    fn search_respects_section_and_limit_and_refuses_empty_words() {
        let entries = entries();
        let found = search_entries(
            &entries,
            &query(&words("tests"), Some(KnowledgeSection::Environment), None),
        )
        .unwrap();
        assert_eq!(ids(&found), vec!["kn-2"]);
        let found = search_entries(&entries, &query(&words("cargo test"), None, Some(1))).unwrap();
        assert_eq!(ids(&found), vec!["kn-1"]);
        assert_eq!(found["matched"], 2);
        let found = search_entries(&entries, &query(&words("nothing"), None, None)).unwrap();
        assert_eq!(found["matched"], 0);
        let refused = search_entries(&entries, &query(&words("the 42"), None, None)).unwrap_err();
        assert!(
            refused.to_string().contains("3 or more letters"),
            "{refused}"
        );
    }

    #[test]
    fn without_a_plan_search_sees_workspace_wide_versions_only() {
        let mut scoped = entry(
            "kn-6",
            KnowledgeSection::Other,
            "Mock cargo",
            "cargo run mock",
        );
        scoped.scope = Some(KnowledgeScope {
            run_id: RunId("run-1".into()),
            on_land: Default::default(),
        });
        let old = entry(
            "kn-7",
            KnowledgeSection::Other,
            "Cargo old way",
            "cargo build",
        );
        let mut pending = entry(
            "kn-7",
            KnowledgeSection::Other,
            "Cargo new way",
            "cargo xtask",
        );
        pending.version = 2;
        pending.origin = Some(KnowledgeOrigin {
            run_id: RunId("run-1".into()),
            repo: String::new(),
            commit: "abc".into(),
            landed_at: None,
        });
        pending.landed_version = Some(Box::new(old));
        let new_only = KnowledgeEntry {
            id: KnowledgeId("kn-8".into()),
            landed_version: None,
            ..pending.clone()
        };
        let seen = visible(&[], None, &[scoped, pending, new_only]).unwrap();
        let found = search_entries(&seen, &query(&words("cargo"), None, None)).unwrap();
        assert_eq!(ids(&found), vec!["kn-7"]);
        assert_eq!(found["hits"][0]["title"], "Cargo old way");
        assert_eq!(found["hits"][0]["pending_landing"], false);
    }
}
