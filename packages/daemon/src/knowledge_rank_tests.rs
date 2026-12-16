//! Relevance order of workspace knowledge (`knowledge_rank`): one test per
//! tier, the booking fixture, then through the daemon: pins, the preview's
//! tiers and what a reused worker is sent. Never a real agent: plans are
//! manual and no worker is launched.

use crate::knowledge::{render_parts, Audience, Rendered, Reused};
use crate::knowledge_rank::{named_paths, section_order, words, Focus};
use crate::*;
use std::path::PathBuf;

// 2026-09-20T00:00:00Z
const NOW: u64 = 1_789_862_400_000;
const DAY: u64 = 24 * 60 * 60 * 1000;

fn entry(id: &str, section: KnowledgeSection, title: &str, body: &str) -> KnowledgeEntry {
    KnowledgeEntry {
        id: KnowledgeId(id.into()),
        workspace_id: "root:c:/w".into(),
        section,
        title: title.into(),
        body: body.into(),
        paths: vec![],
        repos: vec![],
        risky: None,
        test_commands: None,
        status: KnowledgeStatus::Active,
        version: 1,
        author: KnowledgeAuthor::user(),
        accepted_by: None,
        source: KnowledgeSource::default(),
        created_at: NOW.to_string(),
        updated_at: NOW.to_string(),
        verified_at: NOW.to_string(),
        stale: None,
        anchors: KnowledgeAnchors::default(),
        origin: None,
        landed_version: None,
        needs_review: None,
        retired_reason: None,
        verified_evidence: None,
        pinned: false,
        scope: None,
        verified_by: None,
        released: None,
        release_asked: None,
    }
}

/// `n` filler entries of `section` with ~400-char bodies: more than a
/// worker's cap holds.
fn fillers(section: KnowledgeSection, n: usize) -> Vec<KnowledgeEntry> {
    (0..n)
        .map(|i| {
            entry(
                &format!("kn-{}{i}", section.as_str()),
                section,
                &format!("Filler {i}"),
                &"lorem ipsum dolor ".repeat(22),
            )
        })
        .collect()
}

fn focus(kind: StageKind, stage: &str) -> Focus {
    Focus {
        kind: Some(kind),
        stage: stage.into(),
        notes: String::new(),
        workspace_repos: Vec::new(),
    }
}

fn rendered(entries: &[KnowledgeEntry], focus: &Focus, cap: usize) -> Rendered {
    render_parts(entries, Audience::Worker, "w", "", None, focus, cap, NOW)
}

/// The tier of `id` in `rendered` and whether its body is in the block.
fn tier_of(rendered: &Rendered, id: &str) -> (KnowledgeTier, bool) {
    let row = rendered
        .entries
        .iter()
        .find(|row| row.id.0 == id)
        .unwrap_or_else(|| panic!("{id} not applicable"));
    (row.tier, row.full)
}

fn position(rendered: &Rendered, id: &str) -> usize {
    rendered
        .entries
        .iter()
        .position(|row| row.id.0 == id)
        .unwrap_or_else(|| panic!("{id} not applicable"))
}

#[test]
fn knowledge_rank_pinned_entries_go_first_and_in_full_for_every_audience() {
    let mut entries = fillers(KnowledgeSection::Environment, 20);
    let mut pinned = entry(
        "kn-pin",
        KnowledgeSection::Other,
        "Never push to main",
        "Land through Sambl only.",
    );
    pinned.pinned = true;
    // Pinned wins over stale: the user asked for it.
    pinned.stale = Some(StaleMark {
        reason: "moved".into(),
        at: NOW.to_string(),
        by: KnowledgeAuthor::user(),
    });
    entries.push(pinned);
    let worker = rendered(
        &entries,
        &focus(StageKind::Implementor, "Add a button."),
        KNOWLEDGE_WORKER_CAP,
    );
    assert_eq!(position(&worker, "kn-pin"), 0);
    assert_eq!(tier_of(&worker, "kn-pin"), (KnowledgeTier::Pinned, true));
    assert!(worker
        .text
        .contains("- [kn-pin] STALE (flagged: moved): Never push to main"));
    let orchestrator = render_parts(
        &entries,
        Audience::Orchestrator,
        "w",
        "",
        None,
        &Focus::plan(String::new()),
        KNOWLEDGE_ORCHESTRATOR_CAP,
        NOW,
    );
    assert_eq!(
        tier_of(&orchestrator, "kn-pin"),
        (KnowledgeTier::Pinned, true)
    );
}

#[test]
fn knowledge_rank_referenced_ids_in_the_stage_or_the_plan_notes() {
    let mut entries = fillers(KnowledgeSection::Environment, 20);
    entries.push(entry(
        "kn-7",
        KnowledgeSection::Other,
        "Release checklist",
        "Bump the version.",
    ));
    entries.push(entry(
        "kn-77",
        KnowledgeSection::Other,
        "Unrelated",
        "Nothing here.",
    ));
    let by_spec = rendered(
        &entries,
        &focus(StageKind::Implementor, "Ship it; see [kn-7]."),
        KNOWLEDGE_WORKER_CAP,
    );
    assert_eq!(tier_of(&by_spec, "kn-7"), (KnowledgeTier::Referenced, true));
    // A whole id only: kn-7 does not reference kn-77.
    assert_eq!(tier_of(&by_spec, "kn-77").0, KnowledgeTier::Order);
    // The plan notes (and the parent's) reference too; the orchestrator
    // context has no stage, only the notes.
    let by_notes = render_parts(
        &entries,
        Audience::Orchestrator,
        "w",
        "",
        None,
        &Focus::plan("Always read KN-77 first.".into()),
        KNOWLEDGE_ORCHESTRATOR_CAP,
        NOW,
    );
    assert_eq!(
        tier_of(&by_notes, "kn-77"),
        (KnowledgeTier::Referenced, true)
    );
    assert_eq!(position(&by_notes, "kn-77"), 0);
}

#[test]
fn knowledge_rank_linked_by_path_anchor_or_repo() {
    let mut entries = fillers(KnowledgeSection::Environment, 20);
    let mut by_dir = entry(
        "kn-dir",
        KnowledgeSection::Test,
        "Panel tests",
        "Run vitest.",
    );
    by_dir.paths = vec!["packages/ui/src/KnowledgePanel.tsx".into()];
    let mut by_file = entry(
        "kn-file",
        KnowledgeSection::Test,
        "Karma config",
        "Timeouts.",
    );
    by_file.paths = vec!["acme-booking/karma.conf.js".into()];
    let mut sibling = entry("kn-sibling", KnowledgeSection::Test, "Other dir", "x");
    sibling.paths = vec!["packages/uikit/index.ts".into()];
    let mut by_cli = entry("kn-cli", KnowledgeSection::Run, "Editing plans", "x");
    by_cli.anchors.cli = vec!["sambl plan edit".into()];
    let mut by_setting = entry("kn-setting", KnowledgeSection::Setup, "Memory cap", "x");
    by_setting.anchors.settings = vec!["memory_limit_mb".into()];
    let mut by_repo = entry("kn-repo", KnowledgeSection::Setup, "Web install", "x");
    by_repo.repos = vec!["web".into()];
    entries.extend([by_dir, by_file, sibling, by_cli, by_setting, by_repo]);
    let stage = focus(
        StageKind::Implementor,
        "Change `packages\\ui\\` and karma.conf.js. Use `sambl plan edit` and raise memory_limit_mb.",
    );
    let repos = ["web".to_string()];
    let block = render_parts(
        &entries,
        Audience::Worker,
        "w",
        "",
        Some(&repos[..]),
        &stage,
        KNOWLEDGE_WORKER_CAP,
        NOW,
    );
    for id in ["kn-dir", "kn-file", "kn-cli", "kn-setting", "kn-repo"] {
        assert_eq!(tier_of(&block, id), (KnowledgeTier::Linked, true), "{id}");
    }
    // Under a named directory means on a segment boundary.
    assert_eq!(tier_of(&block, "kn-sibling").0, KnowledgeTier::Order);
    // Without the stage's repos (single-repo workspace) a repo links nothing.
    let single = rendered(&entries, &stage, KNOWLEDGE_WORKER_CAP);
    assert_eq!(tier_of(&single, "kn-repo").0, KnowledgeTier::Order);
}

#[test]
fn knowledge_rank_named_paths_are_slashed_words_or_file_names() {
    let named = named_paths(
        "Edit `packages/daemon/src/lib.rs`, ./docs/ and Cargo.toml (see https://x.dev/a). Not packages or v1.2 or e.g.",
    );
    let named: Vec<&str> = named.iter().map(String::as_str).collect();
    assert_eq!(
        named,
        ["cargo.toml", "docs", "packages/daemon/src/lib.rs"],
        "{named:?}"
    );
}

#[test]
fn knowledge_rank_similar_words_rank_above_the_section_order() {
    let mut entries = fillers(KnowledgeSection::Environment, 20);
    entries.push(entry(
        "kn-karma",
        KnowledgeSection::Test,
        "Run the unit tests headless with Karma",
        "npx ng test --watch=false --browsers=ChromeHeadless; the calendar specs need a stubbed clock.",
    ));
    entries.push(entry(
        "kn-docker",
        KnowledgeSection::Other,
        "Docker Desktop hangs",
        "Restart the engine from the tray.",
    ));
    let block = rendered(
        &entries,
        &focus(
            StageKind::Implementor,
            "Fix the failing calendar unit tests and run them with Karma.",
        ),
        KNOWLEDGE_WORKER_CAP,
    );
    assert_eq!(tier_of(&block, "kn-karma"), (KnowledgeTier::Similar, true));
    assert_eq!(position(&block, "kn-karma"), 0);
    assert_eq!(tier_of(&block, "kn-docker").0, KnowledgeTier::Order);
    // No stage (an orchestrator): nothing is similar.
    let plan = rendered(&entries, &Focus::plan(String::new()), KNOWLEDGE_WORKER_CAP);
    assert_eq!(tier_of(&plan, "kn-karma").0, KnowledgeTier::Order);
}

#[test]
fn knowledge_rank_order_tier_follows_the_stage_kind_then_newest() {
    let mut entries = Vec::new();
    for section in [
        KnowledgeSection::Git,
        KnowledgeSection::Environment,
        KnowledgeSection::Setup,
        KnowledgeSection::Run,
        KnowledgeSection::Test,
        KnowledgeSection::Screenshots,
        KnowledgeSection::Other,
    ] {
        entries.push(entry(
            &format!("kn-{}", section.as_str()),
            section,
            "x",
            "y",
        ));
    }
    let mut older = entry("kn-run-old", KnowledgeSection::Run, "x", "y");
    older.verified_at = (NOW - DAY).to_string();
    entries.push(older);
    let ids = |kind: StageKind| -> Vec<String> {
        rendered(&entries, &focus(kind, ""), KNOWLEDGE_WORKER_CAP)
            .entries
            .into_iter()
            .map(|row| row.id.0)
            .collect()
    };
    assert_eq!(
        ids(StageKind::Verify),
        [
            "kn-run",
            "kn-run-old",
            "kn-screenshots",
            "kn-environment",
            "kn-test",
            "kn-git",
            "kn-setup",
            "kn-other"
        ]
    );
    assert_eq!(ids(StageKind::BrowserTest), ids(StageKind::Verify));
    assert_eq!(
        ids(StageKind::Implementor),
        [
            "kn-environment",
            "kn-setup",
            "kn-test",
            "kn-run",
            "kn-run-old",
            "kn-git",
            "kn-screenshots",
            "kn-other"
        ]
    );
    assert_eq!(ids(StageKind::Reviewer), ids(StageKind::Implementor));
    // The bodies are grouped by section in the same order.
    let verify = rendered(
        &entries,
        &focus(StageKind::Verify, ""),
        KNOWLEDGE_WORKER_CAP,
    )
    .text;
    assert!(verify.find("## run").unwrap() < verify.find("## screenshots").unwrap());
    assert!(verify.find("## screenshots").unwrap() < verify.find("## environment").unwrap());
    assert_eq!(
        section_order(None),
        section_order(Some(StageKind::Implementor))
    );
}

#[test]
fn knowledge_rank_stale_entries_go_last_even_when_referenced() {
    let mut stale = entry("kn-1", KnowledgeSection::Environment, "Old", "x");
    stale.stale = Some(StaleMark {
        reason: "gone".into(),
        at: NOW.to_string(),
        by: KnowledgeAuthor::user(),
    });
    let fresh = entry("kn-2", KnowledgeSection::Other, "Fresh", "y");
    let block = rendered(
        &[stale, fresh],
        &focus(StageKind::Implementor, "See kn-1."),
        KNOWLEDGE_WORKER_CAP,
    );
    let ids: Vec<&str> = block.entries.iter().map(|row| row.id.0.as_str()).collect();
    assert_eq!(ids, ["kn-2", "kn-1"]);
    assert_eq!(block.entries[1].tier, KnowledgeTier::Referenced);
    assert!(block.entries[1].stale);
}

fn booking() -> (Vec<KnowledgeEntry>, u64) {
    let entries: Vec<KnowledgeEntry> =
        serde_json::from_str(include_str!("knowledge_booking.fixture.json")).unwrap();
    let now = entries
        .iter()
        .map(|e| e.verified_at.parse::<u64>().unwrap())
        .max()
        .unwrap();
    (entries, now)
}

fn booking_block(focus: &Focus) -> Rendered {
    let (entries, now) = booking();
    render_parts(
        &entries,
        Audience::Worker,
        "booking",
        "",
        None,
        focus,
        KNOWLEDGE_WORKER_CAP,
        now,
    )
}

#[test]
fn knowledge_rank_booking_karma_stage_gets_the_karma_entry_in_full() {
    // Without a stage the four environment entries fill the bodies first
    // and the Karma command stays in the index.
    let before = booking_block(&Focus::plan(String::new()));
    assert!(!tier_of(&before, "kn-74498").1);
    let stage = focus(
        StageKind::Implementor,
        "Fix the failing acme-booking unit tests of the calendar component; run them headless with Karma before you finish.",
    );
    let block = booking_block(&stage);
    assert_eq!(tier_of(&block, "kn-74498"), (KnowledgeTier::Similar, true));
    assert_eq!(position(&block, "kn-74498"), 0);
    assert!(block
        .text
        .contains("- [kn-74498] Run acme-booking unit tests headless (Karma): "));
    assert!(block.body_chars <= KNOWLEDGE_WORKER_CAP);
    // Every entry is in full or counted by the search line.
    assert_eq!(block.full + block.unlisted, 39);
}

#[test]
fn knowledge_rank_booking_verify_stage_gets_screenshots_before_environment() {
    let stage = focus(
        StageKind::Verify,
        "Verify plan: take screenshots of the changed pages and compare them with the mock-ups.",
    );
    let block = booking_block(&stage);
    let rows = &block.entries;
    let last_screenshot = rows
        .iter()
        .rposition(|row| row.section == KnowledgeSection::Screenshots)
        .unwrap();
    let first_environment = rows
        .iter()
        .position(|row| row.section == KnowledgeSection::Environment)
        .unwrap();
    assert!(
        last_screenshot < first_environment,
        "{:?}",
        rows.iter()
            .map(|row| (row.id.0.as_str(), row.section.as_str(), row.tier.as_str()))
            .collect::<Vec<_>>()
    );
    // The bodies show screenshots before any environment entry that still
    // fitted (skip-and-continue packs smaller later entries).
    let full: Vec<(&str, &str, &str)> = rows
        .iter()
        .filter(|row| row.full)
        .map(|row| (row.id.0.as_str(), row.section.as_str(), row.tier.as_str()))
        .collect();
    assert!(full.iter().any(|(_, section, _)| *section == "screenshots"));
    let screenshots = block.text.find("## screenshots").unwrap();
    assert!(screenshots < block.text.find("## environment").unwrap_or(usize::MAX));
}

// ---------------------------------------------------------------------------
// Through the daemon.
// ---------------------------------------------------------------------------

struct Root(PathBuf);

impl Root {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("sambl-rank-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for Root {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// A manual plan with one stage of `kind` and its created attempt.
fn plan(
    daemon: &mut Daemon,
    root: &Root,
    kind: StageKind,
    spec: &str,
) -> (Run, Stage, StageAttempt) {
    daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: "rank".into(),
            root: root.0.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let run = daemon.snapshot().unwrap().runs.pop().unwrap();
    daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                ..run.settings
            },
        })
        .unwrap();
    let stage = add_stage(daemon, &run.id, kind, spec);
    daemon.ensure_attempt(&run.id, &stage.id, None).unwrap();
    let attempt = daemon.active_attempt(&run.id, &stage.id).unwrap().unwrap();
    let run = daemon.snapshot().unwrap().runs.pop().unwrap();
    (run, stage, attempt)
}

fn add_stage(daemon: &mut Daemon, run_id: &RunId, kind: StageKind, spec: &str) -> Stage {
    daemon
        .execute(Command::PlanAddStage {
            run_id: run_id.clone(),
            stage_kind: kind,
            title: "work".into(),
            spec: spec.into(),
            after: None,
            as_proposed: false,
            parallel_group: None,
            repos: Vec::new(),
            test_level: None,
            test_level_reason: None,
            by: None,
            runs_on: None,
            cloud_primary: None,
            local_reason: None,
        })
        .unwrap();
    daemon.snapshot().unwrap().stages.pop().unwrap()
}

fn write(
    daemon: &mut Daemon,
    run: &Run,
    section: KnowledgeSection,
    title: &str,
    body: &str,
) -> KnowledgeId {
    daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: workspace_key(&run.root, &run.id),
            entry_id: None,
            section,
            title: title.into(),
            body: body.into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            retire: false,
            by: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    daemon.snapshot().unwrap().knowledge.pop().unwrap().id
}

fn pin(
    daemon: &mut Daemon,
    id: &KnowledgeId,
    pinned: bool,
    by: Option<AgentId>,
) -> Result<Vec<u64>, DaemonError> {
    daemon.execute(Command::KnowledgePin {
        entry_id: id.clone(),
        pinned,
        by,
    })
}

fn knowledge_entry(daemon: &Daemon, id: &KnowledgeId) -> KnowledgeEntry {
    daemon
        .snapshot()
        .unwrap()
        .knowledge
        .into_iter()
        .find(|entry| entry.id == *id)
        .unwrap()
}

#[test]
fn knowledge_rank_only_the_user_pins_and_a_pin_changes_no_content() {
    let root = Root::new("pin");
    let mut daemon = Daemon::in_memory().unwrap();
    let (run, _, _) = plan(&mut daemon, &root, StageKind::Implementor, "x");
    let id = write(
        &mut daemon,
        &run,
        KnowledgeSection::Other,
        "Pin me",
        "Body.",
    );
    let before = knowledge_entry(&daemon, &id);
    let refused = pin(&mut daemon, &id, true, Some(AgentId("agent-1".into())));
    assert!(
        matches!(&refused, Err(DaemonError::Rejected(m)) if m.contains("only the user pins")),
        "{refused:?}"
    );
    assert!(!pin(&mut daemon, &id, true, None).unwrap().is_empty());
    let pinned = knowledge_entry(&daemon, &id);
    assert!(pinned.pinned);
    assert_eq!(
        KnowledgeEntry {
            pinned: false,
            ..pinned.clone()
        },
        before,
        "content, version and dates unchanged"
    );
    // Again: nothing to journal.
    assert!(pin(&mut daemon, &id, true, None).unwrap().is_empty());
    // An edit keeps the pin.
    daemon
        .execute(Command::KnowledgeWrite {
            workspace_id: before.workspace_id.clone(),
            entry_id: Some(id.clone()),
            section: KnowledgeSection::Other,
            title: "Pin me".into(),
            body: "New body.".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            retire: false,
            by: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    assert!(knowledge_entry(&daemon, &id).pinned);
    pin(&mut daemon, &id, false, None).unwrap();
    assert!(!knowledge_entry(&daemon, &id).pinned);
    let unknown = pin(&mut daemon, &KnowledgeId("kn-0".into()), true, None);
    assert!(unknown.is_err());
}

#[test]
fn knowledge_rank_preview_shows_each_entry_tier() {
    let root = Root::new("preview");
    let mut daemon = Daemon::in_memory().unwrap();
    let (run, stage, _) = plan(
        &mut daemon,
        &root,
        StageKind::Implementor,
        "Rotate the signing key.",
    );
    let pinned = write(&mut daemon, &run, KnowledgeSection::Other, "Pinned", "p");
    let noted = write(&mut daemon, &run, KnowledgeSection::Git, "Noted", "n");
    let similar = write(
        &mut daemon,
        &run,
        KnowledgeSection::Other,
        "Signing key rotation",
        "Rotate the signing key with the keytool script.",
    );
    let plain = write(
        &mut daemon,
        &run,
        KnowledgeSection::Run,
        "Plain",
        "Start it.",
    );
    pin(&mut daemon, &pinned, true, None).unwrap();
    daemon
        .execute(Command::RunSetNotes {
            run_id: run.id.clone(),
            notes: format!("Read {} first.", noted.0),
            by: None,
        })
        .unwrap();
    let preview = daemon
        .knowledge_preview(&run.id, Some(&stage.id), KnowledgeAudience::Worker)
        .unwrap();
    let tiers: Vec<(String, KnowledgeTier, bool)> = preview
        .entries
        .iter()
        .map(|row| (row.id.0.clone(), row.tier, row.full))
        .collect();
    assert_eq!(
        tiers,
        [
            (pinned.0.clone(), KnowledgeTier::Pinned, true),
            (noted.0.clone(), KnowledgeTier::Referenced, true),
            (similar.0.clone(), KnowledgeTier::Similar, true),
            (plain.0.clone(), KnowledgeTier::Order, true),
        ]
    );
    // The orchestrator: pins, the notes' references, no stage tiers.
    let orchestrator = daemon
        .knowledge_preview(&run.id, None, KnowledgeAudience::Orchestrator)
        .unwrap();
    let tier = |id: &KnowledgeId| {
        orchestrator
            .entries
            .iter()
            .find(|row| row.id == *id)
            .unwrap()
            .tier
    };
    assert_eq!(tier(&pinned), KnowledgeTier::Pinned);
    assert_eq!(tier(&noted), KnowledgeTier::Referenced);
    assert_eq!(tier(&similar), KnowledgeTier::Order);
    // The worker brief is ranked the same way.
    let attempt = daemon.active_attempt(&run.id, &stage.id).unwrap().unwrap();
    let (brief, briefed, _) = daemon
        .worker_brief_with_knowledge(&attempt, &stage)
        .unwrap();
    assert!(brief.contains(&format!("- [{}] Signing key rotation", similar.0)));
    assert_eq!(briefed.len(), 4);
}

#[test]
fn knowledge_rank_reused_worker_gets_relevant_entries_it_has_not_had() {
    let root = Root::new("reused");
    let mut daemon = Daemon::in_memory().unwrap();
    let (run, first, attempt) = plan(&mut daemon, &root, StageKind::Implementor, "First.");
    let had = write(&mut daemon, &run, KnowledgeSection::Other, "Had", "h");
    let referenced = write(
        &mut daemon,
        &run,
        KnowledgeSection::Other,
        "Referenced",
        "r",
    );
    let other = write(&mut daemon, &run, KnowledgeSection::Other, "Other", "o");
    // The first brief carried `had` in full (recorded as the launch does).
    daemon
        .journal
        .append(&Event::AttemptKnowledgeBriefed {
            attempt_id: attempt.id.clone(),
            entries: vec![had.clone()],
        })
        .unwrap();
    let recorded = daemon
        .journal
        .attempts()
        .unwrap()
        .into_iter()
        .find(|a| a.id == attempt.id)
        .unwrap();
    assert_eq!(recorded.briefed_knowledge, vec![had.clone()]);
    let _ = first;
    let next = add_stage(
        &mut daemon,
        &run.id,
        StageKind::Implementor,
        &format!("Next: see {} and {}.", had.0, referenced.0),
    );
    daemon.ensure_attempt(&run.id, &next.id, None).unwrap();
    let next_attempt = daemon.active_attempt(&run.id, &next.id).unwrap().unwrap();
    // Everything was written before the launch.
    let reused = Reused {
        launched: Daemon::now_millis() + DAY,
        briefed: recorded.briefed_knowledge.iter().cloned().collect(),
    };
    let (text, briefed) = daemon
        .worker_knowledge(&next_attempt, &next, Some(&reused))
        .unwrap();
    assert!(
        text.starts_with(crate::knowledge::REUSED_KNOWLEDGE_LINE),
        "{text}"
    );
    assert!(
        text.contains(&format!("- [{}] Referenced", referenced.0)),
        "{text}"
    );
    assert!(
        !text.contains(&format!("[{}]", had.0)),
        "already had: {text}"
    );
    assert!(
        !text.contains(&format!("[{}]", other.0)),
        "not relevant: {text}"
    );
    assert_eq!(briefed, vec![referenced.clone()]);
    // Nothing new and nothing relevant: no knowledge text at all.
    let reused = Reused {
        briefed: [had, referenced].into_iter().collect(),
        ..reused
    };
    let (text, briefed) = daemon
        .worker_knowledge(&next_attempt, &next, Some(&reused))
        .unwrap();
    assert_eq!(text, "");
    assert!(briefed.is_empty());
    // Written since the launch: sent whatever its tier.
    let reused = Reused {
        launched: 0,
        ..reused
    };
    let (text, _) = daemon
        .worker_knowledge(&next_attempt, &next, Some(&reused))
        .unwrap();
    assert!(text.contains(&format!("[{}] Other", other.0)), "{text}");
}

/// The three stages of docs/verification/knowledge-booking-e2e/REPORT.md
/// (verify-knowledge-booking-e2e.mjs): key, kind, repo, title and spec.
const REPORT_STAGES: &[(&str, StageKind, &str, &str)] = &[
    (
        "karma",
        StageKind::Implementor,
        "acme-booking",
        "Fix the acme-booking Karma specs that fail to load\nThe admin-capabilities Karma specs fail to load: src/test.ts loads every *.spec.ts through require.context, and the new booking-manager specs import a module that is missing in the test build. Fix src/test.ts and the failing specs in acme-booking, then run the Karma specs headless and report the spec counts.",
    ),
    (
        "calendar",
        StageKind::Verify,
        "acme-booking",
        "Browser-check the admin calendar with screenshots\nOpen the admin calendar in a browser against the local stack as an admin, check the week view, the day view and the booking drawer, and take screenshots of each at desktop and phone widths for the report.",
    ),
    (
        "prisma",
        StageKind::Implementor,
        "acme-web",
        "Prisma migration for booking holds\nAdd a Prisma migration in acme-web that creates the booking_holds table (prisma/schema.prisma), regenerate the Prisma client, and run the acme-web tests.",
    ),
];

/// The block of a `REPORT_STAGES` stage on the booking fixture: the
/// booking workspace (repos acme-booking and acme-web), the stage in its repo.
fn report_block(key: &str) -> Rendered {
    let (entries, now) = booking();
    let (_, kind, repo, stage) = REPORT_STAGES
        .iter()
        .find(|(name, ..)| *name == key)
        .unwrap();
    let mut stage = focus(*kind, stage);
    stage.workspace_repos = vec!["acme-booking".into(), "acme-web".into()];
    let repos = [repo.to_string()];
    render_parts(
        &entries,
        Audience::Worker,
        "booking",
        "",
        Some(&repos[..]),
        &stage,
        KNOWLEDGE_WORKER_CAP,
        now,
    )
}

fn full_ids(rendered: &Rendered) -> Vec<&str> {
    rendered
        .entries
        .iter()
        .filter(|row| row.full)
        .map(|row| row.id.0.as_str())
        .collect()
}

#[test]
fn knowledge_rank_words_fold_simple_plurals() {
    let folded = |text: &str| -> Vec<String> { words(text).into_iter().collect() };
    assert_eq!(
        folded("tests specs screenshots entries"),
        ["entry", "screenshot", "spec", "test"]
    );
    // Under 4 letters, -ss, -us and -is stay; a singular is unchanged.
    assert_eq!(
        folded("gas class status analysis test"),
        ["analysis", "class", "gas", "status", "test"]
    );
    // A stopword's plural is a stopword too ("uses" was one already).
    assert!(folded("uses thens").is_empty());
}

#[test]
fn knowledge_rank_booking_prisma_stage_gets_the_acme_web_test_and_crlf_entries() {
    let block = report_block("prisma");
    let full = full_ids(&block);
    // "run the acme-web tests" is the acme-web test entry, not the acme-booking
    // Karma one: tests = test, and its title names the stage's repo.
    assert!(full.contains(&"kn-77795"), "{full:?}");
    assert!(!full.contains(&"kn-74498"), "{full:?}");
    assert!(position(&block, "kn-77795") < position(&block, "kn-74498"));
    let acme_web_test = &block.entries[position(&block, "kn-77795")];
    assert_eq!(acme_web_test.reason, "title names repo acme-web");
    // The CRLF warning (no repos, "acme-web" in its title) reaches the acme-web
    // stage in full.
    assert_eq!(tier_of(&block, "kn-77908"), (KnowledgeTier::Linked, true));
    assert_eq!(
        tier_of(&block, "kn-77197"),
        (KnowledgeTier::Linked, true),
        "stale Prisma client"
    );
    assert_eq!(block.full + block.unlisted, 39);
}

#[test]
fn knowledge_rank_title_repos_link_only_for_a_stage_that_names_the_repo() {
    // The Karma stage names acme-booking: its acme-booking entries are
    // linked, the acme-web CRLF warning is not (other repo).
    let karma = report_block("karma");
    assert_eq!(tier_of(&karma, "kn-74498"), (KnowledgeTier::Linked, true));
    assert_eq!(position(&karma, "kn-74498"), 0);
    assert_ne!(tier_of(&karma, "kn-77908").0, KnowledgeTier::Linked);
    // The calendar verify stage (acme-booking) names no repo: the Karma
    // entries are not linked and its similar entries keep their place.
    let calendar = report_block("calendar");
    assert_ne!(tier_of(&calendar, "kn-74498").0, KnowledgeTier::Linked);
    assert_ne!(tier_of(&calendar, "kn-77908").0, KnowledgeTier::Linked);
    let full = full_ids(&calendar);
    for id in ["kn-77847", "kn-77765", "kn-77805", "kn-77722"] {
        assert!(full.contains(&id), "{id} in {full:?}");
        assert_eq!(tier_of(&calendar, id).0, KnowledgeTier::Similar, "{id}");
    }
    // Without workspace repos (single-repo workspace) nothing is linked
    // by a title.
    let (entries, now) = booking();
    let single = render_parts(
        &entries,
        Audience::Worker,
        "booking",
        "",
        None,
        &focus(StageKind::Implementor, REPORT_STAGES[2].3),
        KNOWLEDGE_WORKER_CAP,
        now,
    );
    assert!(single
        .entries
        .iter()
        .all(|row| row.tier != KnowledgeTier::Linked));
}

#[test]
fn knowledge_rank_preview_rows_say_why() {
    let calendar = report_block("calendar");
    let row = &calendar.entries[position(&calendar, "kn-77617")];
    assert_eq!(row.tier, KnowledgeTier::Similar);
    assert!(row.score >= 0.10, "{row:?}");
    assert_eq!(row.words.len(), 3, "{row:?}");
    assert_eq!(
        row.reason,
        format!("score {:.2}: {}", row.score, row.words.join(", "))
    );
    // kn-77617 matched through "view" in the report; with plural folding it
    // shares view, phone and desktop with the stage, so a two-word minimum
    // for the similar tier would not remove it (measured, not adopted).
    assert!(row.words.iter().any(|word| word == "view"));
    assert!(row.words.iter().any(|word| word == "phone"));
    let prisma = report_block("prisma");
    assert_eq!(
        prisma.entries[position(&prisma, "kn-77908")].reason,
        "title names repo acme-web"
    );
}
