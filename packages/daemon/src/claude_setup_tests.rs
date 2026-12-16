//! Claude account setup and readiness with fixture folders: `.claude.json`
//! files hold only the keys Sambl reads (and a few it must skip), never a
//! login; the fake `claude` and `cmd.exe` are the only programs started.

use super::*;
use crate::*;
use sambl_natives::scratch::TempGuard;

struct Fixture {
    dir: TempGuard,
    daemon: Daemon,
    /// The default account's folder.
    main: PathBuf,
    run_id: RunId,
}

impl Fixture {
    fn new(tag: &str) -> Self {
        let dir = TempGuard::unique(&format!("claude-setup-{tag}"));
        let main = dir.join("main-config");
        let plan = dir.join("plan");
        let home = dir.join("home");
        for folder in [&main, &plan, &home] {
            std::fs::create_dir_all(folder).unwrap();
        }
        let mut daemon = Daemon::in_memory().unwrap();
        daemon.claude_config = Some(main.clone());
        daemon.claude_accounts.home = home;
        daemon.claude_accounts.main_home_file = None;
        let run_id =
            crate::tests::plan_on(&mut daemon, &plan, "accounts", WorktreePolicy::Isolated);
        Self {
            dir,
            daemon,
            main,
            run_id,
        }
    }

    fn add(
        &mut self,
        id: Option<&str>,
        label: Option<&str>,
        copy: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        self.daemon.execute(Command::ClaudeAccountAdd {
            id: id.map(str::to_string),
            label: label.map(str::to_string),
            copy_settings: copy,
        })
    }

    fn status(&self, id: &str) -> ClaudeAccountStatus {
        self.daemon
            .claude_account_statuses()
            .unwrap()
            .into_iter()
            .find(|status| status.id == id)
            .unwrap_or_else(|| panic!("no account {id}"))
    }

    fn account(&self, id: &str) -> ClaudeAccount {
        self.daemon
            .journal
            .global_settings()
            .unwrap()
            .claude_account_registry()
            .into_iter()
            .find(|account| account.id == id)
            .unwrap()
    }

    fn folder(&self, id: &str) -> PathBuf {
        self.dir.join("home").join(format!(".claude-{id}"))
    }

    fn login_briefs(&self, id: &str) -> Vec<Brief> {
        self.daemon.login_briefs(id).unwrap()
    }

    fn pass(&mut self) {
        self.daemon.claude_accounts_pass().unwrap();
    }
}

/// A global config as Claude Code writes it, with only key-level content:
/// the two keys Sambl reads, and others it skips.
fn global_config(onboarded: bool, account: Option<(&str, &str, &str)>) -> String {
    let mut config = serde_json::json!({
        "numStartups": 3,
        "userID": "fixture-user-id",
        "projects": {"C:/plan": {"hasTrustDialogAccepted": true, "allowedTools": []}},
        "hasCompletedOnboarding": onboarded,
    });
    if let Some((email, account_uuid, org_uuid)) = account {
        config["oauthAccount"] = serde_json::json!({
            "emailAddress": email,
            "organizationName": "Fixture Org",
            "accountUuid": account_uuid,
            "organizationUuid": org_uuid,
            "displayName": "Fixture",
            "billingType": "fixture",
        });
    }
    config.to_string()
}

fn write_config(folder: &Path, onboarded: bool, account: Option<(&str, &str, &str)>) {
    std::fs::create_dir_all(folder).unwrap();
    std::fs::write(
        folder.join(".claude.json"),
        global_config(onboarded, account),
    )
    .unwrap();
}

/// The default account's folder holds a login and settings with secrets
/// in `env` and a helper, as a real one may.
fn main_with_secrets(main: &Path) {
    std::fs::write(main.join(CREDENTIALS_FILE), "FIXTURE-LOGIN-NEVER-READ").unwrap();
    std::fs::write(
        main.join("settings.json"),
        // Built from the key names, so it reads as no secret to the leak gate.
        serde_json::json!({
            SETTINGS_SKIPPED[0]: {"FIXTURE_VAR": "env-value-never-copied", "OTHER": "x"},
            SETTINGS_SKIPPED[1]: "helper.cmd",
            SETTINGS_SKIPPED[7]: "org-1",
            "permissions": {"allow": ["Bash(npm test:*)"]},
            "theme": "dark",
        })
        .to_string(),
    )
    .unwrap();
    std::fs::write(main.join("CLAUDE.md"), "# my rules\n").unwrap();
    let skill = main.join("skills").join("fixture-skill");
    std::fs::create_dir_all(&skill).unwrap();
    std::fs::write(skill.join("SKILL.md"), "a skill\n").unwrap();
    // A login where none belongs is still never copied or opened.
    std::fs::write(main.join("skills").join(CREDENTIALS_FILE), "FIXTURE-LOGIN").unwrap();
    std::fs::create_dir_all(main.join("projects").join("C--plan")).unwrap();
    std::fs::write(
        main.join("projects").join("C--plan").join("s.jsonl"),
        "{}\n",
    )
    .unwrap();
}

#[test]
fn the_global_config_gives_onboarding_and_the_signed_in_account_only() {
    let raw = global_config(true, Some(("a@example.test", "acct-1", "org-1")));
    let observed = parse_global(raw.as_bytes()).unwrap();
    assert!(observed.onboarded && observed.signed_in);
    assert_eq!(observed.email.as_deref(), Some("a@example.test"));
    assert_eq!(observed.organization.as_deref(), Some("Fixture Org"));
    assert_eq!(observed.account_uuid.as_deref(), Some("acct-1"));
    assert_eq!(observed.organization_uuid.as_deref(), Some("org-1"));

    let new_folder = parse_global(global_config(false, None).as_bytes()).unwrap();
    assert!(!new_folder.onboarded && !new_folder.signed_in);
    // Only `true` is onboarded; an oauthAccount must be an object.
    let odd = parse_global(br#"{"hasCompletedOnboarding":"yes","oauthAccount":"x"}"#).unwrap();
    assert!(!odd.onboarded && !odd.signed_in);
    // A torn read (Claude Code writing it) is no reading.
    assert_eq!(parse_global(br#"{"hasCompletedOnboarding":tr"#), None);
}

#[test]
fn settings_copy_leaves_out_env_and_auth_helpers() {
    let raw = r#"{"env":{"A_TOKEN":"s","B":"t"},"apiKeyHelper":"h","awsAuthRefresh":"r","awsCredentialExport":"e","gcpAuthRefresh":"g","otelHeadersHelper":"o","forceLoginMethod":"claudeai","forceLoginOrgUUID":"u","permissions":{"allow":["Edit"]},"statusLine":{"type":"command","command":"x"},"theme":"dark"}"#;
    let (text, env) = filtered_settings(raw.as_bytes()).unwrap();
    let kept: serde_json::Value = serde_json::from_str(&text).unwrap();
    for key in SETTINGS_SKIPPED {
        assert!(kept.get(key).is_none(), "{key} was copied");
    }
    assert_eq!(kept["permissions"]["allow"][0], "Edit");
    assert_eq!(kept["theme"], "dark");
    assert!(kept.get("statusLine").is_some());
    assert_eq!(env, ["A_TOKEN", "B"]);
    assert!(!text.contains("\"s\""), "no env value is written");
    assert_eq!(filtered_settings(b"[1,2]"), None);
    assert_eq!(filtered_settings(b"not json"), None);
}

#[test]
fn ids_come_from_labels_and_never_name_main() {
    assert_eq!(slug("Work (Acme)"), "work-acme");
    assert_eq!(slug("  "), "");
    assert_eq!(checked_id("work-2").unwrap(), "work-2");
    for bad in [
        "main",
        "Work",
        "a b",
        "-x",
        "x-",
        "",
        "a/b",
        "abcdefghijklmnopqrstuvwxyz",
    ] {
        assert!(checked_id(bad).is_err(), "{bad}");
    }
}

/// `add` makes `<home>\.claude-<id>` with the allowed files of the default
/// account (settings without `env` and helpers), registers the account
/// off until it is ready and briefs the user to sign in there.
#[test]
fn an_added_account_gets_its_folder_and_allowed_files_and_a_login_brief() {
    let mut f = Fixture::new("add");
    main_with_secrets(&f.main);
    f.add(Some("work"), Some("Work"), true).unwrap();

    let folder = f.folder("work");
    let settings: serde_json::Value =
        serde_json::from_slice(&std::fs::read(folder.join("settings.json")).unwrap()).unwrap();
    assert!(settings.get("env").is_none() && settings.get("apiKeyHelper").is_none());
    assert!(settings.get("forceLoginOrgUUID").is_none());
    assert_eq!(settings["theme"], "dark");
    assert_eq!(
        std::fs::read_to_string(folder.join("CLAUDE.md")).unwrap(),
        "# my rules\n"
    );
    assert!(folder
        .join("skills")
        .join("fixture-skill")
        .join("SKILL.md")
        .is_file());
    // Never a login, a global config or a transcript.
    assert!(!folder.join(CREDENTIALS_FILE).exists());
    assert!(!folder.join("skills").join(CREDENTIALS_FILE).exists());
    assert!(!folder.join(".claude.json").exists());
    assert!(!folder.join("projects").exists());

    let account = f.account("work");
    assert_eq!(
        account.config_dir.as_deref(),
        Some(folder.to_string_lossy().as_ref())
    );
    assert!(!account.enabled && account.enable_when_ready);
    assert_eq!(account.label, "Work");
    let status = f.status("work");
    assert_eq!(status.state, ClaudeAccountState::NeedsSetup);
    assert_eq!(status.usage_account, status.folder);
    // The default account is listed too, first.
    let all = f.daemon.claude_account_statuses().unwrap();
    assert_eq!(all[0].id, MAIN_CLAUDE_ACCOUNT);
    assert!(all[0].default);

    let briefs = f.login_briefs("work");
    assert_eq!(briefs.len(), 1, "{briefs:?}");
    let brief = &briefs[0];
    assert_eq!(brief.kind.as_deref(), Some(BRIEF_KIND_LOGIN));
    assert_eq!(brief.to, BriefTarget::User);
    let text = match &brief.blocks[0] {
        BriefBlock::Markdown { text } => text.clone(),
        other => panic!("{other:?}"),
    };
    assert!(
        text.contains(&format!(
            "set \"CLAUDE_CONFIG_DIR={}\" && claude",
            folder.display()
        )),
        "{text}"
    );
    assert!(
        text.contains("FIXTURE_VAR, OTHER"),
        "the env names are listed: {text}"
    );
    assert!(!text.contains("env-value-never-copied"));
    assert!(matches!(
        brief.actions[0].command,
        Some(Command::ClaudeAccountSetup { ref account_id, .. }) if account_id == "work"
    ));

    // The id is taken; an existing folder is taken as it is, nothing copied.
    assert!(f.add(Some("work"), None, true).is_err());
    let kept = f.folder("kept");
    std::fs::create_dir_all(&kept).unwrap();
    std::fs::write(kept.join("CLAUDE.md"), "theirs").unwrap();
    f.add(Some("kept"), None, true).unwrap();
    assert_eq!(
        std::fs::read_to_string(kept.join("CLAUDE.md")).unwrap(),
        "theirs"
    );
    assert!(!kept.join("settings.json").exists());
    // No id: from the label, else the next free number.
    f.add(None, Some("Side Project"), false).unwrap();
    assert!(f.folder("side-project").is_dir());
    f.add(None, None, false).unwrap();
    assert!(f.folder("account-2").is_dir());
}

/// The test the stage asks for: no code path opens a `.credentials.json`.
/// Fixture logins sit in the default account's folder and the new one;
/// adding with the copy, every readiness pass, the statuses and the gate
/// run; the read wrapper saw no login opened, and refuses one asked for.
#[test]
fn no_code_path_reads_a_credentials_file() {
    let mut f = Fixture::new("credentials");
    main_with_secrets(&f.main);
    write_config(
        &f.main,
        true,
        Some(("main@example.test", "acct-main", "org-1")),
    );
    f.add(Some("work"), None, true).unwrap();
    let work = f.folder("work");
    std::fs::write(work.join(CREDENTIALS_FILE), "FIXTURE-LOGIN-NEVER-READ").unwrap();
    write_config(
        &work,
        true,
        Some(("work@example.test", "acct-work", "org-1")),
    );
    f.pass();
    f.pass();
    let _ = f.daemon.claude_account_statuses().unwrap();
    let _ = f
        .daemon
        .claude_launch_blocked(Some(&f.account("work").reference()));
    let _ = f.daemon.claude_launch_blocked(None);

    let asked = reads::under(&f.dir);
    assert!(
        asked
            .iter()
            .any(|(path, opened)| *opened && path.ends_with(".claude.json")),
        "the watch reads through the wrapper: {asked:?}"
    );
    assert!(
        !asked
            .iter()
            .any(|(path, opened)| *opened && is_credentials(path)),
        "a login was opened: {asked:?}"
    );
    let refused = read_account_file(&work.join(CREDENTIALS_FILE)).unwrap_err();
    assert_eq!(refused.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(reads::under(&f.dir)
        .iter()
        .any(|(path, opened)| !opened && is_credentials(path)));
    assert!(!work.join("skills").join(CREDENTIALS_FILE).exists());

    // And no other way in: this module opens files only in the wrapper.
    let source = include_str!("claude_setup.rs");
    let code = source.split("#[cfg(test)]\n#[path").next().unwrap();
    assert_eq!(
        code.matches("std::fs::read(").count(),
        1,
        "one read: the wrapper"
    );
    for other in ["File::open", "read_to_string", "fs::copy", "OpenOptions"] {
        assert!(!code.contains(other), "{other} bypasses read_account_file");
    }
}

/// Signed in and onboarded: enabled by itself, labelled with its email
/// when it was added without a label, and its login brief withdrawn.
#[test]
fn a_folder_signed_in_enables_itself_labelled_with_its_email() {
    let mut f = Fixture::new("ready");
    write_config(
        &f.main,
        true,
        Some(("main@example.test", "acct-main", "org-1")),
    );
    f.add(Some("work"), None, false).unwrap();
    assert_eq!(f.status("work").label, "work");
    let brief = f.login_briefs("work").remove(0);

    // Onboarding done, not signed in yet.
    write_config(&f.folder("work"), true, None);
    f.pass();
    let status = f.status("work");
    assert_eq!(status.state, ClaudeAccountState::NeedsSetup);
    assert_eq!(status.reason.as_deref(), Some("not signed in"));

    write_config(
        &f.folder("work"),
        true,
        Some(("work@example.test", "acct-work", "org-1")),
    );
    f.pass();
    let status = f.status("work");
    assert_eq!(status.state, ClaudeAccountState::Ready, "{status:?}");
    assert_eq!(status.email.as_deref(), Some("work@example.test"));
    let account = f.account("work");
    assert!(account.enabled && !account.enable_when_ready);
    assert_eq!(account.label, "work@example.test");
    let brief = f.daemon.journal.brief(&brief.id).unwrap().unwrap();
    assert_ne!(brief.status, BriefStatus::Open);
    assert!(f.login_briefs("work").is_empty());

    // Renamed, turned off and on, removed: the folder stays.
    f.daemon
        .execute(Command::ClaudeAccountEdit {
            account_id: "work".into(),
            label: Some("Work".into()),
            enabled: Some(false),
            cloud_ready: None,
        })
        .unwrap();
    assert_eq!(f.status("work").state, ClaudeAccountState::Disabled);
    assert_eq!(f.status("work").label, "Work");
    f.daemon
        .execute(Command::ClaudeAccountEdit {
            account_id: "work".into(),
            label: None,
            enabled: Some(true),
            cloud_ready: None,
        })
        .unwrap();
    assert_eq!(f.status("work").state, ClaudeAccountState::Ready);
    for refused in [
        Command::ClaudeAccountEdit {
            account_id: MAIN_CLAUDE_ACCOUNT.into(),
            label: None,
            enabled: Some(false),
            cloud_ready: None,
        },
        Command::ClaudeAccountRemove {
            account_id: MAIN_CLAUDE_ACCOUNT.into(),
        },
        Command::ClaudeAccountRemove {
            account_id: "nobody".into(),
        },
        Command::ClaudeAccountEdit {
            account_id: "work".into(),
            label: Some("  ".into()),
            enabled: None,
            cloud_ready: None,
        },
    ] {
        assert!(f.daemon.execute(refused.clone()).is_err(), "{refused:?}");
    }
    f.daemon
        .execute(Command::ClaudeAccountRemove {
            account_id: "work".into(),
        })
        .unwrap();
    assert!(f
        .daemon
        .claude_account_statuses()
        .unwrap()
        .iter()
        .all(|s| s.id != "work"));
    assert!(
        f.folder("work").join(".claude.json").is_file(),
        "the folder stays"
    );
}

/// Signed in as the same Claude account as another: a duplicate, kept off,
/// enabling it refused, the user told; signed in to another one, it is
/// enabled.
#[test]
fn a_folder_signed_in_as_another_account_is_a_duplicate_and_stays_off() {
    let mut f = Fixture::new("duplicate");
    write_config(
        &f.main,
        true,
        Some(("main@example.test", "acct-main", "org-1")),
    );
    f.add(Some("work"), Some("Work"), false).unwrap();
    f.pass();
    write_config(
        &f.folder("work"),
        true,
        Some(("main@example.test", "acct-main", "org-1")),
    );
    f.pass();
    let status = f.status("work");
    assert_eq!(status.state, ClaudeAccountState::Duplicate);
    assert_eq!(status.duplicate_of.as_deref(), Some(MAIN_CLAUDE_ACCOUNT));
    assert!(!f.account("work").enabled);
    let briefs = f.login_briefs("work");
    assert_eq!(briefs.len(), 1);
    assert!(
        briefs[0].title.contains("signed in as main"),
        "{}",
        briefs[0].title
    );
    let refused = f
        .daemon
        .execute(Command::ClaudeAccountEdit {
            account_id: "work".into(),
            label: None,
            enabled: Some(true),
            cloud_ready: None,
        })
        .unwrap_err();
    assert!(
        refused.to_string().contains("same Claude account"),
        "{refused}"
    );

    // The same account in another organization is another account.
    write_config(
        &f.folder("work"),
        true,
        Some(("main@example.test", "acct-main", "org-2")),
    );
    f.pass();
    assert_eq!(f.status("work").state, ClaudeAccountState::Ready);
    assert!(f.account("work").enabled);
}

/// The gate: a Claude launch on a folder that is not onboarded is refused
/// naming the account; a stage whose worker would run on such a default
/// account waits with that reason (and its login brief), and starts by
/// itself once the folder is ready.
#[test]
fn the_gate_holds_a_launch_on_an_unonboarded_folder() {
    let mut f = Fixture::new("gate");
    f.add(Some("fresh"), Some("Fresh"), false).unwrap();
    write_config(&f.folder("fresh"), false, None);
    f.pass();
    let fresh = f.account("fresh").reference();
    let session = sambl_harness_claude::new_session_id();
    let refused = f
        .daemon
        .spawn_session(
            f.run_id.clone(),
            PaneId("pane-fresh".into()),
            "agent".into(),
            AgentProfile {
                name: "agent".into(),
                binary: "claude".into(),
                args: Vec::new(),
                profile: String::new(),
                native_session: Some(NativeSessionRef {
                    version: 1,
                    provider: sambl_harness_claude::PROVIDER.into(),
                    value: session.clone(),
                }),
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                claude_account: Some(fresh),
                claude_fork_from: None,
            },
            "claude".into(),
            vec!["--resume".into(), session],
            String::new(),
            80,
            24,
            false,
            None,
        )
        .unwrap_err();
    let refused = refused.to_string();
    assert!(refused.contains("Claude account Fresh"), "{refused}");
    assert!(refused.contains("onboarding is not finished"), "{refused}");
    assert!(f
        .daemon
        .journal
        .pane(&PaneId("pane-fresh".into()))
        .unwrap()
        .is_none());

    // The default account stalled on onboarding (2026-12-10): the stage
    // waits instead of starting a worker on the theme picker.
    write_config(
        &f.main,
        false,
        Some(("main@example.test", "acct-main", "org-1")),
    );
    f.pass();
    f.daemon
        .execute(Command::SettingsSet {
            settings: GlobalSettings {
                default_cli: AgentCli::Claude,
                // No wait for memory on a busy machine.
                dispatch_memory_reserve_mb: Some(0),
                ..f.daemon.journal.global_settings().unwrap()
            },
        })
        .unwrap();
    let stage = StageId("s".into());
    f.daemon
        .journal
        .append(&Event::StageAdded {
            run_id: f.run_id.clone(),
            stage: Stage {
                id: stage.clone(),
                kind: StageKind::Implementor,
                title: "s".into(),
                spec: String::new(),
                status: StageStatus::Queued,
                progress: 0.0,
                done_items: 0,
                total_items: 1,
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
            },
            after: None,
        })
        .unwrap();
    f.daemon
        .execute(Command::RunSetSettings {
            run_id: f.run_id.clone(),
            settings: PlanSettings {
                worktree_policy: WorktreePolicy::Isolated,
                start_policy: StartPolicy::Auto,
                ..PlanSettings::default()
            },
        })
        .unwrap();
    let attempt = |f: &Fixture| {
        f.daemon
            .journal
            .attempts()
            .unwrap()
            .into_iter()
            .find(|attempt| attempt.stage_id == stage)
            .expect("an attempt")
    };
    let waiting = attempt(&f);
    assert_eq!(waiting.agent_id, None);
    let reason = waiting.exit_reason.clone().unwrap_or_default();
    assert!(reason.starts_with(ACCOUNT_WAIT), "{reason}");
    assert!(reason.contains("Claude account Main"), "{reason}");
    let shown = f
        .daemon
        .snapshot()
        .unwrap()
        .stage_waits
        .into_iter()
        .find(|wait| wait.stage_id == stage)
        .unwrap()
        .wait_reason;
    assert!(shown.starts_with("Claude account Main"), "{shown}");
    assert!(crate::waits::needs_person(&shown));
    assert_eq!(f.login_briefs(MAIN_CLAUDE_ACCOUNT).len(), 1);

    // Onboarded: the next pass dispatches it (its checkout fails on this
    // non-Git folder, so no agent starts).
    write_config(
        &f.main,
        true,
        Some(("main@example.test", "acct-main", "org-1")),
    );
    f.pass();
    let dispatched = attempt(&f);
    assert!(
        !dispatched
            .exit_reason
            .as_deref()
            .unwrap_or_default()
            .starts_with(ACCOUNT_WAIT),
        "{dispatched:?}"
    );
    assert!(f.login_briefs(MAIN_CLAUDE_ACCOUNT).is_empty());
}

/// A default account without any global config (test and e2e daemons) is
/// not held: Claude Code there is what the user runs anyway.
#[test]
fn a_default_account_without_a_global_config_is_not_held() {
    let mut f = Fixture::new("no-config");
    assert_eq!(f.daemon.claude_launch_blocked(None), None);
    assert_eq!(
        f.status(MAIN_CLAUDE_ACCOUNT).state,
        ClaudeAccountState::Ready
    );
    f.add(Some("work"), None, false).unwrap();
    let blocked = f
        .daemon
        .claude_launch_blocked(Some(&f.account("work").reference()))
        .unwrap();
    assert!(blocked.contains("never set up"), "{blocked}");
}

/// A pane on an account shows the login screen, or its turn ends on an
/// auth failure: the account needs setup (no launch on it, a login brief)
/// until its folder is signed in again.
#[test]
fn a_login_screen_or_auth_failure_marks_the_account_until_it_signs_in_again() {
    assert!(crate::dialog::login_screen(
        " Select login method:\n\n \u{276F} 1. Claude account with subscription\n"
    ));
    assert!(!crate::dialog::login_screen("\u{276F} \n"));

    let mut f = Fixture::new("signed-out");
    f.add(Some("work"), Some("Work"), false).unwrap();
    let folder = f.folder("work");
    write_config(
        &folder,
        true,
        Some(("work@example.test", "acct-work", "org-1")),
    );
    f.pass();
    assert_eq!(f.status("work").state, ClaudeAccountState::Ready);
    let work = f.account("work").reference();
    let session = sambl_harness_claude::new_session_id();
    f.daemon
        .spawn_session(
            f.run_id.clone(),
            PaneId("pane-work".into()),
            "agent".into(),
            AgentProfile {
                name: "agent".into(),
                binary: "claude".into(),
                args: Vec::new(),
                profile: String::new(),
                native_session: Some(NativeSessionRef {
                    version: 1,
                    provider: sambl_harness_claude::PROVIDER.into(),
                    value: session.clone(),
                }),
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                claude_account: Some(work.clone()),
                claude_fork_from: None,
            },
            "claude".into(),
            vec!["--resume".into(), session],
            String::new(),
            80,
            24,
            false,
            None,
        )
        .unwrap();
    let agent = f
        .daemon
        .pane_agent(&PaneId("pane-work".into()))
        .unwrap()
        .unwrap();

    // Not an auth failure: nothing.
    f.daemon
        .note_claude_auth_failure(&agent, "server_error")
        .unwrap();
    assert_eq!(f.status("work").state, ClaudeAccountState::Ready);
    f.daemon
        .execute(Command::AgentWaiting {
            run_id: f.run_id.clone(),
            agent_id: agent.clone(),
            attempt_id: None,
            event: "failure".into(),
            message: String::new(),
            context_tokens: None,
            limit: None,
            error: Some("authentication_failed".into()),
        })
        .unwrap();
    let status = f.status("work");
    assert_eq!(status.state, ClaudeAccountState::NeedsSetup);
    assert!(status
        .reason
        .as_deref()
        .unwrap()
        .contains("authentication_failed"));
    assert!(f.daemon.claude_launch_blocked(Some(&work)).is_some());
    let briefs = f.login_briefs("work");
    assert_eq!(briefs.len(), 1);
    assert!(briefs[0].title.contains("again"), "{}", briefs[0].title);
    // A pass with nothing written keeps it.
    f.pass();
    assert_eq!(f.status("work").state, ClaudeAccountState::NeedsSetup);

    // Signed in again: Claude Code wrote its config.
    write_config(
        &folder,
        true,
        Some(("work@example.test", "acct-work", "org-2")),
    );
    f.pass();
    assert_eq!(f.status("work").state, ClaudeAccountState::Ready);
    assert!(f.login_briefs("work").is_empty());

    // The login screen in a pane marks it the same way.
    f.daemon
        .note_claude_login_screen(&PaneId("pane-work".into()))
        .unwrap();
    assert_eq!(f.status("work").state, ClaudeAccountState::NeedsSetup);
    // The user says it works again.
    f.daemon
        .execute(Command::ClaudeAccountEdit {
            account_id: "work".into(),
            label: None,
            enabled: Some(true),
            cloud_ready: None,
        })
        .unwrap();
    assert_eq!(f.status("work").state, ClaudeAccountState::Ready);
    if let Some(pty) = f.daemon.ptys.get(&agent.0) {
        let _ = pty.child.lock().unwrap().kill();
    }
}

/// The setup terminal is a plain shell with the account's folder as
/// `CLAUDE_CONFIG_DIR` and no `SAMBL_*` variable at all, the daemon's
/// token included; opening it again while it runs opens nothing new.
#[cfg(windows)]
#[test]
fn the_setup_terminal_has_the_folder_and_no_sambl_variables() {
    let mut f = Fixture::new("terminal");
    f.add(Some("work"), None, false).unwrap();
    let folder = f.folder("work").to_string_lossy().into_owned();
    // The test process runs with SAMBL_* variables of its own pane; the
    // daemon's token is one more.
    let removed = setup_removed_env();
    assert!(removed
        .iter()
        .any(|name| name == sambl_natives::token::TOKEN_ENV));
    for (name, _) in std::env::vars() {
        if name.to_ascii_uppercase().starts_with("SAMBL_") {
            assert!(removed.contains(&name), "{name}");
        }
    }

    f.daemon
        .execute(Command::ClaudeAccountSetup {
            account_id: "work".into(),
            run_id: None,
        })
        .unwrap();
    let pane_id = claude_setup_pane_id("work");
    let pane = f.daemon.journal.pane(&pane_id).unwrap().unwrap();
    let profile = pane.restart.unwrap().profile;
    assert_eq!(profile.name, SETUP_PROFILE);
    assert_eq!(profile.claude_account, Some(f.account("work").reference()));
    let agent = f.daemon.pane_agent(&pane_id).unwrap().unwrap();
    f.daemon
        .execute(Command::SessionSend {
            agent_id: agent.clone(),
            text: "set\r".into(),
            trace_id: String::new(),
            raw: true,
        })
        .unwrap();
    let started = std::time::Instant::now();
    let output = loop {
        let output = String::from_utf8_lossy(&f.daemon.output(&agent)).into_owned();
        let flat: String = output.chars().filter(|ch| !ch.is_control()).collect();
        if flat.contains("PATH=") && flat.contains(".claude-work") {
            break flat;
        }
        assert!(
            started.elapsed() < std::time::Duration::from_secs(30),
            "no environment shown: {output}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    assert!(output.contains("CLAUDE_CONFIG_DIR="), "{output}");
    assert!(
        output.contains(&folder) || output.contains(".claude-work"),
        "{output}"
    );
    assert!(!output.to_ascii_uppercase().contains("SAMBL_"), "{output}");

    // Open again while it runs: the same pane, nothing new.
    let before = f.daemon.journal.agents().unwrap().len();
    f.daemon
        .execute(Command::ClaudeAccountSetup {
            account_id: "work".into(),
            run_id: Some(f.run_id.clone()),
        })
        .unwrap();
    assert_eq!(f.daemon.journal.agents().unwrap().len(), before);
    if let Some(pty) = f.daemon.ptys.get(&agent.0) {
        let _ = pty.child.lock().unwrap().kill();
    }
}

/// The login brief's "Open setup terminal" opens it.
#[cfg(windows)]
#[test]
fn the_login_brief_opens_the_setup_terminal() {
    let mut f = Fixture::new("brief-action");
    f.add(Some("work"), None, false).unwrap();
    let brief = f.login_briefs("work").remove(0);
    f.daemon
        .execute(Command::BriefAnswer {
            brief_id: brief.id.clone(),
            answer: BriefAnswer {
                action: Some("open-terminal".into()),
                ..Default::default()
            },
            by: None,
            by_id: None,
        })
        .unwrap();
    let agent = f
        .daemon
        .pane_agent(&claude_setup_pane_id("work"))
        .unwrap()
        .expect("the setup terminal");
    if let Some(pty) = f.daemon.ptys.get(&agent.0) {
        let _ = pty.child.lock().unwrap().kill();
    }
}
