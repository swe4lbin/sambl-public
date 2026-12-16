//! Cross-workspace role addresses (`role:<slug>@<workspace>`,
//! `<slug>@<workspace>`): resolving the workspace, refusals, the reply hint
//! round trip and the loop guard across workspaces. Two workspaces ws-a and
//! ws-b next to the fixture's own; never a real agent.

use crate::role_panes::*;
use crate::role_panes_tests::{Fixture, MINUTE};
use crate::*;

/// A plan in a new workspace in folder `folder` (under the fixture's
/// folder, or `sub/folder`), with display name `name`: its run and
/// workspace ID.
fn workspace(f: &mut Fixture, folder: &str, name: Option<&str>) -> (RunId, String) {
    let base = Path::new(&f.daemon.run_by_id(&f.plan).unwrap().root)
        .parent()
        .unwrap()
        .join(folder);
    std::fs::create_dir_all(&base).unwrap();
    f.daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: name.map(str::to_string),
            testing: Default::default(),
            name: format!("plan of {folder}"),
            root: base.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let run = f.daemon.snapshot().unwrap().runs.last().unwrap().clone();
    let id = workspace_key(&run.root, &run.id);
    f.daemon.ensure_coordinator(&id).unwrap();
    (run.id, id)
}

fn coordinator_pane(workspace: &str) -> PaneId {
    role_pane_id(workspace, COORDINATOR_ROLE)
}

fn coordinator_run(workspace: &str) -> RunId {
    role_run_id(workspace, COORDINATOR_ROLE)
}

/// Wake `workspace`'s Coordinator with a user message in `plan`: its agent.
fn wake(f: &mut Fixture, plan: &RunId, workspace: &str) -> AgentId {
    f.send_in(plan, "user", "coordinator", "wake up", false, None)
        .unwrap();
    f.pump();
    f.daemon
        .pane_agent(&coordinator_pane(workspace))
        .unwrap()
        .expect("the Coordinator woke")
}

/// Put `workspace`'s awake Coordinator to sleep as its idle timeout does.
fn idle_out(f: &mut Fixture, workspace: &str) {
    let pane = f.daemon.pane(&coordinator_pane(workspace)).unwrap();
    f.advance(3 * MINUTE);
    let now = f.daemon.now();
    f.daemon.sleep_idle_role(&pane, 2, now).unwrap();
    assert!(f.daemon.pane_agent(&pane.id).unwrap().is_none());
}

fn wake_brief(f: &Fixture, workspace: &str) -> String {
    let dir = f.daemon.role_work_dir(workspace, COORDINATOR_ROLE);
    std::fs::read_to_string(dir.join("wake-brief.md")).unwrap()
}

/// The reply hint a wake brief prints under message `id`: its `--run`, if
/// any, and its `--to` address.
fn reply_hint(brief: &str, id: &str) -> (Option<String>, String) {
    let start = brief
        .find(&format!("### {id} from"))
        .unwrap_or_else(|| panic!("{id} in the brief:\n{brief}"));
    let line = brief[start..]
        .lines()
        .find(|line| line.starts_with("Reply: `sambl message send "))
        .unwrap_or_else(|| panic!("a reply hint for {id}:\n{brief}"));
    let args = line.trim_start_matches("Reply: `sambl message send ");
    let run = args
        .strip_prefix("--run ")
        .map(|rest| rest.split(' ').next().unwrap().to_string());
    let to = args
        .split("--to \"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    (run, to.to_string())
}

/// The sends that were refused live (a Coordinator answering a message
/// from another workspace's Coordinator) now deliver: `role:<slug>@` its
/// display name or its folder name or its ID, and `<slug>@<workspace>`,
/// from the role's own pane (no plan run) or a plan of its workspace.
/// Each lands in the addressed Coordinator's pane, signed so a reply finds
/// the sender. `@` the sender's own workspace is the bare ID; unknown
/// workspaces and roles and a shared name are refused with what is known.
#[test]
fn a_role_address_names_a_workspace_and_works_from_any_pane() {
    let mut f = Fixture::new("address");
    let (plan_a, ws_a) = workspace(&mut f, "ws-a", Some("app-a"));
    let (plan_b, ws_b) = workspace(&mut f, "ws-b", None);
    let agent_a = wake(&mut f, &plan_a, &ws_a);

    // How it came in: ws-a's Coordinator in a plan of ws-b.
    let first = f
        .send_in(
            &plan_b,
            &agent_a.0,
            "coordinator",
            "rebase please",
            false,
            None,
        )
        .unwrap();
    assert_eq!(f.message(&first).from, "role:coordinator@app-a");
    f.advance(10 * MINUTE);
    let agent_b = wake(&mut f, &plan_b, &ws_b);
    assert!(f.message(&first).delivered_at.is_some());

    let own_run = coordinator_run(&ws_b);
    let sends = [
        (&own_run, "role:coordinator@app-a".to_string()),
        (&own_run, "role:coordinator@ws-a".to_string()),
        (&own_run, "coordinator@app-a".to_string()),
        (&own_run, "Coordinator@APP-A".to_string()),
        (&plan_b, "role:coordinator@ws-a".to_string()),
        (&own_run, format!("coordinator@{}", ws_a.to_uppercase())),
    ];
    for (run, to) in sends {
        let id = f
            .send_in(run, &agent_b.0, &to, "done", false, None)
            .unwrap_or_else(|error| panic!("{to} from {}: {error}", run.0));
        let message = f.message(&id);
        assert_eq!(message.to, COORDINATOR_ROLE, "{to}");
        assert_eq!(message.from, "role:coordinator@ws-b", "{to}");
        assert_eq!(message.run_id, coordinator_run(&ws_a), "{to}");
        assert_eq!(message.queued_for, Some(coordinator_pane(&ws_a)), "{to}");
    }
    assert!(
        !f.daemon.has_pending_for(&coordinator_pane(&ws_b)).unwrap(),
        "nothing went back to the sender"
    );

    let messages = f.daemon.journal.messages().unwrap().len();
    for (run, to) in [
        (&own_run, "coordinator@ws-b"),
        (&plan_b, "role:coordinator@WS-B"),
        (&plan_a, "role:coordinator@ws-b"),
    ] {
        let error = f
            .send_in(run, &agent_b.0, to, "hello me", false, None)
            .unwrap_err();
        assert!(error.contains("cannot message itself"), "{to}: {error}");
    }
    let error = f
        .send_in(
            &own_run,
            &agent_b.0,
            "coordinator@nowhere",
            "hi",
            false,
            None,
        )
        .unwrap_err();
    assert!(
        error.contains("unknown workspace 'nowhere'")
            && error.contains("app-a")
            && error.contains("ws-b"),
        "{error}"
    );
    let error = f
        .send_in(&own_run, &agent_b.0, "role:nobody@ws-a", "hi", false, None)
        .unwrap_err();
    assert!(
        error.contains("unknown role role:nobody in workspace app-a")
            && error.contains("its roles: role:coordinator@app-a"),
        "{error}"
    );

    // Two workspaces in folders of the same name: their IDs name them.
    let (_, ws_c1) = workspace(&mut f, "one/ws-c", None);
    let (_, ws_c2) = workspace(&mut f, "two/ws-c", None);
    let error = f
        .send_in(&own_run, &agent_b.0, "coordinator@ws-c", "hi", false, None)
        .unwrap_err();
    assert!(
        error.contains("ambiguous") && error.contains(&ws_c1) && error.contains(&ws_c2),
        "{error}"
    );
    assert_eq!(
        f.daemon.journal.messages().unwrap().len(),
        messages,
        "no refused send was journaled"
    );
    let id = f
        .send_in(
            &own_run,
            &agent_b.0,
            &format!("coordinator@{ws_c2}"),
            "hi",
            false,
            None,
        )
        .unwrap();
    assert_eq!(f.message(&id).run_id, coordinator_run(&ws_c2));
    // A role of such a workspace signs with its ID: a reply needs it.
    let pane = coordinator_pane(&ws_c2);
    let role = f.daemon.role_of_pane(&pane).unwrap();
    assert_eq!(
        f.daemon.role_sender(&role, &coordinator_run(&ws_a)),
        format!("role:coordinator@{ws_c2}")
    );
}

/// The reply hint of a message from another workspace's Coordinator names
/// an address that works from the receiving pane as it is: a reply with it
/// reaches the sender's pane, and the reply's hint finds the way back.
#[test]
fn the_reply_hint_of_a_cross_workspace_message_finds_the_sender() {
    let mut f = Fixture::new("hint");
    let (plan_a, ws_a) = workspace(&mut f, "ws-a", None);
    let (plan_b, ws_b) = workspace(&mut f, "ws-b", None);
    let agent_a = wake(&mut f, &plan_a, &ws_a);

    // ws-a -> ws-b, the way it came in live: in a plan of ws-b.
    let ping = f
        .send_in(&plan_b, &agent_a.0, "coordinator", "ping", false, None)
        .unwrap();
    f.advance(10 * MINUTE);
    f.pump();
    let agent_b = f
        .daemon
        .pane_agent(&coordinator_pane(&ws_b))
        .unwrap()
        .expect("ws-b's Coordinator woke");
    let (run, to) = reply_hint(&wake_brief(&f, &ws_b), &ping);
    assert_eq!(
        (run.as_deref(), to.as_str()),
        (None, "role:coordinator@ws-a")
    );
    // The typed-in notice of an awake pane hints the same.
    let typed = message_notification(&f.message(&ping));
    assert!(typed.contains("--to \"role:coordinator@ws-a\""), "{typed}");

    // ws-b answers from its own pane (SAMBL_RUN_ID is its role run).
    idle_out(&mut f, &ws_a);
    let pong = f
        .send_in(
            &coordinator_run(&ws_b),
            &agent_b.0,
            &to,
            "pong",
            false,
            None,
        )
        .unwrap();
    let message = f.message(&pong);
    assert_eq!(message.queued_for, Some(coordinator_pane(&ws_a)));
    f.advance(10 * MINUTE);
    f.pump();
    let agent_a = f
        .daemon
        .pane_agent(&coordinator_pane(&ws_a))
        .unwrap()
        .expect("ws-a's Coordinator woke for the reply");
    assert!(f.message(&pong).delivered_at.is_some());

    // And back: the reply's own hint reaches ws-b's Coordinator.
    let (run, to) = reply_hint(&wake_brief(&f, &ws_a), &pong);
    assert_eq!(
        (run.as_deref(), to.as_str()),
        (None, "role:coordinator@ws-b")
    );
    idle_out(&mut f, &ws_b);
    let again = f
        .send_in(
            &coordinator_run(&ws_a),
            &agent_a.0,
            &to,
            "thanks",
            false,
            None,
        )
        .unwrap();
    assert_eq!(f.message(&again).queued_for, Some(coordinator_pane(&ws_b)));
    f.advance(10 * MINUTE);
    f.pump();
    assert!(f.message(&again).delivered_at.is_some());
    assert!(wake_brief(&f, &ws_b).contains("thanks"));
}

/// Two Coordinators of different workspaces playing ping-pong trip the
/// same per-pair limit as two roles of one workspace, whichever address
/// form each send takes: `--run <plan there> --to coordinator`,
/// `coordinator@<ws>` or `role:coordinator@<ws>`.
#[test]
fn the_loop_guard_counts_a_cross_workspace_pair_as_one() {
    let mut f = Fixture::new("loop-cross");
    let (plan_a, ws_a) = workspace(&mut f, "ws-a", None);
    let (plan_b, ws_b) = workspace(&mut f, "ws-b", None);
    let (run_a, run_b) = (coordinator_run(&ws_a), coordinator_run(&ws_b));
    let agent_a = wake(&mut f, &plan_a, &ws_a);
    let agent_b = wake(&mut f, &plan_b, &ws_b);
    let held = |f: &Fixture, id: &str| {
        f.message(id)
            .undeliverable
            .is_some_and(|why| why.starts_with(HELD_PREFIX))
    };
    for n in 0..ROLE_PAIR_MAX_PER_HOUR {
        let (ping_run, ping_to) = match n % 3 {
            0 => (&plan_b, "coordinator"),
            1 => (&run_a, "coordinator@ws-b"),
            _ => (&plan_a, "role:coordinator@ws-b"),
        };
        let ping = f
            .send_in(ping_run, &agent_a.0, ping_to, "ping", false, None)
            .unwrap();
        assert_eq!(f.message(&ping).from, "role:coordinator@ws-a");
        assert!(!held(&f, &ping), "ping {n} ({ping_to})");
        let (pong_run, pong_to) = match n % 2 {
            0 => (&run_b, "role:coordinator@ws-a"),
            _ => (&plan_a, "coordinator"),
        };
        let pong = f
            .send_in(pong_run, &agent_b.0, pong_to, "pong", false, None)
            .unwrap();
        assert_eq!(f.message(&pong).from, "role:coordinator@ws-b");
        assert!(!held(&f, &pong), "pong {n} ({pong_to})");
    }
    let ping = f
        .send_in(&run_a, &agent_a.0, "coordinator@ws-b", "ping", false, None)
        .unwrap();
    let why = f.message(&ping).undeliverable.unwrap();
    assert!(
        why.contains("more than 20 messages within an hour"),
        "{why}"
    );
    let pong = f
        .send_in(&plan_a, &agent_b.0, "coordinator", "pong", false, None)
        .unwrap();
    assert!(held(&f, &pong), "the other direction is full too");
    // An hour later the pair may talk again.
    f.advance(61 * MINUTE);
    let ping = f
        .send_in(
            &run_a,
            &agent_a.0,
            "role:coordinator@ws-b",
            "later",
            false,
            None,
        )
        .unwrap();
    assert!(!held(&f, &ping));
}
