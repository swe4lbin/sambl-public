//! The shared Claude Code memory folder of a role (`role_memory`): the
//! folder's key, the launch settings, the brief, the size item and the
//! daily copies. Never a real agent.

use crate::role_memory::*;
use crate::role_panes::role_pane_id;
use crate::role_panes_tests::{Fixture, START};
use crate::*;
use sambl_natives::scratch::TempGuard;
use std::path::Path;

const DAY: u64 = 24 * 60 * 60_000;

fn edit_memory(f: &mut Fixture, dir: &str) -> Result<Vec<u64>, DaemonError> {
    f.daemon.execute(Command::RoleEdit {
        workspace_id: f.workspace.clone(),
        role_id: COORDINATOR_ROLE.into(),
        name: None,
        charter: None,
        subscriptions: None,
        batch_minutes: None,
        model: None,
        budget_wakes: None,
        budget_tokens: None,
        stale_after_days: None,
        idle_minutes: None,
        keep_awake: None,
        memory_dir: Some(dir.into()),
        refresh_at: None,
        refresh_turns: None,
        refresh_tokens: None,
        by: None,
    })
}

fn use_claude(f: &mut Fixture) {
    let mut settings = f.daemon.journal.global_settings().unwrap();
    settings.default_cli = AgentCli::Claude;
    f.daemon.execute(Command::SettingsSet { settings }).unwrap();
}

/// A fixture whose Claude Code config is a scratch folder of its own.
fn fixture(tag: &str) -> (Fixture, TempGuard) {
    let mut f = Fixture::new(tag);
    let config = TempGuard::unique(&format!("{tag}-claude"));
    f.daemon.claude_config = Some(config.to_path_buf());
    f.daemon.sleep.roles.duty.tz_offset_minutes = Some(0);
    (f, config)
}

/// Claude Code's key: every character but letters and digits becomes `-`,
/// as in the folders of the battle and booking workspaces.
#[test]
fn the_project_key_matches_claude_codes_folders() {
    assert_eq!(
        claude_project_key(r"C:\Users\me\Documents\booking"),
        "C--Users-me-Documents-booking"
    );
    assert_eq!(
        claude_project_key("C:/Users/me/Documents/battle"),
        "C--Users-me-Documents-battle"
    );
    assert_eq!(claude_project_key("C:\\a b\\c.d_e"), "C--a-b-c-d-e");
}

/// A git root and its linked worktrees share the repo's folder; a root that
/// is no repo gets its own.
#[test]
fn a_git_root_and_its_worktrees_share_the_main_worktrees_folder_and_a_plain_root_its_own() {
    let dir = TempGuard::unique("memory-key");
    let config = dir.join("claude");
    // Not a repo: the root itself.
    let plain = dir.join("plain");
    std::fs::create_dir_all(&plain).unwrap();
    assert_eq!(memory_project_root(&plain), plain);
    let plain_text = plain.to_string_lossy().into_owned();
    assert_eq!(
        auto_memory_folder(&config, &plain_text),
        config
            .join("projects")
            .join(claude_project_key(&plain_text))
            .join("memory")
    );
    // A repo: its main worktree, also from a folder inside it.
    let repo = dir.join("repo");
    std::fs::create_dir_all(repo.join(".git").join("worktrees").join("wt")).unwrap();
    std::fs::create_dir_all(repo.join("sub")).unwrap();
    assert_eq!(memory_project_root(&repo), repo);
    assert_eq!(memory_project_root(&repo.join("sub")), repo);
    // A linked worktree elsewhere: its `.git` file points into the repo.
    let worktree = dir.join("elsewhere").join("wt");
    std::fs::create_dir_all(&worktree).unwrap();
    let gitdir = repo.join(".git").join("worktrees").join("wt");
    std::fs::write(
        worktree.join(".git"),
        format!("gitdir: {}\n", gitdir.to_string_lossy().replace('\\', "/")),
    )
    .unwrap();
    std::fs::write(gitdir.join("commondir"), "../..\n").unwrap();
    let main = memory_project_root(&worktree);
    assert_eq!(
        claude_project_key(&main.to_string_lossy()),
        claude_project_key(&repo.to_string_lossy())
    );
    assert_eq!(
        auto_memory_folder(&config, &worktree.to_string_lossy()),
        auto_memory_folder(&config, &repo.to_string_lossy())
    );
}

#[test]
fn memory_dir_is_auto_off_or_an_absolute_path() {
    assert_eq!(validate_memory_dir(" Auto ").unwrap(), ROLE_MEMORY_AUTO);
    assert_eq!(validate_memory_dir("off").unwrap(), ROLE_MEMORY_OFF);
    let absolute = std::env::temp_dir()
        .join("m")
        .to_string_lossy()
        .into_owned();
    assert_eq!(validate_memory_dir(&absolute).unwrap(), absolute);
    assert!(validate_memory_dir("relative/memory").is_err());
}

/// The Coordinator shares the auto folder by default, other roles none;
/// the setting can be changed and is refused when it is no folder.
#[test]
fn the_coordinator_shares_the_auto_folder_by_default_and_the_setting_edits() {
    let (mut f, config) = fixture("memory-edit");
    let role = f.coordinator();
    assert_eq!(role.memory_dir.as_deref(), Some(ROLE_MEMORY_AUTO));
    let root = f.daemon.workspace_root(&f.workspace);
    assert_eq!(
        f.daemon.role_memory_folder(&role),
        Some(auto_memory_folder(&config, &root))
    );
    let shown = f
        .daemon
        .role_show(&f.workspace, COORDINATOR_ROLE, false, false)
        .unwrap();
    assert_eq!(
        shown.memory_folder,
        Some(auto_memory_folder(&config, &root).display().to_string())
    );
    let error = edit_memory(&mut f, "memory").unwrap_err().to_string();
    assert!(error.contains("absolute path"), "{error}");
    let own = config.join("own-memory").to_string_lossy().into_owned();
    edit_memory(&mut f, &own).unwrap();
    assert_eq!(
        f.daemon.role_memory_folder(&f.coordinator()),
        Some(config.join("own-memory"))
    );
    edit_memory(&mut f, "off").unwrap();
    assert_eq!(f.daemon.role_memory_folder(&f.coordinator()), None);
}

/// `--settings <role folder>/claude-settings.json` for Claude Code only:
/// the push guard's deny rules always, `autoMemoryDirectory` when on.
#[test]
fn claude_role_launch_args_carry_deny_rules_and_the_memory_folder_when_on() {
    let (mut f, config) = fixture("memory-launch");
    // omp (the test default): no settings, even when on.
    let (cli, args) = f.daemon.role_launch(&f.coordinator()).unwrap();
    assert_eq!(cli, AgentCli::Omp);
    assert!(!args.iter().any(|arg| arg == "--settings"), "{args:?}");
    use_claude(&mut f);
    let (cli, args) = f.daemon.role_launch(&f.coordinator()).unwrap();
    assert_eq!(cli, AgentCli::Claude);
    let at = args
        .iter()
        .position(|arg| arg == "--settings")
        .expect("--settings");
    let file = Path::new(&args[at + 1]);
    assert_eq!(
        file,
        f.daemon
            .role_work_dir(&f.workspace, COORDINATOR_ROLE)
            .join(SETTINGS_FILE)
    );
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(file).unwrap()).unwrap();
    let root = f.daemon.workspace_root(&f.workspace);
    assert_eq!(
        settings,
        serde_json::json!({
            "autoMemoryDirectory": auto_memory_folder(&config, &root).to_string_lossy(),
            "permissions": { "deny": ROLE_DENY_RULES },
        })
    );
    edit_memory(&mut f, "off").unwrap();
    let (_, args) = f.daemon.role_launch(&f.coordinator()).unwrap();
    let at = args
        .iter()
        .position(|arg| arg == "--settings")
        .expect("--settings");
    let settings: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&args[at + 1]).unwrap()).unwrap();
    assert_eq!(
        settings,
        serde_json::json!({ "permissions": { "deny": ROLE_DENY_RULES } })
    );
    // One --settings after the hooks are merged in (Claude Code keeps only
    // the last): the deny rules survive the merge.
    let merged = sambl_harness_claude::with_session_hooks(args, None, false);
    assert_eq!(merged.iter().filter(|arg| *arg == "--settings").count(), 1);
    let at = merged.iter().position(|arg| arg == "--settings").unwrap();
    let merged: serde_json::Value = serde_json::from_str(&merged[at + 1]).unwrap();
    assert_eq!(
        merged["permissions"]["deny"],
        serde_json::json!(ROLE_DENY_RULES)
    );
    assert!(merged["hooks"].is_object(), "{merged}");
    for rule in ROLE_DENY_RULES {
        assert!(rule.starts_with("Bash(") && rule.ends_with(')'), "{rule}");
    }
    assert!(ROLE_DENY_RULES.contains(&"Bash(git push *)"));
    assert!(ROLE_DENY_RULES.iter().any(|rule| rule.contains("--force")));
    assert!(ROLE_DENY_RULES.iter().any(|rule| rule.contains("push -f")));
}

/// An omp role's brief names the folder and carries its index; a Claude
/// Code role's names the folder only (Claude Code loads the index); both
/// say the state file wins. Off: no section.
#[test]
fn the_wake_brief_names_the_shared_folder_and_an_omp_brief_carries_its_index() {
    let (mut f, _config) = fixture("memory-brief");
    let folder = f.daemon.role_memory_folder(&f.coordinator()).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::write(
        folder.join(INDEX_FILE),
        "- [Rule](rule.md) — index line one\n",
    )
    .unwrap();
    let omp = memory_brief(&folder, AgentCli::Omp);
    assert!(omp.contains(&folder.display().to_string()), "{omp}");
    assert!(omp.contains("index line one"), "{omp}");
    assert!(omp.contains("source of truth for rules, promises and decisions"));
    assert!(omp.contains("Never delete another agent's memory file without the user"));
    let claude = memory_brief(&folder, AgentCli::Claude);
    assert!(claude.contains(&folder.display().to_string()), "{claude}");
    assert!(!claude.contains("index line one"), "{claude}");
    // The wake itself.
    f.daemon.wake_role(&f.coordinator(), false).unwrap();
    let brief = f.brief();
    assert!(brief.contains("## Shared memory"), "{brief}");
    assert!(brief.contains("index line one"), "{brief}");
    // Long indexes are cut at 200 lines.
    let long: String = (0..250).map(|i| format!("- entry {i}\n")).collect();
    std::fs::write(folder.join(INDEX_FILE), long).unwrap();
    let cut = memory_brief(&folder, AgentCli::Omp);
    assert!(cut.contains("- entry 199\n") && !cut.contains("- entry 200\n"));
    edit_memory(&mut f, "off").unwrap();
    f.kill_all();
    f.daemon.wake_role(&f.coordinator(), false).unwrap();
    assert!(!f.brief().contains("## Shared memory"));
}

/// `MEMORY.md` past 180 lines (or 24 KB) raises the size item; back under
/// both clears it.
#[test]
fn an_index_past_180_lines_raises_the_size_item_and_a_pruned_one_clears_it() {
    let (mut f, _config) = fixture("memory-size");
    let folder = f.daemon.role_memory_folder(&f.coordinator()).unwrap();
    std::fs::create_dir_all(&folder).unwrap();
    let id = index_large_attention_id(&role_pane_id(&f.workspace, COORDINATOR_ROLE));
    let item = |f: &Fixture| {
        f.daemon
            .journal
            .attention()
            .unwrap()
            .into_iter()
            .find(|item| item.id == id)
    };
    let lines = |n: usize| -> String { (0..n).map(|i| format!("- fact {i}\n")).collect() };
    std::fs::write(folder.join(INDEX_FILE), lines(180)).unwrap();
    f.daemon.pump_role_memory(START).unwrap();
    assert!(item(&f).is_none(), "180 lines is at the limit, not past it");
    std::fs::write(folder.join(INDEX_FILE), lines(181)).unwrap();
    // Within the check interval nothing is looked at.
    f.daemon.pump_role_memory(START + 60_000).unwrap();
    assert!(item(&f).is_none());
    f.daemon.pump_role_memory(START + DAY).unwrap();
    let raised = item(&f).expect("size item");
    assert_eq!(
        raised.kind.as_deref(),
        Some(ATTENTION_ROLE_MEMORY_INDEX_LARGE)
    );
    assert!(raised.label.contains("181 lines"), "{}", raised.label);
    // Unchanged: no new event.
    assert!(f
        .daemon
        .pump_role_memory(START + 2 * DAY)
        .unwrap()
        .is_empty());
    // Few lines but past 24 KB.
    std::fs::write(folder.join(INDEX_FILE), "x".repeat(25 * 1024)).unwrap();
    f.daemon.pump_role_memory(START + 3 * DAY).unwrap();
    assert!(item(&f).expect("still raised").label.contains("1 lines"));
    std::fs::write(folder.join(INDEX_FILE), lines(120)).unwrap();
    f.daemon.pump_role_memory(START + 4 * DAY).unwrap();
    assert!(item(&f).is_none(), "cleared once pruned");
}

/// One copy a day into the role's folder; copies older than 14 days go.
#[test]
fn the_folder_is_copied_daily_and_copies_are_kept_14_days() {
    let (mut f, _config) = fixture("memory-copy");
    let folder = f.daemon.role_memory_folder(&f.coordinator()).unwrap();
    std::fs::create_dir_all(folder.join("sub")).unwrap();
    std::fs::write(folder.join(INDEX_FILE), "- [A](a.md)\n").unwrap();
    std::fs::write(folder.join("a.md"), "fact A").unwrap();
    std::fs::write(folder.join("sub").join("b.md"), "fact B").unwrap();
    let copies = f
        .daemon
        .role_work_dir(&f.workspace, COORDINATOR_ROLE)
        .join(COPIES_DIR);
    let days = |copies: &Path| -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(copies)
            .map(|entries| {
                entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    };
    let day_of = |at: u64| crate::role_duties::local_day(at, 0).0;
    f.daemon.pump_role_memory(START).unwrap();
    let first = day_of(START);
    assert_eq!(days(&copies), vec![first.clone()]);
    assert_eq!(
        std::fs::read_to_string(copies.join(&first).join("sub").join("b.md")).unwrap(),
        "fact B"
    );
    // Later the same day: the day's copy stands.
    std::fs::write(folder.join("a.md"), "fact A changed").unwrap();
    f.daemon.pump_role_memory(START + 3 * 60 * 60_000).unwrap();
    assert_eq!(
        std::fs::read_to_string(copies.join(&first).join("a.md")).unwrap(),
        "fact A"
    );
    // Daily for 15 more days: the first day's copy is pruned, 14 stay.
    for day in 1..=14 {
        f.daemon.pump_role_memory(START + day * DAY).unwrap();
    }
    let kept = days(&copies);
    assert_eq!(kept.len(), 14, "{kept:?}");
    assert!(!kept.contains(&first), "{kept:?}");
    assert_eq!(kept.last(), Some(&day_of(START + 14 * DAY)));
    assert_eq!(kept.first(), Some(&day_of(START + DAY)));
}

#[test]
fn pruning_removes_only_dated_copies_before_the_oldest_kept_day() {
    let dir = TempGuard::unique("memory-prune");
    for name in [
        "2026-11-01",
        "2026-11-08",
        "2026-11-09",
        "2026-11-07.partial",
        "notes",
    ] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    assert_eq!(
        prune_copies(&dir, "2026-11-08"),
        vec!["2026-11-01".to_string(), "2026-11-07.partial".to_string()]
    );
    assert!(dir.join("2026-11-08").is_dir());
    assert!(dir.join("notes").is_dir());
}
