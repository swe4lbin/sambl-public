//! The earlier-work sections of a fresh worker's brief (`earlier_work`):
//! which handovers, in what order and size, the plan branch file list,
//! and the same sections in the local and the cloud brief.

use crate::earlier_work::*;
use crate::knowledge_sync_tests::{git, Fixture};
use crate::*;
use sambl_natives::scratch::TempGuard;

fn stage(id: &str, status: StageStatus, group: Option<&str>) -> Stage {
    Stage {
        auto_accepted: false,
        id: StageId(id.into()),
        kind: StageKind::Implementor,
        title: format!("{id} work"),
        spec: String::new(),
        status,
        progress: 0.0,
        done_items: 0,
        total_items: 1,
        owner: None,
        gate: false,
        proposed_by: ProposedBy::Human,
        accepted: true,
        parallel_group: group.map(str::to_string),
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

fn attempt(
    run_id: &RunId,
    stage: &str,
    number: u32,
    status: AttemptStatus,
    finished_at: u64,
    handover: Option<&str>,
) -> StageAttempt {
    StageAttempt {
        briefed_knowledge: Vec::new(),
        start_commits: Vec::new(),
        cloud: None,
        handover: handover.map(str::to_string),
        brief_sections: None,
        id: format!("attempt-{stage}-{number}"),
        run_id: run_id.clone(),
        stage_id: StageId(stage.into()),
        number,
        status,
        agent_id: None,
        started_at: None,
        finished_at: (finished_at > 0).then(|| finished_at.to_string()),
        heartbeat_at: None,
        stalled_since: None,
        exit_reason: None,
        worktree: None,
        setup: Vec::new(),
        test_level: None,
    }
}

/// Add a done stage after `after` to `run_id`, with a succeeded attempt
/// finished at `finished_at` leaving `handover`.
pub(crate) fn add_done_stage(
    daemon: &mut Daemon,
    run_id: &RunId,
    after: &str,
    id: &str,
    finished_at: u64,
    handover: &str,
) {
    daemon
        .journal
        .append(&Event::StageAdded {
            run_id: run_id.clone(),
            stage: stage(id, StageStatus::Done, None),
            after: Some(StageId(after.into())),
        })
        .unwrap();
    daemon
        .journal
        .append(&Event::AttemptCreated {
            attempt: attempt(
                run_id,
                id,
                1,
                AttemptStatus::Succeeded,
                finished_at,
                Some(handover),
            ),
        })
        .unwrap();
}

/// Add a queued stage after `after` with a created attempt
/// (`attempt-<id>-1`); returns the attempt and the stage.
pub(crate) fn add_next_stage(
    daemon: &mut Daemon,
    run_id: &RunId,
    after: &str,
    id: &str,
) -> (StageAttempt, Stage) {
    let next = stage(id, StageStatus::Queued, None);
    daemon
        .journal
        .append(&Event::StageAdded {
            run_id: run_id.clone(),
            stage: next.clone(),
            after: Some(StageId(after.into())),
        })
        .unwrap();
    let created = attempt(run_id, id, 1, AttemptStatus::Created, 0, None);
    daemon
        .journal
        .append(&Event::AttemptCreated {
            attempt: created.clone(),
        })
        .unwrap();
    (created, next)
}

#[test]
fn the_third_stage_gets_both_earlier_handovers_newest_first() {
    let run = RunId("run-1".into());
    let order = vec![
        stage("one", StageStatus::Done, None),
        stage("two", StageStatus::Done, None),
        stage("three", StageStatus::Queued, None),
    ];
    let attempts = vec![
        attempt(
            &run,
            "one",
            1,
            AttemptStatus::Succeeded,
            100,
            Some("One: api.rs."),
        ),
        attempt(
            &run,
            "two",
            1,
            AttemptStatus::Failed,
            150,
            Some("Two, failed try."),
        ),
        attempt(
            &run,
            "two",
            2,
            AttemptStatus::Succeeded,
            200,
            Some("Two: web.rs."),
        ),
    ];
    let found = earlier_handovers(&order, &attempts, &run, &order[2]);
    let texts: Vec<&str> = found.iter().map(|h| h.text.as_str()).collect();
    assert_eq!(texts, ["Two: web.rs.", "One: api.rs."]);
    let (section, shown, left) = handover_section(&found, &run);
    assert_eq!((shown, left), (2, 0));
    assert_eq!(
        section,
        "Handover from earlier steps (worker-reported; verify before relying on it), newest first:\n\
         - 'two work' (two):\nTwo: web.rs.\n\
         - 'one work' (one):\nOne: api.rs.\n"
    );
    // The first stage has nothing before it: no section, no heading.
    let first = earlier_handovers(&order, &attempts, &run, &order[0]);
    assert!(first.is_empty());
    assert_eq!(handover_section(&first, &run), (String::new(), 0, 0));
}

#[test]
fn parallel_siblings_failed_and_skipped_stages_hand_nothing_over() {
    let run = RunId("run-1".into());
    let order = vec![
        stage("before", StageStatus::Done, Some("g0")),
        stage("failed", StageStatus::Failed, None),
        stage("skipped", StageStatus::Skipped, None),
        stage("sibling", StageStatus::Done, Some("g1")),
        stage("me", StageStatus::Queued, Some("g1")),
        stage("later", StageStatus::Done, None),
    ];
    let attempts: Vec<StageAttempt> = ["before", "failed", "skipped", "sibling", "later"]
        .iter()
        .map(|id| {
            let status = if *id == "failed" {
                AttemptStatus::Failed
            } else {
                AttemptStatus::Succeeded
            };
            attempt(&run, id, 1, status, 10, Some(&format!("from {id}")))
        })
        .collect();
    let found = earlier_handovers(&order, &attempts, &run, &order[4]);
    let ids: Vec<&str> = found.iter().map(|h| h.stage_id.0.as_str()).collect();
    assert_eq!(ids, ["before"], "an earlier group counts, the own one not");
    // Another plan's attempts never count.
    let other = RunId("run-2".into());
    assert!(earlier_handovers(&order, &attempts, &other, &order[4]).is_empty());
}

#[test]
fn the_4000_char_cap_drops_the_oldest_handovers_whole() {
    let run = RunId("run-7".into());
    let handovers: Vec<EarlierHandover> = (1..=4)
        .rev()
        .map(|n| EarlierHandover {
            title: format!("Step {n}"),
            stage_id: StageId(format!("stage-{n}")),
            text: n.to_string().repeat(MAX_HANDOVER_CHARS),
        })
        .collect();
    let (section, shown, left) = handover_section(&handovers, &run);
    assert_eq!((shown, left), (2, 2));
    assert!(
        section.chars().count() <= HANDOVER_SECTION_MAX,
        "{}",
        section.len()
    );
    assert!(section.contains(&"4".repeat(MAX_HANDOVER_CHARS)));
    assert!(section.contains(&"3".repeat(MAX_HANDOVER_CHARS)));
    assert!(
        !section.contains("22") && !section.contains("11"),
        "none cut mid-text"
    );
    assert!(section.ends_with(
        "2 older handovers left out for length: `sambl plan status --run run-7` shows them.\n"
    ));
}

fn file(path: &str, added: u64) -> ChangedFile {
    ChangedFile {
        path: path.into(),
        lines: Some((added, 1)),
    }
}

#[test]
fn the_file_list_is_capped_by_lines_and_chars() {
    assert_eq!(
        parse_numstat("3\t1\tsrc/a.rs\n-\t-\tlogo.png\n"),
        [
            file("src/a.rs", 3),
            ChangedFile {
                path: "logo.png".into(),
                lines: None
            }
        ]
    );
    let one = |files: Vec<ChangedFile>| RepoChanges {
        repo: String::new(),
        base: "main".into(),
        plan_branch: "sambl/plan/run-1".into(),
        files,
    };
    assert_eq!(files_section(&[one(Vec::new())]), "");
    let small = files_section(&[one(vec![file("src/a.rs", 3)])]);
    assert_eq!(
        small,
        "Files changed on the plan branch so far (`git diff --stat main...sambl/plan/run-1`):\n src/a.rs | +3 -1\n"
    );
    // 60 short files: 40 lines, then the rest counted.
    let many = files_section(&[one((0..60).map(|n| file(&format!("f{n}.rs"), n)).collect())]);
    assert_eq!(
        many.lines().filter(|line| line.contains(" | ")).count(),
        FILES_MAX_LINES
    );
    assert!(many.ends_with(" +20 more files\n"), "{many}");
    // Long paths: the character cap comes first.
    let long = files_section(&[one((0..30)
        .map(|n| file(&format!("web/src/{}/{n}.ts", "deep".repeat(20)), 1))
        .collect())]);
    assert!(long.chars().count() <= FILES_MAX_CHARS, "{}", long.len());
    assert!(long.contains(" more files\n"), "{long}");
    // Per repo in a multi-repo workspace; a repo without changes is left out.
    let multi = files_section(&[
        RepoChanges {
            repo: "web".into(),
            ..one(vec![file("app.ts", 2)])
        },
        RepoChanges {
            repo: "api".into(),
            ..one(Vec::new())
        },
    ]);
    assert_eq!(
        multi,
        "Files changed on the plan branches so far (`git diff --stat <base>...<plan branch>` per repo):\n\
         web (main...sambl/plan/run-1):\n app.ts | +2 -1\n"
    );
}

/// A repo on `main` and a plan branch with two changed files.
fn repo_with_plan_branch(tag: &str) -> (TempGuard, PathBuf) {
    let dir = TempGuard::unique(&format!("earlier-{tag}"));
    let repo = dir.join("web");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["config", "user.email", "ew@example.invalid"]);
    git(&repo, &["config", "user.name", "ew"]);
    git(&repo, &["config", "commit.gpgsign", "false"]);
    std::fs::write(repo.join("readme.md"), "a\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    git(&repo, &["checkout", "-q", "-b", "sambl/plan/run-1"]);
    std::fs::write(repo.join("src/app.ts"), "one\ntwo\n").unwrap();
    std::fs::write(repo.join("readme.md"), "b\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "work"]);
    git(&repo, &["checkout", "-q", "main"]);
    (dir, repo)
}

fn run_with_branch(repo: &Path, base: &str) -> Run {
    let mut daemon = Daemon::in_memory().unwrap();
    daemon
        .execute(Command::RunCreate {
            by: None,
            parent: None,
            waits: Vec::new(),
            workspace_name: None,
            testing: Default::default(),
            name: "t".into(),
            root: repo.to_string_lossy().into_owned(),
            base_branches: Vec::new(),
        })
        .unwrap();
    let mut run = daemon.journal.runs().unwrap().pop().unwrap();
    run.branches = vec![PlanRepoBranch {
        repo: String::new(),
        base_branch: base.into(),
        plan_branch: "sambl/plan/run-1".into(),
        worktree: String::new(),
        forked_from: String::new(),
        landed: None,
        unchanged: false,
    }];
    run
}

#[test]
fn the_file_list_is_read_from_git_and_left_out_when_git_fails() {
    let (_dir, repo) = repo_with_plan_branch("git");
    let job = ChangedFilesJob::of(&run_with_branch(&repo, "main")).unwrap();
    assert_eq!(
        job.run().unwrap(),
        "Files changed on the plan branch so far (`git diff --stat main...sambl/plan/run-1`):\n readme.md | +1 -1\n src/app.ts | +2 -0\n"
    );
    // A base Git does not know: no list rather than a failed launch.
    let job = ChangedFilesJob::of(&run_with_branch(&repo, "no-such-base")).unwrap();
    assert_eq!(job.run(), None);
    // A plan without plan branches reads nothing.
    let mut bare = run_with_branch(&repo, "main");
    bare.branches.clear();
    assert!(ChangedFilesJob::of(&bare).is_none());
}

/// Cloud workers are a private-build part (build.rs).
#[cfg(sambl_cloud)]
#[test]
fn local_and_cloud_briefs_carry_the_same_earlier_work() {
    let mut fixture = Fixture::new("earlier-brief");
    let plan = fixture.plan("web", None);
    let run_id = fixture.run_id(plan);
    let daemon = &mut fixture.daemon;
    let first_attempt = daemon.journal.attempt("attempt-web").unwrap().unwrap();
    let first_stage = daemon
        .stage_for_run(&run_id, &first_attempt.stage_id)
        .unwrap();
    add_done_stage(
        daemon,
        &run_id,
        "stage-web",
        "stage-a",
        100,
        "Check api.rs first.",
    );
    add_done_stage(
        daemon,
        &run_id,
        "stage-a",
        "stage-b",
        200,
        "web.ts holds the form.",
    );
    let (next, stage) = add_next_stage(daemon, &run_id, "stage-b", "stage-c");
    // The orchestrator's edit is the one shown.
    daemon
        .execute(Command::PlanSetHandover {
            run_id: run_id.clone(),
            stage_id: StageId("stage-a".into()),
            handover: "Check api.rs and its test first.".into(),
            by: None,
        })
        .unwrap();
    daemon.set_changed_files(&next.id, Some(" src/app.ts | +2 -0\n".into()));
    let brief = daemon.worker_brief(&next, &stage).unwrap();
    let work = daemon.local_earlier_work(&next, &stage).unwrap();
    let expected = "Handover from earlier steps (worker-reported; verify before relying on it), newest first:\n\
         - 'stage-b work' (stage-b):\nweb.ts holds the form.\n\
         - 'stage-a work' (stage-a):\nCheck api.rs and its test first.\n";
    assert_eq!(work.handover, expected);
    assert!(
        brief.contains(&format!("{expected} src/app.ts | +2 -0\n")),
        "{brief}"
    );
    assert!(!brief.contains("Check api.rs first."));

    // The cloud brief: the same sections, the file list passed in.
    let branches = crate::cloud_push::branches(&run_id.0, &next.id);
    let repos = [crate::cloud::BriefRepo {
        rel: String::new(),
        origin: "https://github.com/acme/web.git".into(),
        base: None,
    }];
    let (cloud, cloud_work) = daemon
        .cloud_brief(
            &next,
            &stage,
            &branches,
            &repos,
            Some(" src/app.ts | +2 -0\n"),
        )
        .unwrap();
    assert_eq!(cloud_work, work);
    assert!(
        cloud.contains(&format!("## Earlier steps\n\n{}", work.text().trim_end())),
        "{cloud}"
    );

    // Their sizes are recorded once.
    assert!(!daemon
        .record_brief_sections(&next.id, &work)
        .unwrap()
        .is_empty());
    assert!(daemon
        .record_brief_sections(&next.id, &work)
        .unwrap()
        .is_empty());
    let sections = daemon
        .journal
        .attempt(&next.id)
        .unwrap()
        .unwrap()
        .brief_sections
        .unwrap();
    assert_eq!(sections.handover_chars as usize, expected.chars().count());
    assert_eq!(sections.handover_stages, 2);
    assert_eq!(sections.changed_files_chars, 20);

    // The plan's first stage: no section at all.
    let first = daemon.worker_brief(&first_attempt, &first_stage).unwrap();
    assert!(!first.contains("Handover from earlier steps"), "{first}");
    assert!(!first.contains("Files changed on the plan"), "{first}");
    let none = daemon
        .local_earlier_work(&first_attempt, &first_stage)
        .unwrap();
    assert_eq!(none.sections(), None);
}
