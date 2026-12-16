//! Claude Code's permission mode pinned per plan (`claude_permission_mode`):
//! the argv of a fresh launch and a resume, plan over global, skip
//! permissions winning, and the mode a launch records on the pane profile.
//! The fake `claude` from `sambl-test-fakes` prints its args. Never a real
//! agent.

use crate::trust_tests::Fixture;
use crate::*;

const DEFAULT: Option<ClaudePermissionMode> = Some(ClaudePermissionMode::Default);
const PINNED: [&str; 2] = ["--permission-mode", "default"];
const SKIP: [&str; 1] = ["--dangerously-skip-permissions"];

/// Where a test puts a setting: the plan's override or the global value.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Layer {
    Plan,
    Global,
}

/// A plan with `skip` and `mode` set on `layer` (the other layer unset or
/// off), Claude as the default CLI.
fn plan_with(
    f: &mut Fixture,
    name: &str,
    layer: Layer,
    skip: bool,
    mode: Option<ClaudePermissionMode>,
) -> RunId {
    let root = f.dir.join(name);
    std::fs::create_dir_all(&root).unwrap();
    f.daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: name.into(),
            root: root.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let run = f.daemon.snapshot().unwrap().runs.last().unwrap().clone();
    let global = layer == Layer::Global;
    f.daemon
        .execute(Command::SettingsSet {
            settings: GlobalSettings {
                default_cli: AgentCli::Claude,
                claude_skip_permissions: global && skip,
                claude_permission_mode: mode.filter(|_| global),
                ..GlobalSettings::default()
            },
        })
        .unwrap();
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: run.id.clone(),
            settings: PlanSettings {
                claude_skip_permissions: (!global).then_some(skip),
                claude_permission_mode: mode.filter(|_| !global),
                ..run.settings
            },
        })
        .unwrap();
    run.id
}

fn profile(skip: Option<bool>, mode: Option<ClaudePermissionMode>) -> AgentProfile {
    AgentProfile {
        name: "claude".into(),
        binary: "claude".into(),
        args: Vec::new(),
        profile: String::new(),
        native_session: None,
        skip_permissions: skip,
        permission_mode: mode,
        allowed_tools: Vec::new(),
        claude_account: None,
        claude_fork_from: None,
    }
}

/// The Claude argv of a plan pane, fresh (`--session-id`) or resumed.
fn claude_argv(
    role: SessionRole,
    resuming: bool,
    skip: bool,
    mode: Option<ClaudePermissionMode>,
) -> Vec<String> {
    let (session, tail) = if resuming {
        ("", vec!["--resume".to_string(), "sid".to_string()])
    } else {
        ("sid", vec!["x".to_string()])
    };
    agent_cli_argv(
        AgentCli::Claude,
        role,
        resuming,
        true,
        skip,
        mode,
        &[],
        "",
        session,
        tail,
    )
}

#[test]
fn argv_pins_the_mode_unless_skipping_on_launch_and_resume_from_either_layer() {
    let mut f = Fixture::new("perm-mode-argv");
    let sambl = ["--allowedTools", "Bash(sambl:*)"];
    let mut n = 0;
    for layer in [Layer::Plan, Layer::Global] {
        for skip in [false, true] {
            for mode in [DEFAULT, None] {
                n += 1;
                let run = plan_with(&mut f, &format!("p{n}"), layer, skip, mode);
                let lead: &[&str] = match (skip, mode) {
                    (true, _) => &SKIP,
                    (false, Some(_)) => &PINNED,
                    (false, None) => &[],
                };
                for role in [SessionRole::Orchestrator, SessionRole::Worker] {
                    for resuming in [false, true] {
                        // A resume reads skip permissions back from the
                        // profile its launch recorded.
                        let recorded = profile(resuming.then_some(skip), None);
                        let (got_skip, got_mode) = f
                            .daemon
                            .claude_permissions_for(&run, role, resuming, &recorded)
                            .unwrap();
                        let case = format!(
                            "{layer:?} skip {skip} mode {mode:?} {role:?} resuming {resuming}"
                        );
                        assert_eq!(got_skip, skip, "{case}");
                        assert_eq!(got_mode, mode.filter(|_| !skip), "{case}");
                        let session: &[&str] = if resuming {
                            &["--resume", "sid"]
                        } else {
                            &["--session-id", "sid", "x"]
                        };
                        let mut want: Vec<&str> =
                            lead.iter().chain(&sambl).chain(session).copied().collect();
                        if role == SessionRole::Orchestrator && !resuming {
                            // Its (here empty) context, as a fresh launch's.
                            want.extend([sambl_harness_claude::SYSTEM_PROMPT_FLAG, ""]);
                        }
                        assert_eq!(
                            claude_argv(role, resuming, got_skip, got_mode),
                            want,
                            "{case}"
                        );
                    }
                }
            }
        }
    }
    // omp never gets a Claude flag.
    let omp = agent_cli_argv(
        AgentCli::Omp,
        SessionRole::Worker,
        false,
        true,
        false,
        DEFAULT,
        &[],
        "",
        "",
        vec!["x".into()],
    );
    assert_eq!(omp, ["x"]);
}

#[test]
fn plan_mode_beats_global_and_changes_apply_to_later_launches_and_resumes() {
    let mut f = Fixture::new("perm-mode-layers");
    let run = plan_with(&mut f, "p", Layer::Global, false, DEFAULT);
    let plan_panes = [SessionRole::Orchestrator, SessionRole::Worker];
    for role in plan_panes {
        assert_eq!(
            f.daemon
                .claude_permission_mode_for(&run, role, None)
                .unwrap(),
            DEFAULT,
            "{role:?} follows the global setting"
        );
    }
    // The plan's Brief me (no plan value) keeps following global; the
    // user's own default only comes back when neither layer pins one.
    f.daemon
        .execute(Command::SettingsSet {
            settings: GlobalSettings {
                default_cli: AgentCli::Claude,
                ..GlobalSettings::default()
            },
        })
        .unwrap();
    for role in plan_panes {
        // Launched with the mode (recorded), resumed after the change:
        // the resume follows the current settings.
        assert_eq!(
            f.daemon
                .claude_permission_mode_for(&run, role, DEFAULT)
                .unwrap(),
            None,
            "{role:?}"
        );
    }
    let settings = f.daemon.snapshot().unwrap().runs[0].settings.clone();
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: run.clone(),
            settings: PlanSettings {
                claude_permission_mode: DEFAULT,
                ..settings.clone()
            },
        })
        .unwrap();
    for role in plan_panes {
        assert_eq!(
            f.daemon
                .claude_permission_mode_for(&run, role, None)
                .unwrap(),
            DEFAULT,
            "{role:?} follows the plan"
        );
    }
    // Ad-hoc agents keep their own profile's mode and otherwise follow the
    // plan, then global, like skip permissions.
    assert_eq!(
        f.daemon
            .claude_permission_mode_for(&run, SessionRole::Agent, None)
            .unwrap(),
        DEFAULT
    );
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: run.clone(),
            settings,
        })
        .unwrap();
    assert_eq!(
        f.daemon
            .claude_permission_mode_for(&run, SessionRole::Agent, DEFAULT)
            .unwrap(),
        DEFAULT
    );
    assert_eq!(
        f.daemon
            .claude_permission_mode_for(&run, SessionRole::Agent, None)
            .unwrap(),
        None
    );
}

/// Spawns the fake Claude in `pane` and returns the pane's recorded profile
/// and the args the fake printed, without whitespace (the line wraps).
fn launch(f: &mut Fixture, run: &RunId, pane: &str) -> (AgentProfile, String) {
    f.daemon
        .execute(Command::AgentSpawn {
            run_id: run.clone(),
            pane_id: PaneId(pane.into()),
            profile: profile(None, None),
        })
        .unwrap();
    let agent = f
        .daemon
        .pane_agent(&PaneId(pane.into()))
        .unwrap()
        .expect("spawned agent is live");
    let mut line = String::new();
    f.pump_until("the fake's args line", |f| {
        let flat: String = f
            .screen(&agent)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        match flat.split_once("args[") {
            Some((_, args)) if args.contains("\"]") => {
                line = args.to_string();
                true
            }
            _ => false,
        }
    });
    let recorded = f
        .daemon
        .snapshot()
        .unwrap()
        .panes
        .into_iter()
        .find(|candidate| candidate.id.0 == pane)
        .and_then(|pane| pane.restart)
        .unwrap()
        .profile;
    (recorded, line)
}

#[test]
fn a_claude_launch_records_its_mode_and_passes_the_flag() {
    let mut f = Fixture::new("perm-mode-launch");
    let pinned = plan_with(&mut f, "pinned", Layer::Plan, false, DEFAULT);
    let (recorded, line) = launch(&mut f, &pinned, "pane-pinned");
    assert_eq!(recorded.permission_mode, DEFAULT);
    assert_eq!(recorded.skip_permissions, Some(false));
    assert!(line.contains(r#""--permission-mode","default""#), "{line}");

    let skipping = plan_with(&mut f, "skipping", Layer::Plan, true, DEFAULT);
    let (recorded, line) = launch(&mut f, &skipping, "pane-skipping");
    assert_eq!(recorded.permission_mode, None, "skip permissions wins");
    assert_eq!(recorded.skip_permissions, Some(true));
    assert!(line.contains(SKIP[0]), "{line}");
    assert!(!line.contains(PINNED[0]), "{line}");

    let own = plan_with(&mut f, "own", Layer::Plan, false, None);
    let (recorded, line) = launch(&mut f, &own, "pane-own");
    assert_eq!(recorded.permission_mode, None);
    assert!(!line.contains(PINNED[0]), "{line}");
}
