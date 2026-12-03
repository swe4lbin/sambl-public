//! Schema 6: the role tables (ADR-008). Role events project into `roles`
//! (definition with the latest state) and `role_states` (every version),
//! replay to the same rows, and a schema-5 journal that already holds role
//! events gets them projected by the migration.
use super::*;
use sambl_wire::*;

fn role(id: &str, workspace: &str, name: &str) -> Role {
    Role {
        id: id.into(),
        workspace_id: workspace.into(),
        name: name.into(),
        charter: "Owns things.".into(),
        subscriptions: vec!["plan-landed".into()],
        batch_minutes: 5,
        model: None,
        budget_wakes: 20,
        budget_tokens: 500_000,
        stale_after_days: 7,
        idle_minutes: 2,
        keep_awake: None,
        memory_dir: None,
        refresh_at: ROLE_REFRESH_AT.into(),
        refresh_turns: ROLE_REFRESH_TURNS,
        refresh_tokens: ROLE_REFRESH_TOKENS,
        builtin: id == COORDINATOR_ROLE,
        created_by: "user".into(),
        created_at: "1".into(),
        updated_at: "1".into(),
        state: None,
        last_wake: None,
        run_id: None,
    }
}

fn saved(workspace: &str, role_id: &str, version: u32, body: &str) -> Event {
    Event::RoleStateSaved {
        workspace_id: workspace.into(),
        role_id: role_id.into(),
        version,
        body: body.into(),
        by: "user".into(),
        at: version.to_string(),
        reverted_from: (version == 3).then_some(1),
    }
}

/// Two workspaces: a Coordinator with three state versions and an edited
/// second role in `w1`, a Coordinator in `w2`.
fn events() -> Vec<Event> {
    vec![
        Event::RoleCreated {
            role: role("role:check-host", "root:c:/w1", "Check host"),
        },
        Event::RoleCreated {
            role: role(COORDINATOR_ROLE, "root:c:/w1", "Coordinator"),
        },
        Event::RoleCreated {
            role: role(COORDINATOR_ROLE, "root:c:/w2", "Coordinator"),
        },
        saved("root:c:/w1", COORDINATOR_ROLE, 1, "one"),
        saved("root:c:/w1", COORDINATOR_ROLE, 2, "two"),
        // An edit after saves keeps the state.
        Event::RoleEdited {
            role: Role {
                budget_wakes: 60,
                ..role(COORDINATOR_ROLE, "root:c:/w1", "Coordinator")
            },
        },
        saved("root:c:/w1", COORDINATOR_ROLE, 3, "one"),
        Event::RoleEdited {
            role: role("role:check-host", "root:c:/w1", "Host"),
        },
    ]
}

fn check(j: &Journal) {
    let roles = j.roles().unwrap();
    let ids: Vec<(&str, &str)> = roles
        .iter()
        .map(|role| (role.workspace_id.as_str(), role.id.as_str()))
        .collect();
    assert_eq!(
        ids,
        vec![
            ("root:c:/w1", COORDINATOR_ROLE),
            ("root:c:/w1", "role:check-host"),
            ("root:c:/w2", COORDINATOR_ROLE),
        ],
        "by workspace, the Coordinator first"
    );
    let coordinator = &roles[0];
    assert_eq!(coordinator.budget_wakes, 60);
    let state = coordinator.state.as_ref().unwrap();
    assert_eq!(
        (state.version, state.body.as_str(), state.reverted_from),
        (3, "one", Some(1))
    );
    assert_eq!(roles[1].name, "Host");
    assert!(roles[1].state.is_none());
    let versions: Vec<u32> = j
        .role_states("root:c:/w1", COORDINATOR_ROLE)
        .unwrap()
        .iter()
        .map(|state| state.version)
        .collect();
    assert_eq!(versions, vec![1, 2, 3]);
    assert!(j
        .role_states("root:c:/w2", COORDINATOR_ROLE)
        .unwrap()
        .is_empty());
    assert_eq!(j.roles_of("root:c:/w2").unwrap().len(), 1);
    assert_eq!(
        j.role("root:c:/w1", "role:check-host")
            .unwrap()
            .unwrap()
            .name,
        "Host"
    );
    // The snapshot carries every role with its latest state only.
    let snapshot = j.snapshot().unwrap();
    assert_eq!(snapshot.roles, roles);
    assert_eq!(j.recent_snapshot(50).unwrap().roles, roles);
}

#[test]
fn role_events_project_and_replay_to_the_same_rows() {
    let mut j = Journal::open_in_memory().unwrap();
    j.append_all(&events()).unwrap();
    check(&j);
    j.rebuild_projections().unwrap();
    check(&j);
    assert_eq!(j.count_events("role-state-saved").unwrap(), 3);
}

#[test]
fn a_schema_5_journal_is_migrated_with_its_role_events() {
    let dir = sambl_natives::scratch::TempGuard::unique("journal-roles-v5");
    let path = dir.join("v5.db");
    {
        let mut j = Journal::open(&path).unwrap();
        assert_eq!(j.schema_version().unwrap(), SCHEMA_VERSION);
        j.append_all(&events()).unwrap();
        // What a schema-5 daemon has: no role tables (and no role rows).
        j.conn
            .execute_batch(
                "DROP TABLE roles; DROP TABLE role_states;
                 UPDATE journal_meta SET value = '5' WHERE key = 'schema_version';",
            )
            .unwrap();
    }
    let j = Journal::open(&path).unwrap();
    assert_eq!(j.schema_version().unwrap(), 6);
    check(&j);
    // A reader beside the daemon never migrates.
    drop(j);
    let reader = Journal::open_without_migration(&path).unwrap();
    assert_eq!(reader.roles().unwrap().len(), 3);
}

#[test]
fn old_events_still_replay_and_new_ones_default_their_fields() {
    // A role written with only the required fields decodes with defaults.
    let event: Event = serde_json::from_str(
        r#"{"kind":"role-created","role":{"id":"role:x","workspace_id":"w","name":"X",
            "charter":"c","budget_wakes":1,"budget_tokens":2,"created_by":"user",
            "created_at":"1","updated_at":"1"}}"#,
    )
    .unwrap();
    let Event::RoleCreated { role } = event else {
        panic!("not a role-created event");
    };
    assert_eq!(
        (role.batch_minutes, role.stale_after_days, role.builtin),
        (ROLE_BATCH_MINUTES, ROLE_STALE_AFTER_DAYS, false)
    );
    assert!(role.subscriptions.is_empty() && role.model.is_none() && role.state.is_none());
    assert_eq!(
        (
            role.keep_awake,
            role.refresh_at.as_str(),
            role.refresh_turns,
            role.refresh_tokens
        ),
        (
            None,
            ROLE_REFRESH_AT,
            ROLE_REFRESH_TURNS,
            ROLE_REFRESH_TOKENS
        )
    );
    // A snapshot from a daemon without roles has none.
    let legacy: Snapshot = serde_json::from_str(
        r#"{"cursor":0,"runs":[],"workspaces":[],"stages":[],"agents":[],"panes":[],
            "attention":[],"artifacts":[],"attempts":[],"messages":[]}"#,
    )
    .unwrap();
    assert!(legacy.roles.is_empty());
}

/// Roles journaled before `keep_awake` and `memory_dir` replay with the
/// Coordinator kept awake and sharing the auto memory folder and other
/// roles not; an explicit setting stands, and a wake
/// journaled before its reason and day count reads with none.
#[test]
fn old_roles_replay_with_coordinators_keep_awake_and_other_roles_not() {
    let old = |id: &str| -> Event {
        serde_json::from_str(&format!(
            r#"{{"kind":"role-created","role":{{"id":"{id}","workspace_id":"w","name":"X",
                "charter":"c","budget_wakes":1,"budget_tokens":2,"created_by":"user",
                "created_at":"1","updated_at":"1"}}}}"#
        ))
        .unwrap()
    };
    let wake: Event = serde_json::from_str(
        r#"{"kind":"role-woke","workspace_id":"w","role_id":"role:coordinator",
            "wake":{"at":"5","pane_id":"p","agent_id":"agent-1"}}"#,
    )
    .unwrap();
    let mut j = Journal::open_in_memory().unwrap();
    j.append_all(&[old(COORDINATOR_ROLE), old("role:check-host"), wake])
        .unwrap();
    let check = |j: &Journal| {
        let roles = j.roles_of("w").unwrap();
        let keep: Vec<(&str, Option<bool>)> = roles
            .iter()
            .map(|role| (role.id.as_str(), role.keep_awake))
            .collect();
        assert_eq!(
            keep,
            vec![
                (COORDINATOR_ROLE, Some(true)),
                ("role:check-host", Some(false))
            ]
        );
        assert_eq!(
            j.role("w", COORDINATOR_ROLE).unwrap().unwrap().keep_awake,
            Some(true)
        );
        let memory: Vec<Option<&str>> = roles
            .iter()
            .map(|role| role.memory_dir.as_deref())
            .collect();
        assert_eq!(memory, vec![Some(ROLE_MEMORY_AUTO), Some(ROLE_MEMORY_OFF)]);
        let wake = roles[0].last_wake.clone().unwrap();
        assert_eq!(
            (wake.reason, wake.day.as_str(), wake.day_wakes),
            (None, "", 0)
        );
    };
    check(&j);
    j.rebuild_projections().unwrap();
    check(&j);
    // Switched off, it stays off.
    let mut off = j.role("w", COORDINATOR_ROLE).unwrap().unwrap();
    off.keep_awake = Some(false);
    off.state = None;
    off.last_wake = None;
    j.append_all(&[Event::RoleEdited { role: off }]).unwrap();
    assert_eq!(
        j.role("w", COORDINATOR_ROLE).unwrap().unwrap().keep_awake,
        Some(false)
    );
    assert!(!j.roles_of("w").unwrap()[0].keeps_awake());
}
