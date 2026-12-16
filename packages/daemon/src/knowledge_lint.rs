//! Knowledge hygiene (docs/subplans-and-workspace-knowledge.md, Knowledge
//! write flow and Size cap): keep the pool from growing by near-duplicates
//! and dated notes, and tell the user when it outgrows the briefs.
//! Deterministic: plain word sets and text patterns, no LLM, no network.
//!
//! - Duplicate hints: a proposal whose words overlap an active entry's at
//!   `KNOWLEDGE_DUPLICATE_MIN_PCT` or more records it as a possible
//!   duplicate ([`possible_duplicates`]); auto-accept leaves such a new
//!   entry pending.
//! - `KnowledgeLint` ([`lint_entries`], [`Daemon::knowledge_lint`]):
//!   duplicate groups, dated, long, unlinked, stale and never-shown entries.
//! - The `knowledge-size` attention item ([`Daemon::knowledge_size_attention`]).

use crate::knowledge::{run_knowledge, worker_repos, workspace_label, workspace_runs, Audience};
use crate::knowledge_rank::{plan_notes_text, title_repos, words, Focus};
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{BTreeSet, HashSet};

const DAY_MS: u64 = 24 * 60 * 60 * 1000;

fn chars(text: &str) -> usize {
    text.chars().count()
}

/// The words duplicates are compared by: those of the title and the body
/// ([`words`]: lowercased, 3+ characters, no stopwords or numbers).
pub(crate) fn text_words(title: &str, body: &str) -> BTreeSet<String> {
    let mut all = words(title);
    all.extend(words(body));
    all
}

/// The Jaccard index of two word sets in whole percent (rounded down), and
/// whether it reaches `KNOWLEDGE_DUPLICATE_MIN_PCT` (compared exactly, in
/// integers) with at least `KNOWLEDGE_DUPLICATE_MIN_SHARED` shared words.
fn overlap(a: &BTreeSet<String>, b: &BTreeSet<String>) -> (u32, bool) {
    let shared = a.intersection(b).count();
    let union = a.len() + b.len() - shared;
    if union == 0 || shared == 0 {
        return (0, false);
    }
    let pct = (shared * 100 / union) as u32;
    (
        pct,
        shared >= KNOWLEDGE_DUPLICATE_MIN_SHARED
            && shared * 100 >= union * KNOWLEDGE_DUPLICATE_MIN_PCT as usize,
    )
}

/// `kn-9` before `kn-10`.
fn id_order(a: &KnowledgeId, b: &KnowledgeId) -> std::cmp::Ordering {
    a.0.len().cmp(&b.0.len()).then(a.0.cmp(&b.0))
}

/// The active `candidates` a text (`title`, `body`) possibly duplicates,
/// with their overlap in percent, most similar first, at most
/// `KNOWLEDGE_DUPLICATES_MAX`; `except` (a replacement's target) is left
/// out. Agrees with `knowledge lint`'s grouping ([`duplicate_groups`]):
/// an entry grouped with a direct candidate (or with `except`) is listed
/// too, with its own, possibly lower, overlap.
pub(crate) fn possible_duplicates(
    title: &str,
    body: &str,
    candidates: &[KnowledgeEntry],
    except: Option<&KnowledgeId>,
) -> Vec<(KnowledgeId, u32)> {
    let mine = text_words(title, body);
    let active: Vec<&KnowledgeEntry> = candidates
        .iter()
        .filter(|entry| entry.status == KnowledgeStatus::Active)
        .collect();
    let mut found: Vec<(KnowledgeId, u32)> = active
        .iter()
        .filter(|entry| Some(&entry.id) != except)
        .filter_map(|entry| {
            let (pct, duplicate) = overlap(&mine, &text_words(&entry.title, &entry.body));
            duplicate.then(|| (entry.id.clone(), pct))
        })
        .collect();
    let anchors: Vec<KnowledgeId> = found
        .iter()
        .map(|(id, _)| id.clone())
        .chain(except.cloned())
        .collect();
    if !anchors.is_empty() {
        for group in duplicate_groups(&active) {
            if !group.entries.iter().any(|item| anchors.contains(&item.id)) {
                continue;
            }
            for item in &group.entries {
                if Some(&item.id) == except || found.iter().any(|(id, _)| *id == item.id) {
                    continue;
                }
                let Some(entry) = active.iter().find(|entry| entry.id == item.id) else {
                    continue;
                };
                let (pct, _) = overlap(&mine, &text_words(&entry.title, &entry.body));
                found.push((item.id.clone(), pct));
            }
        }
    }
    found.sort_by(|a, b| b.1.cmp(&a.1).then(id_order(&a.0, &b.0)));
    found.truncate(KNOWLEDGE_DUPLICATES_MAX);
    found
}

fn lint_item(entry: &KnowledgeEntry, detail: String) -> KnowledgeLintItem {
    KnowledgeLintItem {
        id: entry.id.clone(),
        section: entry.section,
        title: entry.title.clone(),
        chars: chars(&entry.body),
        detail,
    }
}

/// Groups of likely duplicates among `entries`: linked by pairs at
/// `KNOWLEDGE_DUPLICATE_MIN_PCT` or more (a group holds every entry
/// reachable that way), highest overlap first; entries in id order.
pub(crate) fn duplicate_groups(entries: &[&KnowledgeEntry]) -> Vec<KnowledgeDuplicateGroup> {
    let sets: Vec<BTreeSet<String>> = entries
        .iter()
        .map(|entry| text_words(&entry.title, &entry.body))
        .collect();
    let mut group: Vec<usize> = (0..entries.len()).collect();
    fn root(group: &mut [usize], mut at: usize) -> usize {
        while group[at] != at {
            group[at] = group[group[at]];
            at = group[at];
        }
        at
    }
    let mut best: Vec<u32> = vec![0; entries.len()];
    for a in 0..entries.len() {
        for b in a + 1..entries.len() {
            let (pct, duplicate) = overlap(&sets[a], &sets[b]);
            if duplicate {
                let (ra, rb) = (root(&mut group, a), root(&mut group, b));
                let top = best[ra].max(best[rb]).max(pct);
                group[rb] = ra;
                best[ra] = top;
            }
        }
    }
    let mut groups: Vec<KnowledgeDuplicateGroup> = Vec::new();
    let mut roots: Vec<usize> = Vec::new();
    for at in 0..entries.len() {
        let r = root(&mut group, at);
        let members: Vec<&KnowledgeEntry> = (0..entries.len())
            .filter(|other| root(&mut group, *other) == r)
            .map(|other| entries[other])
            .collect();
        if members.len() < 2 || roots.contains(&r) {
            continue;
        }
        roots.push(r);
        let mut items: Vec<KnowledgeLintItem> = members
            .into_iter()
            .map(|entry| lint_item(entry, String::new()))
            .collect();
        items.sort_by(|a, b| id_order(&a.id, &b.id));
        groups.push(KnowledgeDuplicateGroup {
            entries: items,
            similarity_pct: best[r],
        });
    }
    groups.sort_by(|a, b| {
        b.similarity_pct
            .cmp(&a.similarity_pct)
            .then(id_order(&a.entries[0].id, &b.entries[0].id))
    });
    groups
}

fn is_token_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '-'
}

/// Days since 1970-01-01 of a civil date (Howard Hinnant's
/// days_from_civil); `None` for an impossible month or day.
pub(crate) fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let yoe = year - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    Some(era * 146_097 + doe - 719_468)
}

/// The `YYYY-MM-DD` dates in `text` (not part of a longer number), with
/// their day numbers.
fn dates(text: &str) -> Vec<(String, i64)> {
    let bytes = text.as_bytes();
    let digit = |at: usize| bytes.get(at).is_some_and(u8::is_ascii_digit);
    let mut found = Vec::new();
    for at in 0..bytes.len().saturating_sub(9) {
        let shape = (0..10).all(|i| match i {
            4 | 7 => bytes[at + i] == b'-',
            _ => digit(at + i),
        });
        if !shape || (at > 0 && digit(at - 1)) || digit(at + 10) {
            continue;
        }
        let date = &text[at..at + 10];
        let number = |range: std::ops::Range<usize>| date[range].parse::<i64>().unwrap_or(0);
        if let Some(day) = days_from_civil(number(0..4), number(5..7), number(8..10)) {
            found.push((date.to_string(), day));
        }
    }
    found
}

/// The plan ids (`run-123`) `text` names.
fn plan_ids(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (at, _) in text.match_indices("run-") {
        if text[..at].chars().next_back().is_some_and(is_token_char) {
            continue;
        }
        let digits: String = text[at + 4..]
            .chars()
            .take_while(char::is_ascii_digit)
            .collect();
        let after = text[at + 4 + digits.len()..].chars().next();
        if !digits.is_empty() && after.is_none_or(|c| !c.is_alphanumeric()) {
            found.insert(format!("run-{digits}"));
        }
    }
    found
}

/// The plan letters (`plan C`) `text` names.
fn plan_letters(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for (at, _) in text
        .match_indices("plan ")
        .chain(text.match_indices("Plan "))
    {
        if text[..at].chars().next_back().is_some_and(is_token_char) {
            continue;
        }
        let mut rest = text[at + 5..].chars();
        let letter = rest.next();
        let after = rest.next();
        if let Some(letter) = letter.filter(char::is_ascii_uppercase) {
            if after.is_none_or(|c| !c.is_alphanumeric()) {
                found.insert(format!("plan {letter}"));
            }
        }
    }
    found
}

/// Branch name prefixes `knowledge lint` recognises.
const BRANCH_PREFIXES: &[&str] = &[
    "sambl/", "feature/", "feat/", "fix/", "bugfix/", "hotfix/", "release/",
];

/// The branch names (`sambl/plan/...`, `feature/...`) `text` names.
fn branch_names(text: &str) -> BTreeSet<String> {
    text.split(|c: char| c.is_whitespace() || "`'\"()[]<>,;".contains(c))
        .map(|word| word.trim_end_matches(['.', ':', '!', '?']))
        .filter(|word| {
            BRANCH_PREFIXES
                .iter()
                .any(|prefix| word.len() > prefix.len() && word.to_lowercase().starts_with(prefix))
        })
        .map(str::to_string)
        .collect()
}

fn has_word(lower: &str, word: &str) -> bool {
    lower
        .split(|c: char| !c.is_alphanumeric())
        .any(|candidate| candidate == word)
}

/// Why an entry's text (`title`, `body`) is likely dated at `now_ms`: it
/// names plan ids, plan letters together with lands/landed, branch names,
/// or dates more than `KNOWLEDGE_DATED_DAYS` old. Empty = not dated.
pub(crate) fn dated_reasons(title: &str, body: &str, now_ms: u64) -> Vec<String> {
    let text = format!("{title}\n{body}");
    let mut reasons = Vec::new();
    let ids = plan_ids(&text);
    if !ids.is_empty() {
        reasons.push(format!(
            "names plan {}",
            ids.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    let lower = text.to_lowercase();
    let letters = plan_letters(&text);
    if !letters.is_empty() && (has_word(&lower, "lands") || has_word(&lower, "landed")) {
        reasons.push(format!(
            "names {} with lands/landed",
            letters.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    let branches = branch_names(&text);
    if !branches.is_empty() {
        reasons.push(format!(
            "names branch {}",
            branches.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    let today = (now_ms / DAY_MS) as i64;
    let mut old: Vec<String> = Vec::new();
    for (date, day) in dates(&text) {
        let age = today - day;
        if age > KNOWLEDGE_DATED_DAYS as i64 && !old.iter().any(|seen| seen.starts_with(&date)) {
            old.push(format!("{date} ({age} days ago)"));
        }
    }
    if !old.is_empty() {
        reasons.push(format!("dated {}", old.join(", ")));
    }
    reasons
}

/// Active workspace-wide entries of `workspace_id` and their body
/// characters: what the size warning and `KnowledgeLintReport::active`
/// count. Plan-scoped entries reach only their plan and expire with it.
pub(crate) fn pool_size(entries: &[KnowledgeEntry], workspace_id: &str) -> (usize, usize) {
    entries
        .iter()
        .filter(|entry| {
            entry.workspace_id == workspace_id
                && entry.status == KnowledgeStatus::Active
                && entry.scope.is_none()
        })
        .fold((0, 0), |(count, total), entry| {
            (count + 1, total + chars(&entry.body))
        })
}

/// Whether a pool of `count` entries and `total` body characters is over a
/// soft limit.
pub(crate) fn over_soft_limit(count: usize, total: usize) -> bool {
    count > KNOWLEDGE_SOFT_ENTRIES || total > KNOWLEDGE_SOFT_CHARS
}

/// `1234567` as `1,234,567`.
pub(crate) fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// The report of `KnowledgeLint` on the active entries of `workspace_id`
/// in `entries` at `now_ms`, all but what needs the plans
/// (`never_full`, `open_plans`, `briefs`).
pub(crate) fn lint_entries(
    workspace_id: &str,
    entries: &[KnowledgeEntry],
    now_ms: u64,
) -> KnowledgeLintReport {
    let active: Vec<&KnowledgeEntry> = entries
        .iter()
        .filter(|entry| {
            entry.workspace_id == workspace_id && entry.status == KnowledgeStatus::Active
        })
        .collect();
    let (count, total) = pool_size(entries, workspace_id);
    let mut report = KnowledgeLintReport {
        workspace_id: workspace_id.to_string(),
        active: count,
        chars: total,
        soft_entries: KNOWLEDGE_SOFT_ENTRIES,
        soft_chars: KNOWLEDGE_SOFT_CHARS,
        worker_cap: KNOWLEDGE_WORKER_CAP,
        duplicates: duplicate_groups(&active),
        ..Default::default()
    };
    for entry in &active {
        let reasons = dated_reasons(&entry.title, &entry.body, now_ms);
        if !reasons.is_empty() {
            report.dated.push(lint_item(entry, reasons.join("; ")));
        }
        let body = chars(&entry.body);
        if body > KNOWLEDGE_LONG_BODY {
            report.long.push(lint_item(
                entry,
                format!(
                    "{} characters (over {})",
                    thousands(body),
                    thousands(KNOWLEDGE_LONG_BODY)
                ),
            ));
        }
        let links_required = matches!(
            entry.section,
            KnowledgeSection::Setup | KnowledgeSection::Run | KnowledgeSection::Test
        );
        if links_required && entry.paths.is_empty() && entry.anchors.is_empty() {
            report.unlinked.push(lint_item(
                entry,
                "no --path, --cli, --setting or --command: nothing tells when it goes stale".into(),
            ));
        }
        if let Some(stale) = &entry.stale {
            report
                .stale
                .push(lint_item(entry, format!("flagged: {}", stale.reason)));
        }
    }
    report
}

/// Active entries of `workspace_id` without repos whose title names a
/// repo of `workspace_repos` ([`title_repos`]): lint asks for `--repos`.
pub(crate) fn missing_repos(
    workspace_id: &str,
    entries: &[KnowledgeEntry],
    workspace_repos: &[String],
) -> Vec<KnowledgeLintItem> {
    entries
        .iter()
        .filter(|entry| {
            entry.workspace_id == workspace_id && entry.status == KnowledgeStatus::Active
        })
        .filter_map(|entry| {
            let named = title_repos(entry, workspace_repos);
            (!named.is_empty()).then(|| {
                let named: Vec<&str> = named.iter().map(|repo| repo.as_str()).collect();
                lint_item(
                    entry,
                    format!(
                        "title names {}: add --repos {}",
                        named.join(", "),
                        named.join(",")
                    ),
                )
            })
        })
        .collect()
}

/// What `propose` tells the proposer besides the result: possible
/// duplicates (`duplicates`, with titles from `entries`) and a long body.
/// `held` = auto-accept is on but left it pending for them.
pub(crate) fn propose_hints(
    proposal: &KnowledgeProposal,
    duplicates: &[(KnowledgeId, u32)],
    entries: &[KnowledgeEntry],
    held: bool,
) -> Vec<String> {
    let mut hints = Vec::new();
    if !duplicates.is_empty() {
        let listed = |list: &[&(KnowledgeId, u32)]| -> String {
            list.iter()
                .map(|(id, pct)| {
                    let title = entries
                        .iter()
                        .find(|entry| entry.id == *id)
                        .map(|entry| entry.title.as_str())
                        .unwrap_or_default();
                    format!("{} \"{title}\" ({pct}% word overlap)", id.0)
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        // Only a high overlap is worth a replace or retire; a low one may
        // be a different procedure on the same topic.
        type Candidates<'a> = Vec<&'a (KnowledgeId, u32)>;
        let (strong, weak): (Candidates, Candidates) = duplicates
            .iter()
            .partition(|(_, pct)| *pct >= KNOWLEDGE_RETIRE_HINT_MIN_PCT);
        if let Some(((first, _), rest)) = strong.split_first() {
            hints.push(match &proposal.target {
                None => format!(
                    "Possible duplicate of {}. If it covers the same thing, propose `--replace {}` with the merged text instead{}, then withdraw this one by asking the orchestrator to reject it.",
                    listed(&strong),
                    first.0,
                    if rest.is_empty() {
                        ""
                    } else {
                        " (and `--retire` the others listed here)"
                    }
                ),
                Some(target) => format!(
                    "Also similar to {}. If {} replaces them, propose `--retire` for each.",
                    listed(&strong),
                    target.0
                ),
            });
        }
        if !weak.is_empty() {
            hints.push(format!(
                "{} {}: check whether it covers the same thing; at under {KNOWLEDGE_RETIRE_HINT_MIN_PCT}% overlap it may be a different procedure, so retire nothing for the overlap alone.",
                if strong.is_empty() {
                    "Possibly similar to"
                } else {
                    "Also check"
                },
                listed(&weak)
            ));
        }
        if held {
            hints.push(
                "Not auto-accepted: a new entry with possible duplicates stays pending for the orchestrator or the user."
                    .into(),
            );
        }
    }
    let body = chars(&proposal.body);
    if !proposal.retire && body > KNOWLEDGE_LONG_BODY {
        hints.push(format!(
            "The body is {} characters: entries over {} are less likely to be shown in full (a worker brief holds {} characters of entries). Shorten it if you can.",
            thousands(body),
            thousands(KNOWLEDGE_LONG_BODY),
            thousands(KNOWLEDGE_WORKER_CAP)
        ));
    }
    hints
}

/// A plan whose workers still get briefs: not archived, not a session, not
/// landed and not done.
fn open_plan(run: &Run) -> bool {
    !run.archived
        && !run.is_session()
        && run.status != RunStatus::Done
        && !crate::knowledge_sync::landed_everywhere(run)
}

/// The active entries a proposer in `run` can see (its versions and scope
/// rules, [`run_knowledge`]): what a proposal is compared with.
pub(crate) fn visible_knowledge(snapshot: &Snapshot, run: &Run) -> Vec<KnowledgeEntry> {
    run_knowledge(snapshot, run)
        .into_iter()
        .filter(|entry| entry.status == KnowledgeStatus::Active)
        .collect()
}

impl Daemon {
    /// `KnowledgeLint`: [`lint_entries`] at now, plus the entries no worker
    /// brief of an open plan would show in full: one brief per unfinished
    /// stage (one without a stage for an open plan with none left; without
    /// open plans, one without a stage of the newest plan).
    pub(crate) fn knowledge_lint(
        &self,
        workspace_id: &str,
    ) -> Result<KnowledgeLintReport, DaemonError> {
        let snapshot = self.journal.lean_snapshot()?;
        let runs = workspace_runs(&snapshot, workspace_id);
        if runs.is_empty() {
            return Err(DaemonError::Rejected(format!(
                "unknown workspace {workspace_id}"
            )));
        }
        let mut report = lint_entries(workspace_id, &snapshot.knowledge, Self::now_millis());
        let open: Vec<&Run> = runs.iter().copied().filter(|run| open_plan(run)).collect();
        let mut briefs: Vec<(&Run, Focus, Option<Vec<String>>)> = Vec::new();
        for run in &open {
            let notes = plan_notes_text(&snapshot.runs, run);
            let stages: Vec<Stage> = self
                .journal
                .stages_of_run(&run.id)?
                .into_iter()
                .filter(|stage| run.pipeline.stages.contains(&stage.id))
                .filter(|stage| !matches!(stage.status, StageStatus::Done | StageStatus::Skipped))
                .collect();
            if stages.is_empty() {
                briefs.push((run, Focus::plan(notes.clone()), None));
            }
            for stage in &stages {
                let repos = worker_repos(run, stage).map(<[String]>::to_vec);
                briefs.push((run, Focus::stage(run, stage, notes.clone()), repos));
            }
        }
        if open.is_empty() {
            let newest = runs[runs.len() - 1];
            briefs.push((
                newest,
                Focus::plan(plan_notes_text(&snapshot.runs, newest)),
                None,
            ));
        }
        let mut shown: HashSet<KnowledgeId> = HashSet::new();
        for (run, focus, repos) in &briefs {
            let rendered =
                self.knowledge_rendered(&snapshot, run, Audience::Worker, repos.as_deref(), focus);
            shown.extend(
                rendered
                    .entries
                    .into_iter()
                    .filter(|entry| entry.full)
                    .map(|entry| entry.id),
            );
        }
        for entry in snapshot.knowledge.iter().filter(|entry| {
            entry.workspace_id == workspace_id
                && entry.status == KnowledgeStatus::Active
                && !matches!(
                    entry.section,
                    KnowledgeSection::Planning | KnowledgeSection::TestCommands
                )
                && !shown.contains(&entry.id)
        }) {
            report.never_full.push(lint_item(
                entry,
                "in full in no worker brief, found only by search: shorten it, pin it, merge it or name its id in the stage or plan notes that need it".into(),
            ));
        }
        if let Some(repos) = crate::knowledge::workspace_repos(&snapshot, workspace_id) {
            report.missing_repos = missing_repos(workspace_id, &snapshot.knowledge, &repos);
        }
        report.open_plans = open.len();
        report.briefs = briefs.len();
        Ok(report)
    }

    /// Keep one `knowledge-size` attention item for `workspace_id` while its
    /// active workspace-wide knowledge is over a soft limit
    /// (`KNOWLEDGE_SOFT_ENTRIES`, `KNOWLEDGE_SOFT_CHARS`); cleared once
    /// back under both.
    pub(crate) fn knowledge_size_attention(
        &mut self,
        workspace_id: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let snapshot = self.journal.knowledge_snapshot()?;
        let id = knowledge_size_attention_id(workspace_id);
        let open = snapshot.attention.iter().find(|item| item.id == id);
        let (count, total) = pool_size(&snapshot.knowledge, workspace_id);
        if !over_soft_limit(count, total) {
            return Ok(match open {
                Some(_) => vec![self.journal.append(&Event::AttentionCleared { id })?],
                None => Vec::new(),
            });
        }
        let runs = workspace_runs(&snapshot, workspace_id);
        let root = runs.first().map(|run| run.root.as_str()).unwrap_or("");
        let label = format!(
            "{} knowledge has outgrown worker briefs: {count} active entries, {} characters (soft limits {KNOWLEDGE_SOFT_ENTRIES} entries, {} characters); a worker brief holds {} characters of entries, the rest only by search. Run `sambl workspace knowledge lint` to merge, shorten or retire entries.",
            workspace_label(&snapshot, workspace_id, root),
            thousands(total),
            thousands(KNOWLEDGE_SOFT_CHARS),
            thousands(KNOWLEDGE_WORKER_CAP)
        );
        if open.is_some_and(|item| item.label == label) {
            return Ok(Vec::new());
        }
        let run_id = open
            .and_then(|item| item.run_id.clone())
            .or_else(|| {
                runs.iter()
                    .rev()
                    .find(|run| !run.archived)
                    .map(|run| run.id.clone())
            })
            .or_else(|| runs.last().map(|run| run.id.clone()));
        Ok(vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id,
                label,
                run_id,
                kind: Some(ATTENTION_KNOWLEDGE_SIZE.into()),
                ..Default::default()
            },
        })?])
    }

    /// [`Self::knowledge_size_attention`] for every workspace with
    /// knowledge or an open item: on the periodic knowledge sync, so a pool
    /// already over the limit when the daemon starts is noticed too.
    pub(crate) fn knowledge_size_attention_all(&mut self) -> Result<Vec<u64>, DaemonError> {
        let snapshot = self.journal.knowledge_snapshot()?;
        let mut workspaces: Vec<String> = snapshot
            .knowledge
            .iter()
            .map(|entry| entry.workspace_id.clone())
            .chain(snapshot.attention.iter().filter_map(|item| {
                item.id
                    .strip_prefix("knowledge-size:")
                    .filter(|_| item.kind.as_deref() == Some(ATTENTION_KNOWLEDGE_SIZE))
                    .map(str::to_string)
            }))
            .collect();
        workspaces.sort();
        workspaces.dedup();
        let mut seqs = Vec::new();
        for workspace_id in workspaces {
            seqs.extend(self.knowledge_size_attention(&workspace_id)?);
        }
        Ok(seqs)
    }
}
