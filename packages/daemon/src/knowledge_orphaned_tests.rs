//! A closed plan's knowledge reaches the Coordinator (`knowledge_orphaned`,
//! docs/coordinator-like-orchestrator.md part 4): archiving a plan with
//! scoped or pending-landing entries sends one digest, archiving one
//! without sends nothing, plans archived within the wait share one digest,
//! a landed plan sends nothing, and the daily summary lists done plans not
//! landed after a day that hold such entries. Same temp-repo fixture as
//! `knowledge_sync_tests`.

use crate::knowledge_orphaned::{DONE_UNLANDED_MS, KNOWLEDGE_ORPHANED, ORPHANED_DIGEST_WAIT_MS};
use crate::knowledge_sync_tests::{command, Fixture};
use crate::*;

impl Fixture {
    /// An entry scoped to `plan`, proposed by its worker and accepted.
    fn orphan_entry(&mut self, plan: usize, title: &str) -> String {
        let run_id = self.run_id(plan);
        let proposed = self
            .daemon
            .propose_knowledge(Command::KnowledgePropose {
                run_id: run_id.clone(),
                agent_id: Some(self.plans[plan].agent.clone()),
                attempt_id: None,
                target: None,
                retire: false,
                section: KnowledgeSection::Other,
                title: title.into(),
                body: format!("{title}: only on this plan"),
                paths: vec![],
                repos: vec![],
                risky: None,
                test_commands: None,
                reason: "found it out; checked it".into(),
                anchors: KnowledgeAnchors::default(),
                scope: Some(Some(KnowledgeScope {
                    run_id,
                    on_land: KnowledgeOnLand::Review,
                })),
            })
            .unwrap();
        self.daemon
            .execute(Command::KnowledgeResolve {
                proposal_id: proposed.proposal_id,
                accept: true,
                by: None,
                edit: None,
                note: None,
            })
            .unwrap();
        self.daemon
            .snapshot()
            .unwrap()
            .knowledge
            .pop()
            .unwrap()
            .id
            .0
    }

    fn archive_plan(&mut self, plan: usize) {
        self.daemon
            .execute(Command::RunSetArchived {
                run_id: self.run_id(plan),
                archived: true,
            })
            .unwrap();
    }

    /// Every stage of `plan` done, its attempt finished at `finished_at`.
    fn done_at(&mut self, plan: usize, finished_at: u64) {
        let stage = StageId(format!(
            "stage-{}",
            self.plans[plan].attempt_id.trim_start_matches("attempt-")
        ));
        for event in [
            Event::StageUpdated {
                run_id: self.run_id(plan),
                stage_id: stage,
                status: StageStatus::Done,
                progress: 1.0,
                done_items: 1,
                total_items: 1,
            },
            Event::AttemptFinished {
                attempt_id: self.plans[plan].attempt_id.clone(),
                status: AttemptStatus::Succeeded,
                finished_at: finished_at.to_string(),
                exit_reason: None,
            },
        ] {
            self.daemon.journal.append(&event).unwrap();
        }
    }

    fn orphaned(&self) -> Vec<OrchestrationMessage> {
        self.daemon
            .journal
            .messages()
            .unwrap()
            .into_iter()
            .filter(|message| message.message_type == KNOWLEDGE_ORPHANED)
            .collect()
    }

    /// The duty pump once the digest's wait has passed.
    fn pump_after_wait(&mut self) {
        let later = self.daemon.now() + ORPHANED_DIGEST_WAIT_MS + 1_000;
        self.daemon.pump_orphaned_knowledge(later).unwrap();
    }
}

/// Archiving an unlanded plan with a scoped and a pending-landing entry
/// sends the Coordinator one `knowledge_orphaned` message after the wait:
/// each entry's ID, section and title, the plan's state and both commands.
/// Archiving a plan without such entries sends nothing.
#[test]
fn archiving_a_plan_with_scoped_knowledge_tells_the_coordinator() {
    let mut f = Fixture::new("orphaned");
    let a = f.plan("a", None);
    let plain = f.plan("plain", None);
    let now = f.daemon.now();
    // The first pump after open looks for marks that waited a restart.
    f.daemon.pump_orphaned_knowledge(now).unwrap();
    let scoped = f.orphan_entry(a, "Mock the endpoint");
    f.commit(a, "src/feature.js", "feature()\n");
    let pending = f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Test,
        "Feature check",
        command("node src/feature.js"),
    );

    f.archive_plan(plain);
    f.pump_after_wait();
    assert!(f.orphaned().is_empty(), "no entries, no message");

    f.archive_plan(a);
    f.daemon.pump_orphaned_knowledge(now + 1_000).unwrap();
    assert!(f.orphaned().is_empty(), "waits for more plans");
    f.pump_after_wait();
    let messages = f.orphaned();
    assert_eq!(messages.len(), 1);
    let message = &messages[0];
    assert_eq!(message.to, COORDINATOR_ROLE);
    assert_eq!(
        message.run_id,
        role_panes::role_run_id(&f.workspace_id, COORDINATOR_ROLE)
    );
    assert!(
        message.subject.contains("closed unlanded"),
        "{}",
        message.subject
    );
    let body = &message.body;
    assert!(
        body.contains(&format!(
            "- [{scoped}] other · Mock the endpoint (scoped to the plan)"
        )),
        "{body}"
    );
    assert!(
        body.contains(&format!(
            "- [{pending}] test · Feature check (pending its landing)"
        )),
        "{body}"
    );
    assert!(
        body.contains("was archived before it landed; 0/1 stages done"),
        "{body}"
    );
    assert!(body.contains("sambl workspace knowledge release <kn-id>... --reason"));
    assert!(body.contains("--retire"));
    assert!(body.contains(&format!(
        "sambl workspace knowledge show {scoped} {pending}"
    )));
    // Listed once: later pumps and syncs send nothing new.
    f.daemon.sync_knowledge_origins().unwrap();
    f.pump_after_wait();
    assert_eq!(f.orphaned().len(), 1);
}

/// Plans archived within the wait (integration-test plans by the dozen)
/// make one digest, grouped by plan.
#[test]
fn many_archives_make_one_digest() {
    let mut f = Fixture::new("orphaned-digest");
    let plans: Vec<usize> = ["a", "b", "c"]
        .iter()
        .map(|name| f.plan(name, None))
        .collect();
    let now = f.daemon.now();
    f.daemon.pump_orphaned_knowledge(now).unwrap();
    let entries: Vec<String> = plans
        .iter()
        .map(|plan| f.orphan_entry(*plan, &format!("Fact of plan {plan}")))
        .collect();
    for plan in &plans {
        f.archive_plan(*plan);
        f.daemon.pump_orphaned_knowledge(now + 1_000).unwrap();
    }
    assert!(f.orphaned().is_empty());
    f.pump_after_wait();
    let messages = f.orphaned();
    assert_eq!(messages.len(), 1, "one digest");
    assert!(
        messages[0].subject.starts_with("3 plans closed unlanded"),
        "{}",
        messages[0].subject
    );
    for (plan, entry) in plans.iter().zip(&entries) {
        assert!(
            messages[0]
                .body
                .contains(&format!("({})", f.run_id(*plan).0)),
            "{}",
            messages[0].body
        );
        assert!(messages[0].body.contains(entry.as_str()));
    }
}

/// A landed plan sends nothing: the landing sync settles its entries.
#[test]
fn a_landed_plan_sends_nothing() {
    let mut f = Fixture::new("orphaned-landed");
    let a = f.plan("a", None);
    let scoped = f.orphan_entry(a, "Mock the endpoint");
    f.commit(a, "src/feature.js", "feature()\n");
    f.propose_and_accept(
        a,
        None,
        KnowledgeSection::Test,
        "Feature check",
        command("node src/feature.js"),
    );
    f.done(a, "feature added");
    f.land(a);
    f.archive_plan(a);
    // Archiving drops the landed plan branch; the plan stays landed.
    assert!(f.entry(&scoped).release_asked.is_none());
    f.pump_after_wait();
    let sent = f.orphaned();
    assert!(
        sent.is_empty(),
        "{:?}",
        sent.iter().map(|m| &m.body).collect::<Vec<_>>()
    );
    let now = f.daemon.now() + 2 * DONE_UNLANDED_MS;
    let lines = f
        .daemon
        .orphaned_knowledge_lines(&f.workspace_id, now)
        .unwrap();
    assert!(lines.is_empty(), "{lines:?}");
}

/// The daily summary lists a plan whose stages are all done and that has
/// not landed a day later while it holds plan knowledge (run-107723: done
/// 81/81, never landed), and entries still waiting for a decision; a plan
/// done less than a day ago, or one still open, is not listed.
#[test]
fn the_daily_summary_lists_done_unlanded_plans_with_knowledge() {
    let mut f = Fixture::new("orphaned-daily");
    let done = f.plan("done", None);
    let recent = f.plan("recent", None);
    let open = f.plan("open", None);
    let archived = f.plan("archived", None);
    let held = f.orphan_entry(done, "Done plan fact");
    let fresh = f.orphan_entry(recent, "Recent plan fact");
    let running = f.orphan_entry(open, "Open plan fact");
    let waiting = f.orphan_entry(archived, "Archived plan fact");
    let now = f.daemon.now();
    f.done_at(done, now - DONE_UNLANDED_MS - 3_600_000);
    f.done_at(recent, now - 3_600_000);
    f.archive_plan(archived);

    let lines = f
        .daemon
        .orphaned_knowledge_lines(&f.workspace_id, now)
        .unwrap()
        .join("\n");
    assert!(
        lines.contains(&format!(
            "({}): 1/1 stages done 25 h ago, not landed, not archived.",
            f.run_id(done).0
        )),
        "{lines}"
    );
    assert!(
        lines.contains(&format!(
            "- [{held}] other · Done plan fact (scoped to the plan)"
        )),
        "{lines}"
    );
    assert!(!lines.contains(&fresh), "done under a day ago: {lines}");
    assert!(!lines.contains(&running), "still open: {lines}");
    assert!(
        lines.contains("still waiting for your release decision"),
        "{lines}"
    );
    assert!(lines.contains(&waiting), "{lines}");
    assert!(
        lines.contains("sambl workspace knowledge release <kn-id>... --retire"),
        "{lines}"
    );

    // Nothing held: no lines.
    let mut empty = Fixture::new("orphaned-daily-empty");
    let plan = empty.plan("plan", None);
    empty.done_at(plan, now - 2 * DONE_UNLANDED_MS);
    assert!(empty
        .daemon
        .orphaned_knowledge_lines(&empty.workspace_id, now)
        .unwrap()
        .is_empty());
}
