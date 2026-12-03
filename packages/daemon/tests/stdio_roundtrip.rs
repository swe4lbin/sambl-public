//! Two-process proof: spawn the real `sambld serve` child, speak frames
//! over its stdin, assert on stdout. No mocks below this line.
use sambl_natives::scratch::TempGuard;
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};

fn serve_once(dir: &std::path::Path, frames: &[&str]) -> Vec<String> {
    let bin = env!("CARGO_BIN_EXE_sambld");
    let processes = sambl_test_fakes::TestProcesses::new();
    let mut child = processes
        .spawn(
            Command::new(bin)
                .arg("serve")
                .arg("--project")
                .arg("it-proj")
                .env("SAMBL_DATA_DIR", dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null()),
        )
        .expect("spawn sambld");
    {
        let stdin = child.stdin.as_mut().expect("stdin");
        for f in frames {
            writeln!(stdin, "{f}").expect("write frame");
        }
    }
    let stdout = child.stdout.take().expect("stdout");
    let out: Vec<String> = BufReader::new(stdout)
        .lines()
        .take(frames.len())
        .map(|l| l.expect("read"))
        .collect();
    let _ = child.wait();
    out
}

/// A repo at `<temp folder>/repo` and the path of a checkout beside it;
/// the guard removes both.
fn make_repo(tag: &str) -> (TempGuard, String, String) {
    let temp = TempGuard::unique(&format!("it-{tag}"));
    let dir = temp.join("repo");
    std::fs::create_dir_all(&dir).unwrap();
    let git = |args: &[&str]| {
        let out = Command::new("git")
            .arg("-C")
            .arg(&dir)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}");
    };
    git(&["init", "-b", "main"]);
    git(&["config", "user.email", "t@t"]);
    git(&["config", "user.name", "t"]);
    git(&["config", "commit.gpgsign", "false"]);
    std::fs::write(dir.join("f.txt"), "x").unwrap();
    git(&["add", "."]);
    git(&["commit", "-m", "init"]);
    let slash = |p: std::path::PathBuf| p.to_string_lossy().replace('\\', "/");
    (temp, slash(dir.join("")), slash(dir.join("wt")))
}

#[test]
fn stdio_create_then_snapshot_round_trip() {
    let dir = TempGuard::new("it");
    let (_repo_dir, repo, wt) = make_repo("create");
    let create = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"cmd\",\"params\":{{\"kind\":\"worktree-create\",\"repo\":\"{repo}\",\"path\":\"{wt}\",\"branch\":\"sambl-it\"}}}}"
    );
    let out = serve_once(
        &dir,
        &[
            &create,
            r#"{"jsonrpc":"2.0","id":2,"method":"cmd","params":{"kind":"snapshot"}}"#,
        ],
    );
    assert_eq!(out.len(), 2);
    assert!(out[0].contains(r#""seqs":[1]"#), "create: {0}", out[0]);
    assert!(out[1].contains(r#""cursor":1"#), "snapshot: {0}", out[1]);
    assert!(out[1].contains("run-1"), "snapshot: {0}", out[1]);
}

#[test]
fn stdio_bad_method_returns_error_not_crash() {
    let dir = TempGuard::new("it-err");
    let out = serve_once(
        &dir,
        &[r#"{"jsonrpc":"2.0","id":9,"method":"nope","params":{"kind":"snapshot"}}"#],
    );
    assert_eq!(out.len(), 1);
    assert!(out[0].contains(r#""code":-32000"#), "err: {0}", out[0]);
}
