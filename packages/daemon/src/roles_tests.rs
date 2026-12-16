//! Standing roles (`roles`, ADR-008): the Coordinator per workspace (at
//! creation and on first need), role definitions and who may change them,
//! state saves (structure, cap, secret scan, append-only Decisions),
//! revert, history with diffs, and the state file round trip. In-memory
//! daemons with manual plans; nothing is launched.

use crate::roles::*;
use crate::*;

struct Root(sambl_natives::scratch::TempGuard);

impl Root {
    fn new(tag: &str) -> Self {
        Self(sambl_natives::scratch::TempGuard::unique(&format!(
            "roles-{tag}"
        )))
    }

    fn path(&self) -> String {
        self.0.to_string_lossy().into_owned()
    }

    fn workspace(&self) -> String {
        workspace_key(&self.path(), &RunId(String::new()))
    }
}

fn plan(daemon: &mut Daemon, root: &Root, title: &str) -> Vec<u64> {
    daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: title.into(),
            root: root.path(),
            base_branches: Vec::new(),
        })
        .unwrap()
}

fn refused<T: std::fmt::Debug>(result: Result<T, DaemonError>) -> String {
    match result {
        Err(DaemonError::Rejected(message)) => message,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn create(
    daemon: &mut Daemon,
    workspace: &str,
    id: &str,
    by: Option<&str>,
) -> Result<Vec<u64>, DaemonError> {
    daemon.execute(Command::RoleCreate {
        workspace_id: workspace.into(),
        role_id: id.into(),
        name: "Check host".into(),
        charter: "Owns the remote check host: power, schedule, disk and failures.".into(),
        subscriptions: vec!["check-host-down,check-failed:after-landing".into()],
        batch_minutes: None,
        model: Some("sonnet".into()),
        budget_wakes: None,
        budget_tokens: None,
        stale_after_days: None,
        idle_minutes: None,
        by: by.map(|agent| AgentId(agent.into())),
    })
}

fn save(
    daemon: &mut Daemon,
    workspace: &str,
    role: &str,
    body: &str,
    by: Option<&str>,
) -> Result<RoleSaveResult, DaemonError> {
    daemon.save_role_state(
        workspace,
        role,
        Some(body.into()),
        by.map(|agent| AgentId(agent.into())),
    )
}

const V1: &str = "# Check host: state

## Facts
- The host is an AWS m7i.2xlarge.
  verified: 2026-11-01
  verify: sambl check-host status
- Login keys live in %APPDATA%\\sambl\\check-hosts.
  verified: 2026-10-20
  stale: 30d

## Decisions
- 2026-11-01 14:27 · Power off after 30 idle minutes: the host costs by the hour.

## Open items
- Watch the disk on the host.
";

/// `V1` plus a decision and a changed open item.
fn v2() -> String {
    V1.replace(
        "the host costs by the hour.\n",
        "the host costs by the hour.\n- 2026-11-02 · Keep the 08-23h schedule.\n  It matches when plans run.\n",
    )
    .replace("Watch the disk", "Watch the free disk")
}

fn count(daemon: &Daemon, kind: &str) -> u64 {
    daemon.journal.count_events(kind).unwrap()
}

#[test]
fn a_new_workspace_gets_its_coordinator_once() {
    let root = Root::new("new");
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "first");
    plan(&mut daemon, &root, "second");
    let roles = daemon.snapshot().unwrap().roles;
    assert_eq!(roles.len(), 1);
    let coordinator = &roles[0];
    assert_eq!(coordinator.id, COORDINATOR_ROLE);
    assert_eq!(coordinator.workspace_id, root.workspace());
    assert!(coordinator.builtin);
    assert_eq!(coordinator.created_by, "daemon");
    assert_eq!(coordinator.budget_wakes, COORDINATOR_BUDGET_WAKES);
    assert_eq!(coordinator.budget_tokens, COORDINATOR_BUDGET_TOKENS);
    assert!(coordinator.state.is_none());
    for duty in [
        "Routing",
        "Plan order",
        "Knowledge reviews after landing",
        "release train",
        "It asks the user",
    ] {
        assert!(coordinator.charter.contains(duty), "charter covers {duty}");
    }
    assert_eq!(count(&daemon, "role-created"), 1);
}

#[test]
fn an_older_workspace_gets_its_coordinator_on_first_need() {
    let root = Root::new("old");
    let mut daemon = Daemon::in_memory().unwrap();
    // A plan journaled before roles existed: no Coordinator.
    plan(&mut daemon, &root, "old plan");
    let mut run = daemon.snapshot().unwrap().runs.remove(0);
    run.id = RunId("run-old".into());
    daemon.journal.append(&Event::RunCreated { run }).unwrap();
    let other = Root::new("old-other");
    let older = workspace_key(&other.path(), &RunId(String::new()));
    let mut run = daemon.snapshot().unwrap().runs.remove(0);
    run.id = RunId("run-older".into());
    run.root = other.path();
    daemon.journal.append(&Event::RunCreated { run }).unwrap();
    assert!(daemon
        .journal
        .role(&older, COORDINATOR_ROLE)
        .unwrap()
        .is_none());

    let roles = daemon.role_list(&older).unwrap();
    assert_eq!(roles.len(), 1);
    assert_eq!(roles[0].id, COORDINATOR_ROLE);
    // Listed again: nothing new.
    let before = count(&daemon, "role-created");
    daemon.role_list(&older).unwrap();
    assert_eq!(count(&daemon, "role-created"), before);
    // An unknown workspace has no roles to make.
    assert!(refused(daemon.role_list("root:c:/nowhere")).contains("unknown workspace"));
}

#[test]
fn roles_are_created_and_edited_by_the_user_only() {
    let root = Root::new("create");
    let ws = root.workspace();
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "plan");

    assert!(
        refused(create(&mut daemon, &ws, "check-host", Some("agent-7")))
            .contains("created by the user")
    );
    assert!(refused(create(&mut daemon, &ws, "coordinator", None)).contains("built-in Coordinator"));
    assert!(refused(create(&mut daemon, &ws, "Check Host!", None)).contains("not a role ID"));
    let seqs = create(&mut daemon, &ws, "check-host", None).unwrap();
    assert_eq!(seqs.len(), 1);
    assert!(refused(create(&mut daemon, &ws, "role:check-host", None))
        .contains("already has role:check-host"));

    let role = daemon
        .journal
        .role(&ws, "role:check-host")
        .unwrap()
        .unwrap();
    assert_eq!(
        role.subscriptions,
        vec!["check-host-down", "check-failed:after-landing"]
    );
    assert_eq!(role.model.as_deref(), Some("sonnet"));
    assert_eq!(
        (role.budget_wakes, role.budget_tokens),
        (ROLE_BUDGET_WAKES, ROLE_BUDGET_TOKENS)
    );
    assert_eq!((role.batch_minutes, role.stale_after_days), (5, 7));

    let edit = |name: Option<&str>,
                model: Option<Option<String>>,
                subscriptions: Option<Vec<String>>,
                by: Option<&str>| Command::RoleEdit {
        workspace_id: ws.clone(),
        role_id: "check-host".into(),
        name: name.map(str::to_string),
        charter: None,
        subscriptions,
        batch_minutes: Some(10),
        model,
        budget_wakes: None,
        budget_tokens: None,
        stale_after_days: None,
        idle_minutes: None,
        keep_awake: None,
        memory_dir: None,
        refresh_at: None,
        refresh_turns: None,
        refresh_tokens: None,
        by: by.map(|agent| AgentId(agent.into())),
    };
    assert!(
        refused(daemon.execute(edit(Some("Host"), None, None, Some("agent-7"))))
            .contains("the user's")
    );
    assert!(
        refused(daemon.execute(edit(None, None, Some(vec!["daily".into()]), None)))
            .contains("daily:08:00")
    );
    assert!(
        refused(daemon.execute(edit(None, None, Some(vec!["landed".into()]), None)))
            .contains("unknown subscription")
    );
    assert_eq!(
        daemon
            .execute(edit(
                Some("Host"),
                Some(None),
                Some(vec!["daily:08:00".into()]),
                None
            ))
            .unwrap()
            .len(),
        1
    );
    let role = daemon
        .journal
        .role(&ws, "role:check-host")
        .unwrap()
        .unwrap();
    assert_eq!(role.name, "Host");
    assert_eq!(role.model, None, "model: null restores the default");
    assert_eq!(role.subscriptions, vec!["daily:08:00"]);
    assert_eq!(role.batch_minutes, 10);
    // The same values again change nothing.
    assert!(daemon
        .execute(edit(Some("Host"), None, None, None))
        .unwrap()
        .is_empty());
    // The Coordinator is edited like any role, keeping its built-in flag.
    daemon
        .execute(Command::RoleEdit {
            workspace_id: ws.clone(),
            role_id: COORDINATOR_ROLE.into(),
            name: None,
            charter: None,
            subscriptions: None,
            batch_minutes: None,
            model: None,
            budget_wakes: Some(60),
            budget_tokens: None,
            stale_after_days: None,
            idle_minutes: None,
            keep_awake: None,
            memory_dir: None,
            refresh_at: None,
            refresh_turns: None,
            refresh_tokens: None,
            by: None,
        })
        .unwrap();
    let coordinator = daemon.journal.role(&ws, COORDINATOR_ROLE).unwrap().unwrap();
    assert!(coordinator.builtin);
    assert_eq!(coordinator.budget_wakes, 60);
}

#[test]
fn state_saves_check_structure_cap_and_secrets() {
    let root = Root::new("save");
    let ws = root.workspace();
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "plan");
    create(&mut daemon, &ws, "check-host", None).unwrap();

    let saved = save(&mut daemon, &ws, "check-host", V1, Some("agent-3")).unwrap();
    assert_eq!((saved.version, saved.saved), (1, true));
    let state = daemon
        .journal
        .role(&ws, "role:check-host")
        .unwrap()
        .unwrap()
        .state
        .unwrap();
    assert_eq!((state.version, state.by.as_str()), (1, "agent-3"));
    // CRLF and trailing spaces are the same text: nothing new.
    let again = save(
        &mut daemon,
        &ws,
        "check-host",
        &V1.replace('\n', "  \r\n"),
        None,
    )
    .unwrap();
    assert_eq!((again.version, again.saved), (1, false));

    let before = count(&daemon, "role-state-saved");
    let no_date = V1.replace("  verified: 2026-10-20\n", "");
    assert!(
        refused(save(&mut daemon, &ws, "check-host", &no_date, None))
            .contains("no 'verified: YYYY-MM-DD' line")
    );
    let big = V1.replace(
        "- Watch the disk on the host.\n",
        &"- Watch the disk on the host, again and again.\n".repeat(720),
    );
    assert!(big.len() > 33 * 1024, "{}", big.len());
    assert!(refused(save(&mut daemon, &ws, "check-host", &big, None))
        .contains("over the 32768-byte cap"));
    let secret = V1.replace(
        "- Watch the disk on the host.",
        "- Use ghp_abcdefghijklmnopqrstuvwxyz0123456789 to pull.",
    );
    let why = refused(save(&mut daemon, &ws, "check-host", &secret, None));
    assert!(why.contains("API token") && !why.contains("ghp_"), "{why}");
    assert_eq!(
        count(&daemon, "role-state-saved"),
        before,
        "refused saves journal nothing"
    );
    // About 20 KiB is under the cap: it saves.
    let long = V1.replace(
        "- Watch the disk on the host.\n",
        &"- Watch the disk on the host, again and again.\n".repeat(440),
    );
    assert!(
        (20 * 1024..ROLE_STATE_MAX).contains(&long.len()),
        "{}",
        long.len()
    );
    let saved = save(&mut daemon, &ws, "check-host", &long, None).unwrap();
    assert_eq!((saved.version, saved.saved), (2, true));
    assert!(refused(save(&mut daemon, &ws, "nobody", V1, None)).contains("no role role:nobody"));
}

/// A state line quoting code next to a secret-like name saves; a real-looking
/// value in the same place is still refused (Coordinator save, 2026-12-12).
#[test]
fn state_saves_accept_code_next_to_secret_names() {
    let root = Root::new("code");
    let ws = root.workspace();
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "plan");
    create(&mut daemon, &ws, "check-host", None).unwrap();

    let code = V1.replace(
        "- Watch the disk on the host.",
        "- False hits on `x_secret = some_ident` and `secret_files_on_origin: Vec::new()`: fixed.",
    );
    let saved = save(&mut daemon, &ws, "check-host", &code, None).unwrap();
    assert_eq!((saved.version, saved.saved), (1, true));
    let literal = V1.replace(
        "- Watch the disk on the host.",
        "- The dev one is x_secret = Xk9pL2mQ8vR4tY for now.",
    );
    let why = refused(save(&mut daemon, &ws, "check-host", &literal, None));
    assert!(why.contains("secret") && !why.contains("Xk9p"), "{why}");
}

#[test]
fn decisions_are_append_only() {
    let root = Root::new("append");
    let ws = root.workspace();
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "plan");
    save(&mut daemon, &ws, "coordinator", V1, None).unwrap();
    // Appending a decision and changing Facts and Open items is fine.
    let v2 = v2().replace("  verified: 2026-11-01\n", "  verified: 2026-11-02\n");
    assert_eq!(
        save(&mut daemon, &ws, "coordinator", &v2, None)
            .unwrap()
            .version,
        2
    );

    let rewritten = v2.replace("Power off after 30", "Power off after 60");
    let why = refused(save(&mut daemon, &ws, "coordinator", &rewritten, None));
    assert!(
        why.contains("append-only") && why.contains("decision 1 of 2"),
        "{why}"
    );
    let dropped = v2.replace("  It matches when plans run.\n", "");
    assert!(
        refused(save(&mut daemon, &ws, "coordinator", &dropped, None)).contains("decision 2 of 2")
    );
    let removed = v2.replace(
        "- 2026-11-01 14:27 · Power off after 30 idle minutes: the host costs by the hour.\n",
        "",
    );
    assert!(refused(save(&mut daemon, &ws, "coordinator", &removed, None)).contains("append-only"));
    // An agent is held to the same rule.
    assert!(refused(save(
        &mut daemon,
        &ws,
        "coordinator",
        &removed,
        Some("agent-9")
    ))
    .contains("append-only"));
}

#[test]
fn revert_restores_a_version_as_the_next_and_history_shows_diffs() {
    let root = Root::new("revert");
    let ws = root.workspace();
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "plan");
    save(&mut daemon, &ws, "coordinator", V1, None).unwrap();
    save(&mut daemon, &ws, "coordinator", &v2(), None).unwrap();

    assert!(refused(daemon.revert_role_state(
        &ws,
        "coordinator",
        1,
        Some(AgentId("agent-2".into()))
    ))
    .contains("only the user"));
    assert!(
        refused(daemon.revert_role_state(&ws, "coordinator", 7, None))
            .contains("no state version 7")
    );
    assert!(
        refused(daemon.revert_role_state(&ws, "coordinator", 2, None))
            .contains("already the current")
    );
    let reverted = daemon
        .revert_role_state(&ws, "coordinator", 1, None)
        .unwrap();
    assert_eq!(reverted.version, 3);
    let state = daemon
        .journal
        .role(&ws, COORDINATOR_ROLE)
        .unwrap()
        .unwrap()
        .state
        .unwrap();
    assert_eq!((state.body.as_str(), state.reverted_from), (V1, Some(1)));
    // After the revert, appending to version 1's Decisions is fine again.
    assert_eq!(
        save(&mut daemon, &ws, "coordinator", &v2(), None)
            .unwrap()
            .version,
        4
    );

    let history = daemon.role_history(&ws, "coordinator").unwrap();
    let versions: Vec<u32> = history.versions.iter().map(|v| v.state.version).collect();
    assert_eq!(versions, vec![4, 3, 2, 1], "newest first");
    let v2_diff = &history.versions[2].diff;
    assert_eq!(
        v2_diff,
        &vec![
            RoleDiffLine {
                kind: RoleDiffKind::Heading,
                text: "## Decisions".into()
            },
            RoleDiffLine {
                kind: RoleDiffKind::Added,
                text: "- 2026-11-02 · Keep the 08-23h schedule.".into()
            },
            RoleDiffLine {
                kind: RoleDiffKind::Added,
                text: "  It matches when plans run.".into()
            },
            RoleDiffLine {
                kind: RoleDiffKind::Heading,
                text: "## Open items".into()
            },
            RoleDiffLine {
                kind: RoleDiffKind::Removed,
                text: "- Watch the disk on the host.".into()
            },
            RoleDiffLine {
                kind: RoleDiffKind::Added,
                text: "- Watch the free disk on the host.".into()
            },
        ]
    );
    // The first version adds everything.
    assert!(history.versions[3]
        .diff
        .iter()
        .all(|line| line.kind != RoleDiffKind::Removed));
    let log = daemon
        .role_show(&ws, "coordinator", true, false)
        .unwrap()
        .log;
    let whats: Vec<&str> = log.iter().map(|entry| entry.what.as_str()).collect();
    assert_eq!(
        whats,
        vec![
            "created",
            "state-saved",
            "state-saved",
            "state-saved",
            "state-saved"
        ]
    );
    assert_eq!(log[3].text, "state version 3: reverted to version 1");
}

#[test]
fn the_state_file_is_written_for_a_wake_and_read_back_on_save() {
    let root = Root::new("file");
    let ws = root.workspace();
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "plan");
    let missing = refused(daemon.save_role_state(&ws, "coordinator", None, None));
    assert!(missing.contains("cannot read the state file"), "{missing}");

    let path = daemon
        .prepare_role_state_file(&ws, COORDINATOR_ROLE)
        .unwrap();
    assert!(path.ends_with(format!("{}/coordinator.md", workspace_folder(&ws))));
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        state_template("Coordinator")
    );
    let info = daemon.role_show(&ws, "coordinator", false, false).unwrap();
    assert_eq!(info.state_file, path.display().to_string());
    assert_eq!(info.state_body, state_template("Coordinator"));

    std::fs::write(&path, V1).unwrap();
    let saved = daemon
        .save_role_state(&ws, "coordinator", None, Some(AgentId("agent-1".into())))
        .unwrap();
    assert_eq!((saved.version, saved.saved), (1, true));
    // The next wake starts from the saved version.
    std::fs::write(&path, "scribbled").unwrap();
    daemon
        .prepare_role_state_file(&ws, COORDINATOR_ROLE)
        .unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), V1);
    std::fs::remove_dir_all(daemon.roles_root()).ok();
}

#[test]
fn the_structure_is_fixed() {
    let today = "2026-11-05";
    let parsed = parse_state(V1, today).unwrap();
    assert_eq!(parsed.facts.len(), 2);
    assert_eq!(
        parsed.facts[0].verify.as_deref(),
        Some("sambl check-host status")
    );
    assert_eq!(parsed.facts[1].stale_days, Some(30));
    assert_eq!(parsed.decisions.len(), 1);
    assert_eq!(parsed.open_items, vec!["Watch the disk on the host."]);
    assert!(
        parse_state(&state_template("Coordinator"), today).is_ok(),
        "empty sections are fine"
    );

    let cases = [
        (
            V1.replace("## Open items\n", ""),
            "no ## Open items section",
        ),
        (
            V1.replace("## Decisions", "## Notes"),
            "unknown section 'Notes'",
        ),
        (format!("Intro text\n{V1}"), "text before ## Facts"),
        (
            V1.replace("## Facts", "## Open items").replacen(
                "## Open items\n- Watch",
                "## Facts\n- Watch",
                1,
            ),
            "comes before",
        ),
        (format!("{V1}\n## Facts\n"), "comes twice"),
        (
            V1.replace("- 2026-11-01 14:27 ·", "- Nov 1 ·"),
            "a decision starts with its date",
        ),
        (
            V1.replace("verified: 2026-10-20", "verified: 2026-13-01"),
            "is not a date",
        ),
        (
            V1.replace("verified: 2026-10-20", "verified: 2027-01-01"),
            "verified in the future",
        ),
        (
            V1.replace("stale: 30d", "stale: soon"),
            "is not a number of days",
        ),
        (
            V1.replace("  stale: 30d\n", "  stale: 30d\n  verified: 2026-10-21\n"),
            "two 'verified:' lines",
        ),
        (
            V1.replace("- Watch the disk", "Watch the disk"),
            "is not a list item",
        ),
    ];
    for (body, expected) in cases {
        let why = parse_state(&body, today).unwrap_err();
        assert!(why.contains(expected), "{expected}: {why}");
    }
    // Verified "tomorrow" is a time zone ahead, not the future.
    assert!(parse_state(&V1.replace("2026-10-20", "2026-11-06"), today).is_ok());
}

#[test]
fn subscriptions_and_folders_are_checked() {
    assert_eq!(
        validate_subscriptions(&["plan-landed, daily:08:00".into(), "plan-landed".into()]).unwrap(),
        vec!["plan-landed", "daily:08:00"]
    );
    assert!(validate_subscriptions(&["daily:25:00".into()]).is_err());
    assert!(validate_subscriptions(&["plan-landed:x".into()])
        .unwrap_err()
        .contains("takes no argument"));
    let folder = workspace_folder("root:c:/users/me/acme booking");
    assert!(folder.starts_with("acme-booking-"), "{folder}");
    assert_ne!(folder, workspace_folder("root:d:/acme booking"));
}

#[test]
fn snapshots_name_role_runs_and_the_coordinator_log_lists_release_pushes() {
    let root = Root::new("pushlog");
    let ws = root.workspace();
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "plan");
    let snapshot = daemon.snapshot().unwrap();
    let coordinator = snapshot
        .roles
        .iter()
        .find(|role| role.workspace_id == ws && role.id == COORDINATOR_ROLE)
        .unwrap();
    assert_eq!(
        coordinator.run_id,
        Some(crate::role_panes::role_run_id(&ws, COORDINATOR_ROLE))
    );
    // Journaled roles carry none.
    assert!(daemon
        .journal
        .roles()
        .unwrap()
        .iter()
        .all(|role| role.run_id.is_none()));

    let at = (Daemon::now_millis() + 1_000).to_string();
    for workspace in [ws.clone(), "root:c:/elsewhere".to_string()] {
        daemon
            .journal
            .append(&Event::ReleasePushed {
                workspace_id: workspace,
                repo: String::new(),
                base_branch: "main".into(),
                from: "1111111aaaa".into(),
                to: "2222222bbbb".into(),
                plans: vec![RunId("run-1".into())],
                by: "user".into(),
                at: at.clone(),
                target_branch: None,
                brief_id: None,
            })
            .unwrap();
    }
    let log = daemon
        .role_show(&ws, "coordinator", true, false)
        .unwrap()
        .log;
    let pushes: Vec<&RoleLogEntry> = log
        .iter()
        .filter(|entry| entry.what == "release-pushed")
        .collect();
    assert_eq!(pushes.len(), 1, "{log:?}");
    assert_eq!(
        pushes[0].text,
        "pushed main of the repo: 1111111..2222222 (1 plan)"
    );
    assert_eq!(log.last().unwrap().what, "release-pushed");
}

/// Rules and promises as the booking Coordinator keeps them (ADR-008
/// amendment of 2026-11-21).
const RULES: &str = "## Rules and promises
- rule · Workers never touch production; prod writes need the user's OK.
  since: 2026-11-01
  source: kn-311943
- priority · Booking before admin work.
  since: 2026-11-02
- promise · Svea live for Korslycke on 21-22 Nov.
  since: 2026-11-03
  due: 2026-11-22
  source: message-311917

";

/// `V1` with Rules and promises first.
fn with_rules() -> String {
    V1.replacen("## Facts", &format!("{RULES}## Facts"), 1)
}

/// `n` dated decisions, numbered from 1.
fn decisions(n: usize) -> String {
    (1..=n)
        .map(|i| format!("- 2026-11-{:02} · Decision {i}.\n", 1 + i % 20))
        .collect()
}

/// A Coordinator state with `n` decisions and Rules and promises.
fn many_decisions(n: usize) -> String {
    format!(
        "# Coordinator: state\n\n{RULES}## Facts\n- Plans land in order.\n  verified: 2026-11-01\n\n## Decisions\n{}\n## Open items\n- Ask about releases.\n",
        decisions(n)
    )
}

#[test]
fn rules_and_promises_come_first_and_never_go_stale() {
    let today = "2026-11-21";
    let parsed = parse_state(&with_rules(), today).unwrap();
    assert_eq!(parsed.rules.len(), 3);
    assert_eq!(
        parsed.rules[0],
        Rule {
            kind: "rule".into(),
            text: "Workers never touch production; prod writes need the user's OK.".into(),
            since: "2026-11-01".into(),
            source: Some("kn-311943".into()),
            due: None,
        }
    );
    assert_eq!(parsed.rules[1].kind, "priority");
    assert_eq!(parsed.rules[2].due.as_deref(), Some("2026-11-22"));
    assert_eq!((parsed.facts.len(), parsed.decisions.len()), (2, 1));
    // A rule from long ago is no less current: no verified date, no age.
    let old = with_rules().replace("since: 2026-11-02", "since: 2020-01-01");
    assert_eq!(
        parse_state(&old, today).unwrap().rules[1].since,
        "2020-01-01"
    );
    // A three-section file and the new template parse as they are.
    assert!(parse_state(V1, today).unwrap().rules.is_empty());
    assert!(parse_state(&state_template("Coordinator"), today).is_ok());

    let cases = [
        (
            V1.replace("## Open items", &format!("{RULES}## Open items")),
            "it is the first section",
        ),
        (
            with_rules().replace("  since: 2026-11-02\n", ""),
            "no 'since: YYYY-MM-DD' line",
        ),
        (
            with_rules().replace("- priority ·", "- note ·"),
            "starts with its kind",
        ),
        (
            with_rules().replace("- priority · Booking", "- priority Booking"),
            "starts with its kind",
        ),
        (
            with_rules().replace("since: 2026-11-02", "verified: 2026-11-02"),
            "never go stale",
        ),
        (
            with_rules().replace("since: 2026-11-02", "since: 2027-01-01"),
            "in the future",
        ),
        (
            with_rules().replace("due: 2026-11-22", "due: soon"),
            "is not a date",
        ),
        (
            with_rules().replace(
                "  source: kn-311943\n",
                "  source: kn-311943\n  source: kn-1\n",
            ),
            "two 'source:' lines",
        ),
        (format!("Intro text\n{}", with_rules()), "text before"),
    ];
    for (body, expected) in cases {
        let why = parse_state(&body, today).unwrap_err();
        assert!(why.contains(expected), "{expected}: {why}");
    }
}

#[test]
fn a_changed_or_dropped_rule_needs_a_new_decision() {
    let root = Root::new("rules");
    let ws = root.workspace();
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "plan");
    // Old three-section versions take Rules and promises without a Decision.
    save(&mut daemon, &ws, "coordinator", V1, None).unwrap();
    let rules = with_rules();
    assert_eq!(
        save(
            &mut daemon,
            &ws,
            "coordinator",
            &rules,
            Some("role:coordinator")
        )
        .unwrap()
        .version,
        2
    );

    let changed = rules.replace("Booking before admin", "Admin before booking");
    for by in [None, Some("role:coordinator")] {
        let why = refused(save(&mut daemon, &ws, "coordinator", &changed, by));
        assert!(
            why.contains("the priority 'Booking before admin work.'")
                && why.contains("without a Decision"),
            "{why}"
        );
    }
    let dropped = rules.replace(
        "- priority · Booking before admin work.\n  since: 2026-11-02\n",
        "",
    );
    assert!(
        refused(save(&mut daemon, &ws, "coordinator", &dropped, None))
            .contains("without a Decision")
    );
    let moved_due = rules.replace("due: 2026-11-22", "due: 2026-11-29");
    assert!(
        refused(save(&mut daemon, &ws, "coordinator", &moved_due, None))
            .contains("the promise 'Svea live")
    );

    // With a dated Decision in the same save it passes.
    let decided = changed.replace(
        "the host costs by the hour.\n",
        "the host costs by the hour.\n- 2026-11-21 · Admin before booking: the user said so in brief-1.\n",
    );
    assert_eq!(
        save(&mut daemon, &ws, "coordinator", &decided, None)
            .unwrap()
            .version,
        3
    );
    // Adding a rule needs none; neither does reordering.
    let added = decided.replace(
        "## Facts",
        "- rule · Never --force.\n  since: 2026-11-21\n\n## Facts",
    );
    assert_eq!(
        save(&mut daemon, &ws, "coordinator", &added, None)
            .unwrap()
            .version,
        4
    );
}

#[test]
fn the_cap_counts_facts_and_open_items_only() {
    let root = Root::new("cap");
    let ws = root.workspace();
    let mut daemon = Daemon::in_memory().unwrap();
    plan(&mut daemon, &root, "plan");
    // 20 KiB of rules and 120 decisions: over the old whole-file cap.
    let long_rules: String = (0..700)
        .map(|i| format!("- rule · Standing rule number {i}, which the user stated once and which stays true.\n  since: 2026-11-01\n"))
        .collect();
    let body = many_decisions(120).replace(
        "## Rules and promises\n",
        &format!("## Rules and promises\n{long_rules}"),
    );
    assert!(body.len() > 2 * ROLE_STATE_MAX, "{}", body.len());
    let parsed = validate_save(&normalize_state(&body), None, "2026-11-21").unwrap();
    assert!(parsed.capped_bytes < 200, "{}", parsed.capped_bytes);
    assert_eq!(
        save(&mut daemon, &ws, "coordinator", &body, None)
            .unwrap()
            .version,
        1
    );

    let big = body.replace(
        "- Ask about releases.\n",
        &"- Ask about releases, again and again.\n".repeat(1000),
    );
    let why = refused(save(&mut daemon, &ws, "coordinator", &big, None));
    assert!(
        why.contains("Facts and Open items are")
            && why.contains(&format!("over the {ROLE_STATE_MAX}-byte cap")),
        "{why}"
    );
}

#[test]
fn decisions_past_the_window_are_archived_and_nothing_is_lost() {
    let dir = sambl_natives::scratch::TempGuard::unique("roles-archive");
    let root = dir.join("ws");
    std::fs::create_dir_all(&root).unwrap();
    let journal = dir.join("journal.db");
    let mut daemon = Daemon::open(&journal).unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: "plan".into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let ws = workspace_key(&root.to_string_lossy(), &RunId(String::new()));
    let all: Vec<String> = (1..=100)
        .map(|i| format!("2026-11-{:02} · Decision {i}.", 1 + i % 20))
        .collect();
    let agent = Some("role:coordinator");
    save(&mut daemon, &ws, "coordinator", &many_decisions(60), agent).unwrap();
    assert!(
        daemon
            .archive_role_decisions(&ws, COORDINATOR_ROLE)
            .unwrap()
            .is_empty(),
        "60 live decisions stay"
    );
    save(&mut daemon, &ws, "coordinator", &many_decisions(100), agent).unwrap();

    let seqs = daemon
        .archive_role_decisions(&ws, COORDINATOR_ROLE)
        .unwrap();
    assert_eq!(seqs.len(), 2, "the archive and the new version");
    assert_eq!(count(&daemon, "role-decisions-archived"), 1);
    let state = daemon
        .journal
        .role(&ws, COORDINATOR_ROLE)
        .unwrap()
        .unwrap()
        .state
        .unwrap();
    assert_eq!((state.version, state.by.as_str()), (3, "daemon"));
    assert!(
        state
            .body
            .contains("## Decisions\n- (60 earlier decisions: sambl role state --decisions)\n- 2026-11-02 · Decision 61.\n"),
        "{}",
        state.body
    );
    assert!(state.body.contains(RULES), "the other sections stay");
    let parsed = parse_state(&state.body, "2026-11-21").unwrap();
    assert_eq!(
        (parsed.archived, parsed.decisions.len()),
        (60, ROLE_DECISIONS_KEEP)
    );
    let info = daemon.role_show(&ws, "coordinator", false, true).unwrap();
    assert_eq!(info.decisions_archived, all[..60].to_vec());
    assert_eq!(info.decisions_live, all[60..].to_vec());

    // Append-only on the live window: adding passes, the counting item and
    // the live decisions stay as they are.
    let next = state.body.replace(
        "## Open items",
        "- 2026-11-21 · Decision 101.\n\n## Open items",
    );
    assert_eq!(
        save(&mut daemon, &ws, "coordinator", &next, agent)
            .unwrap()
            .version,
        4
    );
    let unmarked = next.replace(
        "- (60 earlier decisions: sambl role state --decisions)\n",
        "",
    );
    assert!(
        refused(save(&mut daemon, &ws, "coordinator", &unmarked, agent)).contains("is Sambl's")
    );
    let recounted = next.replace("(60 earlier", "(10 earlier");
    assert!(
        refused(save(&mut daemon, &ws, "coordinator", &recounted, None)).contains("is Sambl's")
    );
    let rewritten = next.replace("Decision 61.", "Decision sixty-one.");
    assert!(
        refused(save(&mut daemon, &ws, "coordinator", &rewritten, agent)).contains("append-only")
    );
    assert!(
        daemon
            .archive_role_decisions(&ws, COORDINATOR_ROLE)
            .unwrap()
            .is_empty(),
        "41 live: no archive"
    );

    // History and the log show the archive.
    let history = daemon.role_history(&ws, "coordinator").unwrap();
    assert_eq!(history.archived.len(), 1);
    assert_eq!(history.archived[0].lines, all[..60].to_vec());
    let log = daemon
        .role_show(&ws, "coordinator", true, false)
        .unwrap()
        .log;
    assert!(log.iter().any(|entry| entry.what == "decisions-archived"
        && entry.text.starts_with("60 decisions archived")));

    // A revert to the version before the archive archives nothing twice.
    daemon
        .revert_role_state(&ws, "coordinator", 2, None)
        .unwrap();
    daemon
        .archive_role_decisions(&ws, COORDINATOR_ROLE)
        .unwrap();
    assert_eq!(count(&daemon, "role-decisions-archived"), 1);
    let info = daemon.role_show(&ws, "coordinator", false, true).unwrap();
    assert_eq!(info.decisions_archived, all[..60].to_vec());
    assert_eq!(info.decisions_live, all[60..].to_vec());

    // The journal replays it.
    drop(daemon);
    let mut daemon = Daemon::open(&journal).unwrap();
    let info = daemon.role_show(&ws, "coordinator", false, true).unwrap();
    assert_eq!(
        [info.decisions_archived, info.decisions_live].concat(),
        all,
        "every decision, in order"
    );
    let state = info.role.state.unwrap();
    assert!(state.body.len() < ROLE_STATE_MAX, "{}", state.body.len());
    assert!(state.body.contains("- (60 earlier decisions"));
}

/// A workspace whose Coordinator was journaled with `charter` (an older
/// daemon), and no plan of its own yet.
fn coordinator_with(daemon: &mut Daemon, root: &Root, charter: &str) -> String {
    let other = Root::new("charter-base");
    plan(daemon, &other, "elsewhere");
    let mut run = daemon.snapshot().unwrap().runs.remove(0);
    run.id = RunId("run-charter".into());
    run.root = root.path();
    daemon.journal.append(&Event::RunCreated { run }).unwrap();
    let ws = root.workspace();
    let mut role = daemon
        .journal
        .role(&other.workspace(), COORDINATOR_ROLE)
        .unwrap()
        .unwrap();
    role.workspace_id = ws.clone();
    role.charter = charter.into();
    daemon.journal.append(&Event::RoleCreated { role }).unwrap();
    ws
}

fn charter_briefs(daemon: &Daemon) -> Vec<Brief> {
    daemon
        .journal
        .briefs()
        .unwrap()
        .into_iter()
        .filter(|brief| brief.kind.as_deref() == Some(BRIEF_KIND_ROLE_CHARTER))
        .collect()
}

/// Charter v2 (2026-11-22): a Coordinator still holding any older built-in
/// charter, whatever its line ends and trailing spaces, gets the new one by
/// the daemon (a `RoleEdited` its log names as the daemon's) and no brief;
/// the new charter has the approved lines and fits the charter cap.
#[test]
fn an_older_built_in_charter_is_swapped_for_charter_v2() {
    assert!(COORDINATOR_CHARTER.len() <= ROLE_CHARTER_MAX);
    assert!(COORDINATOR_CHARTER.len() > 4096, "why the cap grew");
    for line in [
        "It never edits code, commits or merges; code changes go through plans. It never pushes except as below.",
        "- The user's decisions: decisions the user makes anywhere",
        "Run `sambl role save` right after. When a reported decision conflicts with a saved rule, ask the user.",
        "- Knowledge: propose, edit, verify and retire workspace knowledge",
        "It keeps its state file current: Rules and promises (never stale)",
        "the state file wins for rules, promises and decisions",
        "Production (approved by the user on 2026-11-22):",
        "Never `--force`, never a branch the user did not configure.",
        "Workers never touch production.",
    ] {
        assert!(COORDINATOR_CHARTER.contains(line), "charter v2 has: {line}");
    }
    for (n, old) in OLD_COORDINATOR_CHARTERS.iter().enumerate() {
        let root = Root::new(&format!("charter-old-{n}"));
        let mut daemon = Daemon::in_memory().unwrap();
        let held = format!("{}  \n", old.replace('\n', "\r\n"));
        let ws = coordinator_with(&mut daemon, &root, &held);
        assert!(is_old_builtin_charter(&held));
        let edits = count(&daemon, "role-edited");
        let seqs = daemon.ensure_coordinator(&ws).unwrap();
        assert_eq!(seqs.len(), 1, "text {n}");
        assert_eq!(count(&daemon, "role-edited"), edits + 1);
        let role = daemon.journal.role(&ws, COORDINATOR_ROLE).unwrap().unwrap();
        assert_eq!(role.charter, COORDINATOR_CHARTER);
        assert!(charter_briefs(&daemon).is_empty(), "text {n}");
        let log = daemon
            .role_show(&ws, "coordinator", true, false)
            .unwrap()
            .log;
        let last = log.last().unwrap();
        assert_eq!(last.by, "daemon", "{log:?}");
        assert!(last.text.contains("the user's decisions"), "{log:?}");
        // Up to date: nothing more.
        assert!(daemon.ensure_coordinator(&ws).unwrap().is_empty());
    }
}

/// A Coordinator charter the user edited from an older built-in text is
/// kept; the user gets one brief offering the lines it lacks (Apply / Keep
/// mine), not again on the next look nor after a daemon restart, and Apply
/// puts the new built-in charter in. A charter the user edited from charter
/// v2 itself gets no brief.
#[test]
fn an_edited_charter_is_kept_and_the_user_is_offered_the_new_lines_once() {
    let root = Root::new("charter-edited");
    let mut daemon = Daemon::in_memory().unwrap();
    let mine = format!(
        "{COORDINATOR_CHARTER_2026_11_21}\n- Mornings: summarize the night's checks at 08:00."
    );
    let ws = coordinator_with(&mut daemon, &root, &mine);
    assert!(!is_old_builtin_charter(&mine));
    let edits = count(&daemon, "role-edited");
    daemon.ensure_coordinator(&ws).unwrap();
    let role = daemon.journal.role(&ws, COORDINATOR_ROLE).unwrap().unwrap();
    assert_eq!(role.charter, mine, "the user's charter is kept");
    assert_eq!(count(&daemon, "role-edited"), edits);
    let briefs = charter_briefs(&daemon);
    assert_eq!(briefs.len(), 1);
    let brief = &briefs[0];
    assert_eq!(brief.to, BriefTarget::User);
    assert_eq!(brief.from, BRIEF_FROM_DAEMON);
    assert_eq!(
        brief.run_id,
        Some(crate::role_panes::role_run_id(&ws, COORDINATOR_ROLE))
    );
    let actions: Vec<&str> = brief.actions.iter().map(|a| a.label.as_str()).collect();
    assert_eq!(actions, ["Apply", "Keep mine"]);
    let BriefBlock::Markdown { text } = &brief.blocks[0] else {
        panic!("{brief:?}")
    };
    assert!(text.contains("The user's decisions:"), "{text}");
    assert!(text.contains("Production (approved by the user"), "{text}");
    // Lines the user's charter has already are not offered.
    assert!(!text.contains("Routing:"), "{text}");
    assert!(!text.contains("It asks the user"), "{text}");

    // Asked once: not on the next look, nor after a restart.
    daemon.ensure_coordinator(&ws).unwrap();
    daemon.briefs.daemon.charters_checked.clear();
    daemon.ensure_coordinator(&ws).unwrap();
    assert_eq!(charter_briefs(&daemon).len(), 1);

    daemon
        .execute(Command::BriefAnswer {
            brief_id: brief.id.clone(),
            answer: BriefAnswer {
                action: Some("apply".into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    let role = daemon.journal.role(&ws, COORDINATOR_ROLE).unwrap().unwrap();
    assert_eq!(role.charter, COORDINATOR_CHARTER);
    assert_eq!(count(&daemon, "role-edited"), edits + 1);

    // An edit of charter v2 itself stands, with no brief.
    let edited = format!("{COORDINATOR_CHARTER}\n- Keep it short.");
    daemon
        .execute(Command::RoleEdit {
            workspace_id: ws.clone(),
            role_id: COORDINATOR_ROLE.into(),
            name: None,
            charter: Some(edited.clone()),
            subscriptions: None,
            batch_minutes: None,
            model: None,
            budget_wakes: None,
            budget_tokens: None,
            stale_after_days: None,
            idle_minutes: None,
            keep_awake: None,
            refresh_at: None,
            refresh_turns: None,
            refresh_tokens: None,
            memory_dir: None,
            by: None,
        })
        .unwrap();
    daemon.briefs.daemon.charters_checked.clear();
    daemon.ensure_coordinator(&ws).unwrap();
    let role = daemon.journal.role(&ws, COORDINATOR_ROLE).unwrap().unwrap();
    assert_eq!(role.charter, edited.trim());
    assert_eq!(charter_briefs(&daemon).len(), 1);
}

/// Keep mine: the brief closes, the charter stays, and the offer is not
/// made again.
#[test]
fn keep_mine_keeps_the_edited_charter_for_good() {
    let root = Root::new("charter-keep");
    let mut daemon = Daemon::in_memory().unwrap();
    let mine = format!("{COORDINATOR_CHARTER_2026_11_18}\n- Never wake me at night.");
    let ws = coordinator_with(&mut daemon, &root, &mine);
    daemon.ensure_coordinator(&ws).unwrap();
    let brief = charter_briefs(&daemon).remove(0);
    daemon
        .execute(Command::BriefAnswer {
            brief_id: brief.id.clone(),
            answer: BriefAnswer {
                action: Some("keep".into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    assert_eq!(
        daemon.journal.brief(&brief.id).unwrap().unwrap().status,
        BriefStatus::Answered
    );
    daemon.briefs.daemon.charters_checked.clear();
    daemon.ensure_coordinator(&ws).unwrap();
    let role = daemon.journal.role(&ws, COORDINATOR_ROLE).unwrap().unwrap();
    assert_eq!(role.charter, mine);
    assert_eq!(charter_briefs(&daemon).len(), 1);
}
