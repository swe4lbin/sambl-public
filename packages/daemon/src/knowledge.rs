//! Workspace knowledge (docs/subplans-and-workspace-knowledge.md): per
//! workspace operational know-how (how to start the local stack, run tests,
//! take screenshots, known environment gaps), injected into every
//! orchestrator and worker session of the workspace.
//!
//! Agents propose (`KnowledgePropose`); the user or an orchestrator accepts
//! (`KnowledgeResolve`); only the user writes directly (`KnowledgeWrite`);
//! anyone verifies or flags an entry stale (`KnowledgeMark`). Everything is
//! validated and secret-scanned before it reaches the append-only journal.

use crate::family::find_run;
use crate::knowledge_rank::{plan_notes_text, section_order, Focus, Rank, Ranker};
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::path::Path;

/// What `KnowledgePropose` did: the new proposal, the entry auto-accept
/// wrote from it (if it did), and the journal seqs.
#[derive(Debug)]
pub(crate) struct ProposedKnowledge {
    pub proposal_id: KnowledgeProposalId,
    pub knowledge_id: Option<KnowledgeId>,
    pub seqs: Vec<u64>,
    /// Its possible duplicates with their word overlap in percent, most
    /// similar first (`KnowledgeProposal::possible_duplicates`).
    pub possible_duplicates: Vec<(KnowledgeId, u32)>,
    /// What to tell the proposer: duplicates, a long body
    /// ([`crate::knowledge_lint::propose_hints`]).
    pub hints: Vec<String>,
}

/// The bodies cap of a block for `audience`.
pub(crate) fn audience_cap(audience: Audience) -> usize {
    match audience {
        Audience::Orchestrator => KNOWLEDGE_ORCHESTRATOR_CAP,
        Audience::Worker => KNOWLEDGE_WORKER_CAP,
    }
}

/// Who a rendered knowledge block is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Audience {
    /// Every section.
    Orchestrator,
    /// Every section except `planning` and `test-commands` (a worker's
    /// brief has its testing section instead); workers and ad-hoc agents.
    Worker,
}

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

/// How current an entry is when rendered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Freshness {
    Fresh,
    /// Not verified for this many days: a soft label, sorted like fresh.
    Unverified(u64),
    /// Left unreviewed by the landing review of this plan (its title):
    /// labelled, sorted after fresh entries and before stale ones.
    NeedsReview(String),
    /// Flagged, or a path it depends on is missing: labelled, sorted last
    /// and dropped first by the cap.
    Stale(String),
}

impl Freshness {
    /// Fill order: fresh (and unverified) first, then needs review, then stale.
    pub(crate) fn rank(&self) -> u8 {
        match self {
            Freshness::Fresh | Freshness::Unverified(_) => 0,
            Freshness::NeedsReview(_) => 1,
            Freshness::Stale(_) => 2,
        }
    }
}

/// `entry`'s freshness under `root` at `now_ms`. Missing paths are checked
/// here, never journaled. An entry pending landing is not checked: its
/// paths are on its plan's branch, which `root` does not have yet.
pub(crate) fn freshness(entry: &KnowledgeEntry, root: &str, now_ms: u64) -> Freshness {
    if let Some(stale) = &entry.stale {
        return Freshness::Stale(format!("flagged: {}", stale.reason));
    }
    let pending_landing = entry
        .origin
        .as_ref()
        .is_some_and(|origin| origin.landed_at.is_none());
    if !root.trim().is_empty() && !pending_landing {
        if let Some(missing) = entry
            .paths
            .iter()
            .find(|path| !Path::new(root).join(path).exists())
        {
            return Freshness::Stale(format!("path {missing} missing"));
        }
    }
    if let Some(review) = &entry.needs_review {
        return Freshness::NeedsReview(review.plan_title.clone());
    }
    let verified = entry.verified_at.parse::<u64>().unwrap_or(0);
    let days = now_ms.saturating_sub(verified) / DAY_MS;
    if verified > 0 && days >= KNOWLEDGE_STALE_DAYS {
        Freshness::Unverified(days)
    } else {
        Freshness::Fresh
    }
}

/// `YYYY-MM-DD` (UTC) of an epoch-milliseconds string.
pub(crate) fn date_of(millis: &str) -> String {
    let days = (millis.parse::<u64>().unwrap_or(0) / DAY_MS) as i64;
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// One entry as a list item: `- [kn-3] Title: body (verified 2026-09-20)`;
/// a risky path reads `- [kn-4] `glob` needs level full or higher: reason`.
/// A plan-scoped entry, or one whose origin plan has not landed, says so
/// first.
fn entry_line(entry: &KnowledgeEntry, freshness: &Freshness) -> String {
    let line = freshness_line(entry, freshness);
    if let Some(scope) = &entry.scope {
        let id = format!("- [{}] ", entry.id.0);
        let rest = line.strip_prefix(&id).unwrap_or(&line);
        let ends = match scope.on_land {
            KnowledgeOnLand::Retire => "retired",
            KnowledgeOnLand::Review => "reviewed",
        };
        format!(
            "{id}PLAN {} (only that plan and its subplans see it; {ends} when it lands): {rest}",
            scope.run_id.0
        )
    } else if knowledge_pending_landing(entry) {
        let run = entry
            .origin
            .as_ref()
            .map(|origin| origin.run_id.0.as_str())
            .unwrap_or_default();
        let id = format!("- [{}] ", entry.id.0);
        let rest = line.strip_prefix(&id).unwrap_or(&line);
        format!("{id}PENDING LANDING (proposed on the branch of plan {run}; only that plan and its subplans see it until it lands): {rest}")
    } else {
        line
    }
}

fn freshness_line(entry: &KnowledgeEntry, freshness: &Freshness) -> String {
    let body = entry.body.trim().replace('\n', "\n  ");
    let title = match (&entry.risky, &entry.test_commands) {
        (Some(risky), _) => risky_title_line(entry, risky),
        (None, Some(commands)) => test_commands_title_line(entry, commands),
        (None, None) => entry.title.clone(),
    };
    let text = if body.is_empty() {
        title
    } else {
        format!("{title}: {body}")
    };
    match freshness {
        Freshness::Fresh => format!(
            "- [{}] {text} (verified {})",
            entry.id.0,
            date_of(&entry.verified_at)
        ),
        Freshness::Unverified(days) => format!(
            "- [{}] {text} (unverified for {days} days)",
            entry.id.0
        ),
        Freshness::NeedsReview(plan) => format!(
            "- [{id}] NEEDS REVIEW (since plan \"{plan}\" landed): {text} Check it still holds; then `sambl workspace knowledge verify {id}` or propose a fix.",
            id = entry.id.0
        ),
        Freshness::Stale(reason) => format!(
            "- [{id}] STALE ({reason}): {text} Verify before relying on it; then `sambl workspace knowledge verify {id}` or propose a fix.",
            id = entry.id.0
        ),
    }
}

/// What [`render_parts`] put where: the block and how it filled each budget.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Rendered {
    pub text: String,
    /// Entries whose body is in the block.
    pub full: usize,
    /// Entries listed only in the index.
    pub index_only: usize,
    /// Entries neither in full nor listed: a cut index, or a worker
    /// block's search line, only counts them.
    pub unlisted: usize,
    /// Characters of the bodies part (header included), at most the cap.
    pub body_chars: usize,
    /// Characters of the index part (with the newline before it), within
    /// `KNOWLEDGE_INDEX_CAP`; of a worker block, its search line.
    pub index_chars: usize,
    /// Every applicable entry in fill order, with its tier.
    pub entries: Vec<KnowledgePreviewEntry>,
}

/// The entries a block for `audience` draws from: active ones of the
/// audience's sections, filtered to `repos` (entries without repos always
/// apply), each with its freshness.
fn applicable<'a>(
    entries: &'a [KnowledgeEntry],
    audience: Audience,
    root: &str,
    repos: Option<&[String]>,
    now_ms: u64,
) -> Vec<(&'a KnowledgeEntry, Freshness)> {
    entries
        .iter()
        .filter(|entry| entry.status == KnowledgeStatus::Active)
        .filter(|entry| {
            audience == Audience::Orchestrator
                || !matches!(
                    entry.section,
                    KnowledgeSection::Planning | KnowledgeSection::TestCommands
                )
        })
        .filter(|entry| match repos {
            Some(repos) if !entry.repos.is_empty() => {
                entry.repos.iter().any(|repo| repos.contains(repo))
            }
            _ => true,
        })
        .map(|entry| (entry, freshness(entry, root, now_ms)))
        .collect()
}

/// `title`, at most `max` characters: longer ones end in `...`.
pub(crate) fn shortened(title: &str, max: usize) -> String {
    let title = title.trim();
    if chars(title) <= max {
        title.to_string()
    } else {
        let kept: String = title.chars().take(max.saturating_sub(3)).collect();
        format!("{}...", kept.trim_end())
    }
}

/// The title an index line shows: the entry's, or the first line of its
/// body for an entry saved without one.
fn index_title(entry: &KnowledgeEntry) -> &str {
    let title = entry.title.trim();
    if !title.is_empty() {
        return title;
    }
    entry
        .body
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("(no title)")
}

/// One index line: `- [kn-3] test: STALE: Karma test command`. The tags
/// match the bodies' labels; the title is shortened to `title_max`.
fn index_line(entry: &KnowledgeEntry, freshness: &Freshness, title_max: usize) -> String {
    let mut tags: Vec<String> = Vec::new();
    if let Some(scope) = &entry.scope {
        tags.push(format!("PLAN {}", scope.run_id.0));
    } else if knowledge_pending_landing(entry) {
        tags.push("PENDING LANDING".into());
    }
    match freshness {
        Freshness::NeedsReview(_) => tags.push("NEEDS REVIEW".into()),
        Freshness::Stale(_) => tags.push("STALE".into()),
        Freshness::Fresh | Freshness::Unverified(_) => {}
    }
    let tags = if tags.is_empty() {
        String::new()
    } else {
        format!(" {}:", tags.join(", "))
    };
    format!(
        "- [{}] {}:{tags} {}",
        entry.id.0,
        entry.section.as_str(),
        shortened(index_title(entry), title_max)
    )
}

/// How the index ends: how to read entries in full.
pub(crate) const INDEX_SHOW_LINE: &str = "Read entries in full: sambl workspace knowledge show <kn-id>... (several ids at once; retired ones too)";

/// How a cut index's line about the entries it leaves out starts.
pub(crate) const INDEX_MORE_PREFIX: &str = "... and ";

/// The line after a cut index: how many entries it leaves out and how to
/// find them.
fn index_more_line(more: usize) -> String {
    format!(
        "{INDEX_MORE_PREFIX}{more} more not listed; find them: sambl workspace knowledge search <words>... [--section <s>]"
    )
}

/// What a worker block's line about the entries not in full says after
/// their count: workers get no index (most of a booking brief, and little
/// use to a worker), only how to find the rest.
pub(crate) const WORKER_MORE_FIND: &str =
    "sambl workspace knowledge search <words>... [--section <s>], then show <kn-id>...";

/// The line ending a worker block that leaves entries out.
pub(crate) fn worker_more_line(more: usize) -> String {
    format!(
        "{more} more {}: {WORKER_MORE_FIND}",
        if more == 1 { "entry" } else { "entries" }
    )
}

/// How many entries a [`worker_more_line`] counts, if `line` is one.
pub(crate) fn worker_more_count(line: &str) -> Option<usize> {
    let (count, rest) = line.split_once(" more ")?;
    let rest = rest
        .strip_prefix("entries: ")
        .or_else(|| rest.strip_prefix("entry: "))?;
    (rest == WORKER_MORE_FIND).then(|| count.parse().ok())?
}

/// Title width of a cut index's lines (see [`index_part`]).
const INDEX_CUT_TITLE_MAX: usize = 30;

/// The index part: entries not shown in full, one line each in fill order,
/// then [`INDEX_SHOW_LINE`], and how many of them it lists. Complete when
/// the lines fit `KNOWLEDGE_INDEX_CAP` with titles shortened to 80, 40 or
/// 20 characters (about 60 entries at 80); past that it lists the first
/// ones that fit with titles of [`INDEX_CUT_TITLE_MAX`] and says how many
/// more there are and how to search them. Every line keeps a title: an id
/// and section alone told an agent nothing.
fn index_part(rest: &[(&KnowledgeEntry, Freshness, Rank)]) -> (String, usize) {
    let intro = format!(
        "Index of the other {} {} (not shown in full above; id, section and title):",
        rest.len(),
        if rest.len() == 1 { "entry" } else { "entries" }
    );
    let build = |title_max: usize, listed: usize| -> String {
        let mut lines = vec![intro.clone()];
        lines.extend(
            rest[..listed]
                .iter()
                .map(|(entry, freshness, _)| index_line(entry, freshness, title_max)),
        );
        if listed < rest.len() {
            lines.push(index_more_line(rest.len() - listed));
        }
        lines.push(INDEX_SHOW_LINE.to_string());
        lines.join("\n")
    };
    for title_max in [KNOWLEDGE_INDEX_TITLE_MAX, 40, 20] {
        let text = build(title_max, rest.len());
        // The newline before the index counts too.
        if chars(&text) < KNOWLEDGE_INDEX_CAP {
            return (text, rest.len());
        }
    }
    // Cut: lines in fill order while they fit beside the intro, the more
    // line (its count at most this long) and the show line.
    let mut used =
        chars(&intro) + 1 + chars(&index_more_line(rest.len())) + 1 + chars(INDEX_SHOW_LINE);
    let mut listed = 0;
    for (entry, freshness, _) in rest {
        let cost = chars(&index_line(entry, freshness, INDEX_CUT_TITLE_MAX)) + 1;
        if used + cost >= KNOWLEDGE_INDEX_CAP {
            break;
        }
        used += cost;
        listed += 1;
    }
    (build(INDEX_CUT_TITLE_MAX, listed), listed)
}

/// The knowledge block injected into a session without a stage (its text;
/// see [`render_parts`]).
#[cfg(test)]
pub(crate) fn render(
    entries: &[KnowledgeEntry],
    audience: Audience,
    workspace_name: &str,
    root: &str,
    repos: Option<&[String]>,
    cap: usize,
    now_ms: u64,
) -> String {
    render_parts(
        entries,
        audience,
        workspace_name,
        root,
        repos,
        &Focus::default(),
        cap,
        now_ms,
    )
    .text
}

/// [`applicable`] entries in fill order for `focus`: the relevance tiers
/// of [`crate::knowledge_rank`].
pub(crate) fn ranked<'a>(
    entries: &'a [KnowledgeEntry],
    audience: Audience,
    root: &str,
    repos: Option<&[String]>,
    focus: &Focus,
    now_ms: u64,
) -> Vec<(&'a KnowledgeEntry, Freshness, Rank)> {
    let candidates = applicable(entries, audience, root, repos, now_ms);
    let all: Vec<&KnowledgeEntry> = candidates.iter().map(|(entry, _)| *entry).collect();
    let ranker = Ranker::new(focus, &all, repos);
    let mut ranked: Vec<(&KnowledgeEntry, Freshness, Rank)> = candidates
        .into_iter()
        .map(|(entry, freshness)| {
            let rank = ranker.rank(entry);
            (entry, freshness, rank)
        })
        .collect();
    ranker.sort(&mut ranked);
    ranked
}

/// The knowledge block injected into a session, in two parts. Bodies: the
/// header, then [`applicable`] entries in full, grouped by section in the
/// section order of the focus' stage kind, at most `cap` characters,
/// packed in [`ranked`] order skip-and-continue: an entry that does not
/// fit is skipped and later, smaller ones still go in. Index: every
/// applicable entry not shown in full, one line each with its PENDING
/// LANDING / NEEDS REVIEW / STALE tag, within its own
/// `KNOWLEDGE_INDEX_CAP`; entries shown in full are not repeated there.
/// A worker block has no index, only [`worker_more_line`].
/// Empty when nothing applies.
#[allow(clippy::too_many_arguments)]
pub(crate) fn render_parts(
    entries: &[KnowledgeEntry],
    audience: Audience,
    workspace_name: &str,
    root: &str,
    repos: Option<&[String]>,
    focus: &Focus,
    cap: usize,
    now_ms: u64,
) -> Rendered {
    let candidates = ranked(entries, audience, root, repos, focus, now_ms);
    if candidates.is_empty() {
        return Rendered::default();
    }
    let total = candidates.len();
    let header = format!(
        "Workspace knowledge for {workspace_name} (accepted by the user or orchestrators; {total} {}). Never include secret values in knowledge.",
        if total == 1 { "entry" } else { "entries" }
    );
    let mut used = chars(&header);
    let mut included: Vec<(&KnowledgeEntry, String)> = Vec::new();
    let mut rest: Vec<(&KnowledgeEntry, Freshness, Rank)> = Vec::new();
    let mut order = Vec::with_capacity(total);
    for (entry, freshness, rank) in candidates {
        let line = entry_line(entry, &freshness);
        // A section heading may come with the line.
        let heading = if included.iter().any(|(e, _)| e.section == entry.section) {
            0
        } else {
            chars(entry.section.as_str()) + 4
        };
        let cost = chars(&line) + 1 + heading;
        let full = used + cost <= cap;
        order.push(KnowledgePreviewEntry {
            id: entry.id.clone(),
            section: entry.section,
            title: entry.title.clone(),
            tier: rank.tier,
            full,
            stale: matches!(freshness, Freshness::Stale(_)),
            reason: rank.reason(),
            score: rank.score,
            words: rank.similarity.top.clone(),
        });
        if full {
            used += cost;
            included.push((entry, line));
        } else {
            rest.push((entry, freshness, rank));
        }
    }
    let mut out = vec![header];
    for section in section_order(focus.kind) {
        let lines: Vec<&String> = included
            .iter()
            .filter(|(entry, _)| entry.section == section)
            .map(|(_, line)| line)
            .collect();
        if lines.is_empty() {
            continue;
        }
        out.push(format!("## {}", section.as_str()));
        out.extend(lines.into_iter().cloned());
    }
    let mut bodies = out.join("\n");
    if chars(&bodies) > cap {
        // Only reachable with a cap too small for the header itself.
        bodies = bodies.chars().take(cap).collect();
    }
    let (index, listed) = if rest.is_empty() {
        (String::new(), 0)
    } else if audience == Audience::Worker {
        (format!("\n{}", worker_more_line(rest.len())), 0)
    } else {
        let (index, listed) = index_part(&rest);
        (format!("\n{index}"), listed)
    };
    Rendered {
        body_chars: chars(&bodies),
        index_chars: chars(&index),
        text: format!("{bodies}{index}"),
        full: included.len(),
        index_only: listed,
        unlisted: rest.len() - listed,
        entries: order,
    }
}

/// `run`'s workspace knowledge, each entry in the version `run` sees
/// ([`crate::knowledge_sync::versions_for`]): knowledge follows its code, so
/// entries still on another plan's branch are left out (or shown as the
/// version they replaced), and so are entries scoped to another plan.
pub(crate) fn run_knowledge(snapshot: &Snapshot, run: &Run) -> Vec<KnowledgeEntry> {
    let workspace_id = workspace_key(&run.root, &run.id);
    crate::knowledge_sync::versions_for(
        &snapshot.runs,
        run,
        snapshot
            .knowledge
            .iter()
            .filter(|entry| entry.workspace_id == workspace_id),
    )
}

/// What a reused worker taking its next stage already has: knowledge up to
/// its launch, and the entries its earlier briefs carried in full
/// (`StageAttempt::briefed_knowledge`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Reused {
    /// Epoch ms of its first attempt's start.
    pub launched: u64,
    pub briefed: std::collections::HashSet<KnowledgeId>,
}

impl Reused {
    /// The ids of `entries` new to the worker: written since its launch, or
    /// pinned, referenced or linked for `focus` and not briefed in full
    /// before. Earlier attempts recorded before briefs were tracked count
    /// as having carried nothing.
    pub(crate) fn new_entries(
        &self,
        entries: &[KnowledgeEntry],
        root: &str,
        repos: Option<&[String]>,
        focus: &Focus,
        now_ms: u64,
    ) -> std::collections::HashSet<KnowledgeId> {
        let mut keep: std::collections::HashSet<KnowledgeId> = entries
            .iter()
            .filter(|entry| entry.updated_at.parse::<u64>().unwrap_or(0) > self.launched)
            .map(|entry| entry.id.clone())
            .collect();
        keep.extend(
            ranked(entries, Audience::Worker, root, repos, focus, now_ms)
                .into_iter()
                .filter(|(entry, _, rank)| {
                    matches!(
                        rank.tier,
                        KnowledgeTier::Pinned | KnowledgeTier::Referenced | KnowledgeTier::Linked
                    ) && !self.briefed.contains(&entry.id)
                })
                .map(|(entry, _, _)| entry.id.clone()),
        );
        keep
    }
}

/// The repos a worker brief of `stage` filters knowledge to: the stage's,
/// in a multi-repo workspace; else none (every entry applies).
pub(crate) fn worker_repos<'a>(run: &Run, stage: &'a Stage) -> Option<&'a [String]> {
    (run.workspace_repos.is_some() && !stage.repos.is_empty()).then_some(stage.repos.as_slice())
}

/// The knowledge text of a worker brief around `block`: the block and the
/// instruction to propose what was missing. `since` (a reused worker): only
/// what is new to it, and nothing at all when that is empty.
pub(crate) fn worker_knowledge_text(block: &str, since: Option<u64>) -> String {
    match (block.is_empty(), since) {
        (true, Some(_)) => String::new(),
        (true, None) => format!("{WORKER_PROPOSE_LINE}\n"),
        (false, Some(_)) => format!("{REUSED_KNOWLEDGE_LINE}\n{block}\n"),
        (false, None) => format!("{block}\n{WORKER_PROPOSE_LINE}\n"),
    }
}

/// What heads the knowledge a reused worker gets with its next stage.
pub(crate) const REUSED_KNOWLEDGE_LINE: &str = "Workspace knowledge new to you: written since your launch, or pinned, referenced or linked for this stage and not in your earlier briefs:";

/// How a risky path reads in a knowledge block: its glob, the repos it is
/// limited to, its level, and its title when that says more than the glob.
fn risky_title_line(entry: &KnowledgeEntry, risky: &RiskyPath) -> String {
    let repos = if entry.repos.is_empty() {
        String::new()
    } else {
        format!(" in {}", entry.repos.join(", "))
    };
    let title = if entry.title.trim() == risky.glob {
        String::new()
    } else {
        format!(" ({})", entry.title.trim())
    };
    format!(
        "`{}`{repos}{title} needs level {} or higher (enforced when the stage merges)",
        risky.glob,
        risky.min_level.as_str()
    )
}

/// How test commands read in an orchestrator's knowledge block: the title,
/// the repos they are limited to, then each non-empty list.
fn test_commands_title_line(entry: &KnowledgeEntry, commands: &TestCommands) -> String {
    let repos = if entry.repos.is_empty() {
        String::new()
    } else {
        format!(" in {}", entry.repos.join(", "))
    };
    let lists: Vec<String> = commands
        .lists()
        .into_iter()
        .filter(|(_, list)| !list.is_empty())
        .map(|(name, list)| {
            // A long command is cut here, never in what runs.
            let list: Vec<String> = list
                .iter()
                .map(|command| format!("`{}`", sambl_wire::shown_command(command).0))
                .collect();
            format!("{name}: {}", list.join(", "))
        })
        .collect();
    format!("{}{repos} ({})", entry.title, lists.join("; "))
}

/// The instruction following a worker's knowledge block.
pub(crate) const WORKER_PROPOSE_LINE: &str = "If you had to discover how to set up, run, test or screenshot something that is missing or wrong in the workspace knowledge, and you verified it works, propose it: `sambl workspace knowledge propose --section <setup|run|test|screenshots|environment|git|other> --title '...' --body '...' --reason '...'` (`--replace <kn-id>` to fix an existing entry). Add `--plan <your run id>` when it only holds for this plan until it lands (a mock of an endpoint only this branch adds, how to walk a feature it builds; `--on-land retire` if useless after landing); leave it out when it holds on the base branch for every plan. Setup, run and test entries must name what they depend on: `--path <file>`, `--cli '<sambl verb>'`, `--setting <key>` or `--command '<script or command>'` (repeatable). Never include secret values; say where they live instead.";

// ---------------------------------------------------------------------------
// Secret scan: plain string scanning, no regex dependency.
// ---------------------------------------------------------------------------

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_' || c == '-'
}

/// Byte offsets where `prefix` starts a word (not preceded by a token char).
fn word_starts<'a>(text: &'a str, prefix: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(prefix)
        .map(|(index, _)| index)
        .filter(move |index| {
            text[..*index]
                .chars()
                .next_back()
                .is_none_or(|c| !is_token_char(c))
        })
}

fn run_len(text: &str, pred: impl Fn(char) -> bool) -> usize {
    text.chars().take_while(|c| pred(*c)).count()
}

fn is_placeholder(value: &str) -> bool {
    let lower = value.to_ascii_lowercase();
    value.starts_with('$')
        || value.starts_with('%')
        || value.starts_with('<')
        || value.starts_with('{')
        || value.starts_with("***")
        || value.starts_with("...")
        || lower.contains("changeme")
        || lower.contains("example")
        || lower.contains("placeholder")
}

/// One thing in a text that looks like a credential: its kind ("API
/// token"), the line it is on and, for one-line kinds, the byte span of its
/// value. The span is for looking the value up (the cloud preflight asks
/// whether origin already has it); the value itself never goes into a
/// message or a log.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct SecretHit {
    pub label: &'static str,
    /// The rule that fired ("known token prefix"), for refusals that name
    /// it; never the value.
    pub rule: &'static str,
    /// 1-based.
    pub line: usize,
    pub value: Option<std::ops::Range<usize>>,
}

/// What in `text` looks like a credential; empty when nothing does. Labels
/// name the kind ("API token"), never the value.
pub(crate) fn secret_findings(text: &str) -> Vec<&'static str> {
    let mut found = Vec::new();
    for hit in secret_hits(text) {
        if !found.contains(&hit.label) {
            found.push(hit.label);
        }
    }
    found
}

/// Every hit of the secret scan in `text`, rule by rule, each rule's in text
/// order ([`secret_findings`] keeps the kinds).
pub(crate) fn secret_hits(text: &str) -> Vec<SecretHit> {
    // (label, rule, byte offset of the hit, value span)
    let mut found: Vec<(
        &'static str,
        &'static str,
        usize,
        Option<std::ops::Range<usize>>,
    )> = Vec::new();
    if text.contains("-----BEGIN ") && text.contains("PRIVATE KEY-----") {
        let at = text
            .match_indices("-----BEGIN ")
            .map(|(index, _)| index)
            .find(|index| {
                text[*index..]
                    .lines()
                    .next()
                    .is_some_and(|line| line.contains("PRIVATE KEY-----"))
            })
            .or_else(|| text.find("-----BEGIN "))
            .unwrap_or(0);
        found.push(("private key", RULE_KEY_BLOCK, at, None));
    }
    for prefix in ["AKIA", "ASIA"] {
        for index in word_starts(text, prefix) {
            let len = run_len(&text[index + 4..], |c| {
                c.is_ascii_uppercase() || c.is_ascii_digit()
            });
            if len >= 16 {
                found.push((
                    "AWS access key",
                    RULE_PREFIX,
                    index,
                    Some(index..index + 4 + len),
                ));
            }
        }
    }
    for prefix in [
        "ghp_",
        "gho_",
        "github_pat_",
        "glpat-",
        "xoxa-",
        "xoxb-",
        "xoxp-",
        "xoxr-",
        "xoxs-",
        "sk-",
        "sk_live_",
        "rk_live_",
    ] {
        for index in word_starts(text, prefix) {
            let len = run_len(&text[index + prefix.len()..], is_token_char);
            if len >= 20 {
                found.push((
                    "API token",
                    RULE_PREFIX,
                    index,
                    Some(index..index + prefix.len() + len),
                ));
            }
        }
    }
    for index in word_starts(text, "AIza") {
        let len = run_len(&text[index + 4..], is_token_char);
        if len >= 35 {
            found.push(("API key", RULE_PREFIX, index, Some(index..index + 4 + len)));
        }
    }
    for index in word_starts(text, "eyJ") {
        let len = run_len(&text[index..], |c| is_token_char(c) || c == '.');
        let parts: Vec<&str> = text[index..index + len].split('.').collect();
        if parts.len() == 3
            && parts[1].starts_with("eyJ")
            && parts.iter().all(|part| part.len() >= 4)
        {
            found.push(("JWT", RULE_JWT, index, Some(index..index + len)));
        }
    }
    for (index, _) in text.match_indices("://") {
        let start = index + 3;
        let authority: String = text[start..]
            .chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '/' | '`' | '\'' | '"' | ')'))
            .collect();
        if let Some((userinfo, host)) = authority.rsplit_once('@') {
            if let Some((user, pass)) = userinfo.split_once(':') {
                if !user.is_empty() && !host.is_empty() && !pass.is_empty() && !is_placeholder(pass)
                {
                    let pass_at = start + user.len() + 1;
                    found.push((
                        "URL with credentials",
                        RULE_URL,
                        pass_at,
                        Some(pass_at..pass_at + pass.len()),
                    ));
                }
            }
        }
    }
    const KEYS: [(&str, &str); 8] = [
        ("PASSWORD", "password"),
        ("PASSWD", "password"),
        ("SECRET", "secret"),
        ("TOKEN", "token"),
        ("API_KEY", "API key"),
        ("APIKEY", "API key"),
        ("PRIVATE_KEY", "private key"),
        ("CONNECTION_STRING", "connection string"),
    ];
    for (index, separator) in text.char_indices() {
        if separator != '=' && separator != ':' {
            continue;
        }
        // `"password": "x"` has a quote between key and separator.
        let before = text[..index].trim_end_matches(['"', '\'', ' ', '\t']);
        let key: String = before
            .chars()
            .rev()
            .take_while(|c| is_token_char(*c) || *c == '.')
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        let upper = key.to_ascii_uppercase().replace('-', "_");
        let Some((_, label)) = KEYS.iter().find(|(needle, _)| upper.contains(needle)) else {
            continue;
        };
        let after = &text[index + 1..];
        // `https://`, and `SessionToken::new`: a path, not a key.
        if after.starts_with("//") || (separator == ':' && after.starts_with(':')) {
            continue;
        }
        let quoted = after
            .trim_start_matches([' ', '\t'])
            .starts_with(['"', '\'', '`']);
        let trimmed = after.trim_start_matches([' ', '\t', '"', '\'', '`']);
        let value_at = index + 1 + (after.len() - trimmed.len());
        let value: String = trimmed
            .chars()
            .take_while(|c| !c.is_whitespace() && !matches!(c, '"' | '\'' | '`' | ',' | ';' | ')'))
            .collect();
        // `config.API_KEY`: the last part names the key.
        let name = key.rsplit('.').next().unwrap_or_default();
        let env_key = name.chars().any(|c| c.is_ascii_uppercase())
            && !name.chars().any(|c| c.is_ascii_lowercase());
        // A quoted value runs to its closing quote on the same line: UI
        // label text (`'Forgot password?'`) is not a secret.
        let open = after
            .trim_start_matches([' ', '\t'])
            .chars()
            .next()
            .unwrap_or('"');
        let label_text = quoted
            && trimmed.find(['\n', open]).is_some_and(|end| {
                trimmed[end..].starts_with(open) && is_label_text(&trimmed[..end], env_key)
            });
        let then = &trimmed[value.len()..];
        // `KEY= NEXT=x` in a shell line: KEY is empty, NEXT=x the next
        // assignment.
        let name_len = run_len(&value, |c| c.is_ascii_alphanumeric() || c == '_');
        let next_assignment = separator == '='
            && !quoted
            && after.starts_with([' ', '\t'])
            && value.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && !value[..name_len].chars().any(|c| c.is_ascii_lowercase())
            && value[name_len..].starts_with('=')
            && !value[name_len..].starts_with("==");
        if chars(&value) >= 6
            && !next_assignment
            && !is_placeholder(&value)
            && !label_text
            && is_literal_value(&value, quoted, env_key, then)
        {
            found.push((
                label,
                RULE_KEY_VALUE,
                index,
                Some(value_at..value_at + value.len()),
            ));
        }
    }
    if found.is_empty() {
        return Vec::new();
    }
    let newlines: Vec<usize> = text.match_indices('\n').map(|(index, _)| index).collect();
    found
        .into_iter()
        .map(|(label, rule, at, value)| SecretHit {
            label,
            rule,
            line: newlines.partition_point(|newline| *newline < at) + 1,
            value,
        })
        .collect()
}

/// The rules of [`secret_hits`], as refusals name them.
pub(crate) const RULE_KEY_BLOCK: &str = "private key block";
pub(crate) const RULE_PREFIX: &str = "known key or token prefix";
pub(crate) const RULE_JWT: &str = "JWT shape";
pub(crate) const RULE_URL: &str = "password in a URL";
pub(crate) const RULE_KEY_VALUE: &str = "secret-named key with a literal value";

/// Whether a word looks random like a key: token characters only, and mixed
/// case with digits, or 16+ long with digits.
fn looks_random(word: &str) -> bool {
    let has = |pred: fn(&char) -> bool| word.chars().any(|c| pred(&c));
    word.chars().all(is_token_char)
        && has(char::is_ascii_digit)
        && ((has(char::is_ascii_uppercase) && has(char::is_ascii_lowercase)) || chars(word) >= 16)
}

/// Whether the whole text of a quoted value next to a secret-named key is
/// natural-language UI label text rather than a credential:
/// - a phrase (words split by whitespace: `'Forgot password?'`, `'Glömt
///   lösenord'`) none of whose words looks random ([`looks_random`]);
/// - one word of letters, around punctuation (`'Password:'`), that is
///   capitalized (`'Hemlig'`, `'Adgangskode'`) or has non-ASCII letters
///   (`'lösenord'`), unless the key is an env-style UPPER_CASE name. An
///   all-lowercase ASCII word (`'hunterhunter'`) stays a hit.
fn is_label_text(text: &str, env_key: bool) -> bool {
    let words: Vec<&str> = text
        .split_whitespace()
        .map(|word| word.trim_matches(|c: char| c.is_ascii_punctuation() || c == '…'))
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() || words.iter().any(|word| looks_random(word)) {
        return false;
    }
    if text.trim().contains(char::is_whitespace) {
        return true;
    }
    let word = words[0];
    let mut letters = word.chars();
    !env_key
        && word.chars().all(char::is_alphabetic)
        && (!word.is_ascii()
            || (letters.next().is_some_and(|c| c.is_uppercase())
                && letters.all(|c| c.is_lowercase())))
}

/// Whether the value of a `key=value` pair the secret scan matched is a
/// literal that may be a secret, rather than code or a reference to one.
/// The shape rules, in order:
/// - quoted (`"s3cret"`, `'x'`, `` `x` ``): a literal, a hit;
/// - random-looking (token characters only, and mixed case with digits,
///   or 16+ long): a hit;
///   An identifier made of words ([`is_word_identifier`]:
///   `secret_files_on_origin`, `refreshedAccessToken`) is not random
///   however long;
/// - a type name, keyword or constant, or a union of them (`string`,
///   `string|null`, `boolean`, `undefined`, `Duration`, `None`): code;
/// - member access, path, call, index or generic (`args.password`,
///   `answer?.viewToken`, `foo(`, `this.x`, `process.env.X`, `Map<`,
///   `Vec::new()`, `crate::x`): code;
/// - an env lookup (`$X`, `${X}`, `%X%`): a reference;
/// - an operator expression (`++x`, `--x`, `!x`, `&x`): code;
/// - a file path (`C:/x`, `C:\x`, `/x`, `./x`, `../x`, `~/x`): a location;
/// - followed by `=` (`const API_KEY: HeaderName = ...`): a type
///   annotation, code;
/// - a plain word or identifier of letters and `_` without digits
///   (`showPassword`, `AuthToken`, `some_ident`), unless the key is an
///   env-style UPPER_CASE name (`CLIENT_SECRET: abcdefgh`,
///   `DB_PASSWORD=correct_horse` are hits), where only another env-style
///   name (`TOKEN_VAR=GITHUB_TOKEN`) is code;
/// - anything else: a hit.
///
/// Before all of these, quoted or not: a plain duration ([`is_duration`]:
/// `30s`, `"15m"`) or a path by shape ([`is_path_shape`]: `/nonexistent`,
/// `config/secrets`, `.*/KEY=1m/`) is not a credential.
///
/// `then` is the text right after the value.
fn is_literal_value(value: &str, quoted: bool, env_key: bool, then: &str) -> bool {
    const TYPES: [&str; 27] = [
        "string",
        "number",
        "boolean",
        "bigint",
        "symbol",
        "object",
        "any",
        "unknown",
        "void",
        "never",
        "null",
        "undefined",
        "true",
        "false",
        "None",
        "Some",
        "nil",
        "NaN",
        "Infinity",
        "self",
        "Self",
        "String",
        "Option",
        "Result",
        "PathBuf",
        "Duration",
        "Instant",
    ];
    // A quoted value must end at its closing quote (`"/tmp/x Xk9p.."` is
    // more than a path).
    let whole = !quoted || then.starts_with(['"', '\'', '`']);
    if whole && (is_duration(value) || is_path_shape(value)) {
        return false;
    }
    if quoted {
        return true;
    }
    let has = |pred: fn(&char) -> bool| value.chars().any(|c| pred(&c));
    let identifier = is_word_identifier(value);
    let random = value.chars().all(is_token_char)
        && ((has(char::is_ascii_uppercase)
            && has(char::is_ascii_lowercase)
            && has(char::is_ascii_digit))
            || (chars(value) >= 16 && !identifier));
    if random {
        return true;
    }
    let ident = value
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '$')
        .count();
    let rest = &value[ident..];
    let type_name = value
        .split('|')
        .all(|part| TYPES.contains(&part.trim_end_matches("[]").trim_end_matches('?')));
    let member = ident > 0
        && !value.starts_with(|c: char| c.is_ascii_digit())
        && [".", "?.", "!.", "(", "[", "<", "::"]
            .iter()
            .any(|next| rest.starts_with(next));
    let env = value.starts_with(['$', '%']);
    let operator = ["++", "--", "!", "(", "=", ">", "?", "&", "||"]
        .iter()
        .any(|op| value.starts_with(op));
    let mut path_chars = value.chars();
    let drive = path_chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && path_chars.next() == Some(':')
        && path_chars.next().is_some_and(|c| c == '/' || c == '\\');
    let path = drive
        || value.starts_with(['/', '~'])
        || value.starts_with("./")
        || value.starts_with("../");
    let typed = then
        .trim_start_matches([' ', '\t'])
        .strip_prefix('=')
        .is_some_and(|rest| !rest.starts_with(['=', '>']));
    let word = value.chars().all(|c| c.is_alphabetic() || c == '_')
        && (!env_key || (identifier && !has(char::is_ascii_lowercase)));
    !(type_name || member || env || operator || path || typed || word)
}

/// Whether `value` is a plain duration: digits, then a unit `ms`, `s`, `m`,
/// `h`, `d` or `w` (`30s`, `15m`, `1000ms`, `7d`).
fn is_duration(value: &str) -> bool {
    let digits = run_len(value, |c| c.is_ascii_digit());
    digits > 0 && ["ms", "s", "m", "h", "d", "w"].contains(&&value[digits..])
}

/// Whether `value` is shaped like a path: it has a `/` or `\` and none of its
/// runs of token characters is high-entropy, that is random-looking
/// ([`looks_random`]) or 16+ long in mixed case and not words
/// ([`is_word_identifier`]). `/nonexistent`, `/dev/null`, `/tmp/acme/x`,
/// `config/secrets` and the sed pattern `.*/KEY=1m/` are paths;
/// `Zx81kLmN0pQr/aB3d` is not.
fn is_path_shape(value: &str) -> bool {
    let high_entropy = |run: &str| {
        let has = |pred: fn(&char) -> bool| run.chars().any(|c| pred(&c));
        looks_random(run)
            || (chars(run) >= 16
                && has(char::is_ascii_uppercase)
                && has(char::is_ascii_lowercase)
                && !is_word_identifier(run))
    };
    value.contains(['/', '\\']) && !value.split(|c: char| !is_token_char(c)).any(high_entropy)
}

/// Whether `value` reads as a code identifier made of words: ASCII letters
/// and `_` only, two or more parts split at `_` and at camelCase humps
/// (`secret_files_on_origin`, `refreshedAccessToken`, `HTTP_TOKEN`), and
/// no one-letter hump inside a camelCase part (`QWxhZGRp` is base64, not
/// words).
fn is_word_identifier(value: &str) -> bool {
    if !value.chars().all(|c| c.is_ascii_alphabetic() || c == '_') {
        return false;
    }
    let mut parts = 0;
    for part in value.split('_').filter(|part| !part.is_empty()) {
        let bytes = part.as_bytes();
        let mut humps = Vec::new();
        let mut start = 0;
        for at in 1..bytes.len() {
            let upper_after_lower = bytes[at - 1].is_ascii_lowercase();
            let acronym_end = bytes[at - 1].is_ascii_uppercase()
                && bytes.get(at + 1).is_some_and(u8::is_ascii_lowercase);
            if bytes[at].is_ascii_uppercase() && (upper_after_lower || acronym_end) {
                humps.push(at - start);
                start = at;
            }
        }
        humps.push(bytes.len() - start);
        if humps.len() > 1 && humps.iter().any(|len| *len < 2) {
            return false;
        }
        parts += humps.len();
    }
    parts >= 2
}

pub(crate) fn refuse_secrets(texts: &[&str]) -> Result<(), DaemonError> {
    let mut found: Vec<&str> = Vec::new();
    for text in texts {
        for label in secret_findings(text) {
            if !found.contains(&label) {
                found.push(label);
            }
        }
    }
    if found.is_empty() {
        return Ok(());
    }
    Err(DaemonError::Rejected(format!(
        "knowledge looks like it contains a secret ({}). Describe where it lives (file and variable name, vault item) instead of its value.",
        found.join(", ")
    )))
}

/// Content fields checked for every write path.
pub(crate) struct Fields<'a> {
    pub title: &'a str,
    pub body: &'a str,
    pub paths: &'a [String],
    pub repos: &'a [String],
    /// `test-commands` entries may leave their body (the notes) empty.
    pub optional_body: bool,
}

/// Normalized workspace-relative paths: `/` separators, no `..`, not absolute.
fn normalize_paths(paths: &[String]) -> Result<Vec<String>, DaemonError> {
    let mut out = Vec::new();
    for path in paths {
        let normalized = path.trim().replace('\\', "/");
        let normalized = normalized.trim_start_matches("./").to_string();
        if normalized.is_empty() {
            continue;
        }
        let bytes = normalized.as_bytes();
        let absolute = normalized.starts_with('/')
            || (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic());
        if absolute || normalized.split('/').any(|part| part == "..") {
            return Err(DaemonError::Rejected(format!(
                "knowledge path {path} must be relative to the workspace root, without `..`"
            )));
        }
        if !out.contains(&normalized) {
            out.push(normalized);
        }
    }
    Ok(out)
}

/// Longest anchor, in characters.
const ANCHOR_MAX: usize = 200;

/// Anchors trimmed, one line each, deduplicated and secret-scanned.
pub(crate) fn normalize_anchors(
    anchors: &KnowledgeAnchors,
) -> Result<KnowledgeAnchors, DaemonError> {
    let list = |values: &[String], kind: &str| -> Result<Vec<String>, DaemonError> {
        let mut out: Vec<String> = Vec::new();
        for value in values {
            let value = value.trim().to_string();
            if value.is_empty() || out.contains(&value) {
                continue;
            }
            if value.contains('\n') {
                return Err(DaemonError::Rejected(format!(
                    "a knowledge {kind} anchor is one line"
                )));
            }
            if chars(&value) > ANCHOR_MAX {
                return Err(DaemonError::Rejected(format!(
                    "a knowledge {kind} anchor is longer than {ANCHOR_MAX} characters"
                )));
            }
            out.push(value);
        }
        Ok(out)
    };
    let anchors = KnowledgeAnchors {
        cli: list(&anchors.cli, "cli")?,
        settings: list(&anchors.settings, "setting")?,
        commands: list(&anchors.commands, "command")?,
    };
    let all: Vec<&str> = anchors.all().into_iter().map(|(_, value)| value).collect();
    refuse_secrets(&all)?;
    Ok(anchors)
}

/// A `setup`, `run` or `test` proposal names what it depends on, so a
/// landing that changes it asks for re-verification. Never inferred from
/// the body.
pub(crate) fn require_links(
    section: KnowledgeSection,
    paths: &[String],
    anchors: &KnowledgeAnchors,
) -> Result<(), DaemonError> {
    if !KNOWLEDGE_LINKED_SECTIONS.contains(&section) || !paths.is_empty() || !anchors.is_empty() {
        return Ok(());
    }
    Err(DaemonError::Rejected(format!(
        "a {} proposal must declare what it depends on, so a landing that changes it asks for re-verification: --path <file it uses> (repeatable), or an anchor: --cli '<sambl verb, e.g. sambl plan edit>', --setting <key, e.g. memory_limit_mb> or --command '<script or command, e.g. pnpm --dir packages/ui install>'. Links are never read from the body.",
        section.as_str()
    )))
}

/// Validate and normalize content; returns (title, body, paths, repos).
pub(crate) fn validate_fields(
    fields: Fields,
    workspace_repos: Option<&[String]>,
) -> Result<(String, String, Vec<String>, Vec<String>), DaemonError> {
    let title = fields.title.trim().to_string();
    let body = fields.body.trim().to_string();
    if title.is_empty() {
        return Err(DaemonError::Rejected("knowledge needs a title".into()));
    }
    if title.contains('\n') {
        return Err(DaemonError::Rejected(
            "a knowledge title is one line".into(),
        ));
    }
    if chars(&title) > KNOWLEDGE_TITLE_MAX {
        return Err(DaemonError::Rejected(format!(
            "knowledge title is longer than {KNOWLEDGE_TITLE_MAX} characters"
        )));
    }
    if body.is_empty() && !fields.optional_body {
        return Err(DaemonError::Rejected("knowledge needs a body".into()));
    }
    if chars(&body) > KNOWLEDGE_BODY_MAX {
        return Err(DaemonError::Rejected(format!(
            "knowledge body is longer than {KNOWLEDGE_BODY_MAX} characters; keep entries short and split long procedures"
        )));
    }
    let paths = normalize_paths(fields.paths)?;
    let mut repos = Vec::new();
    for repo in fields.repos {
        let repo = repo.trim().replace('\\', "/");
        if repo.is_empty() || repos.contains(&repo) {
            continue;
        }
        match workspace_repos {
            Some(known) if known.contains(&repo) => repos.push(repo),
            Some(_) => {
                return Err(DaemonError::Rejected(format!(
                    "{repo} is not a repo of this workspace"
                )))
            }
            None => {
                return Err(DaemonError::Rejected(
                    "repos only apply to multi-repo workspaces".into(),
                ))
            }
        }
    }
    refuse_secrets(&[&title, &body])?;
    Ok((title, body, paths, repos))
}

/// The risky part of an entry in `section`: required and normalized for
/// `risky-paths`, refused anywhere else.
pub(crate) fn checked_risky(
    section: KnowledgeSection,
    risky: Option<&RiskyPath>,
) -> Result<Option<RiskyPath>, DaemonError> {
    match (section, risky) {
        (KnowledgeSection::RiskyPaths, None) => Err(DaemonError::Rejected(
            "a risky-paths entry needs a glob and a minimum level (--glob, --min-level)".into(),
        )),
        (KnowledgeSection::RiskyPaths, Some(risky)) => {
            let glob = normalize_risky_glob(&risky.glob).map_err(DaemonError::Rejected)?;
            if risky.min_level == TestLevel::Hotfix {
                return Err(DaemonError::Rejected(
                    "hotfix is the lowest level, so it holds nothing back; give a risky path change-only, affected or full".into(),
                ));
            }
            Ok(Some(RiskyPath {
                glob,
                min_level: risky.min_level,
            }))
        }
        (_, Some(_)) => Err(DaemonError::Rejected(
            "only risky-paths entries take a glob and a minimum level".into(),
        )),
        (_, None) => Ok(None),
    }
}

/// A risky path's title defaults to its glob.
fn risky_title(title: &str, risky: Option<&RiskyPath>) -> String {
    match risky {
        Some(risky) if title.trim().is_empty() => risky.glob.clone(),
        _ => title.to_string(),
    }
}

/// Default title of a `test-commands` entry.
pub(crate) const TEST_COMMANDS_TITLE: &str = "Test commands";

/// The test commands of an entry in `section`: required and normalized for
/// `test-commands`, refused anywhere else. Commands are secret-scanned.
pub(crate) fn checked_test_commands(
    section: KnowledgeSection,
    commands: Option<&TestCommands>,
) -> Result<Option<TestCommands>, DaemonError> {
    match (section, commands) {
        (KnowledgeSection::TestCommands, None) => Err(DaemonError::Rejected(
            "a test-commands entry needs commands (--hotfix, --change-only, --affected, --full, --e2e, --real-agent)".into(),
        )),
        (KnowledgeSection::TestCommands, Some(commands)) => {
            let commands = commands.normalized().map_err(DaemonError::Rejected)?;
            let all: Vec<&str> = commands
                .lists()
                .into_iter()
                .flat_map(|(_, list)| list.iter().map(String::as_str))
                .collect();
            refuse_secrets(&all)?;
            Ok(Some(commands))
        }
        (_, Some(_)) => Err(DaemonError::Rejected(
            "only test-commands entries take test commands".into(),
        )),
        (_, None) => Ok(None),
    }
}

/// `scope`, checked: its plan exists in `workspace_id`; an agent writing
/// from `own_run` scopes only to that plan or one of its ancestors (the
/// user, `own_run` `None`, to any plan of the workspace).
pub(crate) fn checked_scope(
    snapshot: &Snapshot,
    workspace_id: &str,
    scope: Option<&KnowledgeScope>,
    own_run: Option<&Run>,
) -> Result<(), DaemonError> {
    let Some(scope) = scope else {
        return Ok(());
    };
    let plan = find_run(&snapshot.runs, &scope.run_id)
        .filter(|plan| workspace_key(&plan.root, &plan.id) == workspace_id)
        .ok_or_else(|| {
            DaemonError::Rejected(format!(
                "--plan {}: no such plan in this workspace",
                scope.run_id.0
            ))
        })?;
    if let Some(own) = own_run {
        if !crate::knowledge_sync::in_origin_family(snapshot, own, &plan.id) {
            return Err(DaemonError::Rejected(format!(
                "--plan {}: agents scope knowledge only to their own plan ({}) or the plans above it",
                scope.run_id.0, own.id.0
            )));
        }
    }
    Ok(())
}

/// Refuse a write that adds an active entry to a full plan: the entries
/// scoped to one plan (`KNOWLEDGE_PLAN_ACTIVE_MAX`). Workspace-wide entries
/// have no cap. `current` = the entry rewritten, which leaves its own
/// bucket.
fn check_active_cap(
    snapshot: &Snapshot,
    workspace_id: &str,
    scope: Option<&KnowledgeScope>,
    current: Option<&KnowledgeEntry>,
) -> Result<(), DaemonError> {
    let Some(run) = scope.map(|scope| &scope.run_id) else {
        return Ok(());
    };
    let in_plan = |entry: &KnowledgeEntry| {
        entry.status == KnowledgeStatus::Active
            && entry.scope.as_ref().map(|scope| &scope.run_id) == Some(run)
    };
    if current.is_some_and(in_plan) {
        return Ok(());
    }
    let active = snapshot
        .knowledge
        .iter()
        .filter(|entry| entry.workspace_id == workspace_id && in_plan(entry))
        .count();
    if active >= KNOWLEDGE_PLAN_ACTIVE_MAX {
        return Err(DaemonError::Rejected(format!(
            "plan {} already has {KNOWLEDGE_PLAN_ACTIVE_MAX} active plan-scoped knowledge entries; retire or merge some first",
            run.0
        )));
    }
    Ok(())
}

/// Whether `resolver` may accept `proposal`'s change of its target's scope
/// (widening a plan-scoped entry, or moving it to another plan): the user,
/// auto-accept, or the orchestrator of the scoped plan or a plan above it.
fn can_rescope(
    snapshot: &Snapshot,
    resolver: &KnowledgeAuthor,
    resolver_run: Option<&RunId>,
    proposal: &KnowledgeProposal,
) -> Result<(), DaemonError> {
    if proposal.retire
        || !matches!(
            resolver.role,
            KnowledgeRole::Orchestrator | KnowledgeRole::Role
        )
    {
        return Ok(());
    }
    let Some(target) = proposal
        .target
        .as_ref()
        .and_then(|id| snapshot.knowledge.iter().find(|entry| entry.id == *id))
    else {
        return Ok(());
    };
    let Some(scope) = target
        .scope
        .as_ref()
        .filter(|_| target.scope != proposal.scope)
    else {
        return Ok(());
    };
    // A role widens an entry of a closed plan only (as `release` does).
    if resolver.role == KnowledgeRole::Role {
        return match crate::knowledge_release::plan_open_state(snapshot, &scope.run_id) {
            None => Ok(()),
            Some(state) => Err(DaemonError::Rejected(format!(
                "{} changes the scope of {}, which belongs to plan {} ({state}): its orchestrator or the user accepts that while the plan is open",
                proposal.id.0, target.id.0, scope.run_id.0
            ))),
        };
    }
    let owns = resolver_run
        .and_then(|run| find_run(&snapshot.runs, &scope.run_id).map(|scoped| (run, scoped)))
        .is_some_and(|(run, scoped)| {
            crate::knowledge_sync::in_origin_family(snapshot, scoped, run)
        });
    if owns {
        Ok(())
    } else {
        Err(DaemonError::Rejected(format!(
            "{} changes the scope of {}, which belongs to plan {}: its orchestrator or the user accepts that",
            proposal.id.0, target.id.0, scope.run_id.0
        )))
    }
}

/// The structured parts of an entry in `section`, checked, and its title
/// (defaulted from them when empty).
fn checked_structure(
    section: KnowledgeSection,
    title: &str,
    risky: Option<&RiskyPath>,
    commands: Option<&TestCommands>,
) -> Result<(String, Option<RiskyPath>, Option<TestCommands>), DaemonError> {
    let risky = checked_risky(section, risky)?;
    let commands = checked_test_commands(section, commands)?;
    let mut title = risky_title(title, risky.as_ref());
    if commands.is_some() && title.trim().is_empty() {
        title = TEST_COMMANDS_TITLE.into();
    }
    Ok((title, risky, commands))
}

/// Display name of a workspace: its `display_name`, else the root folder's
/// basename, else the id.
pub(crate) fn workspace_label(snapshot: &Snapshot, workspace_id: &str, root: &str) -> String {
    snapshot
        .workspace_settings
        .iter()
        .find(|settings| settings.workspace_id == workspace_id)
        .and_then(|settings| settings.display_name.clone())
        .filter(|name| !name.trim().is_empty())
        .or_else(|| {
            root.trim()
                .replace('\\', "/")
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        })
        .unwrap_or_else(|| workspace_id.to_string())
}

/// Runs of a workspace, in creation order.
pub(crate) fn workspace_runs<'a>(snapshot: &'a Snapshot, workspace_id: &str) -> Vec<&'a Run> {
    snapshot
        .runs
        .iter()
        .filter(|run| workspace_key(&run.root, &run.id) == workspace_id)
        .collect()
}

/// Repos of a multi-repo workspace (union over its plans); `None` for a
/// single-repo workspace.
pub(crate) fn workspace_repos(snapshot: &Snapshot, workspace_id: &str) -> Option<Vec<String>> {
    let mut repos: Option<Vec<String>> = None;
    for run in workspace_runs(snapshot, workspace_id) {
        if let Some(list) = &run.workspace_repos {
            let all = repos.get_or_insert_with(Vec::new);
            for repo in list {
                if !all.contains(repo) {
                    all.push(repo.clone());
                }
            }
        }
    }
    repos
}

fn is_orchestrator_agent(snapshot: &Snapshot, agent: &Agent) -> bool {
    agent.profile.to_ascii_lowercase().contains("orchestrator")
        || snapshot.panes.iter().any(|pane| {
            pane.id == agent.pane_id && pane.title.to_ascii_lowercase().contains("orchestrator")
        })
}

/// The role whose pane's run ID (`SAMBL_RUN_ID` in a role pane,
/// `role-<slug>-<hash>`) is `run_id`, if it is one.
pub(crate) fn role_of_run<'a>(snapshot: &'a Snapshot, run_id: &RunId) -> Option<&'a Role> {
    if !run_id.0.starts_with(ROLE_RUN_PREFIX) {
        return None;
    }
    snapshot
        .roles
        .iter()
        .find(|role| crate::role_panes::role_run_id(&role.workspace_id, &role.id) == *run_id)
}

/// The role a knowledge author (from [`author_for`]) is, with its
/// workspace: `None` for anyone but a role.
pub(crate) fn author_role<'a>(
    snapshot: &'a Snapshot,
    author: &KnowledgeAuthor,
) -> Option<&'a Role> {
    if author.role != KnowledgeRole::Role {
        return None;
    }
    let agent = author.agent_id.as_ref()?;
    snapshot
        .agents
        .iter()
        .find(|known| known.id == *agent)
        .and_then(|known| role_of_run(snapshot, &known.run_id))
}

/// The author role of `agent_id` (set by the daemon, never the caller) and
/// the source it writes from. `None` = the user. An agent of a role pane
/// (ADR-008) is the role (`role:<slug>`); its source is the plan `run_id`
/// names, if it names one (`--run <plan>`), else none: workspace-wide.
pub(crate) fn author_for(
    snapshot: &Snapshot,
    agent_id: Option<&AgentId>,
    run_id: Option<&RunId>,
) -> (KnowledgeAuthor, KnowledgeSource) {
    let Some(agent_id) = agent_id else {
        return (
            KnowledgeAuthor::user(),
            KnowledgeSource {
                run_id: run_id.cloned(),
                ..Default::default()
            },
        );
    };
    let author = |role| KnowledgeAuthor {
        role,
        agent_id: Some(agent_id.clone()),
        role_id: None,
    };
    if let Some(role) = snapshot
        .agents
        .iter()
        .find(|agent| agent.id == *agent_id)
        .and_then(|agent| role_of_run(snapshot, &agent.run_id))
    {
        return (
            KnowledgeAuthor {
                role_id: Some(role.id.clone()),
                ..author(KnowledgeRole::Role)
            },
            KnowledgeSource {
                run_id: run_id
                    .filter(|run| find_run(&snapshot.runs, run).is_some())
                    .cloned(),
                ..Default::default()
            },
        );
    }
    // The newest attempt the agent owns makes it a worker.
    if let Some(attempt) = snapshot
        .attempts
        .iter()
        .rev()
        .find(|attempt| attempt.agent_id.as_ref() == Some(agent_id))
    {
        return (
            author(KnowledgeRole::Worker),
            KnowledgeSource {
                run_id: Some(attempt.run_id.clone()),
                stage_id: Some(attempt.stage_id.clone()),
                attempt_id: Some(attempt.id.clone()),
            },
        );
    }
    if let Some(agent) = snapshot.agents.iter().find(|agent| agent.id == *agent_id) {
        let role = if is_orchestrator_agent(snapshot, agent) {
            KnowledgeRole::Orchestrator
        } else {
            KnowledgeRole::Agent
        };
        return (
            author(role),
            KnowledgeSource {
                run_id: Some(agent.run_id.clone()),
                ..Default::default()
            },
        );
    }
    (
        author(KnowledgeRole::Agent),
        KnowledgeSource {
            run_id: run_id.cloned(),
            ..Default::default()
        },
    )
}

/// Whether `resolver` (from `author_for`) may accept or reject `proposal`.
pub(crate) fn can_resolve(
    snapshot: &Snapshot,
    resolver: &KnowledgeAuthor,
    resolver_run: Option<&RunId>,
    proposal: &KnowledgeProposal,
) -> Result<(), DaemonError> {
    match resolver.role {
        KnowledgeRole::User | KnowledgeRole::Auto => Ok(()),
        KnowledgeRole::Worker | KnowledgeRole::Agent => Err(DaemonError::Rejected(
            "only the user, the plan's orchestrator or a role of the workspace can accept or reject knowledge proposals"
                .into(),
        )),
        // A role decides for its workspace (ADR-008), never on its own
        // proposals.
        KnowledgeRole::Role => {
            let role = author_role(snapshot, resolver)
                .ok_or_else(|| DaemonError::Rejected("role without a workspace".into()))?;
            if role.workspace_id != proposal.workspace_id {
                return Err(DaemonError::Rejected(format!(
                    "{} belongs to another workspace: its roles or the user resolve it",
                    proposal.id.0
                )));
            }
            if proposal.author.role == KnowledgeRole::Role
                && proposal.author.role_id.as_deref() == Some(role.id.as_str())
            {
                return Err(DaemonError::Rejected(format!(
                    "{} is your own proposal: it needs the user",
                    proposal.id.0
                )));
            }
            Ok(())
        }
        KnowledgeRole::Orchestrator => {
            let own_run = resolver_run
                .ok_or_else(|| DaemonError::Rejected("orchestrator without a plan".into()))?;
            let own = proposal.author.role == KnowledgeRole::Orchestrator
                && (proposal.author.agent_id == resolver.agent_id
                    || proposal.source.run_id.as_ref() == Some(own_run));
            if own {
                return Err(DaemonError::Rejected(format!(
                    "{} is your own proposal: it needs the user",
                    proposal.id.0
                )));
            }
            let source = proposal.source.run_id.as_ref();
            let in_family = source == Some(own_run)
                || source
                    .and_then(|source| find_run(&snapshot.runs, source))
                    .is_some_and(|run| run.parent.as_ref() == Some(own_run));
            if in_family {
                Ok(())
            } else {
                Err(DaemonError::Rejected(format!(
                    "{} comes from another plan: its orchestrator or the user resolves it",
                    proposal.id.0
                )))
            }
        }
    }
}

impl Daemon {
    /// An orchestrator's launch context: the workspace line, the plan family
    /// and the workspace knowledge.
    pub(crate) fn plan_context(&self, snapshot: &Snapshot, run: &Run) -> crate::PlanContext {
        let workspace_id = workspace_key(&run.root, &run.id);
        let display_name = snapshot
            .workspace_settings
            .iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .and_then(|settings| settings.display_name.as_deref());
        let workspace = if run.root.trim().is_empty() {
            String::new()
        } else {
            let root = run.root.trim().replace('\\', "/");
            let folder = root.trim_end_matches('/').rsplit('/').next().unwrap_or("");
            crate::workspace_line(display_name, folder, &run.root)
        };
        crate::PlanContext {
            workspace,
            family: crate::family::plan_family_context(snapshot, run),
            knowledge: self.knowledge_block(snapshot, run, Audience::Orchestrator, None),
            auto_accept_stages: run
                .settings
                .effective_auto_accept_stages(&snapshot.settings),
            auto_accept_knowledge: run
                .settings
                .effective_auto_accept_knowledge(&snapshot.settings),
            journal_id: self.instance_id.clone(),
            testing: Some(sambl_wire::effective_testing(
                &snapshot.settings,
                snapshot
                    .workspace_settings
                    .iter()
                    .find(|settings| settings.workspace_id == workspace_id),
                &run.settings,
            )),
            notes: {
                let cloud_default = snapshot
                    .workspace_settings
                    .iter()
                    .find(|settings| settings.workspace_id == workspace_id)
                    .is_some_and(sambl_wire::WorkspaceSettings::cloud_by_default);
                let notes = crate::plan_notes::notes_section(&snapshot.runs, run);
                if cloud_default {
                    format!("{}\n{notes}", crate::cloud_default::CLOUD_DEFAULT_LINE)
                } else {
                    notes
                }
            },
            fork: Self::fork_context(run),
        }
    }

    /// The knowledge block for a session of `run` without a stage (an
    /// orchestrator or an ad-hoc agent): pins, references in the plan notes
    /// and the implementor order ([`Focus::plan`]).
    pub(crate) fn knowledge_block(
        &self,
        snapshot: &Snapshot,
        run: &Run,
        audience: Audience,
        repos: Option<&[String]>,
    ) -> String {
        let focus = Focus::plan(plan_notes_text(&snapshot.runs, run));
        self.knowledge_rendered(snapshot, run, audience, repos, &focus)
            .text
    }

    /// `KnowledgePreview`: the knowledge text a worker brief of `stage_id`
    /// (or without one, of any stage without repos) or the orchestrator
    /// context of `run_id` would get now, built the way the brief builds
    /// it, with how it filled each budget. Changes nothing.
    pub(crate) fn knowledge_preview(
        &self,
        run_id: &RunId,
        stage_id: Option<&StageId>,
        audience: KnowledgeAudience,
    ) -> Result<KnowledgeBlockPreview, DaemonError> {
        let snapshot = self.journal.lean_snapshot()?;
        let run = find_run(&snapshot.runs, run_id)
            .ok_or_else(|| DaemonError::Rejected(format!("unknown run {}", run_id.0)))?;
        let stage = stage_id
            .map(|stage_id| {
                snapshot
                    .stages
                    .iter()
                    .filter(|_| run.pipeline.stages.contains(stage_id))
                    .find(|stage| &stage.id == stage_id)
                    .ok_or_else(|| {
                        DaemonError::Rejected(format!(
                            "unknown stage {} in {}",
                            stage_id.0, run_id.0
                        ))
                    })
            })
            .transpose()?;
        let notes = plan_notes_text(&snapshot.runs, run);
        // A worker block has no index (`worker_more_line`): no index budget.
        let (rendered, block, body_cap, index_cap) = match audience {
            KnowledgeAudience::Worker => {
                let repos = stage.and_then(|stage| worker_repos(run, stage));
                let focus = match stage {
                    Some(stage) => Focus::stage(run, stage, notes),
                    None => Focus::plan(notes),
                };
                let rendered =
                    self.knowledge_rendered(&snapshot, run, Audience::Worker, repos, &focus);
                let block = worker_knowledge_text(&rendered.text, None);
                (rendered, block, KNOWLEDGE_WORKER_CAP, 0)
            }
            KnowledgeAudience::Orchestrator => {
                let block = self.plan_context(&snapshot, run).knowledge;
                let rendered = self.knowledge_rendered(
                    &snapshot,
                    run,
                    Audience::Orchestrator,
                    None,
                    &Focus::plan(notes),
                );
                (
                    rendered,
                    block,
                    KNOWLEDGE_ORCHESTRATOR_CAP,
                    KNOWLEDGE_INDEX_CAP,
                )
            }
        };
        Ok(KnowledgeBlockPreview {
            audience,
            block,
            full: rendered.full,
            index_only: rendered.index_only,
            body_chars: rendered.body_chars,
            body_cap,
            index_chars: rendered.index_chars,
            index_cap,
            entries: rendered.entries,
        })
    }

    /// [`render_parts`] of `run`'s workspace knowledge ([`run_knowledge`])
    /// for `focus`.
    pub(crate) fn knowledge_rendered(
        &self,
        snapshot: &Snapshot,
        run: &Run,
        audience: Audience,
        repos: Option<&[String]>,
        focus: &Focus,
    ) -> Rendered {
        let entries = run_knowledge(snapshot, run);
        self.render_knowledge(snapshot, run, &entries, audience, repos, focus)
    }

    /// [`render_parts`] of `entries` (some of [`run_knowledge`]) for a
    /// session of `run`.
    pub(crate) fn render_knowledge(
        &self,
        snapshot: &Snapshot,
        run: &Run,
        entries: &[KnowledgeEntry],
        audience: Audience,
        repos: Option<&[String]>,
        focus: &Focus,
    ) -> Rendered {
        self.render_knowledge_capped(
            snapshot,
            run,
            entries,
            audience,
            repos,
            focus,
            audience_cap(audience),
        )
    }

    /// [`Self::render_knowledge`] with bodies cap `cap` instead of the
    /// audience's ([`audience_cap`]): a launch whose command line would be
    /// too long ([`crate::cmdline`]).
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn render_knowledge_capped(
        &self,
        snapshot: &Snapshot,
        run: &Run,
        entries: &[KnowledgeEntry],
        audience: Audience,
        repos: Option<&[String]>,
        focus: &Focus,
        cap: usize,
    ) -> Rendered {
        if entries.is_empty() {
            return Rendered::default();
        }
        let workspace_id = workspace_key(&run.root, &run.id);
        render_parts(
            entries,
            audience,
            &workspace_label(snapshot, &workspace_id, &run.root),
            &run.root,
            repos,
            focus,
            cap,
            Self::now_millis(),
        )
    }

    /// `KnowledgePropose`. Reports the new proposal and, when auto-accept
    /// resolved it at once, the entry it wrote.
    pub(crate) fn propose_knowledge(
        &mut self,
        cmd: Command,
    ) -> Result<ProposedKnowledge, DaemonError> {
        let Command::KnowledgePropose {
            run_id,
            agent_id,
            attempt_id: _,
            target,
            retire,
            section,
            title,
            body,
            paths,
            repos,
            risky,
            test_commands,
            reason,
            anchors,
            scope,
        } = cmd
        else {
            return Err(DaemonError::Rejected("not a knowledge proposal".into()));
        };
        let snapshot = self.journal.lean_snapshot()?;
        // A role pane's run ID is no plan: the role's workspace, no plan.
        let plan = find_run(&snapshot.runs, &run_id);
        let workspace_id = match (plan, role_of_run(&snapshot, &run_id)) {
            (Some(run), _) => workspace_key(&run.root, &run.id),
            (None, Some(role)) => role.workspace_id.clone(),
            (None, None) => return Err(DaemonError::Rejected(format!("unknown run {}", run_id.0))),
        };
        let reason = reason.trim().to_string();
        if reason.is_empty() {
            return Err(DaemonError::Rejected(
                "a knowledge proposal needs a reason: what you had to discover and how you verified it".into(),
            ));
        }
        let pending = snapshot
            .knowledge_proposals
            .iter()
            .filter(|proposal| proposal.workspace_id == workspace_id)
            .count();
        if pending >= KNOWLEDGE_PENDING_MAX {
            return Err(DaemonError::Rejected(format!(
                "{pending} knowledge proposals are pending in this workspace; resolve pending proposals first"
            )));
        }
        let target_entry = match &target {
            Some(id) => {
                let entry = snapshot
                    .knowledge
                    .iter()
                    .find(|entry| entry.id == *id && entry.workspace_id == workspace_id)
                    .ok_or_else(|| {
                        DaemonError::Rejected(format!(
                            "unknown knowledge entry {} in this workspace",
                            id.0
                        ))
                    })?;
                if entry.status != KnowledgeStatus::Active {
                    return Err(DaemonError::Rejected(format!(
                        "knowledge entry {} is retired",
                        id.0
                    )));
                }
                Some(entry.clone())
            }
            None if retire => return Err(DaemonError::Rejected("name the entry to retire".into())),
            None => None,
        };
        // Retiring keeps the target's content: only the decision is proposed.
        let (section, title, body, paths, repos, risky, test_commands, anchors) =
            match (&target_entry, retire) {
                (Some(entry), true) => (
                    entry.section,
                    entry.title.clone(),
                    entry.body.clone(),
                    entry.paths.clone(),
                    entry.repos.clone(),
                    entry.risky.clone(),
                    entry.test_commands.clone(),
                    entry.anchors.clone(),
                ),
                _ => {
                    let (title, risky, test_commands) =
                        checked_structure(section, &title, risky.as_ref(), test_commands.as_ref())?;
                    let known = workspace_repos(&snapshot, &workspace_id);
                    let (title, body, paths, repos) = validate_fields(
                        Fields {
                            title: &title,
                            body: &body,
                            paths: &paths,
                            repos: &repos,
                            optional_body: test_commands.is_some(),
                        },
                        known.as_deref(),
                    )?;
                    let anchors = normalize_anchors(&anchors)?;
                    require_links(section, &paths, &anchors)?;
                    (
                        section,
                        title,
                        body,
                        paths,
                        repos,
                        risky,
                        test_commands,
                        anchors,
                    )
                }
            };
        refuse_secrets(&[&reason])?;
        let (author, source) = author_for(&snapshot, agent_id.as_ref(), Some(&run_id));
        let role = author_role(&snapshot, &author);
        if let Some(role) = role.filter(|role| role.workspace_id != workspace_id) {
            return Err(DaemonError::Rejected(format!(
                "plan {} is not in the workspace of {}",
                run_id.0, role.id
            )));
        }
        if author.role != KnowledgeRole::Role && plan.is_none() {
            return Err(DaemonError::Rejected(format!("unknown run {}", run_id.0)));
        }
        // Absent, a replacement keeps its target's scope; a retirement
        // always does.
        let scope = match (scope, &target_entry) {
            (_, Some(entry)) if retire => entry.scope.clone(),
            (None, Some(entry)) => entry.scope.clone(),
            (None, None) => None,
            (Some(scope), _) => scope,
        };
        // Who sees and scopes like the user: the user and roles.
        let own_run = match author.role {
            KnowledgeRole::User | KnowledgeRole::Auto | KnowledgeRole::Role => None,
            _ => source
                .run_id
                .as_ref()
                .and_then(|source| find_run(&snapshot.runs, source))
                .or(plan),
        };
        if let Some(entry) = &target_entry {
            if let (Some(own), Some(scoped)) = (own_run, &entry.scope) {
                if !crate::knowledge_sync::in_origin_family(&snapshot, own, &scoped.run_id) {
                    return Err(DaemonError::Rejected(format!(
                        "{} belongs to plan {}: only that plan and its subplans see or change it",
                        entry.id.0, scoped.run_id.0
                    )));
                }
            }
            if entry.scope.is_none() && scope.is_some() {
                return Err(DaemonError::Rejected(format!(
                    "{} is workspace-wide: propose a new entry with --plan for knowledge only your plan needs (only the user narrows an entry, with `sambl workspace knowledge edit {} --plan <run>`)",
                    entry.id.0, entry.id.0
                )));
            }
        }
        checked_scope(&snapshot, &workspace_id, scope.as_ref(), own_run)?;
        // Compared with what the proposer sees; a retirement adds nothing.
        let visible = match own_run.or(plan).filter(|_| role.is_none()) {
            Some(run) => crate::knowledge_lint::visible_knowledge(&snapshot, run),
            None => snapshot
                .knowledge
                .iter()
                .filter(|entry| {
                    entry.workspace_id == workspace_id && entry.status == KnowledgeStatus::Active
                })
                .cloned()
                .collect(),
        };
        let duplicates = if retire {
            Vec::new()
        } else {
            crate::knowledge_lint::possible_duplicates(
                &title,
                &body,
                &visible,
                target_entry.as_ref().map(|entry| &entry.id),
            )
        };
        let origin = self.proposal_origin(&snapshot, &source);
        let proposal = KnowledgeProposal {
            id: KnowledgeProposalId(self.fresh_id("kp")),
            workspace_id: workspace_id.clone(),
            base_version: target_entry.as_ref().map(|entry| entry.version),
            target,
            retire,
            section,
            title,
            body,
            paths,
            repos,
            risky,
            test_commands,
            reason,
            author: author.clone(),
            source: source.clone(),
            proposed_at: Self::now_millis().to_string(),
            status: ProposalStatus::Pending,
            resolved_by: None,
            resolved_at: None,
            resolution_note: None,
            anchors,
            origin,
            scope,
            possible_duplicates: duplicates.iter().map(|(id, _)| id.clone()).collect(),
        };
        let mut seqs = vec![self.journal.append(&Event::KnowledgeProposed {
            proposal: proposal.clone(),
        })?];
        // Under auto-accept it is resolved at once, through every check a
        // manual accept runs; one that fails any of them stays pending, and
        // so does a new entry with possible duplicates (the orchestrator or
        // the user decides whether it says something new).
        let mut accepted_as = None;
        let source_settings = source
            .run_id
            .as_ref()
            .and_then(|source| find_run(&snapshot.runs, source))
            .map(|run| run.settings.clone())
            .unwrap_or_default();
        let auto_accept = source_settings.effective_auto_accept_knowledge(&snapshot.settings);
        let held = auto_accept && proposal.target.is_none() && !duplicates.is_empty();
        if held {
            tracing::info!(
                proposal = %proposal.id.0,
                duplicates = ?proposal.possible_duplicates,
                "knowledge proposal has possible duplicates; it stays pending"
            );
        } else if auto_accept {
            let snapshot = self.journal.lean_snapshot()?;
            match self.accept_proposal(
                &snapshot,
                &proposal,
                &KnowledgeAuthor::auto(),
                KnowledgeEdit::default(),
                Some("auto-accepted (auto_accept_knowledge is on)".into()),
            ) {
                Ok((entry_id, accepted)) => {
                    seqs.extend(accepted);
                    accepted_as = Some(entry_id);
                }
                Err(error) => tracing::info!(
                    proposal = %proposal.id.0,
                    %error,
                    "knowledge proposal not auto-accepted; it stays pending"
                ),
            }
        }
        // The source plan's orchestrator reviews it, unless it proposed it.
        // A role's proposal without a plan waits for the user (the
        // knowledge-proposals item) or another role.
        let notice_run = source
            .run_id
            .clone()
            .or_else(|| plan.map(|run| run.id.clone()));
        if accepted_as.is_some() {
            if let Some(notice_run) =
                notice_run.filter(|_| author.role != KnowledgeRole::Orchestrator)
            {
                let subject = format!(
                    "Knowledge {} ({}: \"{}\") was auto-accepted",
                    proposal.id.0,
                    proposal.section.as_str(),
                    proposal.title
                );
                let body = format!(
                    "{subject}: auto_accept_knowledge is on for this plan, so it is active workspace knowledge now. Reason given: {}\nCheck it with `sambl workspace knowledge show`; ask the user to edit or retire it if it is wrong.",
                    proposal.reason
                );
                seqs.push(self.daemon_notice(
                    &notice_run,
                    "knowledge_auto_accepted",
                    subject,
                    body,
                )?);
            }
        } else if let Some(notice_run) =
            notice_run.filter(|_| author.role != KnowledgeRole::Orchestrator)
        {
            let who = match (author.role, &source.attempt_id, &author.agent_id) {
                (KnowledgeRole::Worker, Some(attempt), _) => format!("Worker {attempt}"),
                (KnowledgeRole::User, _, _) => "The user".to_string(),
                (KnowledgeRole::Role, _, _) => format!("Role {}", author.label()),
                (_, _, Some(agent)) => format!("Agent {}", agent.0),
                _ => "An agent".to_string(),
            };
            let mut what = match (&proposal.target, proposal.retire) {
                (Some(target), true) => format!("retiring {}", target.0),
                (Some(target), false) => format!("an update of {}", target.0),
                (None, _) => "a new entry".to_string(),
            };
            let was_scoped = target_entry
                .as_ref()
                .is_some_and(|entry| entry.scope.is_some());
            match &proposal.scope {
                Some(scope) => what.push_str(&format!(
                    " scoped to plan {} (on land: {})",
                    scope.run_id.0,
                    scope.on_land.as_str()
                )),
                None if was_scoped && !proposal.retire => {
                    what.push_str(", widened to the whole workspace")
                }
                None => {}
            }
            let subject = format!(
                "{who} proposed knowledge {} ({}: \"{}\")",
                proposal.id.0,
                proposal.section.as_str(),
                proposal.title
            );
            let ids = |sep: &str| {
                proposal
                    .possible_duplicates
                    .iter()
                    .map(|id| id.0.as_str())
                    .collect::<Vec<_>>()
                    .join(sep)
            };
            let duplicates_note = match (proposal.possible_duplicates.is_empty(), &proposal.target) {
                (true, _) => String::new(),
                (false, None) => format!(
                    "\nPossible duplicate of {}{}: accept it only if it says something they do not; else reject it and have the proposer use --replace (read them with `sambl workspace knowledge show {}`).",
                    ids(", "),
                    if held { " (so auto-accept left it pending)" } else { "" },
                    ids(" ")
                ),
                (false, Some(_)) => format!(
                    "\nAlso similar to {}: consider retiring them once it is accepted.",
                    ids(", ")
                ),
            };
            let body = format!(
                "{subject}, {what}. Reason: {}{duplicates_note}\nReview: sambl workspace knowledge show --pending, then `sambl workspace knowledge accept {id}` (optionally with --title/--body to fix the wording) when the report shows it worked, or `sambl workspace knowledge reject {id} --note '...'` for guesses, one-off facts and duplicates.",
                proposal.reason,
                id = proposal.id.0
            );
            seqs.push(self.daemon_notice(&notice_run, "knowledge_proposed", subject, body)?);
        }
        seqs.extend(self.knowledge_attention(&workspace_id)?);
        let hints = crate::knowledge_lint::propose_hints(&proposal, &duplicates, &visible, held);
        Ok(ProposedKnowledge {
            proposal_id: proposal.id,
            knowledge_id: accepted_as,
            seqs,
            possible_duplicates: duplicates,
            hints,
        })
    }

    /// `KnowledgeResolve`.
    pub(crate) fn resolve_knowledge(
        &mut self,
        proposal_id: KnowledgeProposalId,
        accept: bool,
        by: Option<AgentId>,
        edit: Option<KnowledgeEdit>,
        note: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let snapshot = self.journal.lean_snapshot()?;
        let proposal = self
            .journal
            .knowledge_proposals(false)?
            .into_iter()
            .find(|proposal| proposal.id == proposal_id)
            .ok_or_else(|| {
                DaemonError::Rejected(format!("unknown knowledge proposal {}", proposal_id.0))
            })?;
        if proposal.status != ProposalStatus::Pending {
            return Err(DaemonError::Rejected(format!(
                "knowledge proposal {} is already {}",
                proposal_id.0,
                serde_json::to_value(proposal.status)
                    .ok()
                    .and_then(|value| value.as_str().map(str::to_string))
                    .unwrap_or_default()
            )));
        }
        let (resolver, resolver_source) = author_for(&snapshot, by.as_ref(), None);
        can_resolve(
            &snapshot,
            &resolver,
            resolver_source.run_id.as_ref(),
            &proposal,
        )?;
        if accept {
            can_rescope(
                &snapshot,
                &resolver,
                resolver_source.run_id.as_ref(),
                &proposal,
            )?;
        }
        let note = note
            .map(|note| note.trim().to_string())
            .filter(|note| !note.is_empty());
        if let Some(note) = &note {
            refuse_secrets(&[note])?;
        }
        if accept {
            return self
                .accept_proposal(
                    &snapshot,
                    &proposal,
                    &resolver,
                    edit.unwrap_or_default(),
                    note,
                )
                .map(|(_, seqs)| seqs);
        }
        let mut seqs = vec![self.journal.append(&Event::KnowledgeProposalResolved {
            workspace_id: proposal.workspace_id.clone(),
            proposal_id: proposal.id.clone(),
            status: ProposalStatus::Rejected,
            by: resolver,
            at: Self::now_millis().to_string(),
            note,
        })?];
        seqs.extend(self.knowledge_attention(&proposal.workspace_id)?);
        Ok(seqs)
    }

    /// Accept a pending `proposal` as `resolver`: the version check, field
    /// validation, secret scan and active cap all run before anything is
    /// journaled, so a refusal leaves the proposal pending.
    fn accept_proposal(
        &mut self,
        snapshot: &Snapshot,
        proposal: &KnowledgeProposal,
        resolver: &KnowledgeAuthor,
        edit: KnowledgeEdit,
        note: Option<String>,
    ) -> Result<(KnowledgeId, Vec<u64>), DaemonError> {
        let now = Self::now_millis().to_string();
        let workspace_id = proposal.workspace_id.clone();
        let resolved = |status| Event::KnowledgeProposalResolved {
            workspace_id: workspace_id.clone(),
            proposal_id: proposal.id.clone(),
            status,
            by: resolver.clone(),
            at: now.clone(),
            note: note.clone(),
        };
        let target = match &proposal.target {
            Some(id) => {
                let entry = snapshot
                    .knowledge
                    .iter()
                    .find(|entry| entry.id == *id)
                    .cloned()
                    .ok_or_else(|| {
                        DaemonError::Rejected(format!("unknown knowledge entry {}", id.0))
                    })?;
                if Some(entry.version) != proposal.base_version {
                    return Err(DaemonError::Rejected(format!(
                        "entry {} changed since {} was proposed; propose again",
                        id.0, proposal.id.0
                    )));
                }
                Some(entry)
            }
            None => None,
        };
        let (section, title, body, paths, repos, risky, test_commands, anchors) = if proposal.retire
        {
            (
                proposal.section,
                proposal.title.clone(),
                proposal.body.clone(),
                proposal.paths.clone(),
                proposal.repos.clone(),
                proposal.risky.clone(),
                proposal.test_commands.clone(),
                proposal.anchors.clone(),
            )
        } else {
            let section = edit.section.unwrap_or(proposal.section);
            let (title, risky, test_commands) = checked_structure(
                section,
                edit.title.as_deref().unwrap_or(&proposal.title),
                edit.risky.as_ref().or(proposal.risky.as_ref()),
                edit.test_commands
                    .as_ref()
                    .or(proposal.test_commands.as_ref()),
            )?;
            let known = workspace_repos(snapshot, &workspace_id);
            let (title, body, paths, repos) = validate_fields(
                Fields {
                    title: &title,
                    body: edit.body.as_deref().unwrap_or(&proposal.body),
                    paths: edit.paths.as_deref().unwrap_or(&proposal.paths),
                    repos: edit.repos.as_deref().unwrap_or(&proposal.repos),
                    optional_body: test_commands.is_some(),
                },
                known.as_deref(),
            )?;
            let anchors = normalize_anchors(edit.anchors.as_ref().unwrap_or(&proposal.anchors))?;
            (
                section,
                title,
                body,
                paths,
                repos,
                risky,
                test_commands,
                anchors,
            )
        };
        // Knowledge follows its code: made on an unlanded plan branch, the
        // entry is limited to that plan, and other plans keep the version
        // they had.
        let origin = self.accepted_origin(snapshot, proposal.origin.clone());
        let pending = origin.as_ref().is_some_and(KnowledgeOrigin::pending);
        let landed_version = |entry: &KnowledgeEntry| -> Option<Box<KnowledgeEntry>> {
            if !pending {
                None
            } else if knowledge_pending_landing(entry) {
                entry.landed_version.clone()
            } else {
                Some(Box::new(KnowledgeEntry {
                    landed_version: None,
                    ..entry.clone()
                }))
            }
        };
        // A replacement takes the proposal's scope (none widens it to the
        // workspace); a retirement keeps the entry's.
        if !proposal.retire {
            check_active_cap(
                snapshot,
                &workspace_id,
                proposal.scope.as_ref(),
                target.as_ref(),
            )?;
        }
        let entry = match target {
            Some(entry) if proposal.retire => KnowledgeEntry {
                status: KnowledgeStatus::Retired,
                version: entry.version + 1,
                author: proposal.author.clone(),
                accepted_by: Some(resolver.clone()),
                updated_at: now.clone(),
                landed_version: landed_version(&entry),
                origin,
                needs_review: None,
                ..entry
            },
            Some(entry) => KnowledgeEntry {
                section,
                title,
                body,
                paths,
                repos,
                risky,
                test_commands,
                version: entry.version + 1,
                author: proposal.author.clone(),
                accepted_by: Some(resolver.clone()),
                source: proposal.source.clone(),
                updated_at: now.clone(),
                verified_at: now.clone(),
                stale: None,
                landed_version: landed_version(&entry),
                anchors,
                origin,
                needs_review: None,
                retired_reason: None,
                verified_evidence: None,
                verified_by: None,
                release_asked: None,
                scope: proposal.scope.clone(),
                ..entry
            },
            None => KnowledgeEntry {
                pinned: false,
                id: KnowledgeId(self.fresh_id("kn")),
                workspace_id: workspace_id.clone(),
                section,
                title,
                body,
                paths,
                repos,
                risky,
                test_commands,
                status: KnowledgeStatus::Active,
                version: 1,
                author: proposal.author.clone(),
                accepted_by: Some(resolver.clone()),
                source: proposal.source.clone(),
                created_at: now.clone(),
                updated_at: now.clone(),
                verified_at: now.clone(),
                stale: None,
                anchors,
                origin,
                landed_version: None,
                needs_review: None,
                retired_reason: None,
                verified_evidence: None,
                scope: proposal.scope.clone(),
                verified_by: None,
                released: None,
                release_asked: None,
            },
        };
        let mut seqs = vec![self.journal.append(&resolved(ProposalStatus::Accepted))?];
        seqs.push(self.journal.append(&Event::KnowledgeEntryWritten {
            entry: Box::new(entry.clone()),
        })?);
        // Other pending proposals for the same entry are now out of date.
        if let Some(target) = &proposal.target {
            for other in snapshot
                .knowledge_proposals
                .iter()
                .filter(|other| other.id != proposal.id && other.target.as_ref() == Some(target))
            {
                seqs.push(self.journal.append(&Event::KnowledgeProposalResolved {
                    workspace_id: workspace_id.clone(),
                    proposal_id: other.id.clone(),
                    status: ProposalStatus::Superseded,
                    by: resolver.clone(),
                    at: now.clone(),
                    note: Some(format!("superseded by {}", proposal.id.0)),
                })?);
            }
        }
        seqs.extend(self.knowledge_attention(&workspace_id)?);
        let entry_id = entry.id.clone();
        self.notify_knowledge_updated(&workspace_id, &[entry]);
        Ok((entry_id, seqs))
    }

    /// `KnowledgeWrite`: the user's direct add, edit or retire.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_knowledge(
        &mut self,
        workspace_id: String,
        entry_id: Option<KnowledgeId>,
        section: KnowledgeSection,
        title: String,
        body: String,
        paths: Vec<String>,
        repos: Vec<String>,
        risky: Option<RiskyPath>,
        test_commands: Option<TestCommands>,
        retire: bool,
        by: Option<AgentId>,
        anchors: KnowledgeAnchors,
        scope: Option<Option<KnowledgeScope>>,
    ) -> Result<Vec<u64>, DaemonError> {
        if by.is_some() {
            return Err(DaemonError::Rejected(
                "agents propose; use `sambl workspace knowledge propose`".into(),
            ));
        }
        let snapshot = self.journal.lean_snapshot()?;
        if workspace_runs(&snapshot, &workspace_id).is_empty() {
            return Err(DaemonError::Rejected(format!(
                "unknown workspace {workspace_id}"
            )));
        }
        let now = Self::now_millis().to_string();
        let current = match &entry_id {
            Some(id) => Some(
                snapshot
                    .knowledge
                    .iter()
                    .find(|entry| entry.id == *id && entry.workspace_id == workspace_id)
                    .cloned()
                    .ok_or_else(|| {
                        DaemonError::Rejected(format!(
                            "unknown knowledge entry {} in this workspace",
                            id.0
                        ))
                    })?,
            ),
            None if retire => return Err(DaemonError::Rejected("name the entry to retire".into())),
            None => None,
        };
        let entry = match current {
            Some(entry) if retire => {
                if entry.status == KnowledgeStatus::Retired {
                    return Ok(Vec::new());
                }
                KnowledgeEntry {
                    status: KnowledgeStatus::Retired,
                    version: entry.version + 1,
                    author: KnowledgeAuthor::user(),
                    accepted_by: None,
                    updated_at: now.clone(),
                    // The user's decision holds for every plan.
                    origin: None,
                    landed_version: None,
                    needs_review: None,
                    ..entry
                }
            }
            current => {
                // Absent keeps the entry's scope; the user may scope to any
                // plan of the workspace, or widen with `null`.
                let scope = match scope {
                    Some(scope) => scope,
                    None => current.as_ref().and_then(|entry| entry.scope.clone()),
                };
                checked_scope(&snapshot, &workspace_id, scope.as_ref(), None)?;
                check_active_cap(&snapshot, &workspace_id, scope.as_ref(), current.as_ref())?;
                let (title, risky, test_commands) =
                    checked_structure(section, &title, risky.as_ref(), test_commands.as_ref())?;
                let known = workspace_repos(&snapshot, &workspace_id);
                let (title, body, paths, repos) = validate_fields(
                    Fields {
                        title: &title,
                        body: &body,
                        paths: &paths,
                        repos: &repos,
                        optional_body: test_commands.is_some(),
                    },
                    known.as_deref(),
                )?;
                let anchors = normalize_anchors(&anchors)?;
                match current {
                    Some(entry) => KnowledgeEntry {
                        section,
                        title,
                        body,
                        paths,
                        repos,
                        risky,
                        test_commands,
                        status: KnowledgeStatus::Active,
                        version: entry.version + 1,
                        author: KnowledgeAuthor::user(),
                        accepted_by: None,
                        updated_at: now.clone(),
                        verified_at: now.clone(),
                        stale: None,
                        anchors,
                        origin: None,
                        landed_version: None,
                        needs_review: None,
                        retired_reason: None,
                        verified_evidence: None,
                        verified_by: None,
                        release_asked: None,
                        scope,
                        ..entry
                    },
                    None => KnowledgeEntry {
                        pinned: false,
                        id: KnowledgeId(self.fresh_id("kn")),
                        workspace_id: workspace_id.clone(),
                        section,
                        title,
                        body,
                        paths,
                        repos,
                        risky,
                        test_commands,
                        status: KnowledgeStatus::Active,
                        version: 1,
                        author: KnowledgeAuthor::user(),
                        accepted_by: None,
                        source: KnowledgeSource::default(),
                        created_at: now.clone(),
                        updated_at: now.clone(),
                        verified_at: now.clone(),
                        stale: None,
                        anchors,
                        origin: None,
                        landed_version: None,
                        needs_review: None,
                        retired_reason: None,
                        verified_evidence: None,
                        scope,
                        verified_by: None,
                        released: None,
                        release_asked: None,
                    },
                }
            }
        };
        let mut seqs = vec![self.journal.append(&Event::KnowledgeEntryWritten {
            entry: Box::new(entry.clone()),
        })?];
        seqs.extend(self.knowledge_size_attention(&workspace_id)?);
        self.notify_knowledge_updated(&workspace_id, &[entry]);
        Ok(seqs)
    }

    /// `KnowledgeMark`: verify or flag stale. Content and version unchanged.
    /// Verifying clears `needs_review` and records the evidence; an agent
    /// verifying an entry an open landing review lists for re-verification
    /// must give evidence.
    pub(crate) fn mark_knowledge(
        &mut self,
        entry_id: KnowledgeId,
        verify: bool,
        stale_reason: Option<String>,
        by: Option<AgentId>,
        evidence: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let snapshot = self.journal.lean_snapshot()?;
        let entry = snapshot
            .knowledge
            .iter()
            .find(|entry| entry.id == entry_id)
            .cloned()
            .ok_or_else(|| {
                DaemonError::Rejected(format!("unknown knowledge entry {}", entry_id.0))
            })?;
        let (author, _) = author_for(&snapshot, by.as_ref(), None);
        let now = Self::now_millis().to_string();
        let stale_reason = stale_reason
            .map(|reason| reason.trim().to_string())
            .filter(|reason| !reason.is_empty());
        let evidence = evidence
            .map(|evidence| evidence.trim().to_string())
            .filter(|evidence| !evidence.is_empty());
        if let Some(evidence) = &evidence {
            if !verify {
                return Err(DaemonError::Rejected("--evidence goes with verify".into()));
            }
            if chars(evidence) > KNOWLEDGE_BODY_MAX {
                return Err(DaemonError::Rejected(format!(
                    "evidence is longer than {KNOWLEDGE_BODY_MAX} characters; say what you ran and what it showed"
                )));
            }
            refuse_secrets(&[evidence])?;
        }
        if verify && evidence.is_none() && by.is_some() {
            if let Some(review) = snapshot.knowledge_reviews.iter().find(|review| {
                review.is_open()
                    && review
                        .group(KnowledgeReviewGroup::ReVerify)
                        .any(|item| item.entry_id == entry_id)
            }) {
                return Err(DaemonError::Rejected(format!(
                    "{id} is in the re-verify group of knowledge review {review_id} (plan {run}): run its command or check on the landed code, then `sambl workspace knowledge verify {id} --evidence '<what you ran and what it showed>'`",
                    id = entry_id.0,
                    review_id = review.id,
                    run = review.run_id.0
                )));
            }
        }
        let entry = match (verify, stale_reason) {
            (true, None) => KnowledgeEntry {
                verified_at: now,
                stale: None,
                needs_review: None,
                verified_evidence: evidence,
                verified_by: Some(author),
                ..entry
            },
            (false, Some(reason)) => {
                refuse_secrets(&[&reason])?;
                KnowledgeEntry {
                    stale: Some(StaleMark {
                        reason,
                        at: now,
                        by: author,
                    }),
                    ..entry
                }
            }
            (true, Some(_)) => {
                return Err(DaemonError::Rejected(
                    "verify or flag stale, not both".into(),
                ))
            }
            (false, None) => {
                return Err(DaemonError::Rejected(
                    "flagging an entry stale needs a reason".into(),
                ))
            }
        };
        Ok(vec![self.journal.append(
            &Event::KnowledgeEntryWritten {
                entry: Box::new(entry),
            },
        )?])
    }

    /// `KnowledgeShow`: entries (`kn-`, retired too) and proposals (`kp-`,
    /// resolved too) by id, from any caller: `{entries, proposals,
    /// missing}`, in the order asked.
    pub(crate) fn knowledge_show(&self, ids: &[String]) -> Result<serde_json::Value, DaemonError> {
        let entries = self.journal.knowledge()?;
        let proposals = self.journal.knowledge_proposals(false)?;
        let (mut found_entries, mut found_proposals, mut missing) =
            (Vec::new(), Vec::new(), Vec::new());
        for id in ids {
            let id = id.trim();
            if let Some(entry) = entries.iter().find(|entry| entry.id.0 == id) {
                found_entries.push(entry.clone());
            } else if let Some(proposal) = proposals.iter().find(|proposal| proposal.id.0 == id) {
                found_proposals.push(proposal.clone());
            } else {
                missing.push(id.to_string());
            }
        }
        Ok(serde_json::json!({
            "entries": found_entries,
            "proposals": found_proposals,
            "missing": missing,
        }))
    }

    /// `KnowledgePin`: the user pins or unpins an entry. Content, version
    /// and dates are unchanged; nothing is journaled when it already is.
    pub(crate) fn pin_knowledge(
        &mut self,
        entry_id: KnowledgeId,
        pinned: bool,
        by: Option<AgentId>,
    ) -> Result<Vec<u64>, DaemonError> {
        if by.is_some() {
            return Err(DaemonError::Rejected(
                "only the user pins knowledge; name the entry id in your stage spec or plan notes instead".into(),
            ));
        }
        let snapshot = self.journal.lean_snapshot()?;
        let entry = snapshot
            .knowledge
            .iter()
            .find(|entry| entry.id == entry_id)
            .cloned()
            .ok_or_else(|| {
                DaemonError::Rejected(format!("unknown knowledge entry {}", entry_id.0))
            })?;
        if pinned && entry.status == KnowledgeStatus::Retired {
            return Err(DaemonError::Rejected(format!(
                "{} is retired; edit it to bring it back before pinning",
                entry_id.0
            )));
        }
        if entry.pinned == pinned {
            return Ok(Vec::new());
        }
        // Content is unchanged: live orchestrators are not told.
        let entry = KnowledgeEntry { pinned, ..entry };
        Ok(vec![self.journal.append(
            &Event::KnowledgeEntryWritten {
                entry: Box::new(entry),
            },
        )?])
    }

    /// Keep one `knowledge-proposals` attention item per workspace while
    /// proposals are pending, and the `knowledge-size` item in step
    /// ([`Self::knowledge_size_attention`]).
    pub(crate) fn knowledge_attention(
        &mut self,
        workspace_id: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = self.knowledge_size_attention(workspace_id)?;
        seqs.extend(self.proposals_attention(workspace_id)?);
        Ok(seqs)
    }

    fn proposals_attention(&mut self, workspace_id: &str) -> Result<Vec<u64>, DaemonError> {
        let snapshot = self.journal.lean_snapshot()?;
        let id = knowledge_attention_id(workspace_id);
        let open = snapshot.attention.iter().find(|item| item.id == id);
        let pending: Vec<&KnowledgeProposal> = snapshot
            .knowledge_proposals
            .iter()
            .filter(|proposal| proposal.workspace_id == workspace_id)
            .collect();
        if pending.is_empty() {
            return Ok(match open {
                Some(_) => vec![self.journal.append(&Event::AttentionCleared { id })?],
                None => Vec::new(),
            });
        }
        let runs = workspace_runs(&snapshot, workspace_id);
        let root = runs.first().map(|run| run.root.as_str()).unwrap_or("");
        let label = format!(
            "{} knowledge {} in {}",
            pending.len(),
            if pending.len() == 1 {
                "proposal"
            } else {
                "proposals"
            },
            workspace_label(&snapshot, workspace_id, root)
        );
        if open.is_some_and(|item| item.label == label) {
            return Ok(Vec::new());
        }
        let run_id = pending
            .last()
            .and_then(|proposal| proposal.source.run_id.clone())
            .or_else(|| runs.first().map(|run| run.id.clone()));
        Ok(vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id,
                label,
                run_id,
                kind: Some(ATTENTION_KNOWLEDGE_PROPOSALS.into()),
                ..Default::default()
            },
        })?])
    }

    /// Note `entries` in the pending knowledge digest of each live
    /// orchestrator and session agent of the workspace (`knowledge_digest`);
    /// nothing is typed. Not journaled (the entries are). Running workers
    /// are not told.
    pub(crate) fn notify_knowledge_updated(
        &mut self,
        workspace_id: &str,
        entries: &[KnowledgeEntry],
    ) {
        let Ok(runs) = self.journal.runs() else {
            return;
        };
        let Ok(agents) = self.journal.agents() else {
            return;
        };
        for run in runs
            .iter()
            .filter(|run| workspace_key(&run.root, &run.id) == workspace_id)
        {
            // Plan-scoped entries concern only their plan's family.
            let changed: Vec<&KnowledgeEntry> = entries
                .iter()
                .filter(|entry| {
                    entry.scope.as_ref().is_none_or(|scope| {
                        crate::knowledge_sync::in_family(&runs, run, &scope.run_id)
                    })
                })
                .collect();
            if changed.is_empty() {
                continue;
            }
            let recipients: Vec<AgentId> = if run.kind == RunKind::Session {
                agents
                    .iter()
                    .filter(|agent| agent.run_id == run.id && self.live_pty(&agent.id).is_some())
                    .filter(|agent| matches!(self.agent_cli(&agent.id), Ok(Some(_))))
                    .map(|agent| agent.id.clone())
                    .collect()
            } else {
                self.live_orchestrator(&run.id)
                    .ok()
                    .flatten()
                    .into_iter()
                    .collect()
            };
            for agent in recipients {
                self.knowledge_digests.note(&agent, &changed);
            }
        }
        let live: std::collections::HashSet<String> = self.ptys.keys().cloned().collect();
        self.knowledge_digests
            .retain(|agent| live.contains(&agent.0));
    }

    /// `agent`'s pending knowledge digest, marked seen (`AgentDigest`, the
    /// notice on its CLI's next command).
    pub(crate) fn take_knowledge_digest(&mut self, agent: &AgentId) -> Option<String> {
        self.knowledge_digests.take(agent)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str, section: KnowledgeSection, title: &str, body: &str) -> KnowledgeEntry {
        KnowledgeEntry {
            pinned: false,
            id: KnowledgeId(id.into()),
            workspace_id: "root:c:/w".into(),
            section,
            title: title.into(),
            body: body.into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            status: KnowledgeStatus::Active,
            version: 1,
            author: KnowledgeAuthor::user(),
            accepted_by: None,
            source: KnowledgeSource::default(),
            created_at: NOW.to_string(),
            updated_at: NOW.to_string(),
            verified_at: NOW.to_string(),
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

    // 2026-09-20T00:00:00Z
    const NOW: u64 = 1_789_862_400_000;

    #[test]
    fn dates_render_as_utc_days() {
        assert_eq!(date_of("0"), "1970-01-01");
        assert_eq!(date_of(&NOW.to_string()), "2026-09-20");
        assert_eq!(date_of("951782400000"), "2000-02-29");
    }

    #[test]
    fn secret_findings_catch_tokens_and_allow_locations() {
        let refused = [
            (
                "-----BEGIN RSA PRIVATE KEY-----\nabc\n-----END RSA PRIVATE KEY-----",
                "private key",
            ),
            ("aws AKIAIOSFODNN7EXAMPLF works", "AWS access key"),
            (
                "token ghp_abcdefghijklmnopqrstuvwxyz0123456789",
                "API token",
            ),
            ("glpat-abcdefghijklmnopqrstu", "API token"),
            ("xoxb-1234567890-abcdefghijkl", "API token"),
            ("OPENAI sk-proj0123456789abcdefghijkl", "API token"),
            ("sk_live_0123456789abcdefghijkl", "API token"),
            ("AIzaSyA1234567890abcdefghijklmnopqrstuv", "API key"),
            (
                "jwt eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl",
                "JWT",
            ),
            (
                "postgres://admin:hunter22@localhost:5432/db",
                "URL with credentials",
            ),
            ("DB_PASSWORD=hunter22", "password"),
            ("\"password\": \"s3cretpass\"", "password"),
            ("CLIENT_SECRET: abcdefgh", "secret"),
            ("GITHUB_TOKEN=abcdef123456", "token"),
            ("STRIPE_API_KEY = 1234567890", "API key"),
            (
                "DB_CONNECTION_STRING=Server=x;Password=y",
                "connection string",
            ),
        ];
        for (text, label) in refused {
            assert!(
                secret_findings(text).contains(&label),
                "{text:?} should be refused as {label}, got {:?}",
                secret_findings(text)
            );
        }
        let allowed = [
            "The dev DB password is in `.env.local` (`DB_PASSWORD`), copied from 1Password item 'Booking dev'.",
            "Set DB_PASSWORD=$DB_PASSWORD or ${DB_PASSWORD} or %DB_PASSWORD%",
            "PASSWORD=<your password>",
            "API_KEY=changeme",
            "TOKEN=***",
            "PASSWORD=short",
            "Open http://localhost:4200 and https://example.com/a:b",
            "npx ng test --watch=false --browsers=ChromeHeadless",
            "docker compose restart db; node local-dev/dev.cjs; web :4200, API :5001",
            "Use the task-runner: skip the sk-learn step",
            "AKIA prefix alone",
            "C:\\src\\booking\\local-dev",
        ];
        for text in allowed {
            assert!(
                secret_findings(text).is_empty(),
                "{text:?} should be allowed, got {:?}",
                secret_findings(text)
            );
        }
    }

    /// The key=value rule looks at the value's shape: code and references
    /// pass, literals in the same places are still refused (run-430106).
    #[test]
    fn secret_findings_skip_code_values_and_keep_literals() {
        let code = [
            "  token: string;",
            "  token: string | null;",
            "  password: string|null,",
            "  apiKey: boolean = false;",
            "  secret?: unknown; token: undefined",
            "const token = ++this.loadSeq;",
            "const password = args.password;",
            "this.showPassword = !this.showPassword;",
            "showPassword = !showPassword",
            "viewToken: answer?.viewToken,",
            "const tokenSpy = jasmine.createSpy('token');",
            "password: process.env.E2E_PASSWORD!,",
            "E2E_PASSWORD: process.env.E2E_PASSWORD,",
            "token = this.auth.token;",
            "const tokens = new Map<string, number>(); tokenMap: Map<string>",
            "X_CLIENT_SECRET=C:/Users/dev/secrets/client.json",
            "SECRET_FILE=C:\\work\\secrets\\client.json",
            "TOKEN_PATH=/etc/acme/token.json",
            "secretsDir: ./config/secrets",
            "PASSWORD_FILE=~/acme/password.txt",
            "password: $DB_PASS",
            "password=%DB_PASS%",
            "token = refreshed",
            "const resetToken = newToken;",
            "passwordLabel: translate(",
            "authToken: AuthToken",
            "false hits like token: string and showPassword = !showPassword",
        ];
        for text in code {
            assert!(
                secret_findings(text).is_empty(),
                "{text:?} is code, got {:?}",
                secret_findings(text)
            );
        }
        let literals = [
            ("  token: 'Xk9pL2mQ8vR4tY';", "token"),
            ("  token: \"string\";", "token"),
            ("const token = \"plainwords\";", "token"),
            ("const password = `hunterhunter`;", "password"),
            ("this.showPassword = Hunter22Pass;", "password"),
            ("viewToken: aB3dE5fG7hJ9,", "token"),
            ("X_CLIENT_SECRET=Zx81kLmN0pQr", "secret"),
            ("token = abcdefghijklmnopqrst", "token"),
            ("CLIENT_SECRET: abcdefgh", "secret"),
            ("DB_PASSWORD=hunter22", "password"),
            ("password: --Sup3rS3cret9", "password"),
        ];
        for (text, label) in literals {
            assert!(
                secret_findings(text).contains(&label),
                "{text:?} should be refused as {label}, got {:?}",
                secret_findings(text)
            );
        }
    }

    #[test]
    fn secret_hits_give_lines_and_value_spans() {
        let text = "fn main() {}\nconst key = 'ghp_0123456789abcdefghij0123456789ABCD';\n\nDB_PASSWORD=hunter22\n-----BEGIN RSA PRIVATE KEY-----\n";
        let hits = secret_hits(text);
        let shown: Vec<(&str, usize, Option<&str>)> = hits
            .iter()
            .map(|hit| {
                (
                    hit.label,
                    hit.line,
                    hit.value.clone().map(|span| &text[span]),
                )
            })
            .collect();
        assert_eq!(
            shown,
            vec![
                ("private key", 5, None),
                (
                    "API token",
                    2,
                    Some("ghp_0123456789abcdefghij0123456789ABCD")
                ),
                ("password", 4, Some("hunter22")),
            ]
        );
    }

    /// The UI's editor warns with the same scan; both run this fixture.
    #[test]
    fn secret_findings_agree_with_the_shared_ui_fixture() {
        let fixture: serde_json::Value =
            serde_json::from_str(include_str!("../../ui/src/knowledge-secrets.fixture.json"))
                .unwrap();
        for case in fixture["refused"].as_array().unwrap() {
            let text = case["text"].as_str().unwrap();
            let label = case["label"].as_str().unwrap();
            assert!(
                secret_findings(text).contains(&label),
                "{text:?} should be refused as {label}, got {:?}",
                secret_findings(text)
            );
        }
        for text in fixture["allowed"].as_array().unwrap() {
            let text = text.as_str().unwrap();
            assert!(
                secret_findings(text).is_empty(),
                "{text:?} should be allowed, got {:?}",
                secret_findings(text)
            );
        }
    }

    #[test]
    fn knowledge_render_respects_audience_repos_stale_order_and_cap() {
        let mut stale = entry(
            "kn-7",
            KnowledgeSection::Test,
            "Screenshots",
            "node shots.cjs",
        );
        stale.stale = Some(StaleMark {
            reason: "moved".into(),
            at: NOW.to_string(),
            by: KnowledgeAuthor::user(),
        });
        let mut old = entry("kn-5", KnowledgeSection::Test, "Karma", "npx ng test");
        old.verified_at = (NOW - 41 * DAY_MS).to_string();
        let mut repo_only = entry("kn-8", KnowledgeSection::Run, "API", "dotnet run");
        repo_only.repos = vec!["api".into()];
        let mut retired = entry("kn-9", KnowledgeSection::Run, "Old start", "npm start");
        retired.status = KnowledgeStatus::Retired;
        let entries = vec![
            stale,
            entry(
                "kn-3",
                KnowledgeSection::Run,
                "Start the stack",
                "node dev.cjs\nweb :4200",
            ),
            entry(
                "kn-4",
                KnowledgeSection::Planning,
                "Split UI and API",
                "two stages",
            ),
            entry(
                "kn-2",
                KnowledgeSection::Git,
                "Stack stages",
                "base on the previous tip",
            ),
            old,
            repo_only,
            retired,
        ];
        let worker = render(
            &entries,
            Audience::Worker,
            "booking",
            "",
            Some(&["web".to_string()][..]),
            6_000,
            NOW,
        );
        assert!(worker.starts_with("Workspace knowledge for booking"));
        assert!(
            !worker.contains("kn-4"),
            "planning is for orchestrators only"
        );
        assert!(
            !worker.contains("kn-8"),
            "entries of other repos are left out"
        );
        assert!(
            !worker.contains("kn-9"),
            "retired entries are never injected"
        );
        assert!(worker
            .contains("- [kn-3] Start the stack: node dev.cjs\n  web :4200 (verified 2026-09-20)"));
        assert!(worker.contains("- [kn-5] Karma: npx ng test (unverified for 41 days)"));
        assert!(worker.contains("- [kn-7] STALE (flagged: moved): Screenshots"));
        // Sections in the implementor order: test, run, then git.
        let git = worker.find("## git").unwrap();
        let run = worker.find("## run").unwrap();
        let test = worker.find("## test").unwrap();
        assert!(test < run && run < git);
        // Within a section, fresh before stale.
        assert!(worker.find("kn-5").unwrap() < worker.find("kn-7").unwrap());
        let orchestrator = render(
            &entries,
            Audience::Orchestrator,
            "booking",
            "",
            None,
            10_000,
            NOW,
        );
        assert!(orchestrator.contains("## planning\n- [kn-4]"));
        assert!(orchestrator.contains("kn-8"));

        // Missing paths make an entry stale at render time.
        let root = sambl_natives::scratch::TempGuard::new("kn-paths");
        std::fs::create_dir_all(root.join("local-dev")).unwrap();
        std::fs::write(root.join("local-dev/dev.cjs"), "").unwrap();
        let mut present = entry("kn-1", KnowledgeSection::Run, "Here", "x");
        present.paths = vec!["local-dev/dev.cjs".into()];
        let mut missing = entry("kn-2", KnowledgeSection::Run, "Gone", "y");
        missing.paths = vec!["local-dev/shots.cjs".into()];
        let text = render(
            &[present, missing],
            Audience::Worker,
            "w",
            &root.to_string_lossy(),
            None,
            6_000,
            NOW,
        );
        assert!(text.contains("- [kn-1] Here: x (verified"));
        assert!(text.contains("- [kn-2] STALE (path local-dev/shots.cjs missing): Gone"));
        // Pending landing: the path is on the plan branch, not under root.
        let mut pending = entry("kn-9", KnowledgeSection::Run, "On the branch", "z");
        pending.paths = vec!["tools/dev.cjs".into()];
        pending.origin = Some(sambl_wire::KnowledgeOrigin {
            run_id: sambl_wire::RunId("run-1".into()),
            repo: String::new(),
            commit: "abc".into(),
            landed_at: None,
        });
        let fresh = |entry: &KnowledgeEntry| {
            render(
                std::slice::from_ref(entry),
                Audience::Worker,
                "w",
                &root.to_string_lossy(),
                None,
                6_000,
                NOW,
            )
        };
        assert!(fresh(&pending).contains("On the branch: z (verified"));
        pending.origin.as_mut().unwrap().landed_at = Some(NOW.to_string());
        assert!(fresh(&pending).contains("STALE (path tools/dev.cjs missing): On the branch"));

        // The cap: whole entries while they fit, the rest in the index
        // (an orchestrator's; a worker's has one search line instead).
        let many: Vec<KnowledgeEntry> = (0..40)
            .map(|n| {
                let mut e = entry(
                    &format!("kn-{n}"),
                    KnowledgeSection::Test,
                    &format!("Suite {n}"),
                    &"x".repeat(400),
                );
                e.verified_at = (NOW - n as u64).to_string();
                e
            })
            .collect();
        for cap in [KNOWLEDGE_WORKER_CAP, KNOWLEDGE_ORCHESTRATOR_CAP, 1_000] {
            let parts = render_parts(
                &many,
                Audience::Orchestrator,
                "w",
                "",
                None,
                &Focus::default(),
                cap,
                NOW,
            );
            assert!(parts.body_chars <= cap, "{} > {cap}", parts.body_chars);
            assert!(parts.index_chars <= KNOWLEDGE_INDEX_CAP);
            assert_eq!(
                parts.text.chars().count(),
                parts.body_chars + parts.index_chars
            );
            let text = &parts.text;
            assert!(text.contains("- [kn-0] Suite 0:"), "newest first");
            assert_eq!(parts.full + parts.index_only, 40);
            assert_eq!(text.matches(": xxxx").count(), parts.full);
            for n in parts.full..40 {
                assert!(text.contains(&format!("\n- [kn-{n}] test: Suite {n}\n")));
            }
            assert!(text.ends_with(INDEX_SHOW_LINE), "{text}");
            // The worker block: the same entries in full, then one line.
            let worker = render_parts(
                &many,
                Audience::Worker,
                "w",
                "",
                None,
                &Focus::default(),
                cap,
                NOW,
            );
            assert_eq!(worker.full, parts.full);
            assert_eq!((worker.index_only, worker.unlisted), (0, 40 - parts.full));
            let more = worker_more_line(40 - parts.full);
            assert_eq!(worker.index_chars, more.chars().count() + 1);
            let bodies = &text[..text.find("\nIndex of the other").unwrap()];
            assert_eq!(worker.text, format!("{bodies}\n{more}"));
            assert_eq!(worker_more_count(&more), Some(40 - parts.full));
            assert!(!worker.text.contains("test: Suite"), "{}", worker.text);
        }
        let parts = render_parts(
            &many,
            Audience::Orchestrator,
            "w",
            "",
            None,
            &Focus::default(),
            KNOWLEDGE_WORKER_CAP,
            NOW,
        );
        assert!(
            (10..40).contains(&parts.full),
            "{} whole entries",
            parts.full
        );
        assert!(parts.text.contains(&format!(
            "\nIndex of the other {} entries (not shown in full above",
            40 - parts.full
        )));
        // Stale entries go to the index first.
        let mut mixed = many[..20].to_vec();
        mixed[0].stale = Some(StaleMark {
            reason: "broken".into(),
            at: NOW.to_string(),
            by: KnowledgeAuthor::user(),
        });
        let text = render(&mixed, Audience::Orchestrator, "w", "", None, 3_000, NOW);
        assert!(!text.contains("- [kn-0] STALE"));
        assert!(text.contains("- [kn-0] test: STALE: Suite 0\n"));
        assert!(text.contains("- [kn-1] Suite 1:"));
        // Everything fits: no index, no search line.
        for audience in [Audience::Worker, Audience::Orchestrator] {
            let text = render(&many[..3], audience, "w", "", None, 6_000, NOW);
            assert!(!text.contains("Index of the other"));
            assert!(!text.contains(INDEX_SHOW_LINE));
            assert!(!text.contains(WORKER_MORE_FIND));
        }
        // Nothing applies: nothing is rendered.
        assert_eq!(render(&[], Audience::Worker, "w", "", None, 6_000, NOW), "");
    }

    /// Index lines of `text`: everything after the index intro.
    fn index_lines(text: &str) -> Vec<&str> {
        match text.find("\nIndex of the other ") {
            Some(start) => text[start + 1..]
                .lines()
                .filter(|line| line.starts_with("- [kn-"))
                .collect(),
            None => Vec::new(),
        }
    }

    #[test]
    fn knowledge_render_skips_what_does_not_fit_and_packs_later_entries() {
        let at = |mut e: KnowledgeEntry, age: u64| {
            e.verified_at = (NOW - age).to_string();
            e
        };
        let entries = vec![
            at(
                entry("kn-1", KnowledgeSection::Test, "Newest", &"a".repeat(300)),
                0,
            ),
            at(
                entry("kn-2", KnowledgeSection::Test, "Big", &"b".repeat(1_400)),
                1,
            ),
            at(
                entry("kn-3", KnowledgeSection::Test, "Small", &"c".repeat(100)),
                2,
            ),
            at(
                entry("kn-4", KnowledgeSection::Git, "Smaller", &"d".repeat(50)),
                3,
            ),
        ];
        let parts = render_parts(
            &entries,
            Audience::Orchestrator,
            "w",
            "",
            None,
            &Focus::default(),
            900,
            NOW,
        );
        let text = &parts.text;
        assert!(parts.body_chars <= 900, "{}", parts.body_chars);
        // kn-2 doesn't fit; kn-3 and kn-4 after it still go in.
        assert!(text.contains("- [kn-1] Newest: aaa"), "{text}");
        assert!(text.contains("- [kn-3] Small: ccc"), "{text}");
        assert!(text.contains("## git\n- [kn-4] Smaller: ddd"), "{text}");
        assert!(!text.contains("bbbb"));
        assert_eq!((parts.full, parts.index_only), (3, 1));
        // Shown in full means not repeated in the index.
        assert_eq!(index_lines(text), vec!["- [kn-2] test: Big"]);
        assert!(text.contains("\nIndex of the other 1 entry (not shown in full above"));
        assert!(text.ends_with(&format!("- [kn-2] test: Big\n{INDEX_SHOW_LINE}")));
    }

    #[test]
    fn knowledge_index_is_complete_at_60_entries() {
        let sections = [
            KnowledgeSection::TestCommands,
            KnowledgeSection::Environment,
            KnowledgeSection::Screenshots,
            KnowledgeSection::Run,
        ];
        // Long ids, the longest titles and bodies, tags on many.
        let entries: Vec<KnowledgeEntry> = (0..60)
            .map(|n| {
                let mut e = entry(
                    &format!("kn-{}", 9_000_000 + n),
                    sections[n % sections.len()],
                    &format!("{n:03} {}", "t".repeat(KNOWLEDGE_TITLE_MAX - 4)),
                    &"b".repeat(KNOWLEDGE_BODY_MAX),
                );
                e.verified_at = (NOW - n as u64).to_string();
                if n % 2 == 0 {
                    e.origin = Some(sambl_wire::KnowledgeOrigin {
                        run_id: sambl_wire::RunId("run-1".into()),
                        repo: String::new(),
                        commit: "abc".into(),
                        landed_at: None,
                    });
                }
                if n % 3 == 0 {
                    e.stale = Some(StaleMark {
                        reason: "moved".into(),
                        at: NOW.to_string(),
                        by: KnowledgeAuthor::user(),
                    });
                }
                e
            })
            .collect();
        for (audience, cap) in [
            (Audience::Worker, KNOWLEDGE_WORKER_CAP),
            (Audience::Orchestrator, KNOWLEDGE_ORCHESTRATOR_CAP),
        ] {
            let parts = render_parts(
                &entries,
                audience,
                "w",
                "",
                None,
                &Focus::default(),
                cap,
                NOW,
            );
            assert!(parts.body_chars <= cap);
            assert!(
                parts.index_chars <= KNOWLEDGE_INDEX_CAP,
                "{} > {KNOWLEDGE_INDEX_CAP}",
                parts.index_chars
            );
            let applies = |e: &&KnowledgeEntry| {
                audience == Audience::Orchestrator || e.section != KnowledgeSection::TestCommands
            };
            let expected = entries.iter().filter(applies).count();
            if audience == Audience::Worker {
                assert_eq!(
                    (parts.index_only, parts.unlisted),
                    (0, expected - parts.full)
                );
                assert!(index_lines(&parts.text).is_empty());
                assert!(parts
                    .text
                    .ends_with(&format!("\n{}", worker_more_line(parts.unlisted))));
                continue;
            }
            assert_eq!(parts.full + parts.index_only, expected);
            assert_eq!(index_lines(&parts.text).len(), parts.index_only);
            for e in entries.iter().filter(applies) {
                assert!(
                    parts.text.contains(&format!("- [{}] ", e.id.0)),
                    "{} missing",
                    e.id.0
                );
            }
            // Titles are shortened to the index width, not further.
            for line in index_lines(&parts.text) {
                let title = line.rsplit(": ").next().unwrap();
                assert_eq!(title.chars().count(), KNOWLEDGE_INDEX_TITLE_MAX, "{line}");
                assert!(title.ends_with("..."));
            }
            assert_eq!(parts.unlisted, 0);
            assert!(!parts.text.contains(INDEX_MORE_PREFIX));
        }
    }

    /// 500+ entries (the booking fixture's 40, repeated with new ids, and
    /// each tagged): the index once dropped every title to fit, leaving
    /// `- [kn-77847] environment:`. Now it keeps titles, lists the first
    /// entries in fill order and ends with how many more and how to find
    /// them.
    #[test]
    fn knowledge_index_over_its_cap_keeps_titles_and_lists_fewer() {
        let fixture: Vec<KnowledgeEntry> =
            serde_json::from_str(include_str!("knowledge_booking.fixture.json")).unwrap();
        let entries: Vec<KnowledgeEntry> = (0..13)
            .flat_map(|copy| {
                fixture.iter().map(move |e| {
                    let mut e = e.clone();
                    e.id = KnowledgeId(format!("{}{copy:02}", e.id.0));
                    e.status = KnowledgeStatus::Active;
                    e.verified_at = NOW.to_string();
                    if copy % 3 == 0 {
                        e.stale = Some(StaleMark {
                            reason: "moved".into(),
                            at: NOW.to_string(),
                            by: KnowledgeAuthor::user(),
                        });
                    }
                    e
                })
            })
            .collect();
        assert!(entries.len() >= 500);
        for cap in [KNOWLEDGE_ORCHESTRATOR_CAP, KNOWLEDGE_WORKER_CAP] {
            let parts = render_parts(
                &entries,
                Audience::Orchestrator,
                "w",
                "",
                None,
                &Focus::default(),
                cap,
                NOW,
            );
            assert!(
                parts.index_chars <= KNOWLEDGE_INDEX_CAP,
                "{} > {KNOWLEDGE_INDEX_CAP}",
                parts.index_chars
            );
            let lines = index_lines(&parts.text);
            assert_eq!(lines.len(), parts.index_only);
            assert!(parts.index_only >= 100, "{} listed", parts.index_only);
            assert!(parts.unlisted > 0);
            for line in &lines {
                // `- [kn-1] section: TAGS: title`: a title after the colons.
                let after = line.split_once("] ").unwrap().1;
                let title = after.rsplit(": ").next().unwrap();
                assert!(
                    !title.trim().is_empty() && !title.ends_with(':') && title != after,
                    "no title: {line}"
                );
                assert!(title.chars().count() <= INDEX_CUT_TITLE_MAX, "{line}");
            }
            // The listed ones are the first not in full, in fill order.
            let rest: Vec<&KnowledgePreviewEntry> =
                parts.entries.iter().filter(|e| !e.full).collect();
            assert_eq!(rest.len(), parts.index_only + parts.unlisted);
            for (line, e) in lines.iter().zip(&rest) {
                assert!(line.starts_with(&format!("- [{}] ", e.id.0)), "{line}");
            }
            assert!(
                parts.text.ends_with(&format!(
                    "\n{INDEX_MORE_PREFIX}{} more not listed; find them: sambl workspace knowledge search <words>... [--section <s>]\n{INDEX_SHOW_LINE}",
                    parts.unlisted
                )),
                "{}",
                &parts.text[parts.text.len() - 400..]
            );
        }
    }

    /// A booking-sized workspace (the fixture 13 times, 500+ entries): the
    /// worker block keeps the same entries in full and drops the index, at
    /// most `KNOWLEDGE_INDEX_CAP` (9,000) chars, for one line; the cloud
    /// brief gets the same text with a line it can use.
    #[test]
    fn a_booking_sized_worker_block_has_no_index_and_the_same_bodies() {
        let fixture: Vec<KnowledgeEntry> =
            serde_json::from_str(include_str!("knowledge_booking.fixture.json")).unwrap();
        let entries: Vec<KnowledgeEntry> = (0..13)
            .flat_map(|copy| {
                fixture.iter().map(move |e| {
                    let mut e = e.clone();
                    e.id = KnowledgeId(format!("{}{copy:02}", e.id.0));
                    e.status = KnowledgeStatus::Active;
                    e.verified_at = NOW.to_string();
                    e
                })
            })
            .collect();
        let worker = render_parts(
            &entries,
            Audience::Worker,
            "w",
            "",
            None,
            &Focus::default(),
            KNOWLEDGE_WORKER_CAP,
            NOW,
        );
        // What the worker block was: the same bodies and the index.
        let rest: Vec<(&KnowledgeEntry, Freshness, Rank)> =
            ranked(&entries, Audience::Worker, "", None, &Focus::default(), NOW)
                .into_iter()
                .filter(|(e, _, _)| !worker.entries.iter().any(|p| p.id == e.id && p.full))
                .collect();
        let (index, listed) = index_part(&rest);
        assert!(listed >= 100);
        let bodies = &worker.text[..worker.text.len() - worker.index_chars];
        assert_eq!(chars(bodies), worker.body_chars);
        assert!(worker.full >= 5, "{} in full", worker.full);
        assert_eq!((worker.index_only, worker.unlisted), (0, rest.len()));
        assert_eq!(
            worker.text,
            format!("{bodies}\n{}", worker_more_line(rest.len()))
        );
        assert!(!worker.text.contains("Index of the other"));
        assert!(!worker.text.contains(INDEX_SHOW_LINE));
        let before = chars(bodies) + 1 + chars(&index);
        let after = chars(&worker.text);
        assert!(before - after >= 8_000, "{before} -> {after}");
        eprintln!("booking-sized worker block: {before} -> {after} chars");
        // The cloud brief (cloud workers: a private-build part, build.rs):
        #[cfg(sambl_cloud)]
        {
            // The cloud brief: the same bodies; no sambl command, a line it can use.
            let cloud = crate::cloud::cloud_knowledge(&worker.text);
            assert!(cloud.starts_with(bodies), "{cloud}");
            assert!(!cloud.contains("sambl "), "{cloud}");
            assert!(cloud.ends_with(&format!(
                "\n{} more entries are not available here: the entries above are all you get.",
                rest.len()
            )));
        }
    }

    #[test]
    fn knowledge_index_line_falls_back_to_the_body_for_an_empty_title() {
        let e = entry(
            "kn-1",
            KnowledgeSection::Run,
            "  ",
            "\nStart the api first\nthen web",
        );
        assert_eq!(
            index_line(&e, &Freshness::Fresh, 80),
            "- [kn-1] run: Start the api first"
        );
    }

    #[test]
    fn knowledge_index_tags_pending_needs_review_and_stale() {
        let pending_origin = || {
            Some(sambl_wire::KnowledgeOrigin {
                run_id: sambl_wire::RunId("run-1".into()),
                repo: String::new(),
                commit: "abc".into(),
                landed_at: None,
            })
        };
        let flag = || {
            Some(StaleMark {
                reason: "moved".into(),
                at: NOW.to_string(),
                by: KnowledgeAuthor::user(),
            })
        };
        let mut pending = entry("kn-1", KnowledgeSection::Run, "On the branch", "x");
        pending.origin = pending_origin();
        let mut review = entry("kn-2", KnowledgeSection::Test, "Karma", "y");
        review.needs_review = Some(sambl_wire::KnowledgeNeedsReview {
            run_id: sambl_wire::RunId("run-2".into()),
            plan_title: "Upgrade".into(),
            review_id: "kr-1".into(),
            since: NOW.to_string(),
        });
        let mut stale = entry("kn-3", KnowledgeSection::Setup, "Old setup", "z");
        stale.stale = flag();
        let mut both = entry("kn-4", KnowledgeSection::Other, "Both", "w");
        both.origin = pending_origin();
        both.stale = flag();
        let mut old = entry("kn-5", KnowledgeSection::Git, "Old but fine", "v");
        old.verified_at = (NOW - 41 * DAY_MS).to_string();
        let entries = vec![pending, review, stale, both, old];
        // A cap with room for the header only: everything is in the index.
        let parts = render_parts(
            &entries,
            Audience::Orchestrator,
            "w",
            "",
            None,
            &Focus::default(),
            130,
            NOW,
        );
        assert_eq!((parts.full, parts.index_only), (0, 5));
        assert_eq!(
            index_lines(&parts.text),
            vec![
                "- [kn-1] run: PENDING LANDING: On the branch",
                "- [kn-5] git: Old but fine",
                "- [kn-2] test: NEEDS REVIEW: Karma",
                "- [kn-3] setup: STALE: Old setup",
                "- [kn-4] other: PENDING LANDING, STALE: Both",
            ]
        );
    }

    #[test]
    fn knowledge_render_filters_sections_per_audience_in_both_parts() {
        let entries = vec![
            entry("kn-1", KnowledgeSection::Planning, "Split stages", "p"),
            entry("kn-2", KnowledgeSection::TestCommands, "Test commands", ""),
            entry("kn-3", KnowledgeSection::Test, "Karma", &"k".repeat(800)),
            entry("kn-4", KnowledgeSection::Run, "Start", &"r".repeat(800)),
        ];
        for cap in [130, 6_000] {
            let worker = render(&entries, Audience::Worker, "w", "", None, cap, NOW);
            assert!(
                !worker.contains("kn-1") && !worker.contains("kn-2"),
                "{worker}"
            );
            if cap == 130 {
                assert!(
                    worker.ends_with(&format!("\n{}", worker_more_line(2))),
                    "{worker}"
                );
            } else {
                assert!(worker.contains("[kn-3]") && worker.contains("[kn-4]"));
            }
            let orchestrator = render(&entries, Audience::Orchestrator, "w", "", None, cap, NOW);
            for id in ["kn-1", "kn-2", "kn-3", "kn-4"] {
                assert!(orchestrator.contains(&format!("[{id}]")), "{orchestrator}");
            }
        }
        let orchestrator = render(&entries, Audience::Orchestrator, "w", "", None, 130, NOW);
        assert!(orchestrator.contains("\n- [kn-1] planning: Split stages\n"));
        assert!(orchestrator.contains("\n- [kn-2] test-commands: Test commands\n"));
    }

    /// The booking workspace's 40 entries (export of 2026-10-01): before the
    /// index, a worker brief held 5 in full, 9 by title and 19 only as a
    /// count. Then an index listed the rest by title; now a worker gets the
    /// bodies and one line counting the rest, found with knowledge search.
    #[test]
    fn every_booking_entry_reaches_a_worker_brief() {
        let entries: Vec<KnowledgeEntry> =
            serde_json::from_str(include_str!("knowledge_booking.fixture.json")).unwrap();
        assert_eq!(entries.len(), 40);
        let now = entries
            .iter()
            .map(|e| e.verified_at.parse::<u64>().unwrap())
            .max()
            .unwrap();
        let worker = render_parts(
            &entries,
            Audience::Worker,
            "booking",
            "",
            None,
            &Focus::default(),
            KNOWLEDGE_WORKER_CAP,
            now,
        );
        assert!(worker.body_chars <= KNOWLEDGE_WORKER_CAP);
        assert!(worker.index_chars <= KNOWLEDGE_INDEX_CAP);
        let for_workers: Vec<&KnowledgeEntry> = entries
            .iter()
            .filter(|e| {
                !matches!(
                    e.section,
                    KnowledgeSection::Planning | KnowledgeSection::TestCommands
                )
            })
            .collect();
        assert_eq!(worker.full + worker.unlisted, for_workers.len());
        assert_eq!(worker.index_only, 0);
        // Not in full: counted by the search line, found by search.
        assert!(worker
            .text
            .ends_with(&format!("\n{}", worker_more_line(worker.unlisted))));
        // Skip-and-continue packs at least the 5 bodies of before.
        assert!(worker.full >= 5, "{} in full", worker.full);
        eprintln!(
            "booking worker brief: {} in full, {} by search, bodies {} of {KNOWLEDGE_WORKER_CAP} chars, search line {} chars",
            worker.full, worker.unlisted, worker.body_chars, worker.index_chars
        );
        // The orchestrator gets the test commands too.
        let orchestrator = render(
            &entries,
            Audience::Orchestrator,
            "booking",
            "",
            None,
            KNOWLEDGE_ORCHESTRATOR_CAP,
            now,
        );
        for e in &entries {
            assert!(
                orchestrator.contains(&format!("- [{}] ", e.id.0)),
                "{}",
                e.id.0
            );
        }
    }

    #[test]
    fn fields_are_validated() {
        let ok = validate_fields(
            Fields {
                title: "  Start  ",
                body: " node dev.cjs ",
                paths: &["./local-dev\\dev.cjs".into()],
                repos: &[],
                optional_body: false,
            },
            None,
        )
        .unwrap();
        assert_eq!(
            ok,
            (
                "Start".into(),
                "node dev.cjs".into(),
                vec!["local-dev/dev.cjs".into()],
                vec![]
            )
        );
        let refused = |title: &str,
                       body: &str,
                       paths: &[String],
                       repos: &[String],
                       known: Option<&[String]>| {
            match validate_fields(
                Fields {
                    title,
                    body,
                    paths,
                    repos,
                    optional_body: false,
                },
                known,
            ) {
                Err(DaemonError::Rejected(message)) => message,
                other => panic!("expected a refusal, got {other:?}"),
            }
        };
        assert!(refused("", "b", &[], &[], None).contains("title"));
        assert!(refused(&"t".repeat(101), "b", &[], &[], None).contains("longer than 100"));
        assert!(refused("t", &"b".repeat(1_501), &[], &[], None).contains("longer than 1500"));
        assert!(refused("t", "b", &["../x".into()], &[], None).contains("relative"));
        assert!(refused("t", "b", &["C:/x".into()], &[], None).contains("relative"));
        assert!(refused("t", "b", &[], &["api".into()], None).contains("multi-repo"));
        assert!(refused(
            "t",
            "b",
            &[],
            &["db".into()],
            Some(&["api".to_string()][..])
        )
        .contains("not a repo"));
        assert!(refused("t", "PASSWORD=hunter22", &[], &[], None).contains("secret (password)"));
    }
}
