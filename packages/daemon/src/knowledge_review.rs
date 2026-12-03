//! Review all knowledge at every landing (docs/subplans-and-workspace-knowledge.md,
//! "Landing review"): after a plan lands, or when its final verification
//! passes before landing, Sambl matches every active entry's declared links
//! (paths, anchors, risky globs, test commands) against what the plan
//! changed. Matching entries must be re-verified on the landed code; the rest
//! are read and judged. One task goes out (after landing to the workspace's
//! Coordinator, ADR-008; after final verification to the plan's
//! orchestrator), which records an outcome per entry with the usual
//! knowledge commands and closes the review; its outcomes are journaled in
//! one `KnowledgeReviewed` event.

use crate::family::find_run;
use crate::knowledge::author_for;
use crate::knowledge_sync::{in_origin_family, scope_visible};
use crate::{worktrees, Daemon, DaemonError};
use sambl_wire::*;

/// Most changed lines read for anchor matching; a bigger diff is cut there.
const LINES_MAX: usize = 200_000;
/// Most changed symbols listed in a review.
const SYMBOLS_MAX: usize = 40;
/// Changed files listed in the task text.
const TASK_FILES: usize = 30;
/// Characters of each worker report in `review --run`.
const REPORT_CHARS: usize = 600;

/// What a plan changed: workspace-relative files and the added or removed
/// lines.
#[derive(Debug, Default, Clone)]
pub(crate) struct Changes {
    pub files: Vec<String>,
    pub lines: Vec<String>,
}

/// `path` (a workspace-relative file or folder) covers `file`.
fn path_covers(path: &str, file: &str) -> bool {
    let path = path.trim_end_matches('/');
    !path.is_empty() && (file == path || file.starts_with(&format!("{path}/")))
}

/// `word` occurs in `line` as a whole identifier.
fn contains_word(line: &str, word: &str) -> bool {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    line.match_indices(word).any(|(index, _)| {
        let before = line[..index].chars().next_back();
        let after = line[index + word.len()..].chars().next();
        !before.is_some_and(ident) && !after.is_some_and(ident)
    })
}

/// Script extensions a command token names a file by.
const SCRIPT_EXTENSIONS: [&str; 12] = [
    "mjs", "cjs", "js", "ts", "sh", "ps1", "py", "cmd", "bat", "json", "toml", "rs",
];

/// A command changed: it occurs on a changed line, or one of its tokens
/// names a changed file (`node scripts/shots.mjs` and
/// `packages/ui/scripts/shots.mjs`).
fn command_changed(command: &str, changes: &Changes) -> bool {
    if changes.lines.iter().any(|line| line.contains(command)) {
        return true;
    }
    command
        .split_whitespace()
        .map(|token| token.trim_matches(|c| matches!(c, '\'' | '"' | '`')))
        .filter(|token| !token.starts_with('-'))
        .map(|token| token.replace('\\', "/"))
        .filter(|token| {
            token.contains('/')
                || token
                    .rsplit_once('.')
                    .is_some_and(|(stem, ext)| !stem.is_empty() && SCRIPT_EXTENSIONS.contains(&ext))
        })
        .any(|token| {
            let token = token.trim_start_matches("./");
            changes
                .files
                .iter()
                .any(|file| path_covers(token, file) || file.ends_with(&format!("/{token}")))
        })
}

/// Which declared links of `entry` the changes touch, as `path x`, `cli x`,
/// `setting x`, `command x`, `risky x` or `test command x`. The body is
/// never read.
pub(crate) fn link_matches(entry: &KnowledgeEntry, changes: &Changes) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut push = |text: String| {
        if !out.contains(&text) {
            out.push(text);
        }
    };
    for path in &entry.paths {
        if changes.files.iter().any(|file| path_covers(path, file)) {
            push(format!("path {path}"));
        }
    }
    for verb in &entry.anchors.cli {
        if changes
            .lines
            .iter()
            .any(|line| line.contains(verb.as_str()))
        {
            push(format!("cli {verb}"));
        }
    }
    for key in &entry.anchors.settings {
        if changes.lines.iter().any(|line| contains_word(line, key)) {
            push(format!("setting {key}"));
        }
    }
    for command in &entry.anchors.commands {
        if command_changed(command, changes) {
            push(format!("command {command}"));
        }
    }
    if let Some(risky) = &entry.risky {
        if changes
            .files
            .iter()
            .any(|file| risky_glob_matches(&risky.glob, file))
        {
            push(format!("risky {}", risky.glob));
        }
    }
    if let Some(commands) = &entry.test_commands {
        for (_, list) in commands.lists() {
            for command in list {
                if command_changed(command, changes) {
                    push(format!("test command {command}"));
                }
            }
        }
    }
    out
}

/// Identifiers declared, and CLI flags used, on changed lines: `fn x`,
/// `struct X`, `enum X`, fields (`pub x:`), `function x`, `--flag`.
pub(crate) fn changed_symbols(lines: &[String]) -> Vec<String> {
    let ident = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out: Vec<String> = Vec::new();
    let mut push = |symbol: String| {
        if symbol.len() > 1 && !out.contains(&symbol) && out.len() < SYMBOLS_MAX {
            out.push(symbol);
        }
    };
    for line in lines {
        let trimmed = line.trim_start();
        for keyword in [
            "fn ",
            "struct ",
            "enum ",
            "trait ",
            "function ",
            "interface ",
            "class ",
            "type ",
            "pub ",
        ] {
            for (index, _) in trimmed.match_indices(keyword) {
                if trimmed[..index].chars().next_back().is_some_and(ident) {
                    continue;
                }
                let rest = &trimmed[index + keyword.len()..];
                let name: String = rest.chars().take_while(|c| ident(*c)).collect();
                let after = rest[name.len()..].trim_start();
                let field = keyword == "pub " && after.starts_with(':');
                let declared = keyword != "pub " && !name.is_empty();
                if (declared || field)
                    && !matches!(
                        name.as_str(),
                        "fn" | "struct" | "enum" | "const" | "mod" | "use" | "crate"
                    )
                {
                    push(name);
                }
            }
        }
        for (index, _) in line.match_indices("--") {
            if line[..index]
                .chars()
                .next_back()
                .is_some_and(|c| !matches!(c, ' ' | '"' | '\'' | '`' | '[' | '('))
            {
                continue;
            }
            let flag: String = line[index + 2..]
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                .collect();
            if flag.chars().next().is_some_and(|c| c.is_ascii_lowercase()) {
                push(format!("--{flag}"));
            }
        }
    }
    out
}

/// The review's items: every active entry `run` can see (other plans'
/// unlanded or scoped entries are not reviewed here), re-verify first, then
/// read, then the entries scoped to `run` with `on_land: review` (its
/// `on_land: retire` ones expire instead). Entries proposed on `run`'s
/// branch (or a subplan's) are marked `proposed_here`. Above
/// `KNOWLEDGE_REVIEW_READ_ALL_MAX` active entries, the read group keeps only
/// the sections the plan touched (sections of its link matches and of the
/// knowledge it proposed); the second value counts the entries left out.
pub(crate) fn review_items(
    snapshot: &Snapshot,
    run: &Run,
    workspace_id: &str,
    changes: &Changes,
) -> (Vec<KnowledgeReviewItem>, usize) {
    let entries: Vec<&KnowledgeEntry> = snapshot
        .knowledge
        .iter()
        .filter(|entry| entry.workspace_id == workspace_id)
        .filter(|entry| entry.status == KnowledgeStatus::Active)
        .filter(|entry| {
            entry
                .origin
                .as_ref()
                .filter(|origin| origin.pending())
                .is_none_or(|origin| in_origin_family(snapshot, run, &origin.run_id))
        })
        .filter(|entry| scope_visible(snapshot, run, entry))
        .collect();
    let proposed_here = |entry: &KnowledgeEntry| {
        entry.scope.is_none()
            && entry.origin.as_ref().is_some_and(|origin| {
                find_run(&snapshot.runs, &origin.run_id)
                    .is_some_and(|origin_run| in_origin_family(snapshot, origin_run, &run.id))
            })
    };
    let item = |entry: &KnowledgeEntry, group, matched| KnowledgeReviewItem {
        entry_id: entry.id.clone(),
        section: entry.section,
        title: entry.title.clone(),
        version: entry.version,
        group,
        matched,
        proposed_here: proposed_here(entry),
        outcome: None,
        note: None,
    };
    let mut reverify = Vec::new();
    let mut read = Vec::new();
    let mut scoped = Vec::new();
    for entry in &entries {
        if let Some(scope) = entry.scope.as_ref().filter(|scope| scope.run_id == run.id) {
            if scope.on_land == KnowledgeOnLand::Review {
                scoped.push(item(entry, KnowledgeReviewGroup::PlanScoped, Vec::new()));
            }
            continue;
        }
        let matched = link_matches(entry, changes);
        if matched.is_empty() {
            read.push(*entry);
        } else {
            reverify.push(item(entry, KnowledgeReviewGroup::ReVerify, matched));
        }
    }
    let mut skipped = 0;
    if entries.len() > KNOWLEDGE_REVIEW_READ_ALL_MAX {
        let mut touched: Vec<KnowledgeSection> = reverify.iter().map(|item| item.section).collect();
        touched.extend(
            snapshot
                .knowledge
                .iter()
                .filter(|entry| entry.workspace_id == workspace_id)
                .filter(|entry| {
                    entry.source.run_id.as_ref() == Some(&run.id)
                        || entry
                            .origin
                            .as_ref()
                            .is_some_and(|origin| origin.run_id == run.id)
                })
                .map(|entry| entry.section),
        );
        touched.extend(
            snapshot
                .knowledge_proposals
                .iter()
                .filter(|proposal| proposal.source.run_id.as_ref() == Some(&run.id))
                .map(|proposal| proposal.section),
        );
        let before = read.len();
        read.retain(|entry| touched.contains(&entry.section));
        skipped = before - read.len();
    }
    reverify.extend(
        read.into_iter()
            .map(|entry| item(entry, KnowledgeReviewGroup::Read, Vec::new())),
    );
    reverify.extend(scoped);
    (reverify, skipped)
}

/// What the reviewer recorded for `item` since the review opened at
/// `opened_at`: a retire or replace proposal (pending or accepted), a
/// rewrite or retirement, or a verification (with evidence: re-verified).
/// A plan-scoped item replaced without a scope is promoted.
pub(crate) fn outcome_of(
    item: &KnowledgeReviewItem,
    entry: Option<&KnowledgeEntry>,
    proposals: &[KnowledgeProposal],
    opened_at: u64,
) -> (KnowledgeReviewOutcome, Option<String>) {
    let since = |at: &str| at.parse::<u64>().unwrap_or(0) >= opened_at;
    if let Some(proposal) = proposals.iter().rev().find(|proposal| {
        proposal.target.as_ref() == Some(&item.entry_id)
            && proposal.status != ProposalStatus::Rejected
            && since(&proposal.proposed_at)
    }) {
        let scoped = item.group == KnowledgeReviewGroup::PlanScoped;
        return if proposal.retire {
            (
                KnowledgeReviewOutcome::Retired,
                Some(proposal.reason.clone()),
            )
        } else if scoped && proposal.scope.is_none() {
            (
                KnowledgeReviewOutcome::Promoted,
                Some(format!("{}: {}", proposal.id.0, proposal.reason)),
            )
        } else {
            (
                KnowledgeReviewOutcome::Updated,
                Some(format!("{}: {}", proposal.id.0, proposal.reason)),
            )
        };
    }
    let Some(entry) = entry else {
        return (KnowledgeReviewOutcome::Unreviewed, None);
    };
    if entry.status == KnowledgeStatus::Retired && since(&entry.updated_at) {
        return (
            KnowledgeReviewOutcome::Retired,
            entry.retired_reason.clone(),
        );
    }
    if entry.version > item.version {
        if item.group == KnowledgeReviewGroup::PlanScoped && entry.scope.is_none() {
            return (KnowledgeReviewOutcome::Promoted, None);
        }
        return (KnowledgeReviewOutcome::Updated, None);
    }
    if since(&entry.verified_at) {
        return match &entry.verified_evidence {
            Some(evidence) => (KnowledgeReviewOutcome::ReVerified, Some(evidence.clone())),
            None => (KnowledgeReviewOutcome::Unchanged, None),
        };
    }
    (KnowledgeReviewOutcome::Unreviewed, None)
}

/// `review` with every item's outcome as recorded so far.
fn with_outcomes(
    review: &KnowledgeReview,
    entries: &[KnowledgeEntry],
    proposals: &[KnowledgeProposal],
) -> KnowledgeReview {
    let opened_at = review.opened_at.parse::<u64>().unwrap_or(0);
    let mut review = review.clone();
    for item in &mut review.items {
        let entry = entries.iter().find(|entry| entry.id == item.entry_id);
        let (outcome, note) = outcome_of(item, entry, proposals, opened_at);
        item.outcome = Some(outcome);
        item.note = note;
    }
    review
}

/// Closing `review`: its plan-scoped items neither promoted nor retired
/// expire. Each becomes `Retired` (noted) in the review, and the returned
/// entries are their retirements, still scoped, with the reason.
pub(crate) fn expire_unpromoted(
    review: &mut KnowledgeReview,
    entries: &[KnowledgeEntry],
    now: &str,
) -> Vec<KnowledgeEntry> {
    let mut expired = Vec::new();
    for item in review
        .items
        .iter_mut()
        .filter(|item| item.group == KnowledgeReviewGroup::PlanScoped)
    {
        if matches!(
            item.outcome,
            Some(KnowledgeReviewOutcome::Promoted | KnowledgeReviewOutcome::Retired)
        ) {
            continue;
        }
        let note = format!(
            "not promoted when the landing review of plan \"{}\" ({}) closed",
            review.plan_title, review.run_id.0
        );
        item.outcome = Some(KnowledgeReviewOutcome::Retired);
        item.note = Some(note.clone());
        if let Some(entry) = entries.iter().find(|entry| {
            entry.id == item.entry_id
                && entry.status == KnowledgeStatus::Active
                && entry
                    .scope
                    .as_ref()
                    .is_some_and(|scope| scope.run_id == review.run_id)
        }) {
            expired.push(KnowledgeEntry {
                status: KnowledgeStatus::Retired,
                version: entry.version + 1,
                updated_at: now.to_string(),
                retired_reason: Some(format!("scoped to plan {}: {note}", review.run_id.0)),
                origin: None,
                landed_version: None,
                needs_review: None,
                ..entry.clone()
            });
        }
    }
    expired
}

fn short(sha: &str) -> &str {
    &sha[..sha.len().min(10)]
}

fn truncated(text: &str, max: usize) -> String {
    let text = text.trim();
    if text.chars().count() <= max {
        text.to_string()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

/// The review task as the orchestrator gets it. `details` adds each
/// re-verify entry's body, the outcomes so far and the worker reports
/// (`sambl workspace knowledge review --run`).
pub(crate) fn task_text(
    review: &KnowledgeReview,
    entries: &[KnowledgeEntry],
    reports: &[(String, String)],
    details: bool,
) -> String {
    let run = &review.run_id.0;
    let at = review
        .commits
        .iter()
        .map(|commit| {
            let repo = if commit.repo.is_empty() {
                String::new()
            } else {
                format!("{}: ", commit.repo)
            };
            format!("{repo}{} at {}", commit.base_branch, short(&commit.to))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let (when, code) = match review.trigger {
        KnowledgeReviewTrigger::Landing => ("after it landed", format!("the landed code ({at})")),
        KnowledgeReviewTrigger::FinalVerification => (
            "after its final verification passed (before landing)",
            format!("the plan tip ({at})"),
        ),
    };
    let mut out = vec![format!(
        "Knowledge review {} for plan \"{}\" ({run}) {when}: {} workspace knowledge {}. Code this plan changed can make knowledge wrong; review every entry below.",
        review.id,
        review.plan_title,
        review.items.len(),
        if review.items.len() == 1 { "entry" } else { "entries" }
    )];
    if let Some(closed) = &review.closed_at {
        out.push(format!(
            "Closed {} by {}.",
            crate::knowledge::date_of(closed),
            review
                .closed_by
                .as_ref()
                .map_or("the user".to_string(), |by| match by.role {
                    KnowledgeRole::User => "the user".to_string(),
                    KnowledgeRole::Orchestrator => "the orchestrator".to_string(),
                    KnowledgeRole::Role => by.label(),
                    _ => "an agent".to_string(),
                })
        ));
    }
    let line = |item: &KnowledgeReviewItem| {
        let matched = if item.matched.is_empty() {
            String::new()
        } else {
            format!(" (matched: {})", item.matched.join(", "))
        };
        let outcome = match (item.outcome, &item.note) {
            (Some(outcome), Some(note)) if details || review.closed_at.is_some() => {
                format!(" [{}: {}]", outcome.as_str(), truncated(note, 200))
            }
            (Some(outcome), _) if details || review.closed_at.is_some() => {
                format!(" [{}]", outcome.as_str())
            }
            _ => String::new(),
        };
        let here = if item.proposed_here {
            " (proposed on this plan's branch)"
        } else {
            ""
        };
        let mut text = format!(
            "- [{}] {}: {}{here}{matched}{outcome}",
            item.entry_id.0,
            item.section.as_str(),
            item.title
        );
        if details {
            if let Some(entry) = entries.iter().find(|entry| entry.id == item.entry_id) {
                let body = truncated(&entry.body, REPORT_CHARS).replace('\n', "\n    ");
                if !body.is_empty() {
                    text.push_str(&format!("\n    {body}"));
                }
            }
        }
        text
    };
    let reverify: Vec<String> = review
        .group(KnowledgeReviewGroup::ReVerify)
        .map(&line)
        .collect();
    let read: Vec<String> = review
        .group(KnowledgeReviewGroup::Read)
        .map(&line)
        .collect();
    let scoped: Vec<String> = review
        .group(KnowledgeReviewGroup::PlanScoped)
        .map(&line)
        .collect();
    let promote = !scoped.is_empty();
    let proposed_here = review.items.iter().any(|item| item.proposed_here);
    if !reverify.is_empty() {
        out.push(format!(
            "Re-verify on {code}: their declared links match the changes. Actually run the entry's command or check, then record what it showed:"
        ));
        out.extend(reverify);
    }
    if !read.is_empty() {
        out.push("Read and judge (does it still hold after this plan?):".into());
        out.extend(read);
    }
    if !scoped.is_empty() {
        out.push("Scoped to this plan (--on-land review): promote what other plans need now that the code is on the base, retire the rest. Left unreviewed, it is retired when the review closes:".into());
        out.extend(scoped);
    }
    if proposed_here && review.is_open() {
        out.push(format!(
            "Entries marked \"proposed on this plan's branch\" are workspace-wide once this plan lands: are they still useful to other plans? Retire those only this plan needed: `sambl workspace knowledge propose --retire <kn-id> --reason 'only plan {run} needed it'`."
        ));
    }
    if review.skipped > 0 {
        out.push(format!(
            "Left out: {} entries of sections this plan did not touch (the workspace has more than {KNOWLEDGE_REVIEW_READ_ALL_MAX} active entries).",
            review.skipped
        ));
    }
    if review.is_open() {
        out.push(format!(
            "Record one outcome per entry:\n- unchanged: `sambl workspace knowledge verify <kn-id>`\n- re-verified: `sambl workspace knowledge verify <kn-id> --evidence '<what you ran and what it showed>'` (required for the re-verify group)\n- updated: `sambl workspace knowledge propose --replace <kn-id> ... --reason '...'`\n- retired: `sambl workspace knowledge propose --retire <kn-id> --reason '<why it no longer holds>'`{promote}\nThen close the review, listing the workarounds this plan made obsolete (and propose retiring their entries): `sambl workspace knowledge review --run {run} --done [--obsolete '<workaround>']...`. Entries left unreviewed show \"needs review since {}\" until someone verifies them.",
            review.plan_title,
            promote = if !promote {
                ""
            } else {
                "\n- promoted (plan-scoped entries): `sambl workspace knowledge propose --replace <kn-id> --plan '' --reason '<why other plans need it>'` (section, title and body are kept unless you give new ones)"
            }
        ));
    } else if !review.obsolete_workarounds.is_empty() {
        out.push(format!(
            "Workarounds made obsolete: {}",
            review.obsolete_workarounds.join("; ")
        ));
    }
    if review.changed_files_total > 0 {
        let listed: Vec<&str> = review
            .changed_files
            .iter()
            .take(TASK_FILES)
            .map(String::as_str)
            .collect();
        let more = review.changed_files_total.saturating_sub(listed.len());
        out.push(format!(
            "Changed files ({}): {}{}",
            review.changed_files_total,
            listed.join(", "),
            if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            }
        ));
    }
    if !review.changed_symbols.is_empty() {
        out.push(format!(
            "Changed symbols and flags: {}",
            review.changed_symbols.join(", ")
        ));
    }
    if details {
        if !reports.is_empty() {
            out.push("Worker reports:".into());
            for (subject, body) in reports {
                out.push(format!(
                    "- {subject}: {}",
                    truncated(body, REPORT_CHARS).replace('\n', "\n    ")
                ));
            }
        }
    } else {
        out.push(format!(
            "Worker reports, the entries' text and the outcomes so far: `sambl workspace knowledge review --run {run}`."
        ));
    }
    out.join("\n")
}

impl Daemon {
    /// Changed files (workspace-relative) and lines over `commits`.
    fn review_changes(run: &Run, commits: &[KnowledgeReviewCommit]) -> Changes {
        let mut changes = Changes::default();
        for commit in commits {
            let Some(repo) = Self::repo_dir(run, &commit.repo) else {
                continue;
            };
            let prefix = |path: &str| {
                if commit.repo.is_empty() {
                    path.to_string()
                } else {
                    format!("{}/{path}", commit.repo)
                }
            };
            match worktrees::changed_files(&repo, &format!("{}..{}", commit.from, commit.to)) {
                Ok(files) => changes.files.extend(files.iter().map(|file| prefix(file))),
                Err(error) => tracing::warn!(%error, "knowledge review: no changed files"),
            }
            if changes.lines.len() < LINES_MAX {
                match worktrees::changed_lines(&repo, &commit.from, &commit.to) {
                    Ok(lines) => changes
                        .lines
                        .extend(lines.into_iter().take(LINES_MAX - changes.lines.len())),
                    Err(error) => tracing::warn!(%error, "knowledge review: no changed lines"),
                }
            }
        }
        changes
    }

    /// Open a knowledge review of `run` over `commits` and send the task to
    /// the Coordinator (after landing) or its orchestrator (woken if
    /// asleep). Nothing when the workspace has no
    /// active knowledge.
    pub(crate) fn open_knowledge_review(
        &mut self,
        run: &Run,
        trigger: KnowledgeReviewTrigger,
        commits: Vec<KnowledgeReviewCommit>,
        id: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        let snapshot = self.journal.lean_snapshot()?;
        let workspace_id = workspace_key(&run.root, &run.id);
        let changes = Self::review_changes(run, &commits);
        let (items, skipped) = review_items(&snapshot, run, &workspace_id, &changes);
        if items.is_empty() {
            return Ok(Vec::new());
        }
        let review = KnowledgeReview {
            id: id.unwrap_or_else(|| self.fresh_id("kr")),
            run_id: run.id.clone(),
            workspace_id,
            plan_title: run.title.clone(),
            trigger,
            opened_at: Self::now_millis().to_string(),
            commits,
            changed_files_total: changes.files.len(),
            changed_files: changes
                .files
                .iter()
                .take(KNOWLEDGE_REVIEW_FILES_MAX)
                .cloned()
                .collect(),
            changed_symbols: changed_symbols(&changes.lines),
            items,
            skipped,
            closed_at: None,
            closed_by: None,
            obsolete_workarounds: Vec::new(),
        };
        let mut seqs = vec![self.journal.append(&Event::KnowledgeReviewOpened {
            review: review.clone(),
        })?];
        let reverify = review.group(KnowledgeReviewGroup::ReVerify).count();
        let scoped = review.group(KnowledgeReviewGroup::PlanScoped).count();
        let subject = format!(
            "Knowledge review {}: {reverify} to re-verify, {} to read{}",
            review.id,
            review.items.len() - reverify - scoped,
            if scoped > 0 {
                format!(", {scoped} plan-scoped to promote or retire")
            } else {
                String::new()
            }
        );
        let body = task_text(&review, &snapshot.knowledge, &[], false);
        // After landing the plan's orchestrator is done: the review is the
        // workspace's, so the Coordinator's (ADR-008 section 2). Before
        // landing (final verification) it stays with the plan.
        if trigger == KnowledgeReviewTrigger::Landing {
            seqs.extend(self.ensure_coordinator(&review.workspace_id)?);
            let message = OrchestrationMessage {
                id: self.fresh_id("message"),
                run_id: run.id.clone(),
                from: "daemon".into(),
                to: COORDINATOR_ROLE.into(),
                message_type: "knowledge_review".into(),
                subject,
                body,
                stage_id: None,
                attempt_id: None,
                created_at: Self::now_millis().to_string(),
                attention_id: None,
                queued_for: None,
                delivered_at: None,
                undeliverable: None,
                route: None,
            };
            seqs.push(self.journal.append(&Event::MessageCreated {
                message: message.clone(),
            })?);
            seqs.extend(self.deliver_message(&message));
        } else {
            seqs.push(self.daemon_notice(&run.id, "knowledge_review", subject, body)?);
        }
        Ok(seqs)
    }

    /// Plan tips per repo, before landing moves anything.
    pub(crate) fn plan_tips(&self, run_id: &RunId) -> Vec<(String, String)> {
        let Some(run) = self.run_by_id(run_id) else {
            return Vec::new();
        };
        run.branches
            .iter()
            .filter_map(|plan| {
                let repo = Self::repo_dir(&run, &plan.repo)?;
                let tip = worktrees::rev_parse(&repo, &format!("refs/heads/{}", plan.plan_branch))
                    .ok()?;
                Some((plan.repo.clone(), tip))
            })
            .collect()
    }

    /// After `RunLand` and its origin sync (entries of the landed plan
    /// became workspace-wide): every active entry is reviewed against what
    /// landed (`RunLanded` after `since`). Skipped when the plan's final
    /// verification already opened a review of the same plan tips
    /// (`tips`, read before landing). Failures are logged, never refuse the
    /// landing that already happened.
    pub(crate) fn knowledge_after_landing(
        &mut self,
        run_id: &RunId,
        since: u64,
        tips: &[(String, String)],
    ) -> Vec<u64> {
        let mut seqs = Vec::new();
        let result = (|| -> Result<Vec<u64>, DaemonError> {
            let Some(run) = self.run_by_id(run_id) else {
                return Ok(Vec::new());
            };
            if run.is_session() {
                return Ok(Vec::new());
            }
            let mut commits: Vec<KnowledgeReviewCommit> = Vec::new();
            for event in self.journal.read_after(since, 10_000)? {
                if let Event::RunLanded {
                    run_id: landed,
                    repo,
                    base_branch,
                    from,
                    to,
                    ..
                } = event.event
                {
                    if landed == *run_id {
                        commits.retain(|commit| commit.repo != repo);
                        commits.push(KnowledgeReviewCommit {
                            repo,
                            base_branch,
                            from,
                            to,
                        });
                    }
                }
            }
            if commits.is_empty() {
                return Ok(Vec::new());
            }
            let reviewed_before = self
                .journal
                .knowledge_reviews()?
                .into_iter()
                .find(|review| review.run_id == *run_id)
                .filter(|review| review.trigger == KnowledgeReviewTrigger::FinalVerification)
                .is_some_and(|review| {
                    !tips.is_empty()
                        && tips.iter().all(|(repo, tip)| {
                            review
                                .commits
                                .iter()
                                .any(|commit| commit.repo == *repo && commit.to == *tip)
                        })
                });
            if reviewed_before {
                return Ok(Vec::new());
            }
            self.open_knowledge_review(&run, KnowledgeReviewTrigger::Landing, commits, None)
        })();
        match result {
            Ok(opened) => seqs.extend(opened),
            Err(error) => {
                tracing::warn!(%error, run = %run_id.0, "could not open the knowledge review")
            }
        }
        seqs
    }

    /// The Verify plan stage passed before landing: review the knowledge
    /// against the plan tip (merge base with each base branch to the tip).
    pub(crate) fn knowledge_after_final_verification(&mut self, run_id: &RunId) -> Vec<u64> {
        let result = (|| -> Result<Vec<u64>, DaemonError> {
            let Some(run) = self.run_by_id(run_id) else {
                return Ok(Vec::new());
            };
            let commits: Vec<KnowledgeReviewCommit> = run
                .branches
                .iter()
                .filter_map(|plan| {
                    let repo = Self::repo_dir(&run, &plan.repo)?;
                    let to =
                        worktrees::rev_parse(&repo, &format!("refs/heads/{}", plan.plan_branch))
                            .ok()?;
                    let from = worktrees::merge_base(&repo, &plan.base_branch, &to).ok()?;
                    (from != to).then(|| KnowledgeReviewCommit {
                        repo: plan.repo.clone(),
                        base_branch: plan.base_branch.clone(),
                        from,
                        to,
                    })
                })
                .collect();
            if commits.is_empty() {
                return Ok(Vec::new());
            }
            self.open_knowledge_review(
                &run,
                KnowledgeReviewTrigger::FinalVerification,
                commits,
                None,
            )
        })();
        result.unwrap_or_else(|error| {
            tracing::warn!(%error, run = %run_id.0, "could not open the knowledge review");
            Vec::new()
        })
    }

    /// Worker reports of `run`: (subject, summary) of its `worker_done`
    /// messages, oldest first.
    fn worker_reports(&self, run_id: &RunId) -> Vec<(String, String)> {
        self.journal
            .messages_of_run(run_id)
            .unwrap_or_default()
            .into_iter()
            .filter(|message| message.message_type == "worker_done")
            .map(|message| (message.subject, message.body))
            .collect()
    }

    /// `KnowledgeReview`: show the plan's review (with outcomes so far),
    /// re-open it (or open one for a landed plan without any), or close it.
    /// Returns the seqs and `{review, task}` for the caller.
    pub(crate) fn knowledge_review_command(
        &mut self,
        run_id: &RunId,
        reopen: bool,
        done: bool,
        obsolete: Vec<String>,
        by: Option<AgentId>,
    ) -> Result<(Vec<u64>, serde_json::Value), DaemonError> {
        let reject = DaemonError::Rejected;
        if reopen && done {
            return Err(reject("give --reopen or --done, not both".into()));
        }
        let snapshot = self.journal.lean_snapshot()?;
        // From a role pane without --run: the workspace's open review.
        let run_id = &match crate::knowledge::role_of_run(&snapshot, run_id) {
            Some(role) => {
                let open: Vec<&KnowledgeReview> = snapshot
                    .knowledge_reviews
                    .iter()
                    .filter(|review| review.workspace_id == role.workspace_id && review.is_open())
                    .collect();
                match open.as_slice() {
                    [review] => review.run_id.clone(),
                    [] => {
                        return Err(reject(
                            "no knowledge review is open in this workspace; name a plan's with --run <plan>"
                                .into(),
                        ))
                    }
                    reviews => {
                        let list: Vec<String> = reviews
                            .iter()
                            .map(|review| format!("{} (--run {})", review.id, review.run_id.0))
                            .collect();
                        return Err(reject(format!(
                            "{} knowledge reviews are open in this workspace: name one with --run: {}",
                            reviews.len(),
                            list.join(", ")
                        )));
                    }
                }
            }
            None => run_id.clone(),
        };
        let run = find_run(&snapshot.runs, run_id)
            .cloned()
            .ok_or_else(|| reject(format!("unknown run {}", run_id.0)))?;
        let current = snapshot
            .knowledge_reviews
            .iter()
            .find(|review| review.run_id == *run_id)
            .cloned();
        let (author, _) = author_for(&snapshot, by.as_ref(), None);
        if (reopen || done) && matches!(author.role, KnowledgeRole::Worker) {
            return Err(reject(
                "the plan's orchestrator or the user runs the knowledge review".into(),
            ));
        }
        if let Some(role) = crate::knowledge::author_role(&snapshot, &author) {
            if (reopen || done) && role.workspace_id != workspace_key(&run.root, &run.id) {
                return Err(reject(format!(
                    "plan {} is not in the workspace of {}",
                    run.id.0, role.id
                )));
            }
        }
        let mut seqs = Vec::new();
        if reopen {
            let commits = match &current {
                Some(review) => review.commits.clone(),
                None => run
                    .branches
                    .iter()
                    .filter_map(|plan| {
                        let landing = plan.landed.as_ref()?;
                        Some(KnowledgeReviewCommit {
                            repo: plan.repo.clone(),
                            base_branch: plan.base_branch.clone(),
                            from: landing.from.clone(),
                            to: landing.to.clone(),
                        })
                    })
                    .collect(),
            };
            if commits.is_empty() {
                return Err(reject(format!(
                    "{} has not landed; its knowledge is reviewed when it lands",
                    run.title
                )));
            }
            let trigger = current
                .as_ref()
                .map(|review| review.trigger)
                .unwrap_or_default();
            let id = current.as_ref().map(|review| review.id.clone());
            seqs.extend(self.open_knowledge_review(&run, trigger, commits, id)?);
        } else if done {
            let review = current
                .clone()
                .filter(KnowledgeReview::is_open)
                .ok_or_else(|| {
                    reject(format!(
                        "{} has no open knowledge review (re-open it with --reopen)",
                        run.title
                    ))
                })?;
            let obsolete: Vec<String> = obsolete
                .iter()
                .map(|text| text.trim().to_string())
                .filter(|text| !text.is_empty())
                .collect();
            let texts: Vec<&str> = obsolete.iter().map(String::as_str).collect();
            crate::knowledge::refuse_secrets(&texts)?;
            let proposals = self.journal.knowledge_proposals(false)?;
            let mut closed = with_outcomes(&review, &snapshot.knowledge, &proposals);
            let now = Self::now_millis().to_string();
            let expired = expire_unpromoted(&mut closed, &snapshot.knowledge, &now);
            closed.closed_at = Some(now);
            closed.closed_by = Some(author);
            closed.obsolete_workarounds = obsolete;
            seqs.push(
                self.journal
                    .append(&Event::KnowledgeReviewed { review: closed })?,
            );
            for entry in &expired {
                seqs.push(self.journal.append(&Event::KnowledgeEntryWritten {
                    entry: Box::new(entry.clone()),
                })?);
            }
            if !expired.is_empty() {
                seqs.extend(self.knowledge_size_attention(&review.workspace_id)?);
                self.notify_knowledge_updated(&review.workspace_id, &expired);
            }
        }
        let snapshot = self.journal.lean_snapshot()?;
        let review = snapshot
            .knowledge_reviews
            .iter()
            .find(|review| review.run_id == *run_id)
            .cloned()
            .ok_or_else(|| {
                reject(format!(
                    "{} has no knowledge review yet: one opens when it lands (or its final verification passes), if the workspace has knowledge",
                    run.title
                ))
            })?;
        let review = if review.is_open() {
            let proposals = self.journal.knowledge_proposals(false)?;
            with_outcomes(&review, &snapshot.knowledge, &proposals)
        } else {
            review
        };
        let reports = self.worker_reports(run_id);
        let task = task_text(&review, &snapshot.knowledge, &reports, true);
        Ok((
            seqs.clone(),
            serde_json::json!({ "seqs": seqs, "review": review, "task": task }),
        ))
    }
}
