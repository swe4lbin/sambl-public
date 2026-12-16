//! Knowledge hygiene (`knowledge_lint`): duplicate hints on the booking
//! fixture, the lint's dated/stale/long/unlinked lists, then through the
//! daemon: a proposal with possible duplicates under auto-accept, the
//! `knowledge-size` attention item and `KnowledgeLint` with an open plan.
//! Same temp-repo fixture as `knowledge_sync_tests`; no agent process ever
//! starts.

use crate::knowledge_lint::{
    dated_reasons, duplicate_groups, lint_entries, missing_repos, possible_duplicates,
    propose_hints,
};
use crate::knowledge_sync_tests::{command, Fixture};
use crate::*;

const BOOKING: &str = "root:c:/booking";

fn booking() -> Vec<KnowledgeEntry> {
    serde_json::from_str(include_str!("knowledge_booking.fixture.json")).unwrap()
}

fn entry<'a>(entries: &'a [KnowledgeEntry], id: &str) -> &'a KnowledgeEntry {
    entries.iter().find(|entry| entry.id.0 == id).unwrap()
}

/// Epoch ms of midnight UTC of a day in 2026-10.
fn october(day: u64) -> u64 {
    // 2026-10-01 is day 20727 since 1970-01-01.
    (20_727 + day - 1) * 24 * 60 * 60 * 1000
}

fn ids(items: &[KnowledgeLintItem]) -> Vec<&str> {
    items.iter().map(|item| item.id.0.as_str()).collect()
}

#[test]
fn knowledge_lint_october_helper_matches_date_of() {
    assert_eq!(knowledge::date_of(&october(1).to_string()), "2026-10-01");
    assert_eq!(knowledge::date_of(&october(10).to_string()), "2026-10-10");
}

#[test]
fn knowledge_lint_booking_duplicate_groups() {
    let entries = booking();
    let active: Vec<&KnowledgeEntry> = entries.iter().collect();
    let groups = duplicate_groups(&active);
    let group_of = |id: &str| -> Vec<&str> {
        groups
            .iter()
            .find(|group| group.entries.iter().any(|item| item.id.0 == id))
            .map(|group| ids(&group.entries))
            .unwrap_or_default()
    };
    // The type_cards home three times, linked through kn-77741.
    for id in ["kn-77691", "kn-77723", "kn-77741"] {
        assert_eq!(group_of(id), ["kn-77691", "kn-77723", "kn-77741"], "{id}");
    }
    // Plan acme-web on 3002/3003, OnboardStep 99, headless screenshots, and
    // the local-dev worktree check.
    assert_eq!(group_of("kn-77699"), ["kn-77699", "kn-77733"]);
    assert_eq!(group_of("kn-77892"), ["kn-77892", "kn-79328"]);
    assert_eq!(group_of("kn-74493"), ["kn-74493", "kn-77565"]);
    // With plurals folded, local-stack procedures at 20-21% would chain
    // kn-77612 into a group of five at the old threshold of 20.
    assert_eq!(group_of("kn-74492"), ["kn-74492", "kn-77612"]);
    assert!(group_of("kn-77847").is_empty(), "{groups:?}");
    // The CRLF warning is like nothing else.
    assert!(group_of("kn-77908").is_empty(), "{groups:?}");
    // Few enough to act on: every group is small, overlaps reach the
    // threshold and are reported highest first.
    assert!(groups.len() <= 6, "{groups:?}");
    assert!(groups.iter().all(|group| group.entries.len() <= 3));
    assert!(groups
        .iter()
        .all(|group| group.similarity_pct >= KNOWLEDGE_DUPLICATE_MIN_PCT));
    assert!(groups
        .windows(2)
        .all(|pair| pair[0].similarity_pct >= pair[1].similarity_pct));
}

#[test]
fn knowledge_lint_possible_duplicates_of_a_proposal() {
    let entries = booking();
    let twin = entry(&entries, "kn-77723");
    let found = possible_duplicates(&twin.title, &twin.body, &entries, Some(&twin.id));
    let found: Vec<&str> = found.iter().map(|(id, _)| id.0.as_str()).collect();
    // Its own entry is left out; kn-77691 (9% with it) is in lint's group
    // of kn-77741, so it is listed too.
    assert_eq!(found, ["kn-77741", "kn-77691"]);
    let crlf = entry(&entries, "kn-77908");
    assert!(possible_duplicates(&crlf.title, &crlf.body, &entries, Some(&crlf.id)).is_empty());
    // Retired entries are not candidates.
    let retired: Vec<KnowledgeEntry> = entries
        .iter()
        .map(|entry| KnowledgeEntry {
            status: KnowledgeStatus::Retired,
            ..entry.clone()
        })
        .collect();
    assert!(possible_duplicates(&twin.title, &twin.body, &retired, None).is_empty());
    // One-line notes sharing a word or two are not duplicates.
    let note = KnowledgeEntry {
        id: KnowledgeId("kn-1".into()),
        title: "Fact 1".into(),
        body: "checked".into(),
        ..twin.clone()
    };
    assert!(possible_duplicates("Pending", "checked", &[note], None).is_empty());
    // At most the most similar few, kn-9 before kn-10.
    let copies: Vec<KnowledgeEntry> = (1..=12)
        .map(|n| KnowledgeEntry {
            id: KnowledgeId(format!("kn-{n}")),
            ..twin.clone()
        })
        .collect();
    let found = possible_duplicates(&twin.title, &twin.body, &copies, None);
    let found: Vec<&str> = found.iter().map(|(id, _)| id.0.as_str()).collect();
    assert_eq!(found, ["kn-1", "kn-2", "kn-3", "kn-4", "kn-5"]);
    assert_eq!(found.len(), KNOWLEDGE_DUPLICATES_MAX);
}

#[test]
fn knowledge_lint_dated_reasons() {
    let now = october(10);
    assert!(dated_reasons("Unit tests", "npm test in web/", now).is_empty());
    let reasons = dated_reasons(
        "Signup",
        "Fixed on run-29525 commit 2a8ba6b, lands with plan C.",
        now,
    );
    assert_eq!(
        reasons,
        ["names plan run-29525", "names plan C with lands/landed"]
    );
    // A plan letter alone, a word starting with one, or a longer id are not.
    assert!(dated_reasons("x", "without plan C the app clamps", now).is_empty());
    assert!(dated_reasons("x", "the plan Cache landed", now).is_empty());
    assert!(dated_reasons("x", "rerun-12 and run-12a", now).is_empty());
    assert_eq!(
        dated_reasons("x", "merged from `sambl/plan/607/run-80818`", now),
        [
            "names plan run-80818",
            "names branch sambl/plan/607/run-80818"
        ]
    );
    assert_eq!(
        dated_reasons(
            "x",
            "On 2026-09-30 the acme-web lacked it; see 2026-10-05",
            now
        ),
        ["dated 2026-09-30 (10 days ago)"]
    );
    // Seven days is not old yet; impossible dates and longer numbers are
    // not dates.
    assert!(dated_reasons("x", "On 2026-10-03 it failed", now).is_empty());
    assert!(dated_reasons("x", "2026-13-01 and 12026-09-01-1", now).is_empty());
}

#[test]
fn knowledge_lint_booking_report() {
    let mut entries = booking();
    for entry in &mut entries {
        entry.workspace_id = BOOKING.into();
    }
    // The fixture's date says "On 2026-09-30": dated once a week old.
    let early = lint_entries(BOOKING, &entries, october(2));
    assert!(!ids(&early.dated).contains(&"kn-77876"));
    let report = lint_entries(BOOKING, &entries, october(10));
    assert_eq!((report.active, report.soft_entries), (40, 25));
    assert!(report.chars > report.soft_chars);
    assert_eq!(report.worker_cap, KNOWLEDGE_WORKER_CAP);
    assert_eq!(ids(&report.stale), ["kn-74492"]);
    assert!(report.stale[0]
        .detail
        .starts_with("flagged: Contradicts kn-77612"));
    let dated = ids(&report.dated);
    assert!(dated.contains(&"kn-77876"), "{dated:?}");
    let detail = &report.dated[dated.iter().position(|id| *id == "kn-77876").unwrap()].detail;
    assert!(detail.contains("dated 2026-09-30"), "{detail}");
    // kn-77733 lands "with plan C" on run-29525.
    let detail = &report.dated[dated.iter().position(|id| *id == "kn-77733").unwrap()].detail;
    assert!(
        detail.contains("run-29525") && detail.contains("plan C"),
        "{detail}"
    );
    assert!(!dated.contains(&"kn-77908"));
    let long = ids(&report.long);
    assert!(long.contains(&"kn-74498") && !long.contains(&"kn-74492"));
    assert!(report
        .long
        .iter()
        .all(|item| item.chars > KNOWLEDGE_LONG_BODY));
    // Run, setup and test entries without paths or anchors.
    let unlinked = ids(&report.unlinked);
    assert!(unlinked.contains(&"kn-74498") && unlinked.contains(&"kn-77847"));
    assert!(!unlinked.contains(&"kn-79391"), "it has a path");
    assert!(!unlinked.contains(&"kn-74493"), "screenshots need no links");
    // Other workspaces' entries and retired ones are not linted.
    let other = lint_entries("root:c:/other", &entries, october(10));
    assert_eq!(other.active, 0);
    assert!(other.duplicates.is_empty() && other.dated.is_empty());
}

fn write(
    fixture: &mut Fixture,
    entry_id: Option<&str>,
    title: &str,
    body: &str,
    retire: bool,
) -> Vec<u64> {
    fixture
        .daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: fixture.workspace_id.clone(),
            entry_id: entry_id.map(|id| KnowledgeId(id.into())),
            section: KnowledgeSection::Other,
            title: title.into(),
            body: body.into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            retire,
            by: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap()
}

fn size_item(fixture: &Fixture) -> Option<AttentionItem> {
    let id = knowledge_size_attention_id(&fixture.workspace_id);
    fixture
        .daemon
        .snapshot()
        .unwrap()
        .attention
        .into_iter()
        .find(|item| item.id == id)
}

#[test]
fn knowledge_lint_size_attention_raises_and_clears() {
    let mut fixture = Fixture::new("lint-size");
    fixture.plan("a", None);
    for n in 0..KNOWLEDGE_SOFT_ENTRIES {
        write(
            &mut fixture,
            None,
            &format!("Note {n}"),
            "short note",
            false,
        );
    }
    assert!(size_item(&fixture).is_none(), "at the limit is not over it");
    write(&mut fixture, None, "One more", "short note", false);
    let item = size_item(&fixture).expect("over 25 entries");
    assert_eq!(item.kind.as_deref(), Some(ATTENTION_KNOWLEDGE_SIZE));
    assert_eq!(item.run_id, Some(fixture.run_id(0)));
    assert!(
        item.label
            .starts_with("repo knowledge has outgrown worker briefs: 26 active entries, "),
        "{}",
        item.label
    );
    assert!(
        item.label.contains("a worker brief holds 6,000 characters"),
        "{}",
        item.label
    );
    assert!(
        item.label.contains("sambl workspace knowledge lint"),
        "{}",
        item.label
    );
    // Seen as an FYI brief to acknowledge; dismissing it hides the item,
    // and that holds while the counts move.
    let brief = attention_briefs(std::slice::from_ref(&item)).pop().unwrap();
    assert_eq!(brief.urgency, BriefUrgency::Fyi);
    assert_eq!(brief.answer_spec, BriefAnswerKind::Ack);
    fixture
        .daemon
        .execute(Command::BriefDismiss {
            brief_id: item.id.clone(),
            by: None,
            by_id: None,
        })
        .unwrap();
    assert!(size_item(&fixture).unwrap().dismissed.is_some());
    write(&mut fixture, None, "Yet another", "short note", false);
    let item = size_item(&fixture).unwrap();
    assert!(item.label.contains("27 active entries"));
    assert!(item.dismissed.is_some(), "still dismissed");
    // Back under both limits: cleared.
    let snapshot = fixture.daemon.snapshot().unwrap();
    let mut ids: Vec<String> = snapshot
        .knowledge
        .iter()
        .map(|entry| entry.id.0.clone())
        .collect();
    write(&mut fixture, ids.pop().as_deref(), "", "", true);
    assert!(size_item(&fixture).is_some());
    write(&mut fixture, ids.pop().as_deref(), "", "", true);
    assert!(size_item(&fixture).is_none(), "25 entries again");

    // Bodies over 3 worker caps raise it too, below 25 entries; a fresh
    // item after it cleared is not dismissed.
    let body = "Start the stack with the dev script, then wait for the health page. ".repeat(21);
    assert!(body.chars().count() <= KNOWLEDGE_BODY_MAX);
    let needed = KNOWLEDGE_SOFT_CHARS / body.chars().count() + 1;
    for id in ids.iter().take(needed) {
        write(&mut fixture, Some(id), "Longer note", &body, false);
    }
    let item = size_item(&fixture).expect("over the characters limit");
    assert!(item.label.contains("25 active entries"), "{}", item.label);
    assert!(item.dismissed.is_none());
}

#[test]
fn knowledge_lint_duplicate_proposal_stays_pending_under_auto_accept() {
    let entries = booking();
    let mut fixture = Fixture::new("lint-dup");
    let plan = fixture.plan("a", None);
    let run_id = fixture.run_id(plan);
    let settings = fixture
        .daemon
        .journal
        .run(&run_id)
        .unwrap()
        .unwrap()
        .settings;
    fixture
        .daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: PlanSettings {
                auto_accept_knowledge: Some(true),
                ..settings
            },
        })
        .unwrap();
    let home = entry(&entries, "kn-77741");
    write(&mut fixture, None, &home.title, &home.body, false);
    let existing = fixture.daemon.snapshot().unwrap().knowledge[0].id.clone();
    let agent = fixture.plans[plan].agent.clone();
    let propose = |fixture: &mut Fixture, from: &KnowledgeEntry, target: Option<&KnowledgeId>| {
        fixture
            .daemon
            .propose_knowledge(Command::KnowledgePropose {
                run_id: run_id.clone(),
                agent_id: Some(agent.clone()),
                attempt_id: None,
                target: target.cloned(),
                retire: false,
                section: KnowledgeSection::Screenshots,
                title: from.title.clone(),
                body: from.body.clone(),
                paths: vec![],
                repos: vec![],
                risky: None,
                test_commands: None,
                reason: "had to discover it; took the screenshots".into(),
                anchors: command("node verify/shots.cjs"),
                scope: None,
            })
            .unwrap()
    };

    // A new entry about the same thing: recorded, held, and the proposer is
    // told to replace instead.
    let twin = entry(&entries, "kn-77723");
    let proposed = propose(&mut fixture, twin, None);
    assert_eq!(proposed.knowledge_id, None, "not auto-accepted");
    let ids: Vec<&KnowledgeId> = proposed
        .possible_duplicates
        .iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, [&existing]);
    // 24% overlap: a check, not a replace or a retire.
    let hints = proposed.hints.join("\n");
    assert!(
        hints.contains(&format!(
            "Possibly similar to {} \"{}\" (24% word overlap): check whether it covers the same thing",
            existing.0, home.title
        )),
        "{hints}"
    );
    assert!(
        !hints.contains("--replace") && !hints.contains("--retire"),
        "{hints}"
    );
    assert!(hints.contains("Not auto-accepted"), "{hints}");
    assert!(hints.contains("The body is 1,084 characters"), "{hints}");
    let snapshot = fixture.daemon.snapshot().unwrap();
    let pending = &snapshot.knowledge_proposals[0];
    assert_eq!(pending.id, proposed.proposal_id);
    assert_eq!(pending.possible_duplicates, std::slice::from_ref(&existing));
    let notice = snapshot
        .messages
        .iter()
        .find(|message| message.message_type == "knowledge_proposed")
        .unwrap();
    assert!(
        notice.body.contains(&format!(
            "Possible duplicate of {} (so auto-accept left it pending)",
            existing.0
        )),
        "{}",
        notice.body
    );
    // The user is asked although the plan auto-accepts, with it unchecked.
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(
        Daemon::now_millis() + 60_000,
    ));
    let reading = std::sync::Arc::clone(&clock);
    fixture.daemon.set_clock(std::sync::Arc::new(move || {
        reading.load(std::sync::atomic::Ordering::SeqCst)
    }));
    // Seen once, then raised once the list has settled.
    fixture.daemon.sync_daemon_briefs().unwrap();
    clock.fetch_add(10 * 60_000, std::sync::atomic::Ordering::SeqCst);
    fixture.daemon.sync_daemon_briefs().unwrap();
    let brief = fixture
        .daemon
        .snapshot()
        .unwrap()
        .briefs
        .into_iter()
        .find(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_KNOWLEDGE) && brief.is_open())
        .expect("a knowledge brief");
    let mut checked = None;
    let mut markdown = String::new();
    for block in &brief.blocks {
        match block {
            BriefBlock::Markdown { text } => markdown.push_str(text),
            BriefBlock::Checklist { items } => {
                checked = items
                    .iter()
                    .find(|item| item.id == proposed.proposal_id.0)
                    .map(|item| item.checked)
            }
            BriefBlock::Choice { recommended, .. } => {
                assert_eq!(recommended.as_deref(), Some("pick"))
            }
            _ => {}
        }
    }
    assert_eq!(checked, Some(false));
    assert!(
        markdown.contains(&format!("Possible duplicate of {}", existing.0)),
        "{markdown}"
    );

    // Unrelated knowledge is still auto-accepted, without hints.
    let crlf = entry(&entries, "kn-77908");
    let proposed = propose(&mut fixture, crlf, None);
    assert!(proposed.knowledge_id.is_some());
    assert!(proposed.possible_duplicates.is_empty() && proposed.hints.is_empty());

    // A replacement of the duplicate is what we asked for: auto-accepted.
    let proposed = propose(&mut fixture, twin, Some(&existing));
    assert_eq!(proposed.knowledge_id, Some(existing.clone()));
    assert!(
        proposed.possible_duplicates.is_empty(),
        "its target is left out"
    );
    let snapshot = fixture.daemon.snapshot().unwrap();
    let replaced = snapshot
        .knowledge
        .iter()
        .find(|entry| entry.id == existing)
        .unwrap();
    assert_eq!(replaced.title, twin.title);
}

#[test]
fn knowledge_lint_report_through_the_daemon() {
    let mut fixture = Fixture::new("lint-report");
    let plan = fixture.plan("a", None);
    for entry in booking() {
        fixture
            .daemon
            .journal
            .append(&Event::KnowledgeEntryWritten {
                // Landed: every plan sees it.
                entry: Box::new(KnowledgeEntry {
                    workspace_id: fixture.workspace_id.clone(),
                    origin: None,
                    landed_version: None,
                    ..entry
                }),
            })
            .unwrap();
    }
    // The periodic sync notices a pool already over the limit.
    fixture.daemon.knowledge_size_attention_all().unwrap();
    let item = size_item(&fixture).expect("40 entries");
    assert!(item.label.contains("40 active entries"), "{}", item.label);

    let report = fixture
        .daemon
        .knowledge_lint(&fixture.workspace_id)
        .unwrap();
    assert_eq!((report.open_plans, report.briefs), (1, 1));
    assert_eq!(report.active, 40);
    assert_eq!(ids(&report.stale), ["kn-74492"]);
    assert!(report
        .duplicates
        .iter()
        .any(|group| ids(&group.entries) == ["kn-77699", "kn-77733"]));
    // The brief of plan a's running stage shows a few entries in full;
    // the rest are only counted, never planning or test-commands ones.
    let preview = fixture
        .daemon
        .knowledge_preview(
            &fixture.run_id(plan),
            Some(&StageId("stage-a".into())),
            KnowledgeAudience::Worker,
        )
        .unwrap();
    let never = ids(&report.never_full);
    for row in &preview.entries {
        assert_eq!(
            never.contains(&row.id.0.as_str()),
            !row.full,
            "{}",
            row.id.0
        );
    }
    assert_eq!(never.len(), preview.entries.len() - preview.full);
    assert_eq!(preview.index_only, 0);
    assert!(
        !never.contains(&"kn-79357"),
        "test-commands go to the testing section"
    );
    assert!(
        refusal_text(fixture.daemon.knowledge_lint("root:c:/nowhere"))
            .contains("unknown workspace")
    );
}

fn refusal_text<T: std::fmt::Debug>(result: Result<T, DaemonError>) -> String {
    match result {
        Err(DaemonError::Rejected(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

/// The near copy of kn-77741 the booking e2e proposes: the first sentence
/// reworded and the seed facts left out.
fn near_copy_of_the_home(entries: &[KnowledgeEntry]) -> (String, String) {
    let home = entry(entries, "kn-77741");
    let mut body = home.body.replace(
        "is off in the local seed, and the local DB may lack the column",
        "is switched off in the local seed data and the local DB may not have the column yet",
    );
    let seed = body.find(" Seed facts: ").expect("seed facts");
    body.truncate(seed);
    (
        "Show the type_cards booking home locally without a DB change".into(),
        body,
    )
}

fn proposal(title: &str, body: &str, target: Option<&str>) -> KnowledgeProposal {
    serde_json::from_value(serde_json::json!({
        "id": "kp-1", "workspace_id": BOOKING, "target": target,
        "section": "screenshots", "title": title, "body": body,
        "reason": "x", "author": KnowledgeAuthor::user(), "proposed_at": "0"
    }))
    .unwrap()
}

#[test]
fn knowledge_lint_near_copy_lists_lint_group_and_retires_only_twins() {
    let entries = booking();
    let (title, body) = near_copy_of_the_home(&entries);
    let found = possible_duplicates(&title, &body, &entries, None);
    let listed: Vec<(&str, u32)> = found
        .iter()
        .map(|(id, pct)| (id.0.as_str(), *pct))
        .collect();
    // kn-77723 overlaps the copy 18% only, but lint groups it with kn-77741:
    // the candidates agree with lint.
    assert_eq!(
        listed,
        [("kn-77741", 87), ("kn-77691", 32), ("kn-77723", 18)]
    );
    let hints = propose_hints(&proposal(&title, &body, None), &found, &entries, false);
    // Only the twin is worth a replace; the others get a check.
    assert!(
        hints[0].starts_with("Possible duplicate of kn-77741 \"Show the type_cards booking home locally (no DB change)\" (87% word overlap). If it covers the same thing, propose `--replace kn-77741`"),
        "{hints:?}"
    );
    assert!(
        !hints[0].contains("kn-77691") && !hints.join(" ").contains("--retire"),
        "{hints:?}"
    );
    assert!(
        hints[1].starts_with("Also check kn-77691 ")
            && hints[1].contains("kn-77723 ")
            && hints[1].contains("check whether it covers the same thing"),
        "{hints:?}"
    );
    // Two twins: replace the first, retire the other.
    let mut twins = entries.clone();
    let mut copy = entry(&entries, "kn-77741").clone();
    copy.id = KnowledgeId("kn-90000".into());
    twins.push(copy);
    let found = possible_duplicates(&title, &body, &twins, None);
    let hints = propose_hints(&proposal(&title, &body, None), &found, &twins, false);
    assert!(
        hints[0].contains("--replace kn-77741")
            && hints[0].contains("`--retire` the others listed here"),
        "{hints:?}"
    );
    // A replacement of kn-77741: its lint group mates are listed, low ones
    // as a check only.
    let found = possible_duplicates(
        &title,
        &body,
        &entries,
        Some(&KnowledgeId("kn-77741".into())),
    );
    let ids: Vec<&str> = found.iter().map(|(id, _)| id.0.as_str()).collect();
    assert_eq!(ids, ["kn-77691", "kn-77723"]);
    let hints = propose_hints(
        &proposal(&title, &body, Some("kn-77741")),
        &found,
        &entries,
        false,
    );
    assert!(
        hints[0].starts_with("Possibly similar to kn-77691 "),
        "{hints:?}"
    );
    assert!(!hints.join(" ").contains("--retire"), "{hints:?}");
}

#[test]
fn knowledge_lint_lists_titles_naming_a_repo_without_repos() {
    let entries: Vec<KnowledgeEntry> = booking()
        .into_iter()
        .map(|entry| KnowledgeEntry {
            workspace_id: BOOKING.into(),
            ..entry
        })
        .collect();
    let repos = ["acme-booking".to_string(), "acme-web".to_string()];
    let missing = missing_repos(BOOKING, &entries, &repos);
    let listed = ids(&missing);
    for id in ["kn-77908", "kn-77795", "kn-74498", "kn-77197"] {
        assert!(listed.contains(&id), "{id} in {listed:?}");
    }
    // "booking" alone does not name acme-booking.
    assert!(!listed.contains(&"kn-74493"), "{listed:?}");
    let crlf = &missing[listed.iter().position(|id| *id == "kn-77908").unwrap()];
    assert_eq!(crlf.detail, "title names acme-web: add --repos acme-web");
    // An entry with repos is not listed.
    let mut with_repos = entries.clone();
    for entry in &mut with_repos {
        entry.repos = vec!["acme-web".into()];
    }
    assert!(missing_repos(BOOKING, &with_repos, &repos).is_empty());
}
