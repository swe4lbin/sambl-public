//! The keep pin (`keep`): toggled, kept through a replay, shown on the
//! run summaries; every archive suggestion rule on its own; the daemon's
//! own cleanup spares a kept plan.

use crate::keep::{suggest, SuggestInputs};
use crate::tests::{git_in, git_out, plan_on, plan_with_work, run_of, test_repo};
use crate::*;

const NOW: u64 = 1_800_000_000_000;
const DAY: u64 = 86_400_000;
const ROOT: &str = "C:/work/app";

fn ws() -> String {
    workspace_key(ROOT, &RunId("run-1".into()))
}

/// A plan in [`ROOT`] with one stage of `status`; `landed`: its one plan
/// branch landed (at `NOW - 30 days`); `contact`: the user's last contact
/// that many days before [`NOW`] (`None`: none recorded).
fn add_plan(
    journal: &mut sambl_journal::Journal,
    id: &str,
    status: StageStatus,
    landed: bool,
    contact: Option<u64>,
) {
    let landing = serde_json::json!({
        "from": "1111111", "to": format!("{id}-tip"), "at": (NOW - 30 * DAY).to_string(),
    });
    let mut run = serde_json::json!({
        "id": id, "title": format!("Plan {id}"), "status": "running", "root": ROOT,
        "pipeline": {"stages": []}, "contact_recorded": true,
        "branches": [{
            "repo": "", "base_branch": "main", "plan_branch": format!("sambl/plan/{id}"),
            "worktree": "", "forked_from": "0000000",
        }],
    });
    if landed {
        run["branches"][0]["landed"] = landing;
    }
    if let Some(days) = contact {
        run["last_user_contact"] =
            serde_json::json!({"at": (NOW - days * DAY).to_string(), "kind": "chat"});
    }
    journal
        .append(&Event::RunCreated {
            run: serde_json::from_value(run).unwrap(),
        })
        .unwrap();
    journal
        .append(&Event::StageAdded {
            run_id: RunId(id.into()),
            stage: stage(&format!("{id}-stage"), status),
            after: None,
        })
        .unwrap();
}

fn stage(id: &str, status: StageStatus) -> Stage {
    Stage {
        id: StageId(id.into()),
        kind: StageKind::Implementor,
        title: "Work".into(),
        spec: String::new(),
        status,
        progress: 0.0,
        done_items: 0,
        total_items: 0,
        owner: None,
        gate: false,
        accepted: true,
        auto_accepted: false,
        proposed_by: ProposedBy::Human,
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

/// A release state of [`ROOT`]'s repo with an origin; `waiting`: the plans
/// it lists as landed but not pushed.
fn release_state(waiting: &[&str]) -> RepoRelease {
    let plans: Vec<serde_json::Value> = waiting
        .iter()
        .map(|id| {
            serde_json::json!({"run_id": id, "title": id, "landed_to": format!("{id}-tip"),
                "landed_at": (NOW - 30 * DAY).to_string()})
        })
        .collect();
    serde_json::from_value(serde_json::json!({
        "workspace_id": ws(), "repo": "", "base_branch": "main", "has_origin": true,
        "plans": plans, "computed_at": NOW.to_string(),
    }))
    .unwrap()
}

fn push_listing(plans: &[&str], at: u64) -> ReleasePushRecord {
    ReleasePushRecord {
        workspace_id: ws(),
        repo: String::new(),
        base_branch: "main".into(),
        from: "aaaaaaa".into(),
        to: "bbbbbbb".into(),
        plans: plans.iter().map(|id| RunId((*id).into())).collect(),
        by: "user".into(),
        at: at.to_string(),
        target_branch: None,
        brief_id: None,
    }
}

fn inputs(journal: &sambl_journal::Journal) -> SuggestInputs {
    SuggestInputs {
        snapshot: journal.plans_snapshot().unwrap(),
        settings: journal.workspace_settings().unwrap(),
        releases: Vec::new(),
        pushes: Vec::new(),
        now: NOW,
    }
}

fn ids(found: &ArchiveSuggestions) -> Vec<String> {
    found
        .suggestions
        .iter()
        .map(|suggestion| suggestion.run_id.0.clone())
        .collect()
}

fn journal() -> sambl_journal::Journal {
    sambl_journal::Journal::open_in_memory().unwrap()
}

#[test]
fn the_keep_pin_toggles_and_is_journaled_only_when_it_changes() {
    let mut daemon = Daemon::in_memory().unwrap();
    add_plan(&mut daemon.journal, "run-1", StageStatus::Done, true, None);
    let run_id = RunId("run-1".into());
    let kept = |daemon: &Daemon| {
        daemon
            .snapshot()
            .unwrap()
            .runs
            .into_iter()
            .find(|run| run.id == run_id)
            .unwrap()
            .kept
    };
    assert!(!kept(&daemon));
    let pin = |daemon: &mut Daemon, kept: bool| {
        daemon.execute(Command::RunSetKept {
            run_id: run_id.clone(),
            kept,
        })
    };
    assert_eq!(pin(&mut daemon, true).unwrap().len(), 1);
    assert!(kept(&daemon));
    // Pinned again: nothing to journal.
    assert!(pin(&mut daemon, true).unwrap().is_empty());
    assert_eq!(daemon.journal.count_events("run-kept").unwrap(), 1);
    assert_eq!(pin(&mut daemon, false).unwrap().len(), 1);
    assert!(!kept(&daemon));
    let refused = daemon
        .execute(Command::RunSetKept {
            run_id: RunId("run-404".into()),
            kept: true,
        })
        .unwrap_err();
    assert!(
        refused.to_string().contains("unknown run run-404"),
        "{refused}"
    );
}

#[test]
fn the_keep_pin_survives_a_replay_and_old_runs_read_as_not_kept() {
    let mut journal = journal();
    add_plan(&mut journal, "run-1", StageStatus::Done, true, None);
    add_plan(&mut journal, "run-2", StageStatus::Done, true, None);
    for (id, kept) in [("run-1", true), ("run-2", true), ("run-2", false)] {
        journal
            .append(&Event::RunKept {
                run_id: RunId(id.into()),
                kept,
            })
            .unwrap();
    }
    let kept = |journal: &sambl_journal::Journal| -> Vec<(String, bool)> {
        journal
            .runs()
            .unwrap()
            .into_iter()
            .map(|run| (run.id.0, run.kept))
            .collect()
    };
    let before = kept(&journal);
    assert_eq!(before, [("run-1".into(), true), ("run-2".into(), false)]);
    journal.rebuild_projections().unwrap();
    assert_eq!(kept(&journal), before);
    // A run written before the pin existed has no field: not kept.
    let old: Run = serde_json::from_value(serde_json::json!({
        "id": "run-9", "title": "old", "status": "running", "pipeline": {"stages": []},
    }))
    .unwrap();
    assert!(!old.kept);
    assert!(serde_json::to_value(&old).unwrap().get("kept").is_none());
}

#[test]
fn the_keep_pin_is_on_the_app_plan_card_and_detail() {
    let mut daemon = Daemon::in_memory().unwrap();
    add_plan(
        &mut daemon.journal,
        "run-1",
        StageStatus::Running,
        false,
        None,
    );
    daemon
        .execute(Command::RunSetKept {
            run_id: RunId("run-1".into()),
            kept: true,
        })
        .unwrap();
    let shared = Arc::new(Mutex::new(daemon));
    let read = |read: crate::app_api::AppRead| -> serde_json::Value {
        let body = crate::app_api::read(&shared, None, &read, &Default::default()).unwrap();
        serde_json::from_str(&body).unwrap()
    };
    let plans = read(crate::app_api::AppRead::Plans);
    assert_eq!(plans["plans"][0]["kept"], true, "{plans}");
    let detail = read(crate::app_api::AppRead::Plan(RunId("run-1".into())));
    assert_eq!(detail["run"]["kept"], true);
}

#[test]
fn a_done_landed_plan_without_recent_contact_is_suggested_with_why() {
    let mut journal = journal();
    add_plan(&mut journal, "run-1", StageStatus::Done, true, Some(20));
    let found = suggest(&inputs(&journal), None, None);
    assert_eq!(ids(&found), ["run-1"]);
    let suggestion = &found.suggestions[0];
    assert_eq!(suggestion.title, "Plan run-1");
    assert_eq!(suggestion.workspace_id, ws());
    assert_eq!(suggestion.after_days, DEFAULT_ARCHIVE_SUGGEST_AFTER_DAYS);
    assert_eq!(
        suggestion.last_user_contact.as_ref().map(|c| c.kind),
        Some(UserContactKind::Chat)
    );
    assert_eq!(suggestion.landed_at, (NOW - 30 * DAY).to_string());
    // No release train in the workspace: released does not apply.
    assert_eq!(suggestion.released, SuggestionRelease::NotApplicable);
}

#[test]
fn a_kept_plan_is_never_suggested() {
    let mut journal = journal();
    add_plan(&mut journal, "run-1", StageStatus::Done, true, Some(20));
    add_plan(&mut journal, "run-2", StageStatus::Done, true, Some(20));
    journal
        .append(&Event::RunKept {
            run_id: RunId("run-1".into()),
            kept: true,
        })
        .unwrap();
    assert_eq!(ids(&suggest(&inputs(&journal), None, None)), ["run-2"]);
}

#[test]
fn a_plan_not_landed_is_not_suggested() {
    let mut journal = journal();
    add_plan(&mut journal, "run-1", StageStatus::Done, false, Some(20));
    add_plan(&mut journal, "run-2", StageStatus::Done, true, Some(20));
    assert_eq!(ids(&suggest(&inputs(&journal), None, None)), ["run-2"]);
}

#[test]
fn a_plan_with_work_after_its_landing_or_not_done_is_not_suggested() {
    let mut journal = journal();
    // A stage still running.
    add_plan(&mut journal, "run-1", StageStatus::Running, true, Some(20));
    // Done, but an attempt finished after the landing: unlanded work.
    add_plan(&mut journal, "run-2", StageStatus::Done, true, Some(20));
    let mut inputs = inputs(&journal);
    inputs.snapshot.attempts.push(
        serde_json::from_value(serde_json::json!({
            "id": "attempt-1", "run_id": "run-2", "stage_id": "run-2-stage", "number": 1,
            "status": "succeeded", "created_at": (NOW - 2 * DAY).to_string(),
            "finished_at": (NOW - DAY).to_string(),
        }))
        .unwrap(),
    );
    assert!(suggest(&inputs, None, None).suggestions.is_empty());
}

#[test]
fn with_a_release_train_only_released_landings_are_suggested() {
    let mut journal = journal();
    add_plan(&mut journal, "run-1", StageStatus::Done, true, Some(20));
    add_plan(&mut journal, "run-2", StageStatus::Done, true, Some(20));
    add_plan(&mut journal, "run-3", StageStatus::Done, true, Some(20));
    // The train's state: run-1 waits for a push; run-2 and run-3 are on
    // the remote; a push listed run-3.
    let mut inputs = inputs(&journal);
    inputs.releases = vec![release_state(&["run-1"])];
    inputs.pushes = vec![push_listing(&["run-3"], NOW - 10 * DAY)];
    let found = suggest(&inputs, None, None);
    assert_eq!(ids(&found), ["run-2", "run-3"]);
    assert_eq!(
        found.suggestions[0].released,
        SuggestionRelease::Released { at: None }
    );
    assert_eq!(
        found.suggestions[1].released,
        SuggestionRelease::Released {
            at: Some((NOW - 10 * DAY).to_string())
        }
    );

    // Only journaled pushes (no state read yet): only what a push listed.
    inputs.releases.clear();
    assert_eq!(ids(&suggest(&inputs, None, None)), ["run-3"]);
    // A state that could not be read says nothing either.
    let mut failed = release_state(&[]);
    failed.error = Some("git failed".into());
    inputs.releases = vec![failed];
    assert_eq!(ids(&suggest(&inputs, None, None)), ["run-3"]);
}

#[test]
fn recent_contact_keeps_a_plan_off_the_list_old_or_none_puts_it_on() {
    let mut journal = journal();
    add_plan(&mut journal, "run-1", StageStatus::Done, true, Some(3));
    add_plan(&mut journal, "run-2", StageStatus::Done, true, Some(15));
    add_plan(&mut journal, "run-3", StageStatus::Done, true, None);
    // From before contact was recorded: unknown.
    let mut old: Run = journal.run(&RunId("run-3".into())).unwrap().unwrap();
    old.id = RunId("run-4".into());
    old.contact_recorded = false;
    journal.append(&Event::RunCreated { run: old }).unwrap();
    let found = suggest(&inputs(&journal), None, None);
    // No recorded contact first, then the oldest.
    assert_eq!(ids(&found), ["run-3", "run-4", "run-2"]);
    assert!(found.suggestions[0].contact_recorded);
    assert!(!found.suggestions[1].contact_recorded);
    assert!(found.suggestions[1].last_user_contact.is_none());
}

#[test]
fn an_archived_plan_or_one_under_an_archived_parent_is_not_suggested() {
    let mut journal = journal();
    add_plan(&mut journal, "run-1", StageStatus::Done, true, Some(20));
    add_plan(&mut journal, "run-2", StageStatus::Done, true, Some(20));
    add_plan(&mut journal, "run-3", StageStatus::Done, true, Some(20));
    journal
        .append(&Event::RunArchived {
            run_id: RunId("run-1".into()),
            archived: true,
        })
        .unwrap();
    let mut inputs = inputs(&journal);
    // run-3 is a subplan of run-1.
    let child = inputs
        .snapshot
        .runs
        .iter_mut()
        .find(|run| run.id.0 == "run-3")
        .unwrap();
    child.parent = Some(RunId("run-1".into()));
    assert_eq!(ids(&suggest(&inputs, None, None)), ["run-2"]);
}

#[test]
fn the_workspace_day_count_and_the_asked_days_are_respected() {
    let mut journal = journal();
    add_plan(&mut journal, "run-1", StageStatus::Done, true, Some(10));
    add_plan(&mut journal, "run-2", StageStatus::Done, true, Some(20));
    // Default 14 days.
    assert_eq!(ids(&suggest(&inputs(&journal), None, None)), ["run-2"]);
    // The workspace says 7.
    journal
        .append(&Event::WorkspaceSettingsChanged {
            settings: WorkspaceSettings {
                workspace_id: ws(),
                archive_suggest_after_days: Some(7),
                ..Default::default()
            },
        })
        .unwrap();
    let found = suggest(&inputs(&journal), None, None);
    // Oldest contact first.
    assert_eq!(ids(&found), ["run-2", "run-1"]);
    assert_eq!(found.suggestions[0].after_days, 7);
    assert_eq!(found.days, None);
    // Asked for 30: neither.
    let found = suggest(&inputs(&journal), None, Some(30));
    assert!(found.suggestions.is_empty());
    assert_eq!(found.days, Some(30));
    // Another workspace asked for: nothing of this one.
    assert!(
        suggest(&inputs(&journal), Some("root:c:/elsewhere"), Some(1))
            .suggestions
            .is_empty()
    );
    assert_eq!(
        suggest(&inputs(&journal), Some(&ws()), Some(1))
            .suggestions
            .len(),
        2
    );
}

#[test]
fn the_suggestion_setting_and_query_go_through_the_daemon() {
    let mut daemon = Daemon::in_memory().unwrap();
    add_plan(&mut daemon.journal, "run-1", StageStatus::Done, true, None);
    let query = |daemon: &mut Daemon, days: Option<u32>| -> ArchiveSuggestions {
        let res = daemon.handle_rpc(RpcRequest {
            jsonrpc: "2.0".into(),
            id: 1,
            method: "cmd".into(),
            params: Command::PlanArchiveSuggestions {
                workspace_id: None,
                days,
            },
            trace_id: None,
            request_id: None,
        });
        assert!(res.error.is_none(), "{:?}", res.error);
        serde_json::from_value(res.result.unwrap()).unwrap()
    };
    // Never contacted: on the list whatever the day count.
    let found = query(&mut daemon, None);
    assert_eq!(ids(&found), ["run-1"]);
    assert_eq!(found.suggestions[0].after_days, 14);
    let set = |daemon: &mut Daemon, days: Option<u32>| {
        daemon.execute(Command::WorkspaceSetArchiveSuggest {
            workspace_id: ws(),
            days,
        })
    };
    assert_eq!(set(&mut daemon, Some(30)).unwrap().len(), 1);
    assert!(set(&mut daemon, Some(30)).unwrap().is_empty());
    assert_eq!(query(&mut daemon, None).suggestions[0].after_days, 30);
    assert_eq!(set(&mut daemon, None).unwrap().len(), 1);
    assert_eq!(query(&mut daemon, None).suggestions[0].after_days, 14);
    assert!(set(&mut daemon, Some(0)).is_err());
    let unknown = daemon
        .execute(Command::WorkspaceSetArchiveSuggest {
            workspace_id: "root:c:/nowhere".into(),
            days: Some(3),
        })
        .unwrap_err();
    assert!(
        unknown.to_string().contains("unknown workspace"),
        "{unknown}"
    );
    // The query is read-only: never a journaled command.
    assert!(daemon
        .execute(Command::PlanArchiveSuggestions {
            workspace_id: None,
            days: None
        })
        .is_err());
}

fn remove_test_dirs(daemon: &Daemon, repo: &std::path::Path) {
    for base in daemon.worktree_bases() {
        for kind in ["sambl-worktrees", "sambl-plans"] {
            let _ = std::fs::remove_dir_all(base.join(kind).join(&daemon.instance_id));
        }
    }
    let _ = std::fs::remove_dir_all(repo);
}

fn land(daemon: &mut Daemon, run_id: &RunId) {
    let expect = daemon
        .land_preview(run_id, None)
        .unwrap()
        .repos
        .into_iter()
        .map(|repo| LandExpectation {
            repo: repo.repo,
            base_sha: repo.base_sha,
            plan_sha: repo.plan_sha,
        })
        .collect();
    daemon
        .execute(Command::RunLand {
            run_id: run_id.clone(),
            expect,
            repos: None,
            skip_verify: None,
            allow_failed: None,
            by: None,
        })
        .unwrap();
}

/// The landing's worktree removal, the landed-plan sweep and the
/// archived-plan sweep all spare a kept plan; the cache trim does not: its
/// caches go (short of space too), its worktree stays. Once the pin is off,
/// the sweep takes its worktree and branch.
#[test]
fn the_daemons_own_cleanup_spares_a_kept_plan() {
    let mut daemon = Daemon::in_memory().unwrap();
    let (repo, _) = test_repo("keep-cleanup");
    git_in(&repo, &["branch", "dev"]);
    let run_id = plan_on(&mut daemon, &repo, "kept", WorktreePolicy::Isolated);
    daemon
        .execute(Command::RunSetBaseBranch {
            run_id: run_id.clone(),
            repo: String::new(),
            base_branch: "dev".into(),
            create_local: false,
        })
        .unwrap();
    plan_with_work(&mut daemon, &run_id, "work", &[("plan.txt", "plan\n")]);
    daemon
        .execute(Command::RunSetKept {
            run_id: run_id.clone(),
            kept: true,
        })
        .unwrap();
    let plan_branch = daemon.fresh_plan_branch_name(&run_id);
    let plan_path = daemon.plan_worktree_path(&run_id);
    // A build cache over the trim threshold in the plan worktree.
    std::fs::write(repo.join(".git").join("info").join("exclude"), "target\n").unwrap();
    let target = plan_path.join("target");
    let cache = target.join("debug").join("app.exe");
    let fill_cache = || {
        std::fs::create_dir_all(target.join("debug")).unwrap();
        std::fs::write(
            target.join("CACHEDIR.TAG"),
            "Signature: 8a477f597d28d172789f06886806bc55\n",
        )
        .unwrap();
        std::fs::write(&cache, vec![0u8; 2 << 20]).unwrap();
    };
    fill_cache();
    daemon
        .journal
        .append(&Event::GlobalSettingsChanged {
            settings: GlobalSettings {
                cache_trim_mb: Some(1),
                ..GlobalSettings::default()
            },
        })
        .unwrap();

    land(&mut daemon, &run_id);
    let tip = git_out(&repo, &["rev-parse", &plan_branch]);
    assert_eq!(git_out(&repo, &["rev-parse", "dev"]), tip, "it landed");
    assert!(
        plan_path.exists(),
        "the landing keeps a kept plan's worktree"
    );
    daemon.sweep_now(false);
    assert!(plan_path.exists(), "the landed-plan sweep spares it");
    assert!(!cache.exists(), "a finished kept plan's caches are trimmed");
    // Short of space: the caches go again, the worktree stays.
    fill_cache();
    daemon.sweep_now(true);
    assert!(
        plan_path.join("plan.txt").exists(),
        "short of space, the kept plan's worktree stays"
    );
    assert!(
        !cache.exists(),
        "short of space, the kept plan's caches are trimmed"
    );
    daemon
        .execute(Command::RunSetArchived {
            run_id: run_id.clone(),
            archived: true,
        })
        .unwrap();
    assert!(
        plan_path.exists(),
        "archived, a kept plan keeps its worktree"
    );
    assert!(worktrees::branch_exists(&repo, &plan_branch));
    assert_eq!(run_of(&daemon, &run_id).branches.len(), 1);

    // The pin off: the next sweep cleans up as for any archived plan.
    daemon
        .execute(Command::RunSetKept {
            run_id: run_id.clone(),
            kept: false,
        })
        .unwrap();
    daemon.sweep_merged_worktrees();
    assert!(!plan_path.exists());
    assert!(!worktrees::branch_exists(&repo, &plan_branch));
    remove_test_dirs(&daemon, &repo);
}
