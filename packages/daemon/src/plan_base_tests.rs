//! Switching a plan's base (`RunSetBaseBranch`) after its plan branch
//! exists, in a multi-repo workspace whose later plan was built on an
//! earlier plan's branch, the way run-318492 built on run-310113 (2026-11-24:
//! `plan base --repo api --branch develop` answered OK and nothing changed,
//! because status, landing and checkouts read the recorded plan branch).
//! Plans are manual and no agent process ever starts: workers exist only in
//! the journal. The CLI test runs the `sambl` built into the same target dir.

use crate::tests::{
    commit_all, git_in, git_out, land_repos, landed_repos, multi_repo_workspace, plan_on, plan_tip,
    remove_multi_repo, repo_attempt, repo_work_done, run_of,
};
use crate::*;
use sambl_natives::scratch::TempGuard;

/// The recorded base of each repo with a plan branch, as status reads it.
fn recorded_bases(daemon: &Daemon, run_id: &RunId) -> Vec<(String, String)> {
    let mut bases: Vec<(String, String)> = run_of(daemon, run_id)
        .branches
        .into_iter()
        .map(|plan| (plan.repo, plan.base_branch))
        .collect();
    bases.sort();
    bases
}

fn bases(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
    pairs
        .iter()
        .map(|(repo, base)| (repo.to_string(), base.to_string()))
        .collect()
}

fn set_base(
    daemon: &mut Daemon,
    run_id: &RunId,
    repo: &str,
    base: &str,
) -> Result<Vec<u64>, DaemonError> {
    daemon.execute(Command::RunSetBaseBranch {
        run_id: run_id.clone(),
        repo: repo.into(),
        base_branch: base.into(),
        create_local: false,
    })
}

/// Workspace `api`, `web`, `lib` (all on `main`), `develop` in `api` and
/// `web`. Plan "old" (run-310113's part) works on `develop` in api and web;
/// plan "new" (run-318492's) is built on old's plan branch: api by its own
/// `plan base`, web by the workspace's base, lib on main; it works in all
/// three. Returns (old, new, old's plan branch).
fn new_built_on_old(daemon: &mut Daemon, root: &Path) -> (RunId, RunId, String) {
    for repo in ["api", "web"] {
        git_in(&root.join(repo), &["branch", "develop"]);
    }
    let old = plan_on(daemon, root, "old", WorktreePolicy::Isolated);
    for repo in ["api", "web"] {
        set_base(daemon, &old, repo, "develop").unwrap();
    }
    let (attempt, agent, _) = repo_attempt(daemon, &old, "old-work", &["api", "web"]);
    repo_work_done(
        daemon,
        &old,
        &attempt,
        &agent,
        &[
            ("api", "old.txt", "old api\n"),
            ("web", "old.txt", "old web\n"),
        ],
    );
    let old_branch = run_of(daemon, &old).branches[0].plan_branch.clone();

    let new = plan_on(daemon, root, "new", WorktreePolicy::Isolated);
    set_base(daemon, &new, "api", &old_branch).unwrap();
    let workspace_id = workspace_key(&run_of(daemon, &new).root, &new);
    daemon
        .execute(Command::WorkspaceSetBaseBranch {
            workspace_id,
            repo: "web".into(),
            base_branch: old_branch.clone(),
            create_local: false,
        })
        .unwrap();
    let (attempt, agent, _) = repo_attempt(daemon, &new, "new-work", &["api", "web", "lib"]);
    repo_work_done(
        daemon,
        &new,
        &attempt,
        &agent,
        &[
            ("api", "new.txt", "new api\n"),
            ("web", "new.txt", "new web\n"),
            ("lib", "new.txt", "new lib\n"),
        ],
    );
    assert_eq!(
        recorded_bases(daemon, &new),
        bases(&[("api", &old_branch), ("lib", "main"), ("web", &old_branch)])
    );
    (old, new, old_branch)
}

/// The plan's `RunLanded` events as (repo, base branch).
fn landings_of(daemon: &Daemon, run_id: &RunId) -> Vec<(String, String)> {
    let mut landings: Vec<(String, String)> = daemon
        .read_after(0, u64::MAX)
        .unwrap()
        .into_iter()
        .filter_map(|event| match event.event {
            Event::RunLanded {
                run_id: of,
                repo,
                base_branch,
                ..
            } if of == *run_id => Some((repo, base_branch)),
            _ => None,
        })
        .collect();
    landings.sort();
    landings
}

#[test]
fn switching_a_base_taken_from_another_plan_reaches_status_preview_land_and_a_restart() {
    let root = multi_repo_workspace("base-switch", &["api", "web", "lib"], &[]);
    let journal = TempGuard::unique("base-switch-journal");
    let path = journal.join("sambl.db");
    let mut daemon = Daemon::open(&path).unwrap();
    let (old, new, old_branch) = new_built_on_old(&mut daemon, &root);
    // The earlier plan lands into develop, as run-310113 did.
    land_repos(&mut daemon, &old, None).unwrap();
    assert_eq!(landed_repos(&daemon), ["api", "web"]);

    // An explicit plan base for api: the switch takes, and only for api.
    set_base(&mut daemon, &new, "api", "develop").unwrap();
    assert_eq!(
        recorded_bases(&daemon, &new),
        bases(&[("api", "develop"), ("lib", "main"), ("web", &old_branch)])
    );
    let api = run_of(&daemon, &new)
        .branches
        .into_iter()
        .find(|plan| plan.repo == "api")
        .unwrap();
    assert_eq!(
        api.forked_from,
        git_out(
            &root.join("api"),
            &["merge-base", "develop", &api.plan_branch]
        ),
        "the fork point is the new base's"
    );
    let preview = daemon.land_preview(&new, None).unwrap();
    let previewed: Vec<(&str, &str)> = preview
        .repos
        .iter()
        .map(|repo| (repo.repo.as_str(), repo.base_branch.as_str()))
        .collect();
    assert_eq!(
        previewed,
        [
            ("api", "develop"),
            ("lib", "main"),
            ("web", old_branch.as_str())
        ]
    );
    let api_preview = &preview.repos[0];
    let subjects: Vec<&str> = api_preview
        .commits
        .iter()
        .map(|commit| commit.subject.as_str())
        .collect();
    assert!(
        subjects.iter().all(|subject| !subject.contains("old-work")),
        "develop already has old's work: {subjects:?}"
    );
    assert!(
        api_preview.blocking.is_empty(),
        "{:?}",
        api_preview.blocking
    );

    // A restart (journal replay) keeps the switch; web's base inherited
    // from the workspace does not come back over api's choice either.
    drop(daemon);
    let mut daemon = Daemon::open(&path).unwrap();
    assert_eq!(
        recorded_bases(&daemon, &new),
        bases(&[("api", "develop"), ("lib", "main"), ("web", &old_branch)])
    );

    // web's base came from the workspace setting; the plan's own choice wins.
    set_base(&mut daemon, &new, "web", "develop").unwrap();
    daemon.journal.rebuild_projections().unwrap();
    let expected = bases(&[("api", "develop"), ("lib", "main"), ("web", "develop")]);
    assert_eq!(recorded_bases(&daemon, &new), expected);
    // Choosing the same base again changes nothing and still answers OK.
    let before = daemon.read_after(0, u64::MAX).unwrap().len();
    set_base(&mut daemon, &new, "web", "develop").unwrap();
    assert!(
        !daemon
            .read_after(before as u64, u64::MAX)
            .unwrap()
            .iter()
            .any(|event| matches!(&event.event, Event::PlanBranchCreated { .. })),
        "the record was already develop"
    );

    // New worker checkouts still start from the plan tips.
    let tips: Vec<String> = ["api", "web"]
        .iter()
        .map(|repo| plan_tip(&daemon, &new, repo))
        .collect();
    let (attempt, agent, _) = repo_attempt(&mut daemon, &new, "after-switch", &["api", "web"]);
    let checkout = crate::tests::attempt_of(&daemon, &attempt)
        .worktree
        .unwrap();
    let forks: Vec<String> = checkout
        .repos
        .iter()
        .map(|repo| repo.forked_from.clone())
        .collect();
    assert_eq!(forks, tips);
    repo_work_done(
        &mut daemon,
        &new,
        &attempt,
        &agent,
        &[("api", "later.txt", "later\n")],
    );

    // Landing moves develop in api and web, main in lib.
    let develop_before: Vec<String> = ["api", "web"]
        .iter()
        .map(|repo| git_out(&root.join(repo), &["rev-parse", "develop"]))
        .collect();
    let old_tip = git_out(&root.join("web"), &["rev-parse", &old_branch]);
    land_repos(&mut daemon, &new, None).unwrap();
    assert_eq!(
        landings_of(&daemon, &new),
        bases(&[("api", "develop"), ("lib", "main"), ("web", "develop")])
    );
    for (repo, before) in ["api", "web"].iter().zip(&develop_before) {
        let dir = root.join(repo);
        assert_ne!(&git_out(&dir, &["rev-parse", "develop"]), before);
        assert_eq!(
            git_out(&dir, &["show", "develop:new.txt"]),
            format!("new {repo}")
        );
    }
    assert_eq!(
        git_out(&root.join("api"), &["show", "develop:later.txt"]),
        "later"
    );
    assert_eq!(
        git_out(&root.join("lib"), &["show", "main:new.txt"]),
        "new lib"
    );
    assert_eq!(
        git_out(&root.join("web"), &["rev-parse", &old_branch]),
        old_tip,
        "the earlier plan's branch never moves"
    );
    remove_multi_repo(&daemon, &root, &old);
    remove_multi_repo(&daemon, &root, &new);
}

#[test]
fn a_base_switch_that_would_carry_the_old_base_along_is_refused() {
    let root = multi_repo_workspace("base-refuse", &["api", "web", "lib"], &[]);
    let mut daemon = Daemon::in_memory().unwrap();
    let (old, new, old_branch) = new_built_on_old(&mut daemon, &root);
    let journaled = daemon.read_after(0, u64::MAX).unwrap().len();

    // old never landed: develop lacks its commits, which new's api branch
    // holds, so landing new into develop would carry them along.
    let error = set_base(&mut daemon, &new, "api", "develop").unwrap_err();
    let DaemonError::Rejected(message) = &error else {
        panic!("{error:?}");
    };
    for part in [
        format!(
            "api: cannot switch plan {}'s base from {old_branch} to develop",
            new.0
        ),
        "commit(s) of".into(),
        "attempt-".into(),
        format!("The base stays {old_branch}"),
    ] {
        assert!(message.contains(&part), "{part} in {message}");
    }
    assert_eq!(
        daemon.read_after(0, u64::MAX).unwrap().len(),
        journaled,
        "nothing was journaled"
    );
    assert!(!run_of(&daemon, &new)
        .base_branches
        .iter()
        .any(|base| base.base_branch == "develop"));

    // A repo that is not the workspace's, and --repo on a single-repo plan.
    let error = set_base(&mut daemon, &new, "nope", "develop").unwrap_err();
    assert!(
        matches!(&error, DaemonError::Rejected(m) if m.contains("\"nope\" is not a Git repository of the workspace")),
        "{error:?}"
    );
    let single = TempGuard::unique("base-single");
    git_in(&single, &["init", "-q", "-b", "main"]);
    std::fs::write(single.join("README.md"), "single\n").unwrap();
    commit_all(&single, "init");
    let lone = plan_on(&mut daemon, &single, "lone", WorktreePolicy::Isolated);
    let error = set_base(&mut daemon, &lone, "api", "main").unwrap_err();
    assert!(
        matches!(&error, DaemonError::Rejected(m) if m.contains("\"api\" is not a repo of plan") && m.contains("leave out --repo")),
        "{error:?}"
    );

    // Once old's work is on develop the same switch takes.
    land_repos(&mut daemon, &old, Some(vec!["api".into()])).unwrap();
    set_base(&mut daemon, &new, "api", "develop").unwrap();
    assert_eq!(
        recorded_bases(&daemon, &new),
        bases(&[("api", "develop"), ("lib", "main"), ("web", &old_branch)])
    );
    remove_multi_repo(&daemon, &root, &old);
    remove_multi_repo(&daemon, &root, &new);
}

/// The `sambl` CLI built beside this test binary (`cargo build -p sambl-cli`).
fn built_cli() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    let deps = exe.parent().unwrap();
    let cli = deps
        .parent()
        .unwrap()
        .join(format!("sambl{}", std::env::consts::EXE_SUFFIX));
    assert!(
        cli.is_file(),
        "this test runs the sambl CLI: build it with `cargo build -p sambl-cli` into the same target dir ({})",
        cli.display()
    );
    cli
}

fn cli(cli: &Path, url: &str, args: &[&str]) -> std::process::Output {
    sambl_test_fakes::command(cli)
        .args(args)
        .env("SAMBL_DAEMON_URL", url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .output()
        .unwrap()
}

fn cli_json(path: &Path, url: &str, args: &[&str]) -> serde_json::Value {
    let out = cli(path, url, args);
    assert!(
        out.status.success(),
        "sambl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout).unwrap()
}

fn json_bases(value: &serde_json::Value) -> Vec<(String, String)> {
    let mut bases: Vec<(String, String)> = value["base_branches"]
        .as_array()
        .unwrap()
        .iter()
        .map(|base| {
            (
                base["repo"].as_str().unwrap().to_string(),
                base["base_branch"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    bases.sort();
    bases
}

/// The bug was seen through the CLI: `plan base` answered OK and `plan
/// status --json` kept the old base. Now the answer lists the bases per
/// repo, status agrees, preview and land use them, and a switch that
/// cannot apply fails naming the repo.
#[test]
fn plan_base_through_the_cli_switches_status_preview_and_land_or_refuses() {
    let sambl = built_cli();
    let root = multi_repo_workspace("base-cli", &["api", "web", "lib"], &[]);
    let mut daemon = Daemon::in_memory().unwrap();
    let (old, new, old_branch) = new_built_on_old(&mut daemon, &root);
    // Only api's part of the earlier plan is on develop.
    land_repos(&mut daemon, &old, Some(vec!["api".into()])).unwrap();
    // The served daemon is gone when the test ends: remember its mirrors.
    let mut mirrors: Vec<PathBuf> = daemon
        .snapshot()
        .unwrap()
        .attempts
        .into_iter()
        .filter_map(|attempt| attempt.worktree.filter(|c| !c.repos.is_empty()))
        .map(|checkout| PathBuf::from(checkout.path))
        .collect();
    mirrors.extend([&old, &new].map(|run| daemon.plan_worktree_path(run)));
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || http::serve_on(listener, daemon));
    let started = std::time::Instant::now();
    while !cli(&sambl, &url, &["plan", "list", "--json"])
        .status
        .success()
    {
        assert!(started.elapsed().as_secs() < 10, "daemon not up");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let run = new.0.as_str();

    let answer = cli_json(
        &sambl,
        &url,
        &[
            "plan", "base", "--run", run, "--repo", "api", "--branch", "develop", "--json",
        ],
    );
    let switched = bases(&[("api", "develop"), ("lib", "main"), ("web", &old_branch)]);
    assert_eq!(json_bases(&answer), switched, "{answer}");
    let status = cli_json(&sambl, &url, &["plan", "status", "--run", run, "--json"]);
    assert_eq!(json_bases(&status), switched, "{status}");
    let text = cli(
        &sambl,
        &url,
        &[
            "plan", "base", "--run", run, "--repo", "api", "--branch", "develop",
        ],
    );
    let text = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(text.contains("  base: api: develop → "), "{text}");

    // web's plan branch holds old's web commit, which develop lacks.
    let refused = cli(
        &sambl,
        &url,
        &[
            "plan", "base", "--run", run, "--repo", "web", "--branch", "develop",
        ],
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(!refused.status.success(), "{stderr}");
    assert!(
        stderr.contains("web: cannot switch")
            && stderr.contains(&format!("The base stays {old_branch}")),
        "{stderr}"
    );
    let status = cli_json(&sambl, &url, &["plan", "status", "--run", run, "--json"]);
    assert_eq!(json_bases(&status), switched);

    // Preview and land api through the CLI: develop moves to new's api tip.
    let preview = cli_json(
        &sambl,
        &url,
        &["plan", "preview", "--run", run, "--repos", "api", "--json"],
    );
    let repo = &preview["repos"][0];
    assert_eq!(repo["base_branch"], "develop", "{preview}");
    let expect = format!(
        "api={}..{}",
        repo["base_sha"].as_str().unwrap(),
        repo["plan_sha"].as_str().unwrap()
    );
    cli_json(
        &sambl,
        &url,
        &[
            "plan", "land", "--run", run, "--repos", "api", "--expect", &expect, "--json",
        ],
    );
    let api = root.join("api");
    assert_eq!(
        git_out(&api, &["rev-parse", "develop"]),
        repo["plan_sha"].as_str().unwrap()
    );
    assert_eq!(git_out(&api, &["show", "develop:new.txt"]), "new api");
    for mirror in mirrors {
        let _ = worktrees::remove_mirror_link_safe(&mirror, &[]);
    }
}
