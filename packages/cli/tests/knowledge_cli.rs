//! `sambl workspace knowledge` against a live daemon over HTTP.
use sambl_daemon::{http, Daemon};
use sambl_wire::Command;
use std::io::Write;
use std::net::TcpListener;
use std::path::Path;
use std::process::{Output, Stdio};

struct Env<'a> {
    url: &'a str,
    run: Option<&'a str>,
    agent: Option<&'a str>,
    cwd: &'a Path,
}

fn run(env: &Env, args: &[&str], stdin: Option<&str>) -> Output {
    let mut cmd = sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"));
    cmd.args(args)
        .current_dir(env.cwd)
        .env("SAMBL_DAEMON_URL", env.url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(run) = env.run {
        cmd.env("SAMBL_RUN_ID", run);
    }
    if let Some(agent) = env.agent {
        cmd.env("SAMBL_AGENT_ID", agent);
    }
    let mut child = cmd.spawn().expect("invoke sambl");
    if let Some(text) = stdin {
        child
            .stdin
            .take()
            .unwrap()
            .write_all(text.as_bytes())
            .unwrap();
    }
    drop(child.stdin.take());
    child.wait_with_output().unwrap()
}

fn sambl(env: &Env, args: &[&str]) -> String {
    let out = run(env, args, None);
    assert!(
        out.status.success(),
        "sambl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn refused(env: &Env, args: &[&str]) -> String {
    let out = run(env, args, None);
    assert!(!out.status.success(), "sambl {args:?} should fail");
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn json(env: &Env, args: &[&str]) -> serde_json::Value {
    serde_json::from_str(&sambl(env, args)).expect("json output")
}

/// One test at a time: each serves its daemon in this process, and on
/// Windows a `sambl` spawned by one test can inherit the other's accepted
/// socket; its exit then resets a response still in flight (os error 10054).
/// Also turns on daemon test mode: the in-process daemon launches fakes.
fn serial() -> std::sync::MutexGuard<'static, ()> {
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[test]
fn knowledge_propose_accept_show_edit_and_refusals() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("knowledge-cli");
    let (booking, elsewhere) = (base.join("booking"), base.join("elsewhere"));
    for dir in [&booking, &elsewhere] {
        std::fs::create_dir_all(dir).unwrap();
    }
    std::fs::create_dir_all(booking.join("local-dev")).unwrap();
    std::fs::write(booking.join("local-dev").join("dev.cjs"), "").unwrap();
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "Booking UI".into(),
            root: booking.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    // An agent session of the plan, and the user in another folder.
    let agent = Env {
        url: &url,
        run: Some("run-1"),
        agent: Some("agent-77"),
        cwd: &elsewhere,
    };
    let user = Env {
        url: &url,
        run: None,
        agent: None,
        cwd: &booking,
    };

    // Nothing yet.
    let show = sambl(&user, &["workspace", "knowledge", "show"]);
    assert!(
        show.starts_with("No workspace knowledge for booking."),
        "{show}"
    );

    // The agent proposes (body from stdin); it is pending, not active.
    let out = run(
        &agent,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "run",
            "--title",
            "Start the local stack",
            "--body",
            "-",
            "--path",
            "local-dev/dev.cjs",
            "--reason",
            "Had to find the dev script; started it twice",
        ],
        Some("`docker compose restart db`, then `node local-dev/dev.cjs`\nweb :4200, API :5001\n"),
    );
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    let kp = text
        .split_whitespace()
        .nth(1)
        .unwrap()
        .trim_end_matches(';')
        .to_string();
    assert!(kp.starts_with("kp-"), "{text}");
    let pending = json(
        &user,
        &["workspace", "knowledge", "show", "--pending", "--json"],
    );
    assert_eq!(pending.as_array().unwrap().len(), 1);
    assert_eq!(pending[0]["author"]["role"], "agent");
    assert_eq!(pending[0]["author"]["agent_id"], "agent-77");
    assert_eq!(pending[0]["paths"][0], "local-dev/dev.cjs");
    let text = sambl(&user, &["workspace", "knowledge", "show", "--pending"]);
    assert!(text.contains(&format!("- [{kp}] new entry (run): \"Start the local stack\" by agent agent-77 from plan \"Booking UI\" (run-1)")), "{text}");
    assert!(
        text.contains("    reason: Had to find the dev script"),
        "{text}"
    );
    assert!(json(&user, &["workspace", "knowledge", "show", "--json"])
        .as_array()
        .unwrap()
        .is_empty());
    let info = json(&user, &["workspace", "show", "--json"]);
    assert_eq!(
        info["knowledge"],
        serde_json::json!({"active": 0, "pending": 1})
    );

    // Refusals: secrets, agents accepting or writing directly.
    let message = refused(
        &agent,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "setup",
            "--title",
            "DB",
            "--body",
            "DB_PASSWORD=hunter22",
            "--reason",
            "found it",
        ],
    );
    assert!(
        message.contains("contains a secret (password)"),
        "{message}"
    );
    assert!(refused(&agent, &["workspace", "knowledge", "accept", &kp])
        .contains("only the user, the plan's orchestrator"));
    assert!(refused(
        &agent,
        &[
            "workspace",
            "knowledge",
            "add",
            "--section",
            "run",
            "--title",
            "x",
            "--body",
            "y"
        ],
    )
    .contains("agents propose"));
    assert!(refused(
        &user,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "nope",
            "--title",
            "t",
            "--body",
            "b",
            "--reason",
            "r"
        ]
    )
    .contains("unknown section 'nope'"));

    // The user accepts it, fixing the title.
    let out = sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "accept",
            &kp,
            "--title",
            "Start the stack",
        ],
    );
    assert_eq!(out.trim(), format!("{kp} accepted"));
    let entries = json(&user, &["workspace", "knowledge", "show", "--json"]);
    let kn = entries[0]["id"].as_str().unwrap().to_string();
    assert_eq!(entries[0]["title"], "Start the stack");
    assert_eq!(entries[0]["accepted_by"]["role"], "user");
    let text = sambl(&user, &["workspace", "knowledge", "show"]);
    assert!(
        text.starts_with("Workspace knowledge for booking (1 entry):\n## run\n"),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "- [{kn}] Start the stack\n    `docker compose restart db`"
        )),
        "{text}"
    );
    assert!(text.contains("(verified "), "{text}");

    // The user edits, the agent flags it stale, the user retires it.
    sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "edit",
            &kn,
            "--body",
            "`node local-dev/dev.cjs`",
        ],
    );
    let entries = json(&user, &["workspace", "knowledge", "show", "--json"]);
    assert_eq!(entries[0]["version"], 2);
    assert_eq!(
        entries[0]["title"], "Start the stack",
        "unspecified fields are kept"
    );
    assert_eq!(entries[0]["paths"][0], "local-dev/dev.cjs");
    sambl(
        &agent,
        &[
            "workspace",
            "knowledge",
            "flag",
            &kn,
            "--reason",
            "dev.cjs moved",
        ],
    );
    let text = sambl(
        &user,
        &["workspace", "knowledge", "show", "--section", "run"],
    );
    assert!(
        text.contains("STALE (flagged by agent agent-77: dev.cjs moved) Start the stack"),
        "{text}"
    );
    sambl(&user, &["workspace", "knowledge", "verify", &kn]);
    assert!(json(&user, &["workspace", "knowledge", "show", "--json"])[0]["stale"].is_null());
    let out = sambl(&user, &["workspace", "knowledge", "retire", &kn]);
    assert_eq!(out.trim(), format!("{kn} retired"));
    assert!(json(&user, &["workspace", "knowledge", "show", "--json"])
        .as_array()
        .unwrap()
        .is_empty());
    let all = json(
        &user,
        &["workspace", "knowledge", "show", "--all", "--json"],
    );
    assert_eq!(all[0]["status"], "retired");

    // A rejected proposal leaves nothing pending.
    let text = sambl(
        &agent,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "test",
            "--title",
            "Guess",
            "--body",
            "maybe npm test",
            "--command",
            "npm test",
            "--reason",
            "not verified",
        ],
    );
    let guess = text
        .split_whitespace()
        .nth(1)
        .unwrap()
        .trim_end_matches(';')
        .to_string();
    sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "reject",
            &guess,
            "--note",
            "not verified",
        ],
    );
    assert!(json(
        &user,
        &["workspace", "knowledge", "show", "--pending", "--json"]
    )
    .as_array()
    .unwrap()
    .is_empty());
}

/// The text of a successful `propose`, and the proposal it names.
fn propose(env: &Env, title: &str) -> (String, String) {
    let text = sambl(
        env,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "other",
            "--title",
            title,
            "--body",
            "checked",
            "--reason",
            "had to discover it; ran it twice",
        ],
    );
    let named = text
        .split_whitespace()
        .nth(1)
        .unwrap()
        .trim_end_matches(';')
        .to_string();
    (text.trim().to_string(), named)
}

#[test]
fn knowledge_propose_names_its_own_proposal_and_outcome() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("knowledge-propose-cli");
    let (booking, elsewhere) = (base.join("booking"), base.join("elsewhere"));
    for dir in [&booking, &elsewhere] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "Booking UI".into(),
            root: booking.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    // An older proposal is already pending, the workspace has 59 entries
    // (no cap), and plan run-1 is at its plan-scoped cap.
    daemon
        .execute(Command::KnowledgePropose {
            run_id: sambl_wire::RunId("run-1".into()),
            agent_id: None,
            attempt_id: None,
            target: None,
            retire: false,
            section: sambl_wire::KnowledgeSection::Other,
            title: "Older".into(),
            body: "checked".into(),
            paths: vec![],
            repos: vec![],
            risky: None,
            reason: "had to discover it".into(),
            test_commands: None,
            anchors: Default::default(),
            scope: None,
        })
        .unwrap();
    let snapshot = daemon.snapshot().unwrap();
    let older = snapshot.knowledge_proposals[0].id.0.clone();
    let workspace_id = snapshot.knowledge_proposals[0].workspace_id.clone();
    for n in 1..60 {
        daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: workspace_id.clone(),
                entry_id: None,
                section: sambl_wire::KnowledgeSection::Other,
                title: format!("Fact {n}"),
                body: "checked".into(),
                paths: vec![],
                repos: vec![],
                risky: None,
                retire: false,
                by: None,
                test_commands: None,
                anchors: Default::default(),
                scope: None,
            })
            .unwrap();
    }
    for n in 0..sambl_wire::KNOWLEDGE_PLAN_ACTIVE_MAX {
        daemon
            .execute(Command::KnowledgeWrite {
                workspace_id: workspace_id.clone(),
                entry_id: None,
                section: sambl_wire::KnowledgeSection::Other,
                title: format!("Note {n}"),
                body: "checked".into(),
                paths: vec![],
                repos: vec![],
                risky: None,
                retire: false,
                by: None,
                test_commands: None,
                anchors: Default::default(),
                scope: Some(Some(sambl_wire::KnowledgeScope {
                    run_id: sambl_wire::RunId("run-1".into()),
                    on_land: sambl_wire::KnowledgeOnLand::Review,
                })),
            })
            .unwrap();
    }
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let agent = Env {
        url: &url,
        run: Some("run-1"),
        agent: Some("agent-77"),
        cwd: &elsewhere,
    };
    let user = Env {
        url: &url,
        run: None,
        agent: None,
        cwd: &booking,
    };
    let pending_ids = || -> Vec<String> {
        json(
            &user,
            &["workspace", "knowledge", "show", "--pending", "--json"],
        )
        .as_array()
        .unwrap()
        .iter()
        .map(|proposal| proposal["id"].as_str().unwrap().to_string())
        .collect()
    };

    // Lint (read-only): 59 one-line facts are over the soft limit, but
    // sharing a word or two makes no duplicates.
    let report = json(&user, &["workspace", "knowledge", "lint", "--json"]);
    assert_eq!(report["active"], 59);
    assert_eq!(report["soft_entries"], sambl_wire::KNOWLEDGE_SOFT_ENTRIES);
    assert_eq!(report["duplicates"], serde_json::json!([]));
    let text = sambl(&user, &["workspace", "knowledge", "lint"]);
    assert!(
        text.starts_with("Knowledge lint for booking: 59 active entries, "),
        "{text}"
    );

    // Pending, with an older pending proposal present: names its own id.
    let (text, pending) = propose(&agent, "Pending");
    assert_eq!(
        text,
        format!(
            "proposed {pending}; it becomes active once the orchestrator or the user accepts it"
        )
    );
    assert_ne!(pending, older);
    assert_eq!(pending_ids(), [older.clone(), pending.clone()]);

    // Auto-accepted: names its own id and the entry it became, not the
    // newest pending proposal.
    sambl(
        &user,
        &[
            "plan",
            "settings",
            "--run",
            "run-1",
            "--auto-accept-knowledge",
            "on",
        ],
    );
    let (text, accepted) = propose(&agent, "Accepted");
    assert!(accepted.starts_with("kp-"), "{text}");
    assert!(![&older, &pending].contains(&&accepted), "{text}");
    let entries = json(&user, &["workspace", "knowledge", "show", "--json"]);
    let entry = entries
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["title"] == "Accepted")
        .expect("auto-accepted entry is active");
    let kn = entry["id"].as_str().unwrap().to_string();
    assert_eq!(
        text,
        format!(
            "proposed {accepted}; auto-accepted as {kn} (auto_accept_knowledge is on), active now"
        )
    );
    assert_eq!(pending_ids(), [older.clone(), pending.clone()]);

    // Refused by auto-accept (the plan's active cap): stays pending, says so.
    let out = sambl(
        &agent,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "other",
            "--title",
            "Over the cap",
            "--body",
            "checked",
            "--reason",
            "had to discover it",
            "--plan",
            "run-1",
            "--json",
        ],
    );
    let result: serde_json::Value = serde_json::from_str(&out).expect("json output");
    let refused = result["proposal_id"].as_str().unwrap().to_string();
    assert_eq!(result["auto_accepted"], false);
    assert!(result["knowledge_id"].is_null());
    assert!(result["seqs"].is_array());
    assert_eq!(
        pending_ids(),
        [older.clone(), pending.clone(), refused.clone()]
    );
    let text = sambl(
        &agent,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "other",
            "--title",
            "Over the cap again",
            "--body",
            "checked",
            "--reason",
            "had to discover it; ran it twice",
            "--plan",
            "run-1",
        ],
    );
    let text = text.trim();
    let refused_again = text
        .split_whitespace()
        .nth(1)
        .unwrap()
        .trim_end_matches(';');
    assert_eq!(
        text,
        format!("proposed {refused_again}; it becomes active once the orchestrator or the user accepts it")
    );

    // An auto-accepted retirement says the entry is retired now.
    let text = sambl(
        &agent,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--retire",
            &kn,
            "--reason",
            "it moved",
        ],
    );
    assert!(
        text.trim().ends_with(&format!(
            "auto-accepted (auto_accept_knowledge is on), {kn} is retired now"
        )),
        "{text}"
    );
}

/// Risky paths: proposed, fixed while accepting, added, edited and retired
/// through `workspace knowledge`; a miss becomes a proposal; `plan risky`
/// answers only a held merge.
#[test]
fn risky_paths_through_the_knowledge_cli() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("risky-cli");
    let (battle, elsewhere) = (base.join("battle"), base.join("elsewhere"));
    for dir in [&battle, &elsewhere] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "Testing levels".into(),
            root: battle.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let agent = Env {
        url: &url,
        run: Some("run-1"),
        agent: Some("agent-9"),
        cwd: &elsewhere,
    };
    let user = Env {
        url: &url,
        run: None,
        agent: None,
        cwd: &battle,
    };

    // A risky path needs its glob and level; the title defaults to the glob.
    let propose = [
        "workspace",
        "knowledge",
        "propose",
        "--section",
        "risky-paths",
        "--body",
        "journal migrations: every old journal must still load",
        "--reason",
        "a migration broke replay in run-29635",
    ];
    let message = refused(&agent, &propose);
    assert!(message.contains("--glob"), "{message}");
    let text = sambl(
        &agent,
        &[
            &propose[..],
            &["--glob", "packages/journal", "--min-level", "full"],
        ]
        .concat(),
    );
    assert!(text.starts_with("proposed kp-"), "{text}");
    let kp = text
        .split_whitespace()
        .nth(1)
        .unwrap()
        .trim_end_matches(';')
        .to_string();
    let pending = json(
        &user,
        &["workspace", "knowledge", "show", "--pending", "--json"],
    );
    assert_eq!(pending[0]["section"], "risky-paths");
    assert_eq!(pending[0]["title"], "packages/journal");
    assert_eq!(
        pending[0]["risky"],
        serde_json::json!({"glob": "packages/journal", "min_level": "full"})
    );
    let text = sambl(&user, &["workspace", "knowledge", "show", "--pending"]);
    assert!(
        text.contains("(risky-paths): \"packages/journal\" [packages/journal, min level full] by agent agent-9"),
        "{text}"
    );

    // The user lowers the level while accepting; the glob stays.
    sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "accept",
            &kp,
            "--min-level",
            "affected",
        ],
    );
    let entries = json(&user, &["workspace", "knowledge", "show", "--json"]);
    assert_eq!(
        entries[0]["risky"],
        serde_json::json!({"glob": "packages/journal", "min_level": "affected"})
    );
    let text = sambl(&user, &["workspace", "knowledge", "show"]);
    assert!(
        text.contains("## risky-paths\n- [")
            && text.contains("] packages/journal (min level affected)\n    journal migrations"),
        "{text}"
    );

    // The user adds one directly, edits its level, then retires it.
    let message = refused(
        &user,
        &[
            "workspace",
            "knowledge",
            "add",
            "--section",
            "risky-paths",
            "--body",
            "x",
            "--min-level",
            "full",
        ],
    );
    assert!(message.contains("--glob"), "{message}");
    let message = refused(
        &user,
        &[
            "workspace",
            "knowledge",
            "add",
            "--section",
            "risky-paths",
            "--body",
            "x",
            "--glob",
            "a",
            "--min-level",
            "fast",
        ],
    );
    assert!(message.contains("unknown level 'fast'"), "{message}");
    let text = sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "add",
            "--section",
            "risky-paths",
            "--glob",
            "packages/natives/src/conpty.rs",
            "--min-level",
            "full",
            "--title",
            "ConPTY and pane launch",
            "--body",
            "every agent launch goes through it",
        ],
    );
    let kn = text.trim().trim_start_matches("added ").to_string();
    sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "edit",
            &kn,
            "--min-level",
            "affected",
        ],
    );
    let entries = json(
        &user,
        &[
            "workspace",
            "knowledge",
            "show",
            "--json",
            "--section",
            "risky-paths",
        ],
    );
    let edited = entries
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| entry["id"] == kn.as_str())
        .unwrap();
    assert_eq!(edited["title"], "ConPTY and pane launch");
    assert_eq!(
        edited["risky"],
        serde_json::json!({"glob": "packages/natives/src/conpty.rs", "min_level": "affected"})
    );
    let text = sambl(
        &user,
        &["workspace", "knowledge", "show", "--section", "risky-paths"],
    );
    assert!(
        text.contains(
            "ConPTY and pane launch [packages/natives/src/conpty.rs, min level affected]"
        ),
        "{text}"
    );
    sambl(&user, &["workspace", "knowledge", "retire", &kn]);
    let active = json(
        &user,
        &[
            "workspace",
            "knowledge",
            "show",
            "--json",
            "--section",
            "risky-paths",
        ],
    );
    assert_eq!(active.as_array().unwrap().len(), 1);

    // Final verification records a miss as a proposal.
    sambl(
        &user,
        &[
            "plan",
            "add",
            "--run",
            "run-1",
            "--kind",
            "implementor",
            "--title",
            "Journal schema 5",
        ],
    );
    let stage = json(&user, &["plan", "list", "--json"])[0]["stages"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    let text = sambl(
        &agent,
        &[
            "workspace",
            "knowledge",
            "miss",
            "--stage",
            &stage,
            "--level",
            "change-only",
            "--check",
            "cargo test -p sambl-journal",
            "--file",
            "packages/daemon/src/lib.rs,packages/daemon/src/risky.rs",
        ],
    );
    assert!(text.starts_with("proposed kp-"), "{text}");
    let pending = json(
        &user,
        &["workspace", "knowledge", "show", "--pending", "--json"],
    );
    let miss = pending
        .as_array()
        .unwrap()
        .iter()
        .find(|proposal| proposal["risky"]["glob"] == "packages/daemon/src/**")
        .expect("the miss proposal");
    assert_eq!(miss["risky"]["min_level"], "affected");
    assert!(miss["body"]
        .as_str()
        .unwrap()
        .contains("ran at change-only"));

    // Only a held merge can be answered, and only with one choice.
    let message = refused(
        &user,
        &["plan", "risky", "--run", "run-1", "--attempt", "attempt-1"],
    );
    assert!(message.contains("--allow or --accept-risk"), "{message}");
    let message = refused(
        &user,
        &[
            "plan",
            "risky",
            "--run",
            "run-1",
            "--attempt",
            "attempt-1",
            "--allow",
        ],
    );
    assert!(
        message.contains("no merge held for risky paths"),
        "{message}"
    );
}

#[test]
fn test_commands_through_the_knowledge_cli() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("test-commands-cli");
    let (battle, elsewhere) = (base.join("battle"), base.join("elsewhere"));
    for dir in [&battle, &elsewhere] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "Testing levels".into(),
            root: battle.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let agent = Env {
        url: &url,
        run: Some("run-1"),
        agent: Some("agent-9"),
        cwd: &elsewhere,
    };
    let user = Env {
        url: &url,
        run: None,
        agent: None,
        cwd: &battle,
    };

    // Commands are required; title and notes are not.
    let message = refused(
        &agent,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "test-commands",
            "--reason",
            "ran them",
        ],
    );
    assert!(message.contains("needs commands"), "{message}");
    let text = sambl(
        &agent,
        &[
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "test-commands",
            "--change-only",
            "cargo fmt --check",
            "--change-only",
            "cargo test -p {changed_packages} {test_filter}",
            "--full",
            "cargo test --workspace",
            "--e2e",
            "node packages/ui/scripts/verify-stall-e2e.mjs",
            "--reason",
            "ran each of them in a worker",
        ],
    );
    let kp = text
        .split_whitespace()
        .nth(1)
        .unwrap()
        .trim_end_matches(';')
        .to_string();
    let pending = json(
        &user,
        &["workspace", "knowledge", "show", "--pending", "--json"],
    );
    assert_eq!(pending[0]["section"], "test-commands");
    assert_eq!(pending[0]["title"], "Test commands");
    assert_eq!(
        pending[0]["test_commands"],
        serde_json::json!({
            "change_only": ["cargo fmt --check", "cargo test -p {changed_packages} {test_filter}"],
            "full": ["cargo test --workspace"],
            "e2e": ["node packages/ui/scripts/verify-stall-e2e.mjs"],
        })
    );
    let text = sambl(&user, &["workspace", "knowledge", "show", "--pending"]);
    assert!(
        text.contains("  change-only: `cargo fmt --check`, `cargo test -p {changed_packages} {test_filter}`\n"),
        "{text}"
    );

    // The user adds an affected list and notes while accepting.
    sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "accept",
            &kp,
            "--affected",
            "cargo test -p {changed_packages}",
            "--body",
            "Isolated daemons only.",
        ],
    );
    let entries = json(&user, &["workspace", "knowledge", "show", "--json"]);
    assert_eq!(entries[0]["body"], "Isolated daemons only.");
    assert_eq!(
        entries[0]["test_commands"]["affected"],
        serde_json::json!(["cargo test -p {changed_packages}"])
    );
    assert_eq!(
        entries[0]["test_commands"]["full"],
        serde_json::json!(["cargo test --workspace"])
    );
    let id = entries[0]["id"].as_str().unwrap().to_string();
    let text = sambl(&user, &["workspace", "knowledge", "show"]);
    assert!(
        text.contains("## test-commands\n- [")
            && text.contains("] Test commands\n  change-only: `cargo fmt --check`")
            && text.contains("  full: `cargo test --workspace`\n  e2e: `node packages/ui/scripts/verify-stall-e2e.mjs`\n    Isolated daemons only."),
        "{text}"
    );

    // Edit: a list given replaces that list, `''` clears one, others stay.
    sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "edit",
            &id,
            "--hotfix",
            "cargo build -p {changed_packages}",
            "--e2e",
            "",
        ],
    );
    let entries = json(&user, &["workspace", "knowledge", "show", "--json"]);
    assert_eq!(
        entries[0]["test_commands"],
        serde_json::json!({
            "hotfix": ["cargo build -p {changed_packages}"],
            "change_only": ["cargo fmt --check", "cargo test -p {changed_packages} {test_filter}"],
            "affected": ["cargo test -p {changed_packages}"],
            "full": ["cargo test --workspace"],
        })
    );
    assert_eq!(entries[0]["body"], "Isolated daemons only.");

    // Only test-commands entries take them.
    let message = refused(
        &user,
        &[
            "workspace",
            "knowledge",
            "add",
            "--section",
            "test",
            "--title",
            "t",
            "--body",
            "b",
            "--full",
            "npm test",
        ],
    );
    assert!(message.contains("only test-commands entries"), "{message}");
}

#[test]
fn knowledge_anchors_evidence_and_review_through_the_cli() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("knowledge-anchors-cli");
    let root = base.join("booking");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "Booking UI".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let agent = Env {
        url: &url,
        run: Some("run-1"),
        agent: Some("agent-5"),
        cwd: &root,
    };
    let user = Env {
        url: &url,
        run: None,
        agent: None,
        cwd: &root,
    };
    let propose = |extra: &[&str]| {
        let mut args = vec![
            "workspace",
            "knowledge",
            "propose",
            "--section",
            "run",
            "--title",
            "Screenshots",
            "--body",
            "pnpm shots",
            "--reason",
            "took them twice",
        ];
        args.extend_from_slice(extra);
        args.into_iter().map(str::to_string).collect::<Vec<_>>()
    };
    let args = propose(&[]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let message = refused(&agent, &args);
    assert!(
        message.contains("a run proposal must declare what it depends on"),
        "{message}"
    );
    let args = propose(&[
        "--cli",
        "sambl plan edit",
        "--setting",
        "memory_limit_mb",
        "--command",
        "pnpm shots",
    ]);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let text = sambl(&agent, &args);
    let kp = text
        .split_whitespace()
        .nth(1)
        .unwrap()
        .trim_end_matches(';')
        .to_string();
    let pending = json(
        &user,
        &["workspace", "knowledge", "show", "--pending", "--json"],
    );
    assert_eq!(
        pending[0]["anchors"],
        serde_json::json!({"cli": ["sambl plan edit"], "settings": ["memory_limit_mb"], "commands": ["pnpm shots"]})
    );
    assert!(
        pending[0]["origin"].is_null(),
        "not a Git checkout: no origin"
    );
    sambl(&user, &["workspace", "knowledge", "accept", &kp]);
    let entries = json(&user, &["workspace", "knowledge", "show", "--json"]);
    let kn = entries[0]["id"].as_str().unwrap().to_string();
    // Editing keeps the anchors it does not name.
    sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "edit",
            &kn,
            "--title",
            "Screenshots (headless)",
        ],
    );
    sambl(
        &agent,
        &[
            "workspace",
            "knowledge",
            "verify",
            &kn,
            "--evidence",
            "ran pnpm shots: 12 images",
        ],
    );
    let entries = json(&user, &["workspace", "knowledge", "show", "--json"]);
    assert_eq!(entries[0]["anchors"]["cli"][0], "sambl plan edit");
    assert_eq!(entries[0]["verified_evidence"], "ran pnpm shots: 12 images");
    let text = sambl(&user, &["workspace", "knowledge", "show"]);
    assert!(
        text.contains(
            "    links: cli `sambl plan edit`; setting `memory_limit_mb`; command `pnpm shots`"
        ),
        "{text}"
    );
    assert!(
        text.contains("    last verified by: ran pnpm shots: 12 images"),
        "{text}"
    );
    // No landing yet: no review to show, re-open or close.
    let message = refused(&agent, &["workspace", "knowledge", "review"]);
    assert!(message.contains("has no knowledge review yet"), "{message}");
    let message = refused(
        &user,
        &[
            "workspace",
            "knowledge",
            "review",
            "--run",
            "run-1",
            "--reopen",
        ],
    );
    assert!(message.contains("has not landed"), "{message}");
    let message = refused(
        &user,
        &[
            "workspace",
            "knowledge",
            "review",
            "--run",
            "run-1",
            "--obsolete",
            "x",
        ],
    );
    assert!(message.contains("--obsolete goes with --done"), "{message}");
}

/// `show <kn-id>...` prints those entries in full (retired ones too), and
/// `preview` the knowledge text a brief would get with its stats.
#[test]
fn knowledge_show_by_id_and_preview_through_the_cli() {
    use sambl_wire::{KnowledgeSection, PlanSettings, StageKind, StartPolicy};
    let _serial = serial();
    let base = std::env::temp_dir().join(format!("sambl-knowledge-preview-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("booking");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "Booking UI".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    let run_id = daemon.snapshot().unwrap().runs[0].id.clone();
    daemon
        .execute(Command::RunSetSettings {
            run_id: run_id.clone(),
            settings: PlanSettings {
                start_policy: StartPolicy::Manual,
                ..Default::default()
            },
        })
        .unwrap();
    daemon
        .execute(Command::PlanAddStage {
            run_id: run_id.clone(),
            stage_kind: StageKind::Implementor,
            title: "work".into(),
            spec: "work".into(),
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
    let stage = daemon.snapshot().unwrap().stages[0].id.0.clone();
    let workspace_id = sambl_wire::workspace_key(&root.to_string_lossy(), &run_id);
    let knowledge_write = |entry_id: Option<sambl_wire::KnowledgeId>,
                           section: KnowledgeSection,
                           title: &str,
                           body: String,
                           retire: bool| Command::KnowledgeWrite {
        workspace_id: workspace_id.clone(),
        entry_id,
        section,
        title: title.into(),
        body,
        paths: vec![],
        repos: vec![],
        risky: None,
        retire,
        by: None,
        test_commands: None,
        anchors: Default::default(),
        scope: None,
    };
    let mut write = |section: KnowledgeSection, title: &str, body: String| {
        daemon
            .execute(knowledge_write(None, section, title, body, false))
            .unwrap();
        daemon.snapshot().unwrap().knowledge.last().unwrap().clone()
    };
    // Eight long entries: a worker brief holds a few in full and counts
    // the rest.
    let long: Vec<sambl_wire::KnowledgeEntry> = (0..8)
        .map(|n| {
            write(
                KnowledgeSection::Test,
                &format!("Suite {n}"),
                format!("step {n}. ").repeat(150),
            )
        })
        .collect();
    let planning = write(
        KnowledgeSection::Planning,
        "Split UI and API",
        "two stages".into(),
    );
    let retired = write(KnowledgeSection::Run, "Old start", "npm start".into());
    daemon
        .execute(knowledge_write(
            Some(retired.id.clone()),
            KnowledgeSection::Run,
            "Old start",
            "npm start".into(),
            true,
        ))
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let user = Env {
        url: &url,
        run: None,
        agent: None,
        cwd: &root,
    };
    let worker = Env {
        url: &url,
        run: Some(&run_id.0),
        agent: Some("agent-5"),
        cwd: &base,
    };

    // Show by id: in full, in the order given, retired ones too.
    let (a, b) = (long[3].id.0.as_str(), retired.id.0.as_str());
    let shown = json(&worker, &["workspace", "knowledge", "show", a, b, "--json"]);
    let ids: Vec<&str> = shown
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![a, b]);
    assert_eq!(shown[1]["status"], "retired");
    let text = sambl(&worker, &["workspace", "knowledge", "show", a, b]);
    assert!(
        text.starts_with("Workspace knowledge for booking (2 entries):"),
        "{text}"
    );
    assert!(
        text.contains(&format!("- [{a}] Suite 3\n    step 3. step 3.")),
        "{text}"
    );
    assert!(text.contains(&format!("- [{b}] RETIRED")), "{text}");
    assert!(!text.contains("Suite 4"));
    let message = refused(&user, &["workspace", "knowledge", "show", a, "kn-999999"]);
    assert!(
        message.contains("unknown knowledge entry kn-999999"),
        "{message}"
    );

    // Preview of a worker brief: active worker entries in full, one line
    // counting the rest (no index), then the stats.
    let preview = json(
        &worker,
        &[
            "workspace",
            "knowledge",
            "preview",
            "--stage",
            &stage,
            "--json",
        ],
    );
    let block = preview["block"].as_str().unwrap();
    assert!(
        block.starts_with("Workspace knowledge for booking"),
        "{block}"
    );
    assert!(!block.contains("Index of the other"), "{block}");
    assert!(
        block.contains(" more entries: sambl workspace knowledge search <words>... [--section <s>], then show <kn-id>...\n"),
        "{block}"
    );
    assert!(
        block.contains("If you had to discover how to set up"),
        "the propose line"
    );
    assert!(
        !block.contains(&planning.id.0),
        "planning is for orchestrators"
    );
    assert!(!block.contains(&retired.id.0));
    let (full, index_only) = (
        preview["full"].as_u64().unwrap(),
        preview["index_only"].as_u64().unwrap(),
    );
    assert!(full > 0 && index_only == 0, "{preview}");
    assert!(
        block.contains(&format!("\n{} more entries: ", 8 - full)),
        "{block}"
    );
    assert_eq!(block.matches("\n- [kn-").count() as u64, full);
    assert_eq!(preview["audience"], "worker");
    assert_eq!(preview["body_cap"], sambl_wire::KNOWLEDGE_WORKER_CAP);
    assert_eq!(preview["index_cap"], 0, "a worker block has no index");
    assert!(preview["body_chars"].as_u64().unwrap() <= sambl_wire::KNOWLEDGE_WORKER_CAP as u64);
    let text = sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "preview",
            "--run",
            &run_id.0,
            "--stage",
            &stage,
        ],
    );
    assert!(text.starts_with(block.trim_end()), "{text}");
    assert!(
        text.contains(&format!(
            "-- {full} in full, {} by search only; bodies {} of 6000 chars, search line {} chars\n-- fill order (tier: pinned, referenced, linked, similar or order; why, for entries in full):\n",
            8 - full,
            preview["body_chars"],
            preview["index_chars"],
        )),
        "{text}"
    );
    // Every entry with its tier, in fill order.
    let rows = preview["entries"].as_array().unwrap();
    assert_eq!(rows.len(), 8);
    assert!(rows.iter().all(|row| row["tier"] == "order"), "{preview}");
    assert!(
        text.trim_end().ends_with(&format!(
            "{} index order: test",
            rows[7]["id"].as_str().unwrap()
        )),
        "{text}"
    );

    // Pin: the user only; the pinned entry goes first and in full.
    let last = rows[7]["id"].as_str().unwrap().to_string();
    let message = refused(&worker, &["workspace", "knowledge", "edit", &last, "--pin"]);
    assert!(message.contains("only the user pins"), "{message}");
    let pinned = sambl(&user, &["workspace", "knowledge", "edit", &last, "--pin"]);
    assert_eq!(pinned.trim(), format!("{last} pinned"));
    let shown = json(&user, &["workspace", "knowledge", "show", &last, "--json"]);
    assert_eq!(shown[0]["pinned"], true);
    assert_eq!(shown[0]["version"], 1, "a pin is not a content write");
    let text = sambl(&user, &["workspace", "knowledge", "show", &last]);
    assert!(text.contains(&format!("- [{last}] PINNED ")), "{text}");
    let text = sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "preview",
            "--run",
            &run_id.0,
            "--stage",
            &stage,
        ],
    );
    assert!(
        text.contains(&format!(
            "entries in full):\n{last} full  pinned: test (pinned by the user)\n"
        )),
        "{text}"
    );
    // A content edit with --unpin writes the content, then unpins.
    let edited = sambl(
        &user,
        &[
            "workspace",
            "knowledge",
            "edit",
            &last,
            "--title",
            "Suite last",
            "--unpin",
        ],
    );
    assert_eq!(edited.trim(), format!("{last} updated, unpinned"));
    let shown = json(&user, &["workspace", "knowledge", "show", &last, "--json"]);
    assert_eq!(shown[0]["pinned"], serde_json::Value::Null);
    assert_eq!(shown[0]["title"], "Suite last");
    let message = refused(&user, &["workspace", "knowledge", "add", "--unpin"]);
    assert!(message.contains("unknown flag '--unpin'"), "{message}");

    // The orchestrator's context has planning too.
    let preview = json(
        &worker,
        &[
            "workspace",
            "knowledge",
            "preview",
            "--audience",
            "orchestrator",
            "--json",
        ],
    );
    let block = preview["block"].as_str().unwrap();
    assert!(block.contains(&format!("[{}] ", planning.id.0)), "{block}");
    assert_eq!(preview["body_cap"], sambl_wire::KNOWLEDGE_ORCHESTRATOR_CAP);
    assert_eq!(
        preview["full"].as_u64().unwrap() + preview["index_only"].as_u64().unwrap(),
        9
    );

    // Refusals.
    let message = refused(&user, &["workspace", "knowledge", "preview"]);
    assert!(message.contains("--run"), "{message}");
    let message = refused(
        &worker,
        &[
            "workspace",
            "knowledge",
            "preview",
            "--audience",
            "everyone",
        ],
    );
    assert!(message.contains("use worker or orchestrator"), "{message}");
    let message = refused(
        &worker,
        &["workspace", "knowledge", "preview", "--stage", "stage-0"],
    );
    assert!(message.contains("unknown stage stage-0"), "{message}");
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn plan_scoped_knowledge_through_the_cli() {
    let _serial = serial();
    let base = std::env::temp_dir().join(format!("sambl-knowledge-scope-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("booking");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::in_memory().unwrap();
    for name in ["Admin API", "Booking UI"] {
        daemon
            .execute(Command::RunCreate {
                by: None,
                name: name.into(),
                root: root.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
            })
            .unwrap();
    }
    let runs = daemon.snapshot().unwrap().runs;
    let (a, b) = (runs[0].id.0.clone(), runs[1].id.0.clone());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let user = Env {
        url: &url,
        run: None,
        agent: None,
        cwd: &root,
    };
    let agent_a = Env {
        url: &url,
        run: Some(&a),
        agent: Some("agent-a"),
        cwd: &root,
    };
    let agent_b = Env {
        url: &url,
        run: Some(&b),
        agent: Some("agent-b"),
        cwd: &root,
    };
    let k = |args: &[&str]| -> Vec<String> {
        ["workspace", "knowledge"]
            .iter()
            .chain(args)
            .map(|arg| arg.to_string())
            .collect()
    };
    fn as_refs(args: &[String]) -> Vec<&str> {
        args.iter().map(String::as_str).collect()
    }

    // The user adds a plan-scoped entry and a workspace-wide one.
    let added = sambl(
        &user,
        &as_refs(&k(&[
            "add",
            "--section",
            "other",
            "--title",
            "Mock the admin endpoint",
            "--body",
            "node scripts/mock.mjs",
            "--plan",
            &a,
            "--on-land",
            "retire",
        ])),
    );
    let scoped = added.trim().strip_prefix("added ").unwrap().to_string();
    sambl(
        &user,
        &as_refs(&k(&[
            "add",
            "--section",
            "other",
            "--title",
            "Swedish Windows",
            "--body",
            "sv-SE",
        ])),
    );
    let shown = sambl(&user, &as_refs(&k(&["show"])));
    assert!(
        shown.contains(&format!(
            "- [{scoped}] PLAN {a} (\"Admin API\"; only that plan and its subplans see it; retired when it lands) Mock the admin endpoint"
        )),
        "{shown}"
    );
    let ids = |env: &Env, args: &[&str]| -> Vec<String> {
        json(env, &as_refs(&k(&[&["show", "--json"], args].concat())))
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["title"].as_str().unwrap().to_string())
            .collect()
    };
    // Plan a sees it; plan b only with --all.
    assert_eq!(ids(&agent_a, &[]).len(), 2);
    assert_eq!(ids(&agent_b, &[]), vec!["Swedish Windows"]);
    assert_eq!(ids(&agent_b, &["--all"]).len(), 2);
    assert_eq!(ids(&user, &["--plan", &a]), vec!["Mock the admin endpoint"]);
    assert_eq!(ids(&user, &["--plan", ""]), vec!["Swedish Windows"]);

    // Agents scope only to their own plan.
    let message = refused(
        &agent_b,
        &as_refs(&k(&[
            "propose",
            "--section",
            "other",
            "--title",
            "Theirs",
            "--body",
            "b",
            "--reason",
            "r",
            "--plan",
            &a,
        ])),
    );
    assert!(message.contains("only to their own plan"), "{message}");
    let message = refused(
        &user,
        &as_refs(&k(&[
            "add",
            "--section",
            "other",
            "--title",
            "t",
            "--body",
            "b",
            "--on-land",
            "retire",
        ])),
    );
    assert!(message.contains("--on-land goes with --plan"), "{message}");
    // A replacement keeps title, body and scope unless given.
    sambl(
        &agent_a,
        &as_refs(&k(&[
            "propose",
            "--replace",
            &scoped,
            "--on-land",
            "review",
            "--reason",
            "keep it for review",
        ])),
    );
    let pending = json(&user, &as_refs(&k(&["show", "--pending", "--json"])));
    let proposal = &pending.as_array().unwrap()[0];
    assert_eq!(proposal["title"], "Mock the admin endpoint");
    assert_eq!(proposal["body"], "node scripts/mock.mjs");
    assert_eq!(proposal["scope"]["run_id"], a.as_str());
    assert_eq!(proposal["scope"]["on_land"], "review");
    let listed = sambl(&user, &as_refs(&k(&["show", "--pending"])));
    assert!(
        listed.contains(&format!("update {scoped} for plan {a} only")),
        "{listed}"
    );

    // The user widens it to the workspace.
    sambl(&user, &as_refs(&k(&["edit", &scoped, "--plan", ""])));
    let entry = json(&user, &as_refs(&k(&["show", &scoped, "--json"])));
    assert!(entry[0]["scope"].is_null(), "{entry}");
    assert_eq!(entry[0]["title"], "Mock the admin endpoint");
    assert_eq!(ids(&agent_b, &[]).len(), 2);
    let _ = std::fs::remove_dir_all(&base);
}

/// Knowledge changes are never typed into the orchestrator: its next own
/// `sambl` command prints them as one notice line (stderr), once, and Claude
/// Code's prompt hook (`sambl agent digest`) prints the next ones as the
/// hook's additional context, once.
#[test]
fn knowledge_digest_reaches_the_agent_cli_once_and_the_prompt_hook_once() {
    let _serial = serial();
    let base = sambl_natives::scratch::TempGuard::new("knowledge-digest-cli");
    let booking = base.join("booking");
    std::fs::create_dir_all(&booking).unwrap();
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            name: "Booking UI".into(),
            root: booking.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
        })
        .unwrap();
    daemon
        .execute(Command::AgentSpawn {
            run_id: sambl_wire::RunId("run-1".into()),
            pane_id: sambl_wire::PaneId("pane-orch".into()),
            profile: sambl_wire::AgentProfile {
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                name: "orchestrator".into(),
                binary: "omp".into(),
                args: Vec::new(),
                profile: String::new(),
                native_session: None,
                claude_account: None,
                claude_fork_from: None,
            },
        })
        .unwrap();
    let orchestrator = daemon
        .snapshot()
        .unwrap()
        .agents
        .last()
        .unwrap()
        .id
        .0
        .clone();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let user = Env {
        url: &url,
        run: None,
        agent: None,
        cwd: &booking,
    };
    let agent = Env {
        url: &url,
        run: Some("run-1"),
        agent: Some(&orchestrator),
        cwd: &booking,
    };
    let add = |title: &str| {
        sambl(
            &user,
            &[
                "workspace",
                "knowledge",
                "add",
                "--section",
                "other",
                "--title",
                title,
                "--body",
                "how it goes",
            ],
        );
    };
    add("First recipe");
    add("Second recipe");

    // The user's own CLI gets no notice; the orchestrator's gets it once.
    let out = run(&user, &["workspace", "knowledge", "show"], None);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("[Sambl knowledge]"));
    let out = run(&agent, &["workspace", "knowledge", "show"], None);
    assert!(out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(stderr.matches("[Sambl knowledge]").count(), 1, "{stderr}");
    assert!(
        stderr.contains("sambl: [Sambl knowledge] 2 workspace knowledge entries changed: [kn-"),
        "{stderr}"
    );
    assert!(stderr.contains("] First recipe, [kn-"), "{stderr}");
    assert!(stderr.contains("] Second recipe. "), "{stderr}");
    assert!(stderr.contains("no reply needed"), "{stderr}");
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(!stdout.contains("[Sambl knowledge]"), "{stdout}");
    let out = run(&agent, &["workspace", "knowledge", "show"], None);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("[Sambl knowledge]"));

    // The prompt hook: the digest as Claude Code's additional context, once.
    add("Third recipe");
    let hook = r#"{"session_id":"s","transcript_path":"t","cwd":".","hook_event_name":"UserPromptSubmit","prompt":"hi"}"#;
    let out = run(&agent, &["agent", "digest"], Some(hook));
    assert!(out.status.success());
    let printed: serde_json::Value =
        serde_json::from_slice(&out.stdout).expect("hook json on stdout");
    assert_eq!(
        printed["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    let context = printed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        context.starts_with("[Sambl knowledge] 1 workspace knowledge entry changed: [kn-"),
        "{context}"
    );
    assert!(context.contains("] Third recipe. "), "{context}");
    assert_eq!(printed.as_object().unwrap().len(), 1, "{printed}");
    let out = run(&agent, &["agent", "digest"], Some(hook));
    assert!(out.status.success());
    assert!(
        out.stdout.is_empty(),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    // Taken by the hook: the next command has no notice either.
    let out = run(&agent, &["workspace", "knowledge", "show"], None);
    assert!(!String::from_utf8_lossy(&out.stderr).contains("[Sambl knowledge]"));
    let _ = std::fs::remove_dir_all(&base);
}

/// `knowledge search <words>...`: entries by title, body and path words,
/// best first, with the plan scope `show` has, `--section` and `--limit`.
#[test]
fn knowledge_search_through_the_cli() {
    let _serial = serial();
    let base = std::env::temp_dir().join(format!("sambl-knowledge-search-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("acme");
    std::fs::create_dir_all(&root).unwrap();
    let mut daemon = Daemon::in_memory().unwrap();
    for name in ["Admin API", "Web UI"] {
        daemon
            .execute(Command::RunCreate {
                by: None,
                name: name.into(),
                root: root.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
            })
            .unwrap();
    }
    let runs = daemon.snapshot().unwrap().runs;
    let (a, b) = (runs[0].id.0.clone(), runs[1].id.0.clone());
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let user = Env {
        url: &url,
        run: None,
        agent: None,
        cwd: &root,
    };
    let agent_a = Env {
        url: &url,
        run: Some(&a),
        agent: Some("agent-a"),
        cwd: &root,
    };
    let agent_b = Env {
        url: &url,
        run: Some(&b),
        agent: Some("agent-b"),
        cwd: &root,
    };
    let add = |args: &[&str]| -> String {
        let out = sambl(&user, &[&["workspace", "knowledge", "add"], args].concat());
        out.trim().strip_prefix("added ").unwrap().to_string()
    };
    let cargo = add(&[
        "--section",
        "test",
        "--title",
        "Cargo test in a checkout",
        "--body",
        "Run cargo test -p web with -j 2.\nThe rest of the body.",
        "--path",
        "Cargo.toml",
    ]);
    let locale = add(&[
        "--section",
        "environment",
        "--title",
        "Swedish Windows",
        "--body",
        "Locale sv-SE breaks dates in tests.",
    ]);
    let api = add(&[
        "--section",
        "run",
        "--title",
        "Start the api",
        "--body",
        "pnpm dev",
        "--path",
        "apps/acme-api/README.md",
    ]);
    let mock = add(&[
        "--section",
        "other",
        "--title",
        "Mock cargo registry",
        "--body",
        "cargo run --bin mock",
        "--plan",
        &a,
    ]);
    let search = |env: &Env, args: &[&str]| -> String {
        sambl(env, &[&["workspace", "knowledge", "search"], args].concat())
    };

    let found = search(&user, &["cargo", "test"]);
    assert!(
        found.starts_with("Knowledge in acme matching \"cargo test\": 2 of 2, best first\n"),
        "{found}"
    );
    assert!(
        found.contains(&format!(
            "- [{cargo}] test: Cargo test in a checkout\n    Run cargo test -p web with -j 2.\n"
        )),
        "{found}"
    );
    assert!(found.contains(&format!("- [{locale}] environment: Swedish Windows\n")));
    assert!(found.find(&cargo).unwrap() < found.find(&locale).unwrap());
    assert!(
        !found.contains(&mock),
        "plan-scoped entry shown to the user: {found}"
    );
    assert!(found.ends_with("Read entries in full: sambl workspace knowledge show <kn-id>...\n"));

    // Plan scope as in show: plan a sees its entry, plan b does not.
    let found = search(&agent_a, &["cargo"]);
    assert!(
        found.contains(&format!(
            "- [{mock}] other: PLAN {a}: Mock cargo registry\n"
        )),
        "{found}"
    );
    assert!(!search(&agent_b, &["cargo"]).contains(&mock));

    // --section, --limit, a path word, --json.
    let found = search(&user, &["tests", "--section", "environment"]);
    assert!(
        found.contains(&locale) && !found.contains(&cargo),
        "{found}"
    );
    let found = search(&user, &["--limit", "1", "cargo", "test"]);
    assert!(
        found.contains("1 of 2") && found.contains(&cargo),
        "{found}"
    );
    assert!(!found.contains(&locale), "{found}");
    assert!(search(&user, &["readme"]).contains(&format!("- [{api}] run: Start the api\n")));
    let hits = json(
        &user,
        &["workspace", "knowledge", "search", "cargo", "--json"],
    );
    assert_eq!(hits["matched"], 1);
    assert_eq!(hits["hits"][0]["id"], cargo.as_str());
    assert_eq!(
        hits["hits"][0]["first_line"],
        "Run cargo test -p web with -j 2."
    );

    // Nothing found; nothing to search for.
    assert_eq!(
        search(&user, &["kubernetes"]),
        "No active knowledge entry in acme matches: kubernetes\n"
    );
    let message = refused(&user, &["workspace", "knowledge", "search"]);
    assert!(message.contains("needs words"), "{message}");
    let message = refused(&user, &["workspace", "knowledge", "search", "the"]);
    assert!(message.contains("3 or more letters"), "{message}");
    let message = refused(
        &user,
        &["workspace", "knowledge", "search", "x", "--limit", "0"],
    );
    assert!(message.contains("bad --limit"), "{message}");
    let help = sambl(&user, &["workspace", "knowledge", "--help"]);
    assert!(
        help.contains("sambl workspace knowledge search <words>..."),
        "{help}"
    );
    let _ = std::fs::remove_dir_all(&base);
}
