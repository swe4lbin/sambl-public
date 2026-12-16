//! Schema 5: pane-event compaction, the WAL limit and checkpoint, the
//! read-only reader, point lookups, and the recent snapshot's targeted reads.
use super::*;
use sambl_wire::*;

fn run(id: &str, root: &str) -> Run {
    Run {
        id: RunId(id.into()),
        title: id.into(),
        status: RunStatus::Running,
        pipeline: Pipeline::default(),
        root: root.into(),
        archived: false,
        settings: PlanSettings::default(),
        paused: false,
        paused_at: None,
        paused_by: None,
        base_branches: Vec::new(),
        branches: Vec::new(),
        workspace_repos: None,
        parent: None,
        waits: Vec::new(),
        notes: String::new(),
        slider_suggestions: Vec::new(),
        forked_from: None,
        ownership: Default::default(),
        kind: RunKind::Plan,
        session: None,
        last_user_contact: None,
        contact_recorded: false,
        kept: false,
    }
}

fn stage(id: &str) -> Stage {
    Stage {
        id: StageId(id.into()),
        kind: StageKind::Implementor,
        title: id.into(),
        spec: String::new(),
        status: StageStatus::Queued,
        progress: 0.0,
        done_items: 0,
        total_items: 0,
        owner: None,
        gate: false,
        proposed_by: ProposedBy::Human,
        accepted: true,
        auto_accepted: false,
        parallel_group: None,
        repos: Vec::new(),
        test_level: None,
        test_level_reason: String::new(),
        test_level_set_by: None,
        risk_accepted: None,
        auto_added: false,
        runs_on: None,
        cloud_primary: None,
        local_reason: None,
    }
}

fn attempt(id: &str, run: &str, stage: &str, status: AttemptStatus) -> StageAttempt {
    StageAttempt {
        briefed_knowledge: Vec::new(),
        start_commits: Vec::new(),
        cloud: None,
        handover: None,
        brief_sections: None,
        id: id.into(),
        run_id: RunId(run.into()),
        stage_id: StageId(stage.into()),
        number: 1,
        status,
        agent_id: None,
        started_at: Some("1".into()),
        finished_at: None,
        heartbeat_at: None,
        stalled_since: None,
        exit_reason: None,
        worktree: None,
        setup: Vec::new(),
        test_level: None,
    }
}

fn message(id: &str, run: &str, kind: &str, attempt: Option<&str>) -> OrchestrationMessage {
    OrchestrationMessage {
        id: id.into(),
        run_id: RunId(run.into()),
        from: "agent-w".into(),
        to: "orchestrator".into(),
        message_type: kind.into(),
        subject: id.into(),
        body: id.into(),
        stage_id: None,
        attempt_id: attempt.map(Into::into),
        created_at: "1".into(),
        attention_id: None,
        queued_for: None,
        delivered_at: None,
        undeliverable: None,
        route: None,
    }
}

fn check(id: &str, run: &str, status: CheckState) -> Check {
    Check {
        id: id.into(),
        run_id: RunId(run.into()),
        purpose: CheckPurpose::FinalVerification,
        stage_id: None,
        attempt_id: None,
        level: None,
        mode: None,
        commands: Vec::new(),
        skipped: Vec::new(),
        commit: None,
        repo_commits: Vec::new(),
        trees: Vec::new(),
        full_requested: false,
        timeout_secs: 60,
        memory_limit: 0,
        log_path: String::new(),
        started_at: "1".into(),
        started_by: "daemon".into(),
        waiting_for: None,
        no_slot: None,
        host_wait: None,
        status,
        finished_at: None,
        duration_ms: None,
        failing_command: None,
        last_lines: None,
        memory_limit_hit: None,
        checkout_changes: None,
        not_reusable: None,
        results: Vec::new(),
        remote: None,
    }
}

fn spawned(agent: &str, pane: &str, cols: u16) -> Event {
    Event::AgentSpawned {
        agent: Agent {
            id: AgentId(agent.into()),
            profile: "omp".into(),
            run_id: RunId("r1".into()),
            pane_id: PaneId(pane.into()),
        },
        pane: Pane {
            id: PaneId(pane.into()),
            run_id: RunId("r1".into()),
            title: "worker".into(),
            restart: Some(PaneRestart {
                cwd: "C:/work".into(),
                profile: AgentProfile {
                    name: "omp".into(),
                    binary: "omp".into(),
                    args: Vec::new(),
                    profile: String::new(),
                    native_session: None,
                    skip_permissions: None,
                    permission_mode: None,
                    allowed_tools: Vec::new(),
                    claude_account: None,
                    claude_fork_from: None,
                },
                cols,
                rows: 24,
            }),
            sleeping: None,
            trust_accepted: None,
            usage_limit: None,
            account_move: None,
        },
    }
}

fn resized(pane: &str, cols: u16) -> Event {
    Event::PaneResized {
        pane_id: PaneId(pane.into()),
        cols,
        rows: 24,
    }
}

fn slept(pane: &str, screen: &str) -> Event {
    Event::PaneSlept {
        pane_id: PaneId(pane.into()),
        sleep: PaneSleep {
            reason: SleepReason::Idle,
            at: "5".into(),
            screen: screen.into(),
            cannot_resume: None,
        },
    }
}

fn woken(pane: &str) -> Event {
    Event::PaneWoken {
        pane_id: PaneId(pane.into()),
        fresh: false,
        at: "6".into(),
    }
}

fn panes_json(j: &Journal) -> serde_json::Value {
    serde_json::to_value(j.panes().unwrap()).unwrap()
}

/// A pane history with resize spam, sleeps and wakes, a pane closed and
/// spawned again, and one replaced for good.
fn pane_history(j: &mut Journal) {
    j.append(&spawned("a1", "p1", 80)).unwrap();
    for cols in [81, 82, 83, 83, 84] {
        j.append(&resized("p1", cols)).unwrap();
    }
    j.append(&slept("p1", "first")).unwrap();
    j.append(&woken("p1")).unwrap();
    j.append(&slept("p1", "second")).unwrap();
    // p2: closed, then spawned again (the new spawn writes the whole row).
    j.append(&spawned("a2", "p2", 90)).unwrap();
    j.append(&resized("p2", 91)).unwrap();
    j.append(&slept("p2", "old")).unwrap();
    j.append(&Event::PaneClosed {
        pane_id: PaneId("p2".into()),
    })
    .unwrap();
    j.append(&spawned("a3", "p2", 100)).unwrap();
    j.append(&resized("p2", 101)).unwrap();
    // p3: gone for good, replaced by p1 (a replacement closes it too).
    j.append(&spawned("a4", "p3", 70)).unwrap();
    j.append(&resized("p3", 71)).unwrap();
    j.append(&slept("p3", "gone")).unwrap();
    j.append(&Event::PaneReplaced {
        pane_id: PaneId("p3".into()),
        by: PaneId("p1".into()),
        at: "7".into(),
    })
    .unwrap();
}

#[test]
fn compaction_drops_superseded_pane_events_and_keeps_the_projection() {
    let mut j = Journal::open_in_memory().unwrap();
    pane_history(&mut j);
    let before = panes_json(&j);
    let latest = j.latest_seq().unwrap();
    // p1: 4 of 5 resizes and the first sleep; p2: its resize and sleep from
    // before the close; p3: everything but the close and the spawn.
    assert_eq!(j.compact_progress().unwrap(), 4 + 1 + 2 + 2);
    assert_eq!(j.count_events("pane-resized").unwrap(), 2);
    assert_eq!(j.count_events("pane-slept").unwrap(), 1);
    assert_eq!(j.count_events("pane-woken").unwrap(), 1);
    assert_eq!(
        j.latest_seq().unwrap(),
        latest,
        "cursors keep their meaning"
    );
    j.rebuild_projections().unwrap();
    assert_eq!(panes_json(&j), before);
    let p1 = j.pane(&PaneId("p1".into())).unwrap().unwrap();
    assert_eq!(p1.restart.unwrap().cols, 84);
    assert_eq!(p1.sleeping.unwrap().screen, "second");
    let p2 = j.pane(&PaneId("p2".into())).unwrap().unwrap();
    assert_eq!(p2.restart.unwrap().cols, 101);
    assert!(p2.sleeping.is_none());
    assert!(j.pane(&PaneId("p3".into())).unwrap().is_none());
    assert_eq!(j.compact_progress().unwrap(), 0, "nothing left to drop");
}

#[test]
fn opening_a_schema_4_journal_compacts_pane_events_and_truncates_the_wal() {
    let dir = sambl_natives::scratch::TempGuard::unique("journal-v4");
    let path = dir.join("old.db");
    let wal = dir.join("old.db-wal");
    let before = {
        let mut j = Journal::open(&path).unwrap();
        pane_history(&mut j);
        // Resize spam big enough to matter, as a schema-4 daemon wrote it.
        for i in 0..2000u16 {
            j.append(&resized("p1", 100 + i % 2)).unwrap();
        }
        j.append(&resized("p1", 84)).unwrap();
        j.conn
            .execute(
                "UPDATE journal_meta SET value = '4' WHERE key = 'schema_version'",
                [],
            )
            .unwrap();
        panes_json(&j)
    };
    let latest = {
        let j = Journal::open(&path).unwrap();
        assert_eq!(j.schema_version().unwrap(), SCHEMA_VERSION);
        assert_eq!(j.count_events("pane-resized").unwrap(), 2);
        assert_eq!(panes_json(&j), before);
        // The VACUUM went through the WAL; the checkpoint emptied it.
        let wal_bytes = std::fs::metadata(&wal).map(|m| m.len()).unwrap_or(0);
        assert!(wal_bytes <= WAL_SIZE_LIMIT, "WAL left at {wal_bytes} bytes");
        j.latest_seq().unwrap()
    };
    let mut j = Journal::open(&path).unwrap();
    assert_eq!(j.latest_seq().unwrap(), latest);
    j.rebuild_projections().unwrap();
    assert_eq!(panes_json(&j), before);
    drop(j);
}

#[test]
fn checkpoint_empties_the_wal_and_the_size_limit_is_set() {
    let dir = sambl_natives::scratch::TempGuard::unique("journal-wal");
    let path = dir.join("j.db");
    let mut j = Journal::open(&path).unwrap();
    let limit: i64 = j
        .conn
        .query_row("PRAGMA journal_size_limit", [], |row| row.get(0))
        .unwrap();
    assert_eq!(limit as u64, WAL_SIZE_LIMIT);
    j.append(&Event::RunCreated { run: run("r1", "") }).unwrap();
    for i in 0..300 {
        j.append(&message_event(i)).unwrap();
    }
    let wal = dir.join("j.db-wal");
    assert!(std::fs::metadata(&wal).unwrap().len() > 0);
    assert!(j.checkpoint().unwrap(), "no reader holds the WAL");
    assert_eq!(std::fs::metadata(&wal).unwrap().len(), 0);
    // Nothing was lost on the way into the database file.
    assert_eq!(j.messages().unwrap().len(), 300);
    assert!(Journal::open_in_memory().unwrap().checkpoint().unwrap());
    drop(j);
}

fn message_event(i: usize) -> Event {
    Event::MessageCreated {
        message: message(&format!("m{i}"), "r1", "note", None),
    }
}

#[test]
fn a_reader_sees_every_committed_append_and_cannot_write() {
    let dir = sambl_natives::scratch::TempGuard::unique("journal-reader");
    let path = dir.join("j.db");
    let mut j = Journal::open(&path).unwrap();
    assert!(Journal::open_in_memory()
        .unwrap()
        .reader()
        .unwrap()
        .is_none());
    let reader = j.reader().unwrap().expect("a file journal has a reader");
    j.append(&Event::RunCreated { run: run("r1", "") }).unwrap();
    j.append(&message_event(1)).unwrap();
    let events = reader.read_after(0, 100).unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(reader.latest_seq().unwrap(), j.latest_seq().unwrap());
    assert!(reader.conn.execute("DELETE FROM events", []).is_err());
    drop(reader);
    drop(j);
}

#[test]
fn point_lookups_find_one_pane_agent_and_the_active_attempts() {
    let mut j = Journal::open_in_memory().unwrap();
    j.append(&Event::RunCreated { run: run("r1", "") }).unwrap();
    j.append(&spawned("a1", "p1", 80)).unwrap();
    j.append(&spawned("a2", "p2", 80)).unwrap();
    j.append(&spawned("a3", "p1", 80)).unwrap();
    assert_eq!(j.pane(&PaneId("p2".into())).unwrap().unwrap().id.0, "p2");
    assert!(j.pane(&PaneId("nope".into())).unwrap().is_none());
    assert_eq!(
        j.agent(&AgentId("a2".into())).unwrap().unwrap().pane_id.0,
        "p2"
    );
    assert!(j.agent(&AgentId("nope".into())).unwrap().is_none());
    let in_p1: Vec<String> = j
        .agents_in_pane(&PaneId("p1".into()))
        .unwrap()
        .into_iter()
        .map(|agent| agent.id.0)
        .collect();
    assert_eq!(in_p1, ["a1", "a3"]);
    for (id, status) in [
        ("t1", AttemptStatus::Succeeded),
        ("t2", AttemptStatus::Running),
        ("t3", AttemptStatus::Created),
        ("t4", AttemptStatus::Failed),
    ] {
        j.append(&Event::AttemptCreated {
            attempt: attempt(id, "r1", "s1", status),
        })
        .unwrap();
    }
    let active: Vec<String> = j
        .active_attempts()
        .unwrap()
        .into_iter()
        .map(|attempt| attempt.id)
        .collect();
    assert_eq!(active, ["t2", "t3"]);
}

#[test]
fn recent_snapshot_matches_the_filtered_full_snapshot() {
    let mut j = Journal::open_in_memory().unwrap();
    // r1 live, r2 archived, r3 in an archived workspace.
    for (id, root) in [("r1", "C:/a"), ("r2", "C:/b"), ("r3", "C:/c")] {
        j.append(&Event::RunCreated { run: run(id, root) }).unwrap();
        for n in 0..2 {
            j.append(&Event::StageAdded {
                run_id: RunId(id.into()),
                stage: stage(&format!("{id}-s{n}")),
                after: None,
            })
            .unwrap();
        }
        for (n, status) in [AttemptStatus::Succeeded, AttemptStatus::Running]
            .into_iter()
            .enumerate()
        {
            j.append(&Event::AttemptCreated {
                attempt: attempt(&format!("{id}-t{n}"), id, &format!("{id}-s{n}"), status),
            })
            .unwrap();
        }
        // The live attempt's question comes first, so it is old by the end.
        j.append(&Event::MessageCreated {
            message: message(
                &format!("{id}-q"),
                id,
                "question",
                Some(&format!("{id}-t1")),
            ),
        })
        .unwrap();
        j.append(&Event::MessageCreated {
            message: message(
                &format!("{id}-old-q"),
                id,
                "question",
                Some(&format!("{id}-t0")),
            ),
        })
        .unwrap();
        j.append(&Event::MessageCreated {
            message: message(&format!("{id}-queued"), id, "note", None),
        })
        .unwrap();
        j.append(&Event::MessageQueued {
            message_id: format!("{id}-queued"),
            pane_id: PaneId("p1".into()),
        })
        .unwrap();
        // Agent replies, older than the notes, count against a cap of their own.
        for n in 0..7 {
            j.append(&Event::MessageCreated {
                message: message(&format!("{id}-r{n}"), id, AGENT_REPLY_MESSAGE, None),
            })
            .unwrap();
        }
        for n in 0..12 {
            j.append(&Event::MessageCreated {
                message: message(&format!("{id}-m{n}"), id, "note", None),
            })
            .unwrap();
        }
        j.append(&Event::CheckStarted {
            check: check(&format!("{id}-c-running"), id, CheckState::Running),
        })
        .unwrap();
        for n in 0..(RECENT_CHECKS_PER_RUN + 3) {
            j.append(&Event::CheckStarted {
                check: check(&format!("{id}-c{n}"), id, CheckState::Pass),
            })
            .unwrap();
        }
        // Dismissed briefs and attention items, open slider suggestions.
        // Dismissed just now: a recent snapshot drops closed briefs a week
        // old (`Snapshot::slim_recent`).
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            .to_string();
        let dismissed = |brief_id: String| Event::BriefDismissed {
            brief_id,
            by: BriefResponder::Device,
            by_id: Some("device-1".into()),
            at: now.clone(),
        };
        for n in 0..2 {
            j.append(&Event::BriefCreated {
                brief: Box::new(Brief {
                    id: format!("{id}-b{n}"),
                    run_id: Some(RunId(id.into())),
                    from: "agent-1".into(),
                    title: "Cache?".into(),
                    created_at: "1000".into(),
                    updated_at: "1000".into(),
                    ..Default::default()
                }),
            })
            .unwrap();
        }
        j.append(&dismissed(format!("{id}-b0"))).unwrap();
        j.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: format!("{id}-item"),
                label: "Choose a base".into(),
                run_id: Some(RunId(id.into())),
                ..Default::default()
            },
        })
        .unwrap();
        j.append(&dismissed(format!("{id}-item"))).unwrap();
        j.append(&Event::RunSliderSuggested {
            run_id: RunId(id.into()),
            suggestion: SliderSuggestion {
                slider: PlanSlider::Testing,
                to: "careful".into(),
                reason: "a risky path".into(),
                created_at: "1700".into(),
                by: "agent-1".into(),
            },
        })
        .unwrap();
    }
    j.append(&Event::RunArchived {
        run_id: RunId("r2".into()),
        archived: true,
    })
    .unwrap();
    j.append(&Event::WorkspaceArchived {
        workspace_id: workspace_key("C:/c", &RunId("r3".into())),
        archived: true,
    })
    .unwrap();
    for cap in [0, 5, 100] {
        let expected = j.snapshot().unwrap().recent(cap);
        let actual = j.recent_snapshot(cap).unwrap();
        assert_eq!(
            serde_json::to_value(&actual).unwrap(),
            serde_json::to_value(&expected).unwrap(),
            "cap {cap}"
        );
    }
    let recent = j.recent_snapshot(5).unwrap();
    let omitted = recent.omitted.unwrap();
    assert_eq!(omitted.archived_runs.len(), 2);
    assert_eq!(omitted.messages.len(), 1);
    assert!(
        recent.messages.iter().any(|m| m.id == "r1-q"),
        "pinned question kept"
    );
    assert!(
        recent.messages.iter().any(|m| m.id == "r2-queued"),
        "queued kept"
    );
    assert!(!recent.messages.iter().any(|m| m.id == "r1-old-q"));
    let of_r1 = |reply: bool| {
        recent
            .messages
            .iter()
            .filter(|m| m.run_id.0 == "r1" && (m.message_type == AGENT_REPLY_MESSAGE) == reply)
            .count()
    };
    // The cap of 5 each, plus the pinned question and queued note.
    assert_eq!((of_r1(false), of_r1(true)), (7, 5));
    let brief = |id: &str| recent.briefs.iter().find(|brief| brief.id == id);
    assert_eq!(brief("r1-b0").unwrap().status, BriefStatus::Dismissed);
    assert!(brief("r1-b1").unwrap().is_open());
    assert!(
        brief("r2-b0").is_none(),
        "an archived plan's dismissed brief"
    );
    assert!(brief("r2-b1").is_some(), "an archived plan's open brief");
    let item = recent.attention.iter().find(|item| item.id == "r1-item");
    assert!(item.unwrap().dismissed.is_some());
    assert_eq!(recent.runs[0].slider_suggestions.len(), 1);
}
