//! `claude --cloud` of the fake `claude` (docs/adr/009-cloud-workers.md,
//! section "Spike run", F4 and F6), as Claude Code 2.1.283 behaved in the
//! run-333685 spike. It never contacts the network: its "GitHub" is the
//! local bare repo the launcher folder's `origin` names, which must carry
//! the fake origin marker (`sambl-fake-origin`), and it refuses any other.
//!
//! `claude --cloud "<task>"` (a start):
//! - without a terminal on stdout it refuses at once, exit 1, with the real
//!   "--cloud requires an interactive terminal" error;
//! - in a folder it has not seen it first shows the folder trust prompt
//!   ("No, exit" preselected), keys logged to `sambl-fake-trust-keys.txt`
//!   in the Git dir; Yes is remembered there (`sambl-fake-cloud-trusted`);
//! - it appends one line per start to `sambl-fake-cloud-starts.txt` in the
//!   origin: the branch, the commit, the variables of the
//!   `SAMBL_`/`CLAUDE`/`ANTHROPIC` kind it got (`-` for none) and the task,
//!   tab-separated;
//! - the checked-out branch must be on the origin at the same commit
//!   ("push first"), else an `Error:` line and exit 1;
//! - then, by the first word of `sambl-fake-cloud.txt` in the origin:
//!   none or `ok`: the three lines of a created session, exit 0;
//!   `no-app`: "Error: Repo is too large to teleport. Please set up GitHub
//!   on https://claude.ai/code" (the Claude GitHub App is missing), exit 1;
//!   `error <text>`: "Error: <text>", exit 1; `quiet`: nothing, exit 0;
//!   `hang [<text>]`: `<text>` (yellow, by SGR escapes) when given, then
//!   nothing, until killed.
//!
//! `claude -p "<msg>" --cloud <session> [--output-format json]` (a
//! follow-up) works without a terminal: it appends the session and message
//! to `sambl-fake-cloud-inbox.txt` in the origin (when the folder has one)
//! and prints `{"ok":true,"session_id":...,"url":...}`, or with `archived`
//! in `sambl-fake-cloud.txt` `{"ok":false,...}` and exit 1, or with `limit`
//! there `{"ok":false,...}` with Claude Code's session-limit text, exit 1
//! (starts go on as usual).
//!
//! Every start and follow-up also appends `start` or `follow-up`, the
//! branch or session, and the `CLAUDE_CONFIG_DIR` it got (`-` for none),
//! tab-separated, to `sambl-fake-cloud-config-dirs.txt` in the origin: the
//! Claude account it ran as.

use std::io::{IsTerminal, Write};
use std::path::{Path, PathBuf};
use std::process::Command;

/// Same value as `cloud_push::FAKE_ORIGIN_MARKER` in the daemon.
const FAKE_ORIGIN_FILE: &str = "sambl-fake-origin";
const FAKE_ORIGIN_MARKER: &str = "sambl-test-fake-origin-marker:1";

/// Run `claude` with `--cloud` in `args`; returns the exit code.
pub fn run(args: &[String]) -> i32 {
    let value = |flag: &str| {
        args.iter()
            .position(|arg| arg == flag)
            .and_then(|at| args.get(at + 1))
            .cloned()
    };
    let cloud = value("--cloud").unwrap_or_default();
    let cwd = std::env::current_dir().unwrap_or_default();
    match value("-p").or_else(|| value("--print")) {
        Some(message) => follow_up(&cwd, &cloud, &message, value("--output-format")),
        None => start(&cwd, &cloud),
    }
}

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The fake origin of the folder: its `origin` URL, when that is a local
/// bare repo carrying the marker. `Err` names the URL otherwise.
fn fake_origin(cwd: &Path) -> Result<PathBuf, String> {
    let url = git(cwd, &["remote", "get-url", "origin"]).unwrap_or_default();
    let dir = PathBuf::from(url.trim_start_matches("file://"));
    let marked = std::fs::read_to_string(dir.join(FAKE_ORIGIN_FILE))
        .is_ok_and(|text| text.contains(FAKE_ORIGIN_MARKER));
    if marked && dir.is_absolute() {
        Ok(dir)
    } else {
        Err(url)
    }
}

/// The mode file's first line, split at its first word.
fn mode(origin: &Path) -> (String, String) {
    let text = std::fs::read_to_string(origin.join("sambl-fake-cloud.txt")).unwrap_or_default();
    let line = text.lines().next().unwrap_or_default().trim();
    let (word, rest) = line.split_once(' ').unwrap_or((line, ""));
    (word.to_string(), rest.trim().to_string())
}

fn append(file: &Path, line: &str) {
    if let Ok(mut out) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(file)
    {
        let _ = writeln!(out, "{line}");
    }
}

fn print_lines(lines: &[&str]) {
    let mut out = std::io::stdout().lock();
    for line in lines {
        let _ = write!(out, "{line}\r\n");
    }
    let _ = out.flush();
}

/// Log which Claude config folder a start or follow-up ran with.
fn log_config_dir(origin: &Path, what: &str, of: &str) {
    let dir = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| "-".into());
    append(
        &origin.join("sambl-fake-cloud-config-dirs.txt"),
        &format!("{what}\t{of}\t{dir}"),
    );
}

/// Variables a cloud launcher must not pass on, by name.
fn leaked_env() -> Vec<String> {
    let mut names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .filter(|name| {
            let upper = name.to_ascii_uppercase();
            ["SAMBL_", "CLAUDE", "ANTHROPIC"]
                .iter()
                .any(|prefix| upper.starts_with(prefix))
        })
        .collect();
    names.sort();
    names
}

fn start(cwd: &Path, task: &str) -> i32 {
    if !std::io::stdout().is_terminal() {
        eprintln!("Error: --cloud requires an interactive terminal. Non-interactive invocations (piped stdout, --init-only, --sdk-url) run locally and would silently ignore --cloud. Drop --cloud, or run from a TTY.");
        return 1;
    }
    let git_dir = git(cwd, &["rev-parse", "--absolute-git-dir"])
        .map(PathBuf::from)
        .unwrap_or_else(|| cwd.to_path_buf());
    let trusted = git_dir.join("sambl-fake-cloud-trusted");
    if !trusted.is_file() {
        crate::trust_prompt("no", cwd, &git_dir.join("sambl-fake-trust-keys.txt"));
        let _ = std::fs::write(&trusted, "yes");
    }
    let origin = match fake_origin(cwd) {
        Ok(origin) => origin,
        Err(url) => {
            print_lines(&[&format!(
                "Error: fake claude --cloud: origin {url:?} is no fake origin (a local bare repo marked {FAKE_ORIGIN_FILE}); the fake never contacts the network"
            )]);
            return 1;
        }
    };
    let branch = git(cwd, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let head = git(cwd, &["rev-parse", "HEAD"]).unwrap_or_default();
    log_config_dir(&origin, "start", &branch);
    let leaked = leaked_env();
    append(
        &origin.join("sambl-fake-cloud-starts.txt"),
        &format!(
            "{branch}\t{head}\t{}\t{}",
            if leaked.is_empty() {
                "-".to_string()
            } else {
                leaked.join(",")
            },
            task.lines().next().unwrap_or_default()
        ),
    );
    let pushed = git(&origin, &["rev-parse", &format!("refs/heads/{branch}")]);
    if pushed.as_deref() != Some(head.as_str()) || head.is_empty() {
        print_lines(&[&format!(
            "Error: branch {branch} is not on origin at {head}; push it first"
        )]);
        return 1;
    }
    let (word, rest) = mode(&origin);
    // The real start took 11 s, its App failure about 60 s.
    std::thread::sleep(std::time::Duration::from_millis(200));
    match word.as_str() {
        "no-app" => {
            print_lines(&[
                "Error: Repo is too large to teleport. Please set up GitHub on https://claude.ai/code",
            ]);
            1
        }
        "error" => {
            print_lines(&[&format!("Error: {rest}")]);
            1
        }
        "quiet" => 0,
        // Until killed, or long after any test gave up on it.
        "hang" => {
            if !rest.is_empty() {
                print_lines(&[&format!("\x1b[33m{rest}\x1b[0m")]);
            }
            std::thread::sleep(std::time::Duration::from_secs(600));
            0
        }
        _ => {
            let stamp = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|since| since.as_nanos())
                .unwrap_or_default();
            let session = format!("session_fake{:x}{:x}", std::process::id(), stamp);
            let title: String = task
                .lines()
                .next()
                .unwrap_or("Cloud task")
                .chars()
                .take(40)
                .collect();
            print_lines(&[
                &format!("Created cloud session: {title}"),
                &format!("View: https://claude.ai/code/{session}?from=cli&m=0"),
                &format!("Resume with: claude --teleport {session}"),
            ]);
            0
        }
    }
}

fn follow_up(cwd: &Path, session: &str, message: &str, format: Option<String>) -> i32 {
    let origin = fake_origin(cwd).ok();
    let word = origin.as_deref().map(|origin| mode(origin).0);
    let archived = word.as_deref() == Some("archived");
    if let Some(origin) = &origin {
        log_config_dir(origin, "follow-up", session);
    }
    if word.as_deref() == Some("limit") {
        let id = session.replace(['"', '\\'], "");
        println!(
            r#"{{"ok":false,"session_id":"{id}","error":"You've hit your session limit · resets 4pm (Etc/UTC)"}}"#
        );
        return 1;
    }
    if let Some(origin) = &origin {
        if !archived {
            append(
                &origin.join("sambl-fake-cloud-inbox.txt"),
                &format!("{session}\t{}", message.replace(['\r', '\n'], " ")),
            );
        }
    }
    let id = session.replace(['"', '\\'], "");
    let json = format.as_deref() == Some("json");
    if archived {
        if json {
            println!(r#"{{"ok":false,"session_id":"{id}","error":"session is archived"}}"#);
        } else {
            eprintln!("Error: failed to send message to cloud session {id}: session is archived");
        }
        return 1;
    }
    if json {
        println!(
            r#"{{"ok":true,"session_id":"{id}","url":"https://claude.ai/code/{id}?from=cli&m=0"}}"#
        );
    } else {
        println!("Sent to cloud session.");
    }
    0
}
