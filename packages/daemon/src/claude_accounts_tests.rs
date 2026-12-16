//! Claude panes on a second account (a temp folder), with the fake
//! `claude`: never the user's `~/.claude`, never a login.

use super::*;
use crate::usage::{account_key, account_root, status_dir, Scanner, SessionOwner};
use crate::*;
use sambl_natives::scratch::TempGuard;

/// What the fake `claude` writes per launch when its cwd asks for it.
const SEEN: &str = "sambl-fake-config-dir-seen.txt";

struct Fixture {
    dir: TempGuard,
    daemon: Daemon,
    default: PathBuf,
    second: PathBuf,
    run_id: RunId,
    cwd: PathBuf,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = TempGuard::unique(&format!("claude-accounts-{tag}"));
        let default = dir.join("default-config");
        let second = dir.join("second-config");
        let cwd = dir.join("plan");
        for folder in [&default, &second, &cwd] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(cwd.join("sambl-fake-config-dir.txt"), "").unwrap();
        // Set up and signed in, as far as Sambl reads (`claude_setup`).
        std::fs::write(
            second.join(".claude.json"),
            r#"{"hasCompletedOnboarding":true,"oauthAccount":{"emailAddress":"second@example.test"}}"#,
        )
        .unwrap();
        let mut daemon = Daemon::open(&dir.join("journal.db")).unwrap();
        daemon.claude_config = Some(default.clone());
        daemon
            .execute(Command::RunCreate {
                by: None,
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "plan".into(),
                root: cwd.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let run_id = daemon.snapshot().unwrap().runs.last().unwrap().id.clone();
        Self {
            dir,
            daemon,
            default,
            second,
            run_id,
            cwd,
        }
    }

    fn second_account(&self) -> ClaudeAccountRef {
        ClaudeAccountRef {
            id: "second".into(),
            config_dir: Some(self.second.to_string_lossy().into_owned()),
        }
    }

    /// A Claude transcript for `session` under `config`, as Claude Code
    /// writes it.
    fn transcript(config: &Path, session: &str) {
        let project = config.join("projects").join("C--plan");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(project.join(format!("{session}.jsonl")), "{}\n").unwrap();
    }

    /// Launch `pane` as a resume of `session` on the second account: how a
    /// pane recorded on it relaunches.
    fn resume_on_second(&mut self, pane: &str, session: &str) {
        let profile = AgentProfile {
            name: "agent".into(),
            binary: "claude".into(),
            args: Vec::new(),
            profile: String::new(),
            native_session: Some(NativeSessionRef {
                version: 1,
                provider: sambl_harness_claude::PROVIDER.into(),
                value: session.into(),
            }),
            skip_permissions: None,
            permission_mode: None,
            allowed_tools: Vec::new(),
            claude_account: Some(self.second_account()),
            claude_fork_from: None,
        };
        self.daemon
            .spawn_session(
                self.run_id.clone(),
                PaneId(pane.into()),
                "agent".into(),
                profile,
                "claude".into(),
                vec!["--resume".into(), session.into()],
                self.cwd.to_string_lossy().into_owned(),
                80,
                24,
                false,
                None,
            )
            .unwrap();
    }

    fn profile(&self, pane: &str) -> AgentProfile {
        self.daemon
            .journal
            .pane(&PaneId(pane.into()))
            .unwrap()
            .unwrap()
            .restart
            .unwrap()
            .profile
    }

    /// The `CLAUDE_CONFIG_DIR` of each launch so far, once there are `n`.
    fn seen(&self, n: usize) -> Vec<String> {
        let started = std::time::Instant::now();
        loop {
            let lines: Vec<String> = std::fs::read_to_string(self.cwd.join(SEEN))
                .unwrap_or_default()
                .lines()
                .map(str::to_string)
                .collect();
            if lines.len() >= n {
                return lines;
            }
            assert!(
                started.elapsed() < std::time::Duration::from_secs(20),
                "{lines:?}"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    /// Close this daemon and open the journal again, as a restart does.
    fn restart(&mut self) {
        for pty in self.daemon.ptys.values() {
            let _ = pty.child.lock().unwrap().kill();
        }
        self.daemon = Daemon::in_memory().unwrap();
        self.daemon = Daemon::open(&self.dir.join("journal.db")).unwrap();
        self.daemon.claude_config = Some(self.default.clone());
    }

    fn wake(&mut self, pane: &str) {
        self.daemon
            .execute(Command::PaneWake {
                pane_id: PaneId(pane.into()),
                fresh: false,
            })
            .unwrap();
        assert!(
            self.daemon
                .pane_agent(&PaneId(pane.into()))
                .unwrap()
                .is_some(),
            "{pane} woke"
        );
    }
}

/// What a pane on the default account inherits: the daemon's own value,
/// never one Sambl sets.
fn inherited() -> String {
    std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| "<unset>".into())
}

/// A pane on a second account launches with that folder, keeps it across
/// a daemon restart and resumes from the transcript in it; a pane whose
/// transcript is missing there starts fresh, even with one of the same
/// session in the default folder, and the fresh session is on the
/// default account, which never gets `CLAUDE_CONFIG_DIR` from Sambl.
#[test]
fn a_pane_on_a_second_account_resumes_only_from_its_own_folder_across_a_restart() {
    let mut f = Fixture::new("resume");
    let second = f.second.to_string_lossy().into_owned();
    let found = sambl_harness_claude::new_session_id();
    let missed = sambl_harness_claude::new_session_id();
    Fixture::transcript(&f.second, &found);
    // The default folder has the missed session: it must never be used.
    Fixture::transcript(&f.default, &missed);

    f.resume_on_second("pane-found", &found);
    f.resume_on_second("pane-missed", &missed);
    assert_eq!(f.seen(2), [second.clone(), second.clone()]);
    for pane in ["pane-found", "pane-missed"] {
        assert_eq!(f.profile(pane).claude_account, Some(f.second_account()));
    }

    f.restart();
    // The journal kept each pane's account.
    for pane in ["pane-found", "pane-missed"] {
        assert_eq!(f.profile(pane).claude_account, Some(f.second_account()));
    }
    f.wake("pane-found");
    let lines = f.seen(3);
    assert_eq!(lines[2], second, "resumed under its own folder");
    let resumed = f.profile("pane-found");
    assert_eq!(resumed.claude_account, Some(f.second_account()));
    assert_eq!(
        resumed.native_session.unwrap().value,
        found,
        "the same conversation"
    );

    f.wake("pane-missed");
    let lines = f.seen(4);
    assert_eq!(lines[3], inherited(), "a fresh default-account session");
    let fresh = f.profile("pane-missed");
    assert_ne!(
        fresh.native_session.unwrap().value,
        missed,
        "the default folder's transcript was not resumed"
    );
    assert_eq!(fresh.claude_account, Some(ClaudeAccountRef::main()));
}

/// `recovery_argv` looks only in the folder of the pane's account; a pane
/// of an older journal (no account) is on the default one.
#[test]
fn recovery_looks_in_the_folder_of_the_panes_account() {
    let f = Fixture::new("recovery");
    let pane = PaneId("pane-claude".into());
    let id = sambl_harness_claude::new_session_id();
    let mut profile = AgentProfile {
        name: "agent".into(),
        binary: "claude".into(),
        args: Vec::new(),
        profile: String::new(),
        native_session: Some(NativeSessionRef {
            version: 1,
            provider: sambl_harness_claude::PROVIDER.into(),
            value: id.clone(),
        }),
        skip_permissions: None,
        permission_mode: None,
        allowed_tools: Vec::new(),
        claude_account: None,
        claude_fork_from: None,
    };
    let argv = |profile: &AgentProfile| {
        f.daemon
            .recovery_argv(&pane, "C:/plan", profile, &mut HashSet::new())
            .unwrap()
    };
    assert_eq!(f.daemon.claude_folder_of(&profile), Some(f.default.clone()));
    assert_eq!(argv(&profile), None);
    Fixture::transcript(&f.default, &id);
    assert_eq!(
        argv(&profile),
        Some(vec!["--resume".to_string(), id.clone()])
    );
    // The recorded default account reads the same folder.
    profile.claude_account = Some(ClaudeAccountRef::main());
    assert_eq!(f.daemon.claude_folder_of(&profile), Some(f.default.clone()));
    assert!(argv(&profile).is_some());
    // On the second account, the default folder's transcript is no match.
    profile.claude_account = Some(f.second_account());
    assert_eq!(f.daemon.claude_folder_of(&profile), Some(f.second.clone()));
    assert_eq!(argv(&profile), None);
    Fixture::transcript(&f.second, &id);
    assert_eq!(argv(&profile), Some(vec!["--resume".to_string(), id]));
    // A role's shared memory stays in the default folder.
    assert_eq!(f.daemon.default_claude_folder(), Some(f.default.clone()));
}

/// A session on the second account is recorded under its folder, and its
/// statusLine readings go to that folder's `acct-` store, apart from the
/// default account's.
#[test]
fn usage_readings_of_a_second_account_land_under_its_key() {
    let mut f = Fixture::new("usage");
    let second = f.second.to_string_lossy().into_owned();
    let session = sambl_harness_claude::new_session_id();
    Fixture::transcript(&f.second, &session);
    f.resume_on_second("pane-usage", &session);
    f.seen(1);
    let root = f.daemon.usage_root().unwrap();
    let owners: Vec<SessionOwner> = std::fs::read_to_string(root.join("sessions.jsonl"))
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(owners.len(), 1, "{owners:?}");
    assert_eq!(owners[0].account, second);
    assert_eq!(owners[0].pane_id, "pane-usage");

    let dir = f
        .daemon
        .usage_status_line_for(None, &f.cwd.to_string_lossy(), Some(&f.second_account()))
        .unwrap()
        .expect("the usage statusLine is on");
    assert_eq!(dir, status_dir(&account_root(&root, &second)));
    assert!(dir.to_string_lossy().contains(&account_key(&second)));
    // What the pane's statusLine writes there is the second account's.
    let agent = f
        .daemon
        .pane_agent(&PaneId("pane-usage".into()))
        .unwrap()
        .unwrap();
    let resets = 4_000_000_000_000u64 / 1000;
    std::fs::write(
        dir.join(format!("{}.json", agent.0)),
        serde_json::json!({"rate_limits": {"five_hour": {"used_percentage": 64.0, "resets_at": resets}}})
            .to_string(),
    )
    .unwrap();
    let now = f.daemon.now();
    let view = Scanner::open(&root, &second, false, None)
        .unwrap()
        .quick_view(now, None);
    assert_eq!(view.limits.five_hour.unwrap().used_percentage, 64.0);
    assert_eq!(view.panes, HashSet::from(["pane-usage".to_string()]));
    let own = Scanner::open(&root, &f.daemon.usage_account(), true, None)
        .unwrap()
        .quick_view(now, None);
    assert!(own.limits.five_hour.is_none(), "{:?}", own.limits);
    assert!(own.panes.is_empty(), "{:?}", own.panes);
}

/// A cloud launcher or follow-up of the default account drops every
/// `CLAUDE*` variable as before; another account's keeps its folder.
#[cfg(sambl_cloud)]
#[test]
fn cloud_launchers_set_the_folder_of_a_non_default_account_only() {
    let dropped = vec!["CLAUDE_CONFIG_DIR".to_string(), "CLAUDECODE".to_string()];
    let (kept_dropped, set) = crate::cloud_start::launcher_env(dropped.clone(), None);
    assert_eq!((kept_dropped, set), (dropped.clone(), None));
    let main = ClaudeAccountRef::main();
    assert_eq!(
        crate::cloud_start::launcher_env(dropped.clone(), Some(&main)),
        (dropped.clone(), None)
    );
    let work = ClaudeAccountRef {
        id: "work".into(),
        config_dir: Some(r"C:\Users\u\.claude-work".into()),
    };
    assert_eq!(
        crate::cloud_start::launcher_env(dropped, Some(&work)),
        (
            vec!["CLAUDECODE".to_string()],
            Some(("CLAUDE_CONFIG_DIR", r"C:\Users\u\.claude-work"))
        )
    );
    assert_eq!(config_dir_env(None), None);
    assert_eq!(config_dir_env(Some(&main)), None);
}

/// The registry is journaled with the global settings; a client's
/// `SettingsSet` (which never names it) keeps it.
#[test]
fn settings_set_keeps_the_claude_account_registry() {
    let mut f = Fixture::new("registry");
    let before = f.daemon.journal.global_settings().unwrap();
    assert_eq!(
        before.claude_account_registry(),
        vec![ClaudeAccount::main()]
    );
    let second = ClaudeAccount {
        id: "second".into(),
        label: "Second".into(),
        config_dir: Some(f.second.to_string_lossy().into_owned()),
        enabled: true,
        added_at: "1".into(),
        enable_when_ready: false,
        cloud_ready: None,
    };
    let accounts = vec![ClaudeAccount::main(), second];
    f.daemon
        .journal
        .append(&Event::GlobalSettingsChanged {
            settings: GlobalSettings {
                claude_accounts: accounts.clone(),
                ..before.clone()
            },
        })
        .unwrap();
    f.daemon
        .execute(Command::SettingsSet {
            settings: GlobalSettings {
                claude_usage_status_line: false,
                ..before
            },
        })
        .unwrap();
    let after = f.daemon.journal.global_settings().unwrap();
    assert!(!after.claude_usage_status_line);
    assert_eq!(after.claude_accounts, accounts);
    // No account chosen anywhere: a fresh launch is on the default one.
    assert_eq!(
        f.daemon.claude_account_for_launch(&f.run_id),
        ClaudeAccountRef::main()
    );
}

impl Fixture {
    /// Register the second account (ready: its `.claude.json` is written)
    /// and a third whose folder is not set up yet, both enabled.
    fn register_accounts(&mut self) {
        let third = self.dir.join("third-config");
        std::fs::create_dir_all(&third).unwrap();
        let account = |id: &str, label: &str, dir: &Path| ClaudeAccount {
            id: id.into(),
            label: label.into(),
            config_dir: Some(dir.to_string_lossy().into_owned()),
            enabled: true,
            added_at: "1".into(),
            enable_when_ready: false,
            cloud_ready: None,
        };
        let before = self.daemon.journal.global_settings().unwrap();
        self.daemon
            .journal
            .append(&Event::GlobalSettingsChanged {
                settings: GlobalSettings {
                    claude_accounts: vec![
                        ClaudeAccount::main(),
                        account("second", "Second", &self.second),
                        account("third", "Third", &third),
                    ],
                    ..before
                },
            })
            .unwrap();
    }

    fn third_account(&self) -> ClaudeAccountRef {
        ClaudeAccountRef {
            id: "third".into(),
            config_dir: Some(self.dir.join("third-config").to_string_lossy().into_owned()),
        }
    }

    fn workspace(&self) -> String {
        let run = self.daemon.journal.run(&self.run_id).unwrap().unwrap();
        workspace_key(&run.root, &run.id)
    }

    fn set_plan_account(
        &mut self,
        run_id: &RunId,
        account: Option<&str>,
    ) -> Result<(), DaemonError> {
        let mut settings = self.daemon.journal.run(run_id).unwrap().unwrap().settings;
        settings.claude_account = account.map(str::to_string);
        self.daemon
            .execute(Command::RunSetSettings {
                run_id: run_id.clone(),
                settings,
            })
            .map(drop)
    }

    fn set_workspace_account(&mut self, account: Option<&str>) -> Result<(), DaemonError> {
        let workspace_id = self.workspace();
        self.daemon
            .execute(Command::WorkspaceSetClaudeAccount {
                workspace_id,
                account: account.map(str::to_string),
            })
            .map(drop)
    }

    fn set_global_default(&mut self, account: Option<&str>) -> Result<(), DaemonError> {
        let settings = GlobalSettings {
            claude_default_account: account.map(str::to_string),
            ..self.daemon.journal.global_settings().unwrap()
        };
        self.daemon
            .execute(Command::SettingsSet { settings })
            .map(drop)
    }

    fn subplan(&mut self) -> RunId {
        self.daemon
            .execute(Command::RunCreate {
                by: None,
                parent: Some(self.run_id.clone()),
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
                name: "subplan".into(),
                root: self.cwd.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
            })
            .unwrap();
        let runs = self.daemon.snapshot().unwrap().runs;
        let sub = runs
            .iter()
            .find(|run| run.parent.as_ref() == Some(&self.run_id))
            .unwrap();
        sub.id.clone()
    }

    /// The id of the account a fresh session of `run_id` starts under, and
    /// where it comes from.
    fn choice(&self, run_id: &RunId) -> (String, ClaudeAccountSource) {
        let choice = self.daemon.claude_account_choice(run_id).unwrap();
        (choice.account.id, choice.source)
    }

    /// Launch a fresh Claude pane (no conversation yet) in `run_id`.
    fn launch_fresh(&mut self, run_id: &RunId, pane: &str) -> Result<u64, DaemonError> {
        let profile = AgentProfile {
            name: "agent".into(),
            binary: "claude".into(),
            args: Vec::new(),
            profile: String::new(),
            native_session: None,
            skip_permissions: None,
            permission_mode: None,
            allowed_tools: Vec::new(),
            claude_account: None,
            claude_fork_from: None,
        };
        self.daemon.spawn_session(
            run_id.clone(),
            PaneId(pane.into()),
            "agent".into(),
            profile,
            "claude".into(),
            Vec::new(),
            self.cwd.to_string_lossy().into_owned(),
            80,
            24,
            false,
            None,
        )
    }
}

/// The resolution matrix: global default, workspace, plan, parent plan,
/// role and an ad-hoc session's own pick; a disabled pick is passed over.
#[test]
fn the_account_of_a_fresh_session_resolves_plan_parent_workspace_global() {
    use ClaudeAccountSource as S;
    let mut f = Fixture::new("resolve");
    f.register_accounts();
    let plan = f.run_id.clone();
    let sub = f.subplan();
    f.daemon
        .execute(Command::RoleCreate {
            workspace_id: f.workspace(),
            role_id: "check-host".into(),
            name: "Check host".into(),
            charter: "Owns the check host.".into(),
            subscriptions: Vec::new(),
            batch_minutes: None,
            model: None,
            budget_wakes: None,
            budget_tokens: None,
            stale_after_days: None,
            idle_minutes: None,
            by: None,
        })
        .unwrap();
    let role = f
        .daemon
        .journal
        .roles()
        .unwrap()
        .into_iter()
        .find(|role| role.name == "Check host")
        .unwrap();
    let role_run = crate::role_panes::role_run_id(&role.workspace_id, &role.id);
    let nowhere = RunId("run-unknown".into());

    for run in [&plan, &sub, &role_run, &nowhere] {
        assert_eq!(f.choice(run), ("main".into(), S::Default), "{}", run.0);
    }
    f.set_global_default(Some("second")).unwrap();
    for run in [&plan, &sub, &role_run, &nowhere] {
        assert_eq!(f.choice(run), ("second".into(), S::Global), "{}", run.0);
    }
    f.set_workspace_account(Some("third")).unwrap();
    for run in [&plan, &sub, &role_run] {
        assert_eq!(f.choice(run), ("third".into(), S::Workspace), "{}", run.0);
    }
    assert_eq!(f.choice(&nowhere), ("second".into(), S::Global));
    // A plan's own pick; its subplan inherits it; the role keeps the
    // workspace's.
    f.set_plan_account(&plan, Some("main")).unwrap();
    assert_eq!(f.choice(&plan), ("main".into(), S::Plan));
    assert_eq!(f.choice(&sub), ("main".into(), S::ParentPlan));
    assert_eq!(f.choice(&role_run), ("third".into(), S::Workspace));
    f.set_plan_account(&sub, Some("second")).unwrap();
    assert_eq!(f.choice(&sub), ("second".into(), S::Plan));
    // Back to inherit.
    f.set_plan_account(&plan, None).unwrap();
    f.set_plan_account(&sub, None).unwrap();
    assert_eq!(f.choice(&sub), ("third".into(), S::Workspace));

    // An ad-hoc session keeps the launch modal's pick as its own; with
    // none it follows the workspace.
    let session = |f: &mut Fixture, account: Option<&str>| {
        f.daemon
            .execute(Command::SessionCreate {
                root: f.cwd.to_string_lossy().into_owned(),
                title: "ad hoc".into(),
                agent_cli: None,
                mode: SessionMode::Main,
                panes: 1,
                claude_skip_permissions: None,
                claude_account: account.map(str::to_string),
            })
            .unwrap();
        f.daemon
            .snapshot()
            .unwrap()
            .runs
            .into_iter()
            .filter(|run| run.is_session())
            .last()
            .unwrap()
    };
    // A terminal session (no Claude) keeps no account.
    let terminal = session(&mut f, Some("second"));
    assert_eq!(terminal.settings.claude_account, None);
    assert_eq!(f.choice(&terminal.id), ("third".into(), S::Workspace));

    // Picks are checked: unknown and disabled accounts are refused, a
    // stored pick of an account disabled since is passed over.
    let unknown = f.set_plan_account(&plan, Some("nobody")).unwrap_err();
    assert!(
        unknown
            .to_string()
            .contains("unknown Claude account nobody"),
        "{unknown}"
    );
    assert!(f.set_workspace_account(Some("nobody")).is_err());
    assert!(f.set_global_default(Some("nobody")).is_err());
    f.set_plan_account(&plan, Some("second")).unwrap();
    f.daemon
        .execute(Command::ClaudeAccountEdit {
            account_id: "second".into(),
            label: None,
            enabled: Some(false),
            cloud_ready: None,
        })
        .unwrap();
    assert_eq!(f.choice(&plan), ("third".into(), S::Workspace));
    let disabled = f.set_workspace_account(Some("second")).unwrap_err();
    assert!(disabled.to_string().contains("is disabled"), "{disabled}");
    // Other plan settings still change while the stored pick is disabled.
    let mut settings = f.daemon.journal.run(&plan).unwrap().unwrap().settings;
    settings.claude_stay_on_account = true;
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: plan.clone(),
            settings,
        })
        .unwrap();
    let stored = f.daemon.journal.run(&plan).unwrap().unwrap().settings;
    assert!(stored.claude_stay_on_account);
    assert_eq!(stored.claude_account.as_deref(), Some("second"));
}

/// New panes launch with the folder of the account they resolve to and
/// record it; a plan, its subplan and an ad-hoc session each on theirs;
/// a chosen account that is not set up holds the launch with a reason.
#[test]
fn fresh_panes_launch_with_the_resolved_folder_and_record_it() {
    let mut f = Fixture::new("launch");
    f.register_accounts();
    let second = f.second.to_string_lossy().into_owned();
    let plan = f.run_id.clone();
    let sub = f.subplan();

    f.launch_fresh(&plan, "pane-default").unwrap();
    assert_eq!(f.seen(1), [inherited()]);
    assert_eq!(
        f.profile("pane-default").claude_account,
        Some(ClaudeAccountRef::main())
    );

    f.set_global_default(Some("second")).unwrap();
    f.launch_fresh(&plan, "pane-global").unwrap();
    assert_eq!(f.seen(2)[1], second);
    assert_eq!(
        f.profile("pane-global").claude_account,
        Some(f.second_account())
    );

    // The plan picks the default account again; its subplan follows.
    f.set_plan_account(&plan, Some("main")).unwrap();
    f.launch_fresh(&sub, "pane-sub").unwrap();
    assert_eq!(f.seen(3)[2], inherited());
    assert_eq!(
        f.profile("pane-sub").claude_account,
        Some(ClaudeAccountRef::main())
    );

    // A pane recorded on an account resumes there, whatever the plan
    // picks now.
    let session = sambl_harness_claude::new_session_id();
    Fixture::transcript(&f.second, &session);
    f.resume_on_second("pane-resumed", &session);
    assert_eq!(f.seen(4)[3], second);

    // The launch modal's pick: the session's panes start on it.
    f.daemon
        .execute(Command::SessionCreate {
            root: f.cwd.to_string_lossy().into_owned(),
            title: "ad hoc".into(),
            agent_cli: Some(AgentCli::Claude),
            mode: SessionMode::Main,
            panes: 1,
            claude_skip_permissions: None,
            claude_account: Some("second".into()),
        })
        .unwrap();
    assert_eq!(f.seen(5)[4], second);
    let snapshot = f.daemon.snapshot().unwrap();
    let session_run = snapshot.runs.iter().find(|run| run.is_session()).unwrap();
    assert_eq!(
        session_run.settings.claude_account.as_deref(),
        Some("second")
    );
    let session_pane = snapshot
        .panes
        .iter()
        .find(|pane| pane.run_id == session_run.id)
        .unwrap();
    assert_eq!(
        session_pane
            .restart
            .as_ref()
            .unwrap()
            .profile
            .claude_account,
        Some(f.second_account())
    );

    // The third account is enabled but its folder is not set up: a fresh
    // start on it is held with the setup gate's reason, and dispatch would
    // wait for it.
    f.set_plan_account(&plan, Some("third")).unwrap();
    let held = f.launch_fresh(&plan, "pane-held").unwrap_err().to_string();
    assert!(held.contains("Claude account Third"), "{held}");
    assert!(held.contains("needs setup"), "{held}");
    let run = f.daemon.journal.run(&plan).unwrap().unwrap();
    f.daemon
        .journal
        .append(&Event::RunSettingsChanged {
            run_id: plan.clone(),
            settings: PlanSettings {
                agent_cli: Some(AgentCli::Claude),
                ..run.settings.clone()
            },
        })
        .unwrap();
    let run = f.daemon.journal.run(&plan).unwrap().unwrap();
    let reason = f.daemon.claude_account_wait_reason(&run).unwrap().unwrap();
    assert!(reason.contains("Third"), "{reason}");
    assert_eq!(f.daemon.claude_account_for_launch(&plan), f.third_account());
}

/// The snapshot carries each layer's pick and each pane's recorded
/// account; the phone's plan screen and Agents cards name the account
/// while more than one is enabled.
#[test]
fn snapshot_and_phone_reads_name_the_account() {
    let mut f = Fixture::new("shape");
    let plan = f.run_id.clone();
    let read = |f: Fixture, what: crate::app_api::AppRead| -> (Fixture, serde_json::Value) {
        let Fixture {
            dir,
            daemon,
            default,
            second,
            run_id,
            cwd,
        } = f;
        let shared = std::sync::Arc::new(std::sync::Mutex::new(daemon));
        let json = crate::app_api::read(&shared, None, &what, &Default::default()).unwrap();
        let daemon = std::sync::Arc::try_unwrap(shared)
            .ok()
            .unwrap()
            .into_inner()
            .unwrap();
        (
            Fixture {
                dir,
                daemon,
                default,
                second,
                run_id,
                cwd,
            },
            serde_json::from_str(&json).unwrap(),
        )
    };

    // One account: nothing named.
    f.launch_fresh(&plan, "pane-one").unwrap();
    let (g, detail) = read(f, crate::app_api::AppRead::Plan(plan.clone()));
    f = g;
    assert!(detail.get("claude_account").is_none(), "{detail}");
    assert!(
        detail["agents"][0].get("claude_account").is_none(),
        "{detail}"
    );

    f.register_accounts();
    f.set_workspace_account(Some("second")).unwrap();
    let mut settings = f.daemon.journal.run(&plan).unwrap().unwrap().settings;
    settings.claude_stay_on_account = true;
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: plan.clone(),
            settings,
        })
        .unwrap();
    f.launch_fresh(&plan, "pane-two").unwrap();
    f.seen(2);

    let snapshot = serde_json::to_value(f.daemon.snapshot().unwrap()).unwrap();
    let run = snapshot["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["id"] == plan.0)
        .unwrap();
    assert!(run["settings"].get("claude_account").is_none(), "inherit");
    assert_eq!(run["settings"]["claude_stay_on_account"], true);
    assert_eq!(
        snapshot["workspace_settings"][0]["claude_account"],
        "second"
    );
    assert!(snapshot["settings"].get("claude_default_account").is_none());
    let pane = snapshot["panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|pane| pane["id"] == "pane-two")
        .unwrap();
    assert_eq!(
        pane["restart"]["profile"]["claude_account"],
        serde_json::json!({"id": "second", "config_dir": f.second.to_string_lossy()})
    );

    let (g, detail) = read(f, crate::app_api::AppRead::Plan(plan.clone()));
    f = g;
    assert_eq!(
        detail["claude_account"],
        serde_json::json!({"id": "second", "label": "Second", "source": "workspace", "stay": true})
    );
    let label_of = |agents: &serde_json::Value, pane: &str| {
        agents
            .as_array()
            .unwrap()
            .iter()
            .find(|card| card["pane_id"] == pane)
            .map(|card| card["claude_account"].clone())
            .unwrap()
    };
    assert_eq!(label_of(&detail["agents"], "pane-one"), "Main");
    assert_eq!(label_of(&detail["agents"], "pane-two"), "Second");
    let (_f, agents) = read(f, crate::app_api::AppRead::Agents);
    assert_eq!(label_of(&agents["agents"], "pane-two"), "Second");
}
