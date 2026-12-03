//! Relevance order of workspace knowledge in a brief
//! (docs/subplans-and-workspace-knowledge.md, Knowledge injection): which
//! entries compete first for the bodies budget. Deterministic: plain text
//! matching on the stage, the plan notes and the entries, no LLM, no
//! network.
//!
//! Tiers, highest first ([`KnowledgeTier`]): pinned by the user; referenced
//! (its id in the stage title or spec or the plan notes); linked (a
//! declared path, anchor or repo matches the stage, or, without repos, its
//! title names the stage's repo and so does the stage: [`title_repos`]); similar (word overlap
//! with the stage, [`SIMILAR_MIN_SCORE`]); then the rest. Within a tier:
//! fresh before needs review; linked ones by [`Link`] strength; linked and
//! similar ones by score; then the section order of the stage kind
//! ([`section_order`]), then newest verification. Stale entries go after
//! every other entry except pinned ones. [`Rank::reason`] says why, for
//! `knowledge preview`.

use crate::knowledge::Freshness;
use sambl_wire::*;
use std::collections::{BTreeMap, BTreeSet};

/// What a knowledge block is ranked for.
#[derive(Debug, Clone, Default)]
pub(crate) struct Focus {
    /// The stage kind: the section order of the last tier. `None`
    /// (orchestrators, ad-hoc agents) orders like an implementor.
    pub kind: Option<StageKind>,
    /// The stage title and spec: references, links and similarity.
    pub stage: String,
    /// The plan's notes and its parent plan's: references only.
    pub notes: String,
    /// The repos of a multi-repo workspace (`Run::workspace_repos`): an
    /// entry without repos whose title names one counts as linked to it
    /// ([`title_repos`]).
    pub workspace_repos: Vec<String>,
}

impl Focus {
    /// A worker of `stage` in `run`, a plan with `notes` (see
    /// [`plan_notes_text`]).
    pub(crate) fn stage(run: &Run, stage: &Stage, notes: String) -> Self {
        Focus {
            kind: Some(stage.kind),
            stage: format!("{}\n{}", stage.title, stage.spec),
            notes,
            workspace_repos: run.workspace_repos.clone().unwrap_or_default(),
        }
    }

    /// An orchestrator or ad-hoc agent of a plan with `notes`: pins,
    /// references in the notes and the implementor order.
    pub(crate) fn plan(notes: String) -> Self {
        Focus {
            kind: None,
            stage: String::new(),
            notes,
            workspace_repos: Vec::new(),
        }
    }
}

/// `run`'s notes and its parent plan's, raw (references are looked up in
/// them).
pub(crate) fn plan_notes_text(runs: &[Run], run: &Run) -> String {
    let parent = run
        .parent
        .as_ref()
        .and_then(|parent| crate::family::find_run(runs, parent))
        .map(|parent| parent.notes.as_str())
        .unwrap_or_default();
    format!("{}\n{parent}", run.notes)
}

/// The sections of the last tier, in order, for a stage of `kind`: a
/// verify or browser-test stage needs to run and look at the app first;
/// every other stage needs a working environment and its tests first.
/// Sections not named follow in [`KnowledgeSection::ORDER`].
pub(crate) fn section_order(kind: Option<StageKind>) -> Vec<KnowledgeSection> {
    let first: &[KnowledgeSection] = match kind {
        Some(StageKind::Verify | StageKind::BrowserTest) => &[
            KnowledgeSection::Run,
            KnowledgeSection::Screenshots,
            KnowledgeSection::Environment,
            KnowledgeSection::Test,
        ],
        _ => &[
            KnowledgeSection::Environment,
            KnowledgeSection::Setup,
            KnowledgeSection::Test,
            KnowledgeSection::Run,
        ],
    };
    let mut order = first.to_vec();
    order.extend(
        KnowledgeSection::ORDER
            .iter()
            .filter(|section| !first.contains(section)),
    );
    order
}

/// An entry is similar to a stage at this score or more. The score
/// ([`similarity`]) is the cosine of two word vectors: the entry's words
/// (title and body) and the stage's (title and spec), each word weighted
/// by its rarity among the applicable entries, `ln(1 + entries / entries
/// with the word)`, the entry's title words doubled. Stage words no entry
/// has are left out (they cannot match). Measured on the booking
/// workspace (40 entries): a short spec's best matches score 0.10 to 0.35,
/// the bulk of unrelated entries 0.04 to 0.08.
pub(crate) const SIMILAR_MIN_SCORE: f64 = 0.10;

/// Words of 3+ characters that say nothing about a topic.
const STOPWORDS: &[&str] = &[
    "all", "also", "and", "any", "are", "but", "can", "does", "each", "for", "from", "has", "have",
    "how", "its", "not", "now", "one", "only", "our", "out", "per", "should", "such", "than",
    "that", "the", "their", "them", "then", "there", "these", "they", "this", "those", "use",
    "used", "uses", "using", "via", "was", "were", "what", "when", "where", "which", "while",
    "who", "why", "will", "with", "without", "you", "your",
];

/// The lowercased words of 3+ characters of `text`, without stopwords and
/// numbers, simple plurals folded ([`singular`]). Words split on
/// everything but letters and digits, so `acme-booking` is `acme` and
/// `booking`.
pub(crate) fn words(text: &str) -> BTreeSet<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .map(str::to_lowercase)
        .filter(|word| word.chars().count() >= 3)
        .filter(|word| !word.chars().all(|c| c.is_ascii_digit()))
        .filter(|word| !STOPWORDS.contains(&word.as_str()))
        .map(singular)
        .filter(|word| !STOPWORDS.contains(&word.as_str()))
        .collect()
}

/// A simple English plural folded to its singular, a fixed rule (no
/// dictionary): `entries` is `entry`, `tests` is `test`, `specs` is
/// `spec`. Words under 4 letters and words ending in `ss` (`class`) or
/// `us`/`is` (`status`, `analysis`) are kept. Both sides of a comparison
/// are folded the same way, so a wrong singular (`series` → `sery`) still
/// matches itself.
pub(crate) fn singular(word: String) -> String {
    let letters = word.chars().count();
    if letters < 4
        || !word.ends_with('s')
        || ["ss", "us", "is"].iter().any(|end| word.ends_with(end))
    {
        return word;
    }
    if letters >= 5 && word.ends_with("ies") {
        return format!("{}y", &word[..word.len() - 3]);
    }
    word[..word.len() - 1].to_string()
}

fn is_token_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// `needle` occurs in `haystack` (both lowercased by the caller) as a whole:
/// not preceded or followed by a letter, digit, `_` or `-`.
fn contains_whole(haystack: &str, needle: &str) -> bool {
    !needle.is_empty()
        && haystack.match_indices(needle).any(|(at, _)| {
            let before = haystack[..at].chars().next_back();
            let after = haystack[at + needle.len()..].chars().next();
            before.is_none_or(|c| !is_token_char(c)) && after.is_none_or(|c| !is_token_char(c))
        })
}

/// A workspace-relative path as compared: forward slashes, no leading
/// `./` or trailing `/`, lowercased (Windows paths ignore case).
fn normalized_path(path: &str) -> String {
    let path = path.trim().replace('\\', "/").to_lowercase();
    let path = path.trim_start_matches("./");
    path.trim_end_matches('/').to_string()
}

/// The files and directories `text` names: words with a `/` (a relative
/// path; `\` counts too), or a file name with an extension of 2 to 5
/// characters (`karma.conf.js`; not `e.g.`). Bare words are never paths:
/// `packages` or `src` would link half the workspace.
pub(crate) fn named_paths(text: &str) -> BTreeSet<String> {
    text.split(|c: char| {
        c.is_whitespace()
            || matches!(
                c,
                '`' | '\'' | '"' | '(' | ')' | '[' | ']' | '<' | '>' | ',' | ';' | '|' | '*'
            )
    })
    .map(|word| word.trim_end_matches(['.', ':', '!', '?']))
    .filter(|word| !word.contains("://"))
    .filter(|word| {
        word.contains(['/', '\\'])
            || word.rsplit_once('.').is_some_and(|(stem, ext)| {
                !stem.is_empty()
                    && (2..=5).contains(&ext.len())
                    && ext.chars().all(|c| c.is_ascii_alphanumeric())
                    && ext.chars().any(|c| c.is_ascii_alphabetic())
            })
    })
    .map(normalized_path)
    .filter(|word| !word.is_empty())
    .collect()
}

/// `path` (an entry's) is equal to or under one of `named`; a bare file
/// name matches the path's last segment.
fn path_named(path: &str, named: &BTreeSet<String>) -> bool {
    let path = normalized_path(path);
    let file = path.rsplit('/').next().unwrap_or_default();
    named.iter().any(|name| {
        path == *name
            || path.starts_with(&format!("{name}/"))
            || (!name.contains('/') && file == name)
    })
}

/// Word rarity among the entries a block draws from, for [`similarity`].
pub(crate) struct Rarity {
    entries: usize,
    counts: BTreeMap<String, usize>,
}

impl Rarity {
    pub(crate) fn of(entries: &[&KnowledgeEntry]) -> Self {
        let mut counts = BTreeMap::new();
        for entry in entries {
            for word in entry_words(entry) {
                *counts.entry(word).or_insert(0) += 1;
            }
        }
        Rarity {
            entries: entries.len(),
            counts,
        }
    }

    fn weight(&self, word: &str) -> f64 {
        let with = self.counts.get(word).copied().unwrap_or(0).max(1);
        (1.0 + self.entries.max(1) as f64 / with as f64).ln()
    }
}

fn entry_words(entry: &KnowledgeEntry) -> BTreeSet<String> {
    let mut words = words(&entry.title);
    words.extend(self::words(&entry.body));
    words
}

/// How much an entry is about the stage, and why.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Similarity {
    /// From 0 to 1: see [`SIMILAR_MIN_SCORE`].
    pub score: f64,
    /// The entry's words the stage has too.
    pub shared: usize,
    /// The shared words adding most to the score, at most
    /// [`SIMILAR_TOP_WORDS`], highest first.
    pub top: Vec<String>,
}

/// Matching words a preview shows per similar entry.
pub(crate) const SIMILAR_TOP_WORDS: usize = 3;

/// How much `entry` is about the stage (`stage_words`): see
/// [`SIMILAR_MIN_SCORE`]. A cosine, so neither a long entry nor a long
/// spec matches everything.
pub(crate) fn similarity(
    entry: &KnowledgeEntry,
    stage_words: &BTreeSet<String>,
    rarity: &Rarity,
) -> Similarity {
    let title = words(&entry.title);
    let body = words(&entry.body);
    let entry_weight = |word: &str| {
        if title.contains(word) {
            2.0 * rarity.weight(word)
        } else {
            rarity.weight(word)
        }
    };
    let entry_words: BTreeSet<&String> = title.iter().chain(body.iter()).collect();
    let mut shared: Vec<(&String, f64)> = entry_words
        .iter()
        .filter(|word| stage_words.contains(**word))
        .map(|word| (*word, entry_weight(word) * rarity.weight(word)))
        .collect();
    let dot: f64 = shared.iter().map(|(_, part)| part).sum();
    let entry_norm: f64 = entry_words
        .iter()
        .map(|word| entry_weight(word).powi(2))
        .sum::<f64>()
        .sqrt();
    let stage_norm: f64 = stage_words
        .iter()
        .filter(|word| rarity.counts.contains_key(*word))
        .map(|word| rarity.weight(word).powi(2))
        .sum::<f64>()
        .sqrt();
    let score = if entry_norm == 0.0 || stage_norm == 0.0 {
        0.0
    } else {
        dot / (entry_norm * stage_norm)
    };
    shared.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
    Similarity {
        score,
        shared: shared.len(),
        top: shared
            .iter()
            .take(SIMILAR_TOP_WORDS)
            .map(|(word, _)| (*word).clone())
            .collect(),
    }
}

/// The repos of `workspace_repos` an entry without repos names in its
/// title: the repo's folder name (its last path segment) as a whole word,
/// case-insensitive (`acme-web CRLF files` names `acme-web`; `booking` does not
/// name `acme-booking`). Such an entry counts as linked to a stage of that
/// repo whose title or spec names the repo too, and `knowledge lint`
/// lists it as missing `--repos`.
pub(crate) fn title_repos<'a>(
    entry: &KnowledgeEntry,
    workspace_repos: &'a [String],
) -> Vec<&'a String> {
    if !entry.repos.is_empty() {
        return Vec::new();
    }
    let title = entry.title.to_lowercase();
    workspace_repos
        .iter()
        .filter(|repo| names_repo(&title, repo))
        .collect()
}

/// `lower` (lowercased text) names `repo` by its folder name (its last
/// path segment) as a whole word.
fn names_repo(lower: &str, repo: &str) -> bool {
    let folder = repo
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .to_lowercase();
    folder != "." && contains_whole(lower, &folder)
}

/// Why an entry is in its tier ([`Rank::why`]).
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Why {
    Pinned,
    /// Its id is in the stage title or spec (`false`: only in the plan
    /// notes).
    Referenced {
        in_stage: bool,
    },
    /// The first link that matched, strongest first.
    Linked(Link),
    /// Similar or not, the similarity (tier `similar` or `order`).
    Words,
}

/// How an entry is linked to a stage, strongest first: the order within
/// the linked tier.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Link {
    /// One of its paths is named by the stage.
    Path(String),
    /// One of its anchors (`cli`, `setting`, `command`) is in the stage:
    /// kind and anchor.
    Anchor(&'static str, String),
    /// One of its declared repos is the stage's.
    Repo(String),
    /// It has no repos and its title names the stage's repo
    /// ([`title_repos`]).
    TitleRepo(String),
}

impl Link {
    fn describe(&self) -> String {
        match self {
            Link::Path(path) => format!("path {path}"),
            Link::Anchor(kind, anchor) => format!("{kind} {anchor}"),
            Link::Repo(repo) => format!("repo {repo}"),
            Link::TitleRepo(repo) => format!("title names repo {repo}"),
        }
    }
}

/// One entry's place in the fill order.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Rank {
    pub tier: KnowledgeTier,
    /// The similarity score (also below the threshold; 0 without a stage).
    pub score: f64,
    pub similarity: Similarity,
    pub why: Why,
}

impl Rank {
    /// The order within the linked tier: paths and anchors, then declared
    /// repos, then repos named in the title ([`Link`]); 0 outside it.
    fn link_strength(&self) -> u8 {
        match &self.why {
            Why::Linked(Link::Path(_) | Link::Anchor(..)) => 1,
            Why::Linked(Link::Repo(_)) => 2,
            Why::Linked(Link::TitleRepo(_)) => 3,
            _ => 0,
        }
    }

    /// The preview's reason text: `pinned by the user`, `its id is in the
    /// stage`, `path acme-booking/karma.conf.js`, `score 0.21: karma,
    /// headless, test`.
    pub(crate) fn reason(&self) -> String {
        match &self.why {
            Why::Pinned => "pinned by the user".into(),
            Why::Referenced { in_stage: true } => "its id is in the stage".into(),
            Why::Referenced { in_stage: false } => "its id is in the plan notes".into(),
            Why::Linked(link) => link.describe(),
            Why::Words if self.similarity.top.is_empty() => String::new(),
            Why::Words => format!(
                "score {:.2}: {}",
                self.score,
                self.similarity.top.join(", ")
            ),
        }
    }
}

/// Ranks entries for one [`Focus`]: built once per block.
pub(crate) struct Ranker<'a> {
    focus: &'a Focus,
    references: String,
    stage_lower: String,
    named: BTreeSet<String>,
    stage_words: BTreeSet<String>,
    rarity: Rarity,
    /// The stage's repos in a multi-repo workspace.
    repos: Option<&'a [String]>,
}

impl<'a> Ranker<'a> {
    /// A ranker for `focus` over `entries` (the applicable ones: word
    /// rarity is counted among them).
    pub(crate) fn new(
        focus: &'a Focus,
        entries: &[&KnowledgeEntry],
        repos: Option<&'a [String]>,
    ) -> Self {
        Ranker {
            focus,
            references: format!("{}\n{}", focus.stage, focus.notes).to_lowercase(),
            stage_lower: focus.stage.to_lowercase(),
            named: named_paths(&focus.stage),
            stage_words: words(&focus.stage),
            rarity: Rarity::of(entries),
            repos,
        }
    }

    fn referenced(&self, entry: &KnowledgeEntry) -> Option<Why> {
        let id = entry.id.0.to_lowercase();
        contains_whole(&self.references, &id).then(|| Why::Referenced {
            in_stage: contains_whole(&self.stage_lower, &id),
        })
    }

    fn linked(&self, entry: &KnowledgeEntry) -> Option<Why> {
        if let Some(path) = entry
            .paths
            .iter()
            .find(|path| path_named(path, &self.named))
        {
            return Some(Why::Linked(Link::Path(path.clone())));
        }
        if let Some((kind, anchor)) = entry.anchors.all().into_iter().find(|(_, anchor)| {
            let anchor = anchor.trim().to_lowercase();
            anchor.chars().count() >= 3 && contains_whole(&self.stage_lower, &anchor)
        }) {
            return Some(Why::Linked(Link::Anchor(kind, anchor.to_string())));
        }
        let repos = self.repos?;
        if let Some(repo) = entry.repos.iter().find(|repo| repos.contains(repo)) {
            return Some(Why::Linked(Link::Repo(repo.clone())));
        }
        // Only for a stage that names the repo itself: in the repo most
        // entries are about anyway, a title naming it says little (a
        // calendar check is not about its repo's Karma entries).
        title_repos(entry, &self.focus.workspace_repos)
            .into_iter()
            .find(|repo| repos.contains(repo) && names_repo(&self.stage_lower, repo))
            .map(|repo| Why::Linked(Link::TitleRepo(repo.clone())))
    }

    pub(crate) fn rank(&self, entry: &KnowledgeEntry) -> Rank {
        let similarity = if self.stage_words.is_empty() {
            Similarity::default()
        } else {
            similarity(entry, &self.stage_words, &self.rarity)
        };
        let (tier, why) = if entry.pinned {
            (KnowledgeTier::Pinned, Why::Pinned)
        } else if let Some(why) = self.referenced(entry) {
            (KnowledgeTier::Referenced, why)
        } else if let Some(why) = self.linked(entry) {
            (KnowledgeTier::Linked, why)
        } else if similarity.score >= SIMILAR_MIN_SCORE {
            (KnowledgeTier::Similar, Why::Words)
        } else {
            (KnowledgeTier::Order, Why::Words)
        };
        Rank {
            tier,
            score: similarity.score,
            similarity,
            why,
        }
    }

    /// Sorts `candidates` into fill order (see the module docs).
    pub(crate) fn sort(&self, candidates: &mut [(&KnowledgeEntry, Freshness, Rank)]) {
        let order = section_order(self.focus.kind);
        let section_rank = |section: KnowledgeSection| {
            order
                .iter()
                .position(|candidate| *candidate == section)
                .unwrap_or(usize::MAX)
        };
        let verified = |entry: &KnowledgeEntry| entry.verified_at.parse::<u64>().unwrap_or(0);
        let stale_last = |freshness: &Freshness, rank: &Rank| {
            matches!(freshness, Freshness::Stale(_)) && rank.tier != KnowledgeTier::Pinned
        };
        candidates.sort_by(|(a, fa, ra), (b, fb, rb)| {
            stale_last(fa, ra)
                .cmp(&stale_last(fb, rb))
                .then(ra.tier.cmp(&rb.tier))
                .then(fa.rank().cmp(&fb.rank()))
                .then(ra.link_strength().cmp(&rb.link_strength()))
                .then(
                    if matches!(ra.tier, KnowledgeTier::Linked | KnowledgeTier::Similar) {
                        rb.score.total_cmp(&ra.score)
                    } else {
                        std::cmp::Ordering::Equal
                    },
                )
                .then(section_rank(a.section).cmp(&section_rank(b.section)))
                .then(verified(b).cmp(&verified(a)))
                .then(a.id.0.cmp(&b.id.0))
        });
    }
}
