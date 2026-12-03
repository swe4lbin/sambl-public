//! `sambl branches` and `sambl plan create --base` against a live daemon
//! over HTTP.
use sambl_daemon::{http, Daemon};
use sambl_wire::{BranchListing, RepoBase};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command as ProcessCommand, Output};
use std::time::{Duration, Instant};

fn run(url: &str, cwd: &Path, args: &[&str]) -> Output {
    sambl_test_fakes::command(env!("CARGO_BIN_EXE_sambl"))
        .args(args)
        .current_dir(cwd)
        .env("SAMBL_DAEMON_URL", url)
        .env_remove("SAMBL_RUN_ID")
        .env_remove("SAMBL_AGENT_ID")
        .env_remove("SAMBL_ATTEMPT_ID")
        .output()
        .expect("invoke sambl")
}

fn sambl(url: &str, cwd: &Path, args: &[&str]) -> String {
    let out = run(url, cwd, args);
    assert!(
        out.status.success(),
        "sambl {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn json(url: &str, cwd: &Path, args: &[&str]) -> serde_json::Value {
    serde_json::from_str(&sambl(url, cwd, args)).expect("json output")
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = ProcessCommand::new("git")
        .arg("-C")
        .arg(dir)
        .args([
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn init_repo(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    git(dir, &["init", "-q", "-b", "main"]);
    std::fs::write(dir.join("README.md"), "x\n").unwrap();
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "init"]);
}

fn base(repo: &str, branch: &str) -> RepoBase {
    RepoBase {
        repo: repo.into(),
        base_branch: branch.into(),
        create_local: false,
    }
}

fn workspace_bases(snapshot: &serde_json::Value, workspace_id: &str) -> Vec<RepoBase> {
    snapshot["workspace_settings"]
        .as_array()
        .unwrap()
        .iter()
        .find(|settings| settings["workspace_id"] == workspace_id)
        .map(|settings| serde_json::from_value(settings["base_branches"].clone()).unwrap())
        .unwrap_or_default()
}

fn plan_bases(snapshot: &serde_json::Value, run_id: &str) -> Vec<RepoBase> {
    let run = snapshot["runs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|run| run["id"] == run_id)
        .unwrap();
    serde_json::from_value(run["base_branches"].clone()).unwrap_or_default()
}

#[test]
fn branches_and_plan_create_base() {
    let tmp = sambl_natives::scratch::TempGuard::new("branches-cli");
    let repo = tmp.join("app");
    init_repo(&repo);
    git(&repo, &["branch", "develop"]);
    git(&repo, &["branch", "sambl/plan/run-9"]);
    let multi = tmp.join("multi");
    init_repo(&multi.join("api"));
    init_repo(&multi.join("web"));
    git(&multi.join("web"), &["branch", "develop"]);

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    sambl_daemon::test_mode::enable(sambl_test_fakes::fake_bin_dir());
    std::thread::spawn(move || http::serve_on(listener, Daemon::in_memory().unwrap()));
    let started = Instant::now();
    while !run(&url, &tmp, &["plan", "list", "--json"])
        .status
        .success()
    {
        assert!(started.elapsed() < Duration::from_secs(5), "daemon not up");
        std::thread::sleep(Duration::from_millis(20));
    }

    // Before any workspace exists, the current folder is listed.
    let text = sambl(&url, &repo, &["branches"]);
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[0].starts_with("(root)  ") && lines[0].contains("on main"),
        "{text}"
    );
    assert!(
        lines[1].starts_with("  * main") && lines[1].contains("recommended, checked out"),
        "{text}"
    );
    assert!(lines[2].trim_start().starts_with("develop"), "{text}");
    assert!(
        lines[3].contains("sambl/plan/run-9") && lines[3].ends_with("sambl"),
        "{text}"
    );
    let listing: BranchListing =
        serde_json::from_value(json(&url, &tmp, &["branches", "--root", "app", "--json"])).unwrap();
    assert_eq!(listing.workspace_id, None);
    assert_eq!(listing.repos.len(), 1);
    assert_eq!(listing.repos[0].branches.len(), 3);

    // --base on a new workspace sets the workspace default.
    let first = json(
        &url,
        &repo,
        &[
            "plan", "create", "--title", "first", "--base", "develop", "--json",
        ],
    );
    assert_eq!(first["base_scope"], "workspace", "{first}");
    let first_id = first["run_id"].as_str().unwrap().to_string();
    let snapshot = json(&url, &tmp, &["snapshot", "--json"]);
    let workspace_id = sambl_wire::workspace_key(
        first["root"].as_str().unwrap(),
        &sambl_wire::RunId(first_id.clone()),
    );
    assert_eq!(
        workspace_bases(&snapshot, &workspace_id),
        [base("", "develop")]
    );
    assert!(plan_bases(&snapshot, &first_id).is_empty());

    // On an existing workspace it sets the plan's own base.
    let second = json(
        &url,
        &repo,
        &[
            "plan", "create", "--title", "second", "--base", "main", "--json",
        ],
    );
    assert_eq!(second["base_scope"], "plan", "{second}");
    let second_id = second["run_id"].as_str().unwrap().to_string();
    let snapshot = json(&url, &tmp, &["snapshot", "--json"]);
    assert_eq!(
        workspace_bases(&snapshot, &workspace_id),
        [base("", "develop")]
    );
    assert_eq!(plan_bases(&snapshot, &second_id), [base("", "main")]);
    let by_run: BranchListing = serde_json::from_value(json(
        &url,
        &tmp,
        &["branches", "--run", &second_id, "--json"],
    ))
    .unwrap();
    assert_eq!(by_run.repos[0].workspace_base.as_deref(), Some("develop"));
    assert_eq!(by_run.repos[0].plan_base.as_deref(), Some("main"));
    let by_workspace = sambl(&url, &tmp, &["branches", "--workspace", &workspace_id]);
    assert!(
        by_workspace.contains("workspace base develop"),
        "{by_workspace}"
    );

    // A base that doesn't exist rejects the create.
    let bad = run(
        &url,
        &repo,
        &["plan", "create", "--title", "bad", "--base", "nope"],
    );
    assert!(!bad.status.success());
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("no branch nope"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );
    let runs = json(&url, &tmp, &["plan", "list", "--json"]);
    assert_eq!(runs.as_array().unwrap().len(), 2, "{runs}");

    // Multi-repo: one base per repo, and branches per repo.
    let multi_root = multi.to_string_lossy().into_owned();
    let created = json(
        &url,
        &tmp,
        &[
            "plan",
            "create",
            "--title",
            "multi",
            "--root",
            &multi_root,
            "--base",
            "api=main",
            "--base",
            "web=develop",
            "--json",
        ],
    );
    assert_eq!(created["base_scope"], "workspace", "{created}");
    let multi_id = sambl_wire::workspace_key(
        created["root"].as_str().unwrap(),
        &sambl_wire::RunId(String::new()),
    );
    let snapshot = json(&url, &tmp, &["snapshot", "--json"]);
    assert_eq!(
        workspace_bases(&snapshot, &multi_id),
        [base("api", "main"), base("web", "develop")]
    );
    let text = sambl(&url, &tmp, &["branches", "--root", &multi_root]);
    assert!(
        text.lines().any(|line| line.starts_with("api  "))
            && text
                .lines()
                .any(|line| line.starts_with("web  ") && line.contains("workspace base develop")),
        "{text}"
    );
}
