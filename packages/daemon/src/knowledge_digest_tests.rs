//! Knowledge changes reach live agents as one digest, never as a typed turn
//! (`knowledge_digest`). Fake agents from `sambl-test-fakes` only; the tests
//! record every byte the daemon writes into their panes.

use crate::trust_tests::{typed, Fixture, Tee};
use crate::*;

fn profile(name: &str, binary: &str) -> AgentProfile {
    AgentProfile {
        skip_permissions: None,
        permission_mode: None,
        allowed_tools: Vec::new(),
        name: name.into(),
        binary: binary.into(),
        args: Vec::new(),
        profile: String::new(),
        native_session: None,
        claude_account: None,
        claude_fork_from: None,
    }
}

/// A plan in `dir/<root>` (plans with the same root share a workspace).
fn plan(f: &mut Fixture, root: &str) -> RunId {
    let (run, dir) = f.plan(root, "yes");
    let _ = std::fs::remove_file(dir.join("sambl-fake-trust.txt"));
    run
}

/// An orchestrator of `run` in `pane`, its input box up, recorded.
fn orchestrator(f: &mut Fixture, run: &RunId, pane: &str, binary: &str) -> (AgentId, Tee) {
    f.daemon
        .execute(Command::AgentSpawn {
            run_id: run.clone(),
            pane_id: PaneId(pane.into()),
            profile: profile("orchestrator", binary),
        })
        .unwrap();
    let (agent, tee) = f.tee(pane);
    f.pump_until("the input box", |f| f.daemon.input_hold(&agent).is_none());
    (agent, tee)
}

fn propose(f: &mut Fixture, run: &RunId, title: &str) -> KnowledgeProposalId {
    f.daemon
        .propose_knowledge(Command::KnowledgePropose {
            run_id: run.clone(),
            agent_id: None,
            attempt_id: None,
            target: None,
            retire: false,
            section: KnowledgeSection::Other,
            title: title.into(),
            body: format!("{title}: how it works"),
            paths: vec![],
            repos: vec![],
            risky: None,
            test_commands: None,
            reason: "found out; ran it".into(),
            anchors: Default::default(),
            scope: None,
        })
        .unwrap()
        .proposal_id
}

fn accept(f: &mut Fixture, proposal: KnowledgeProposalId) {
    f.daemon
        .execute(Command::KnowledgeResolve {
            proposal_id: proposal,
            accept: true,
            by: None,
            edit: None,
            note: None,
        })
        .unwrap();
}

/// What the Claude Code prompt hook gets for `agent` (`AgentDigest`).
fn hook_digest(f: &mut Fixture, run: &RunId, agent: &AgentId) -> Option<String> {
    let response = f.daemon.handle_rpc(RpcRequest {
        jsonrpc: "2.0".into(),
        id: 1,
        method: "cmd".into(),
        params: Command::AgentDigest {
            run_id: run.clone(),
            agent_id: agent.clone(),
        },
        trace_id: None,
        request_id: None,
    });
    assert!(response.error.is_none(), "{:?}", response.error);
    response.result.unwrap()["digest"]
        .as_str()
        .map(str::to_string)
}

fn keys(tee: &Tee) -> String {
    String::from_utf8_lossy(&typed(tee)).into_owned()
}

#[test]
fn accepting_twenty_proposals_types_nothing_and_leaves_one_digest_per_orchestrator() {
    let mut f = Fixture::new("digest-twenty");
    let first = plan(&mut f, "repo");
    let second = plan(&mut f, "repo");
    // Proposed before the orchestrators start: their review messages are
    // not what this test watches.
    let proposals: Vec<KnowledgeProposalId> = (1..=20)
        .map(|n| propose(&mut f, &first, &format!("Recipe {n}")))
        .collect();
    let (claude, claude_keys) = orchestrator(&mut f, &first, "pane-claude", "claude");
    let (omp, omp_keys) = orchestrator(&mut f, &second, "pane-omp", "omp");
    f.pump_for(1_000);
    assert_eq!(keys(&claude_keys), "");
    assert_eq!(keys(&omp_keys), "");

    for proposal in proposals {
        accept(&mut f, proposal);
    }
    f.pump_for(3_000);
    assert_eq!(keys(&claude_keys), "", "nothing typed into Claude Code");
    assert_eq!(keys(&omp_keys), "", "nothing typed into omp");
    assert!(f.daemon.sleep.outbox.is_empty());

    // One digest each, naming every entry once.
    for agent in [&claude, &omp] {
        let line = f.daemon.knowledge_digests.line(agent).unwrap();
        assert!(
            line.starts_with("[Sambl knowledge] 20 workspace knowledge entries changed: "),
            "{line}"
        );
        assert!(line.contains(" and 12 more."), "{line}");
        assert_eq!(line.matches("Recipe 1,").count(), 1, "{line}");
        assert!(line.ends_with("no reply needed."), "{line}");
    }

    // Claude Code's prompt hook takes it once.
    let digest = hook_digest(&mut f, &first, &claude).unwrap();
    assert!(
        digest.contains("20 workspace knowledge entries"),
        "{digest}"
    );
    assert_eq!(hook_digest(&mut f, &first, &claude), None);
    // Another plan's agent id gets nothing of it.
    assert_eq!(hook_digest(&mut f, &first, &omp), None);

    // omp gets it in front of the next text typed for another reason, once.
    for body in ["first note", "second note"] {
        f.daemon
            .execute(Command::MessageSend {
                run_id: second.clone(),
                from: "tester".into(),
                to: omp.0.clone(),
                message_type: "note".into(),
                subject: body.into(),
                body: body.into(),
                stage_id: None,
                attempt_id: None,
                urgent: false,
                forward_of: None,
            })
            .unwrap();
        f.pump_until("the note typed", |_| keys(&omp_keys).contains(body));
    }
    let typed = keys(&omp_keys);
    assert_eq!(typed.matches("[Sambl knowledge]").count(), 1, "{typed:?}");
    assert!(
        typed.starts_with("[Sambl knowledge] 20 workspace knowledge entries changed: "),
        "{typed:?}"
    );
    let digest_end = typed
        .find("no reply needed. [Sambl message")
        .expect("one line");
    assert!(digest_end < typed.find("first note").unwrap(), "{typed:?}");
    assert_eq!(f.daemon.knowledge_digests.line(&omp), None);
    assert_eq!(keys(&claude_keys), "");
}

#[test]
fn plan_scoped_entries_reach_only_their_family() {
    let mut f = Fixture::new("digest-scope");
    let first = plan(&mut f, "repo");
    let second = plan(&mut f, "repo");
    let (one, one_keys) = orchestrator(&mut f, &first, "pane-one", "claude");
    let (two, two_keys) = orchestrator(&mut f, &second, "pane-two", "claude");
    let root = f.daemon.snapshot().unwrap().runs[0].root.clone();
    let write = |f: &mut Fixture, title: &str, scope: Option<RunId>| {
        f.daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: workspace_key(&root, &first),
                entry_id: None,
                section: KnowledgeSection::Run,
                title: title.into(),
                body: "node dev.cjs".into(),
                paths: vec![],
                repos: vec![],
                risky: None,
                test_commands: None,
                retire: false,
                by: None,
                anchors: Default::default(),
                scope: scope.map(|run_id| {
                    Some(KnowledgeScope {
                        run_id,
                        on_land: KnowledgeOnLand::Retire,
                    })
                }),
            })
            .unwrap();
    };
    write(&mut f, "Only the first plan", Some(first.clone()));
    write(&mut f, "Everyone", None);
    f.pump_for(2_000);
    let line = f.daemon.knowledge_digests.line(&one).unwrap();
    assert!(line.contains("2 workspace knowledge entries"), "{line}");
    assert!(line.contains("Only the first plan"), "{line}");
    let line = f.daemon.knowledge_digests.line(&two).unwrap();
    assert!(
        line.contains("1 workspace knowledge entry changed"),
        "{line}"
    );
    assert!(!line.contains("Only the first plan"), "{line}");
    assert!(line.contains("Everyone"), "{line}");
    assert_eq!(keys(&one_keys), "");
    assert_eq!(keys(&two_keys), "");
    // Taken once by the prompt hook.
    assert!(hook_digest(&mut f, &second, &two).is_some());
    assert_eq!(hook_digest(&mut f, &second, &two), None);
}
