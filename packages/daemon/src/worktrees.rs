//! Real git worktrees: one isolated checkout per agent. Pure
//! `std::process` git calls — no new dependencies. All paths are passed
//! through; the daemon resolves them from intents.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{LazyLock, Mutex, PoisonError};

pub(crate) use crate::git_credentials::NetworkGitError;

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Worktree {
    pub path: String,
    pub branch: String,
}

/// Windows' `CREATE_NO_WINDOW` creation flag.
#[cfg(windows)]
pub(crate) const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A console helper (git, cmd) that opens no console of its own. The
/// daemon usually runs detached, without a console, and Windows would give
/// every console child a new one: about 0.4 s per git call instead of 0.04 s.
pub(crate) fn quiet_command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut command = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// A quiet command for the real git, never Git for Windows' launcher
/// (every process the launcher starts leaks a kernel token).
pub(crate) fn git_command() -> Command {
    quiet_command(sambl_natives::git::program())
}

/// Environment that keeps git from asking anyone for credentials: no
/// terminal prompt, no Git Credential Manager window. GCM 2.9 opens
/// "Select an account" on the user's desktop whenever two GitHub accounts
/// are stored (docs/investigations/2026-12-github-sign-in-prompts.md); with
/// these it fails at once with "Cannot prompt". Agent panes get it too.
pub(crate) const NO_CREDENTIAL_PROMPT_ENV: [(&str, &str); 2] =
    [("GIT_TERMINAL_PROMPT", "0"), ("GCM_INTERACTIVE", "never")];

/// `git <args>` that may use the network: no prompts, stopped after
/// `timeout`. The one way the daemon fetches, pushes, clones, pulls or
/// lists a remote (`network_git_tests` fails on any other).
pub(crate) fn git_timed(
    dir: &Path,
    args: &[&str],
    timeout: std::time::Duration,
) -> Result<String, NetworkGitError> {
    git_timed_env(dir, args, &[], timeout)
}

/// [`git_timed`] with extra variables, such as `GIT_SSH_COMMAND`. Besides
/// [`NO_CREDENTIAL_PROMPT_ENV`], `credential.interactive=false` covers a GCM
/// that ignores the variable, empty `GIT_ASKPASS`/`SSH_ASKPASS` keep any
/// askpass GUI away (empty wins over `core.askPass`), and stdin is null.
/// A failure says what it came to (`git_credentials`): a credential
/// failure is looked into, so its text names the real cause.
pub(crate) fn git_timed_env(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: std::time::Duration,
) -> Result<String, NetworkGitError> {
    git_run_timed(dir, args, env, timeout)
        .map_err(|stderr| crate::git_credentials::failure(dir, args, stderr.as_deref(), timeout))
}

/// [`git_timed_env`] without looking into a failure: git's stderr, or
/// `None` when it was stopped after `timeout`.
pub(crate) fn git_run_timed(
    dir: &Path,
    args: &[&str],
    env: &[(&str, &str)],
    timeout: std::time::Duration,
) -> Result<String, Option<String>> {
    use std::io::Read as _;
    use std::process::Stdio;
    let mut child = git_command()
        .arg("-C")
        .arg(dir)
        .args(["-c", "credential.interactive=false"])
        .args(args)
        .envs(NO_CREDENTIAL_PROMPT_ENV)
        .env("GIT_ASKPASS", "")
        .env("SSH_ASKPASS", "")
        .envs(env.iter().copied())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| Some(format!("spawn git: {error}")))?;
    let reader = |pipe: Option<Box<dyn std::io::Read + Send>>| {
        std::thread::spawn(move || {
            let mut text = String::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_string(&mut text);
            }
            text
        })
    };
    let stdout = reader(child.stdout.take().map(|p| Box::new(p) as _));
    let stderr = reader(child.stderr.take().map(|p| Box::new(p) as _));
    // Awake time: a PC asleep meanwhile does not stop Git on waking.
    let deadline = crate::awake::AwakeClock::system().deadline(timeout);
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if deadline.passed() => {
                let _ = child.kill();
                let _ = child.wait();
                break Err(None);
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(error) => break Err(Some(error.to_string())),
        }
    };
    let (out, err) = (
        stdout.join().unwrap_or_default(),
        stderr.join().unwrap_or_default(),
    );
    match status? {
        status if status.success() => Ok(out),
        _ => Err(Some(err.trim().to_string())),
    }
}

fn git(repo: &Path, args: &[&str]) -> Result<String, String> {
    // A landing preview past its deadline starts no more git (`repo_watch`).
    let _running = crate::repo_watch::git_starting(args)?;
    let out = git_command()
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| format!("spawn git: {e}"))?;
    // A sweep or knowledge sync runs dozens of these in one maintenance round.
    crate::background::progress();
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        let detail = if stderr.trim().is_empty() {
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        } else {
            stderr.trim().to_string()
        };
        return Err(format!("git {args:?} failed: {detail}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `git status` arguments for `args`. Plain `git status` refreshes the index
/// and so may take `index.lock` in the user's checkout or a session
/// worktree, where it can make the user's or the agent's own git command
/// fail with "index.lock: File exists". The daemon only reads status.
fn status_argv<'a>(args: &[&'a str]) -> Vec<&'a str> {
    let mut argv = vec!["--no-optional-locks", "status"];
    argv.extend_from_slice(args);
    argv
}

/// Output of `git status <args>` in `path`, without optional locks.
fn status(path: &Path, args: &[&str]) -> Result<String, String> {
    git(path, &status_argv(args))
}

/// `git worktree add <args>` with parallel checkout (one worker per core):
/// on Windows writing the files dominates, and this cut a 1,000-file
/// checkout from about 2.8 s to 1.1 s, which a new session waits for.
fn worktree_add(repo: &Path, args: &[&str]) -> Result<String, String> {
    let mut argv = vec!["-c", "checkout.workers=0", "worktree", "add"];
    argv.extend_from_slice(args);
    git(repo, &argv)
}

/// Create branch `branch` at `path` from repo HEAD.
pub fn create(repo: &Path, path: &Path, branch: &str) -> Result<(), String> {
    create_from(repo, path, branch, "HEAD")
}

/// Create branch `branch` at `path` from `start` (a branch, commit or `HEAD`).
pub fn create_from(repo: &Path, path: &Path, branch: &str, start: &str) -> Result<(), String> {
    let p = path_to_str(path)?;
    worktree_add(repo, &["-b", branch, &p, start]).map(|_| ())
}

/// A new worktree at `path` with `rev` checked out detached (no branch).
pub fn create_detached(repo: &Path, path: &Path, rev: &str) -> Result<(), String> {
    let p = path_to_str(path)?;
    worktree_add(repo, &["--detach", &p, rev]).map(|_| ())
}

/// Check out the existing `branch` in a new worktree at `path`.
pub fn attach(repo: &Path, path: &Path, branch: &str) -> Result<(), String> {
    let p = path_to_str(path)?;
    worktree_add(repo, &[&p, branch]).map(|_| ())
}

/// Commit id `rev` resolves to.
pub fn rev_parse(repo: &Path, rev: &str) -> Result<String, String> {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .map(|out| out.trim().to_string())
    .map_err(|_| format!("{rev} does not name a commit"))
}

/// The tree id of `rev` (`<rev>^{tree}`).
pub fn tree_of(repo: &Path, rev: &str) -> Result<String, String> {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{tree}}"),
        ],
    )
    .map(|out| out.trim().to_string())
    .map_err(|_| format!("{rev} does not name a tree"))
}

/// Best common ancestor of `a` and `b`.
pub fn merge_base(repo: &Path, a: &str, b: &str) -> Result<String, String> {
    git(repo, &["merge-base", a, b]).map(|out| out.trim().to_string())
}

/// Drop registrations of worktrees whose directories are gone.
pub fn prune(repo: &Path) {
    let _ = git(repo, &["worktree", "prune"]);
}

/// The branch checked out in `repo`, or `None` when HEAD is detached.
pub fn current_branch(repo: &Path) -> Option<String> {
    git(repo, &["symbolic-ref", "--short", "-q", "HEAD"])
        .ok()
        .map(|out| out.trim().to_string())
        .filter(|branch| !branch.is_empty())
}

/// [`current_branch`] read from Git's `HEAD` file without running git, so
/// it is cheap under the daemon lock. `None` when HEAD is detached or
/// can't be read that way (a reftable repository).
pub fn current_branch_from_files(dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir(dir)?.join("HEAD")).ok()?;
    let branch = head.trim().strip_prefix("ref: refs/heads/")?.trim();
    (!branch.is_empty() && branch != ".invalid").then(|| branch.to_string())
}

/// What [`contained_in_base`] learned about one base: which commits its
/// tip `tip` contains.
struct Ancestry {
    tip: String,
    known: HashMap<String, bool>,
}

/// [`contained_in_base`]'s answers per (repo, base), valid for one tip.
static ANCESTRY: LazyLock<Mutex<HashMap<(PathBuf, String), Ancestry>>> =
    LazyLock::new(Default::default);

/// Answers remembered per base before they are dropped all at once.
const ANCESTRY_LIMIT: usize = 4096;

/// Whether `base` of `repo` contains `commit` ([`contained_in_base`]).
pub fn base_has(repo: &Path, base: &str, commit: &str) -> bool {
    contained_in_base(repo, base, &[commit])
        .get(commit)
        .copied()
        .unwrap_or(false)
}

/// Which of `commits` the branch (or commit) `base` of `repo` contains, as
/// [`is_merged_into`] answers. Answers are remembered for the base's tip,
/// read from Git's files, so asking again runs no git until the base
/// moves; the unknown ones take one `git rev-list` together. Knowledge
/// asks this for every entry pending landing on each brief and launch,
/// under the daemon lock: a process per entry held it for minutes.
pub fn contained_in_base(repo: &Path, base: &str, commits: &[&str]) -> HashMap<String, bool> {
    let tip = branch_tip_from_files(repo, base).or_else(|| rev_parse(repo, base).ok());
    let Some(tip) = tip else {
        return commits
            .iter()
            .map(|commit| (commit.to_string(), false))
            .collect();
    };
    let key = (repo.to_path_buf(), base.to_string());
    let mut answers = HashMap::new();
    let mut unknown: Vec<&str> = Vec::new();
    {
        let memo = ANCESTRY.lock().unwrap_or_else(PoisonError::into_inner);
        let known = memo
            .get(&key)
            .filter(|ancestry| ancestry.tip == tip)
            .map(|ancestry| &ancestry.known);
        for commit in commits {
            match known.and_then(|known| known.get(*commit)) {
                Some(&has) => {
                    answers.insert(commit.to_string(), has);
                }
                None => unknown.push(commit),
            }
        }
    }
    unknown.sort_unstable();
    unknown.dedup();
    if unknown.is_empty() {
        return answers;
    }
    // Git runs without the memo's lock: other callers don't wait for it.
    let found = ancestors_among(repo, &tip, &unknown);
    let mut memo = ANCESTRY.lock().unwrap_or_else(PoisonError::into_inner);
    let ancestry = memo.entry(key).or_insert_with(|| Ancestry {
        tip: tip.clone(),
        known: HashMap::new(),
    });
    if ancestry.tip != tip || ancestry.known.len() + found.len() > ANCESTRY_LIMIT {
        *ancestry = Ancestry {
            tip,
            known: HashMap::new(),
        };
    }
    ancestry
        .known
        .extend(found.iter().map(|(commit, has)| (commit.clone(), *has)));
    answers.extend(found);
    answers
}

/// For each of `commits` (deduplicated), whether the commit `tip` contains
/// it. `git rev-list <commits> ^<tip>` lists what the commits reach that
/// the tip does not, so a commit is contained exactly when it isn't
/// listed. A commit Git doesn't know fails the whole list: that batch, or
/// one with an abbreviated id, is checked a commit at a time.
fn ancestors_among(repo: &Path, tip: &str, commits: &[&str]) -> HashMap<String, bool> {
    let mut answers = HashMap::new();
    let not_tip = format!("^{tip}");
    for batch in commits.chunks(200) {
        let full_ids = batch
            .iter()
            .all(|commit| commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()));
        let mut args = vec!["rev-list"];
        args.extend_from_slice(batch);
        args.extend([not_tip.as_str(), "--"]);
        match full_ids.then(|| git(repo, &args)) {
            Some(Ok(out)) => {
                let listed: HashSet<String> =
                    out.lines().map(|line| line.trim().to_lowercase()).collect();
                for commit in batch {
                    answers.insert(commit.to_string(), !listed.contains(&commit.to_lowercase()));
                }
            }
            _ => {
                for commit in batch {
                    answers.insert(commit.to_string(), is_merged_into(repo, commit, tip));
                }
            }
        }
    }
    answers
}

/// The top of the work tree containing `dir`, and `dir`'s path below it
/// (`/`-separated, empty at the top). `None` outside a Git work tree.
pub fn toplevel(dir: &Path) -> Option<(std::path::PathBuf, String)> {
    // One git process for both: each costs about 0.1 s on Windows.
    let out = git(dir, &["rev-parse", "--show-toplevel", "--show-prefix"]).ok()?;
    let mut lines = out.lines();
    let top = lines.next()?.trim();
    let prefix = lines.next().unwrap_or("").trim();
    Some((
        std::path::PathBuf::from(top),
        prefix.trim_end_matches('/').to_string(),
    ))
}

/// Tip of `branch` in the repository `dir` belongs to, read from Git's ref
/// files (the loose ref, else `packed-refs`) without running git. `None`
/// when it can't be read that way: no such branch, or a reftable repository.
pub fn branch_tip_from_files(dir: &Path, branch: &str) -> Option<String> {
    ref_tip_from_files(dir, &format!("refs/heads/{branch}"))
}

/// [`branch_tip_from_files`] for any full ref name
/// (`refs/remotes/origin/main`).
pub fn ref_tip_from_files(dir: &Path, name: &str) -> Option<String> {
    let common = common_git_dir(dir)?;
    let sha = match std::fs::read_to_string(common.join(name)) {
        Ok(text) => text.trim().to_string(),
        Err(_) => std::fs::read_to_string(common.join("packed-refs"))
            .ok()?
            .lines()
            .find_map(|line| {
                let (sha, reference) = line.split_once(' ')?;
                (reference.trim_end() == name).then(|| sha.to_string())
            })?,
    };
    (sha.len() >= 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())).then_some(sha)
}

/// The commit checked out in `dir` (its branch's tip, or a detached HEAD),
/// read from Git's files like [`branch_tip_from_files`], so it is safe to
/// call under the daemon lock. `None` when it can't be read that way.
pub fn head_tip_from_files(dir: &Path) -> Option<String> {
    let head = std::fs::read_to_string(git_dir(dir)?.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref: refs/heads/") {
        Some(branch) => branch_tip_from_files(dir, branch.trim()),
        None => (head.len() >= 40 && head.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .then(|| head.to_string()),
    }
}

/// The Git directory shared by all worktrees of the repository `dir` is in.
fn common_git_dir(dir: &Path) -> Option<std::path::PathBuf> {
    let git_dir = git_dir(dir)?;
    match std::fs::read_to_string(git_dir.join("commondir")) {
        Ok(common) => Some(git_dir.join(common.trim())),
        Err(_) => Some(git_dir),
    }
}

/// The Git directory of the checkout `dir` is in, the one holding its
/// `HEAD`: a linked worktree's own, else the repository's.
fn git_dir(dir: &Path) -> Option<std::path::PathBuf> {
    let dot_git = dir
        .ancestors()
        .map(|folder| folder.join(".git"))
        .find(|candidate| candidate.exists())?;
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    // A linked worktree: `.git` is a file naming its private git dir.
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let target = text.trim().strip_prefix("gitdir:")?.trim();
    Some(dot_git.parent()?.join(target))
}

/// True when a checkout has no uncommitted changes, untracked files included.
pub fn is_clean(path: &Path) -> Result<bool, String> {
    Ok(status(path, &["--porcelain"])?.trim().is_empty())
}

/// Every uncommitted path of the work tree at `path` with its two-letter
/// status (`" M"`, `"??"`): untracked files one by one, ignored ones not,
/// both paths of a rename. Paths are `/`-separated, relative to the top.
pub fn dirty_entries(path: &Path) -> Result<Vec<(String, String)>, String> {
    let out = status(path, &["--porcelain=v1", "-z", "--untracked-files=all"])?;
    let mut entries = Vec::new();
    let mut fields = out.split('\0');
    while let Some(field) = fields.next() {
        let (Some(xy), Some(name)) = (field.get(..2), field.get(3..)) else {
            continue;
        };
        if xy.contains(['R', 'C']) {
            if let Some(from) = fields.next() {
                entries.push((xy.to_string(), from.to_string()));
            }
        }
        entries.push((xy.to_string(), name.to_string()));
    }
    Ok(entries)
}

/// Put tracked `paths` of the work tree `top` back as HEAD has them, in the
/// index and on disk; one HEAD lacks (staged as new) goes.
pub fn restore_from_head(top: &Path, paths: &[String]) -> Result<(), String> {
    use std::io::Write as _;
    if paths.is_empty() {
        return Ok(());
    }
    let mut child = git_command()
        .arg("-C")
        .arg(top)
        .args([
            "--literal-pathspecs",
            "restore",
            "--source=HEAD",
            "--staged",
            "--worktree",
            "--pathspec-from-file=-",
            "--pathspec-file-nul",
        ])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("spawn git: {e}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(paths.join("\0").as_bytes());
    }
    let out = child
        .wait_with_output()
        .map_err(|e| format!("git restore: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "git restore failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}

/// Commit everything uncommitted in `path` (untracked files included,
/// ignored ones not) onto its checked-out branch as `message`, skipping
/// hooks: this saves work, it doesn't review it. `None` when it was clean.
/// A failed commit unstages again, so the checkout is as it was.
pub fn commit_all(path: &Path, message: &str) -> Result<Option<String>, String> {
    if is_clean(path)? {
        return Ok(None);
    }
    git(path, &["add", "-A"])?;
    if let Err(error) = git(path, &["commit", "--no-verify", "-q", "-m", message]) {
        let _ = git(path, &["reset", "-q"]);
        return Err(error);
    }
    Ok(Some(git(path, &["rev-parse", "HEAD"])?.trim().to_string()))
}

/// Parse `git worktree list --porcelain` into (path, branch) rows.
pub fn list(repo: &Path) -> Result<Vec<Worktree>, String> {
    let out = git(repo, &["worktree", "list", "--porcelain"])?;
    let mut rows = Vec::new();
    let mut path = String::new();
    for line in out.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = p.to_string();
        } else if let Some(b) = line.strip_prefix("branch refs/heads/") {
            if !path.is_empty() {
                rows.push(Worktree {
                    path: std::mem::take(&mut path),
                    branch: b.to_string(),
                });
            }
        } else if line == "bare" || line == "detached" {
            path.clear();
        }
    }
    Ok(rows)
}

/// Merge a worker branch into the currently checked-out branch and remove its
/// worktree only after a successful merge. Dirty main checkouts are never
/// touched; conflicts leave the branch and worktree available for resolution.
///
/// Once the merge has landed, a failed checkout removal is not a merge
/// failure: on Windows a process that still has the checkout as its working
/// directory keeps it from being deleted. The cleanup is logged and left for
/// [`cleanup_merged`] instead of rejecting the merge. `Ok(true)`: the
/// removal started (the checkout is unregistered) but left the folder
/// behind, merged residue the caller records; a refused removal (a locked
/// checkout) leaves an intact checkout, `Ok(false)`.
pub fn merge(repo: &Path, path: &Path, branch: &str, _into: &str) -> Result<bool, String> {
    merge_branch(repo, path, branch)?;
    if let Err(error) = remove_checkout(repo, path) {
        tracing::warn!(path = %path.display(), %branch, %error, "branch merged; worktree cleanup deferred");
        return Ok(path.exists() && !is_registered(repo, path).unwrap_or(true));
    }
    Ok(false)
}

/// Prefix of every refusal caused by uncommitted work in the main checkout.
pub const DIRTY_MAIN: &str = "main checkout has";

/// Uncommitted paths of a checkout, repo-relative, and which are staged.
fn dirty_paths(repo: &Path) -> Result<(Vec<String>, Vec<String>), String> {
    let status = status(repo, &["--porcelain", "-z", "--untracked-files=all"])?;
    let (mut dirty, mut staged) = (Vec::new(), Vec::new());
    let mut records = status.split('\0').filter(|record| !record.is_empty());
    while let Some(record) = records.next() {
        let (Some(index), Some(file)) = (record.chars().next(), record.get(3..)) else {
            continue;
        };
        let mut paths = vec![file.to_string()];
        // A rename or copy is followed by its source path.
        if matches!(index, 'R' | 'C') {
            paths.extend(records.next().map(str::to_string));
        }
        if !matches!(index, ' ' | '?' | '!') {
            staged.extend(paths.iter().cloned());
        }
        dirty.extend(paths);
    }
    Ok((dirty, staged))
}

fn same_path(a: &str, b: &str) -> bool {
    if cfg!(windows) {
        a.eq_ignore_ascii_case(b)
    } else {
        a == b
    }
}

/// Files `branch` changes since it forked from `target`.
fn branch_changes(repo: &Path, branch: &str, target: &str) -> Result<Vec<String>, String> {
    let range = format!("{target}...{branch}");
    let out = git(repo, &["diff", "--name-only", "--no-renames", "-z", &range])?;
    Ok(out
        .split('\0')
        .filter(|file| !file.is_empty())
        .map(str::to_string)
        .collect())
}

/// Uncommitted work in the main checkout blocks a merge only when the merge
/// would touch it: git refuses any merge over a staged index, and a dirty file
/// the branch also changes could be overwritten or conflict. Unrelated edits
/// (typically another worker running in the main checkout) are left alone.
fn check_main_checkout(repo: &Path, branch: &str) -> Result<(), String> {
    let (dirty, staged) = dirty_paths(repo)?;
    if dirty.is_empty() {
        return Ok(());
    }
    let list = |files: &[String]| {
        let mut shown = files.iter().take(8).cloned().collect::<Vec<_>>().join(", ");
        if files.len() > 8 {
            shown.push_str(&format!(" and {} more", files.len() - 8));
        }
        shown
    };
    if !staged.is_empty() {
        return Err(format!(
            "{DIRTY_MAIN} staged changes ({}), and git cannot merge over a staged index; isolated worker branch was not merged",
            list(&staged)
        ));
    }
    let changed = branch_changes(repo, branch, "HEAD")?;
    let overlap: Vec<String> = dirty
        .into_iter()
        .filter(|file| changed.iter().any(|other| same_path(file, other)))
        .collect();
    if overlap.is_empty() {
        return Ok(());
    }
    Err(format!(
        "{DIRTY_MAIN} uncommitted changes to files this branch also changes ({}); isolated worker branch was not merged",
        list(&overlap)
    ))
}

/// The merge half of [`merge`], for callers that must stop the worker before
/// its checkout can be removed. A dirty worker checkout is refused before
/// merging so uncommitted work is never silently left behind.
pub fn merge_branch(repo: &Path, path: &Path, branch: &str) -> Result<(), String> {
    check_main_checkout(repo, branch)?;
    let worker_status = status(path, &["--porcelain"])?;
    if !worker_status.trim().is_empty() {
        return Err("worker checkout has uncommitted changes; commit them before finishing".into());
    }
    // Unrelated uncommitted edits (another worker in the main checkout) are
    // saved first: `git merge --abort` cannot always put them back.
    let edits = unstaged_edits(repo)?;
    if let Err(error) = git(
        repo,
        &["merge", "--no-ff", "-m", &format!("merge {branch}"), branch],
    ) {
        // A merge git refused to start left nothing to abort.
        let aborted = if is_merging(repo) {
            git(repo, &["merge", "--abort"]).map(|_| ())
        } else {
            Ok(())
        };
        let kept = edits
            .map(|edits| keep_unstaged_edits(repo, &edits))
            .unwrap_or_default();
        return match aborted {
            Ok(()) => Err(format!(
                "merge conflict; merge was aborted and branch/worktree retained{kept}: {error}"
            )),
            Err(abort) => Err(format!(
                "merge failed and could not be safely aborted ({abort}); branch/worktree retained{kept}: {error}"
            )),
        };
    }
    Ok(())
}

/// The unstaged edits of a checkout as a binary patch; `None` when clean.
fn unstaged_edits(repo: &Path) -> Result<Option<String>, String> {
    let patch = git(repo, &["diff", "--binary"])?;
    Ok((!patch.trim().is_empty()).then_some(patch))
}

/// After an aborted merge, make sure the unstaged `edits` saved before it
/// are still in the checkout. If the abort lost any, they are saved to a
/// patch in the Git directory and applied again. Returns a note for the
/// refusal ("" when nothing was lost).
fn keep_unstaged_edits(repo: &Path, edits: &str) -> String {
    if git(repo, &["diff", "--binary"]).is_ok_and(|now| now == edits) {
        return String::new();
    }
    let saved = git(
        repo,
        &["rev-parse", "--git-path", "sambl-saved-edits.patch"],
    )
    .map(|path| {
        let path = std::path::PathBuf::from(path.trim());
        if path.is_absolute() {
            path
        } else {
            repo.join(path)
        }
    })
    .and_then(|path| {
        std::fs::write(&path, edits)
            .map(|()| path)
            .map_err(|error| error.to_string())
    });
    let Ok(saved) = saved else {
        tracing::error!(repo = %repo.display(), "an aborted merge changed uncommitted edits and they could not be saved");
        return "; uncommitted edits in the checkout may have changed".into();
    };
    let restored = git(
        repo,
        &["apply", "--check", saved.to_string_lossy().as_ref()],
    )
    .and_then(|_| git(repo, &["apply", saved.to_string_lossy().as_ref()]));
    match restored {
        Ok(_) => format!(
            "; uncommitted edits the abort touched were restored (copy in {})",
            saved.display()
        ),
        Err(_) => format!(
            "; uncommitted edits the abort touched are saved in {} (apply with `git apply`)",
            saved.display()
        ),
    }
}

/// The message of the merge in progress in `path` (`MERGE_MSG`).
pub fn merge_message(path: &Path) -> Option<String> {
    let file = git(path, &["rev-parse", "--git-path", "MERGE_MSG"]).ok()?;
    let file = std::path::PathBuf::from(file.trim());
    let file = if file.is_absolute() {
        file
    } else {
        path.join(file)
    };
    std::fs::read_to_string(file).ok()
}

/// Abort the merge in progress in `path`.
pub fn abort_merge(path: &Path) -> Result<(), String> {
    git(path, &["merge", "--abort"]).map(|_| ())
}

/// [`merge_branch`] into `target`, which must be the branch checked out in
/// `worktree` (a plan worktree). Refuses rather than merging into whatever
/// else that worktree happens to have checked out.
pub fn merge_branch_into(
    worktree: &Path,
    target: &str,
    path: &Path,
    branch: &str,
) -> Result<(), String> {
    match current_branch(worktree) {
        Some(current) if current == target => merge_branch(worktree, path, branch),
        other => Err(format!(
            "{} has {} checked out instead of {target}; {branch} was not merged",
            worktree.display(),
            other.as_deref().unwrap_or("a detached HEAD")
        )),
    }
}

/// Why [`merge_rev_into`] merged nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeRefusal {
    /// The merge conflicted on these files and was aborted.
    Conflict(Vec<String>),
    /// Any other failure; the checkout was left as git left it.
    Failed(String),
}

/// Merge `rev` into the branch checked out in `worktree` with a merge commit
/// titled `message`. A conflict is aborted, so the checkout and its branch
/// are exactly as before, and reported with the conflicting files.
pub fn merge_rev_into(worktree: &Path, rev: &str, message: &str) -> Result<(), MergeRefusal> {
    let Err(error) = git(worktree, &["merge", "--no-ff", "-m", message, rev]) else {
        return Ok(());
    };
    let conflicts = git(worktree, &["diff", "--name-only", "--diff-filter=U", "-z"])
        .map(|out| {
            out.split('\0')
                .filter(|file| !file.is_empty())
                .map(str::to_string)
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    if is_merging(worktree) {
        if let Err(abort) = git(worktree, &["merge", "--abort"]) {
            return Err(MergeRefusal::Failed(format!(
                "merge failed and could not be aborted ({abort}): {error}"
            )));
        }
    }
    if conflicts.is_empty() {
        Err(MergeRefusal::Failed(error))
    } else {
        Err(MergeRefusal::Conflict(conflicts))
    }
}

/// True while a merge is in progress in `path` (`MERGE_HEAD` exists).
pub fn is_merging(path: &Path) -> bool {
    git(path, &["rev-parse", "--verify", "--quiet", "MERGE_HEAD"]).is_ok()
}

/// [`is_merging`] read from Git's files (`MERGE_HEAD` in the checkout's
/// Git directory) without running git; git decides when that directory
/// can't be found.
pub fn is_merging_from_files(path: &Path) -> bool {
    match git_dir(path) {
        Some(dir) => dir.join("MERGE_HEAD").exists(),
        None => is_merging(path),
    }
}

/// True when a checkout has staged changes or modified tracked files.
/// Untracked files don't count: a fast-forward that would overwrite one is
/// refused by git itself and changes nothing.
pub fn has_tracked_changes(path: &Path) -> Result<bool, String> {
    Ok(!status(path, &["--porcelain", "--untracked-files=no"])?
        .trim()
        .is_empty())
}

/// Fast-forward the branch checked out in `checkout` to `rev`. Either the
/// checkout is updated cleanly or nothing changes.
pub fn fast_forward(checkout: &Path, rev: &str) -> Result<(), String> {
    git(checkout, &["merge", "--ff-only", rev]).map(|_| ())
}

/// Move `refs/heads/<branch>` from `old` to `new` as a compare-and-swap: it
/// fails, changing nothing, when the branch no longer points at `old`.
pub fn update_branch(repo: &Path, branch: &str, new: &str, old: &str) -> Result<(), String> {
    git(
        repo,
        &["update-ref", &format!("refs/heads/{branch}"), new, old],
    )
    .map(|_| ())
}

/// True when HEAD contains the daemon's own `merge {branch}` commit, i.e. the
/// worker's result demonstrably landed. Stronger than ancestry alone: a
/// worker branch without commits is trivially an ancestor of HEAD.
pub fn merged_by_daemon(repo: &Path, branch: &str) -> bool {
    merged_by_daemon_into(repo, branch, "HEAD")
}

/// [`merged_by_daemon`] judged against `target` instead of HEAD.
pub fn merged_by_daemon_into(repo: &Path, branch: &str, target: &str) -> bool {
    is_merged_into(repo, branch, target)
        && git(
            repo,
            &[
                "log",
                "-1",
                "--format=%H",
                &format!("--grep=^merge {branch}$"),
                target,
            ],
        )
        .is_ok_and(|out| !out.trim().is_empty())
}

/// When (commit time, epoch seconds) `target` got the daemon's latest
/// `merge {branch}` commit; `None` when it has none.
pub fn daemon_merge_time(repo: &Path, branch: &str, target: &str) -> Option<u64> {
    git(
        repo,
        &[
            "log",
            "-1",
            "--format=%ct",
            &format!("--grep=^merge {branch}$"),
            target,
        ],
    )
    .ok()
    .and_then(|out| out.trim().parse().ok())
}

/// True when every commit on `branch` is already contained in HEAD.
pub fn is_merged(repo: &Path, branch: &str) -> bool {
    is_merged_into(repo, branch, "HEAD")
}

/// True when every commit on `branch` is already contained in `target`.
pub fn is_merged_into(repo: &Path, branch: &str, target: &str) -> bool {
    git(repo, &["merge-base", "--is-ancestor", branch, target]).is_ok()
}

/// The tips of those of `branches` that exist as local branches, by name,
/// from one git process.
pub fn branch_tips(repo: &Path, branches: &[&str]) -> Result<HashMap<String, String>, String> {
    let patterns: Vec<String> = branches
        .iter()
        .map(|branch| format!("refs/heads/{branch}"))
        .collect();
    let patterns: Vec<&str> = patterns.iter().map(String::as_str).collect();
    // A pattern also matches the refs below it (`main` matches `main/x`):
    // only exact names count.
    Ok(for_each_ref(repo, "%(refname)%09%(objectname)", &patterns)?
        .lines()
        .filter_map(|line| {
            let (name, sha) = line.split_once('\t')?;
            let branch = name.strip_prefix("refs/heads/")?;
            branches
                .contains(&branch)
                .then(|| (branch.to_string(), sha.trim().to_string()))
        })
        .collect())
}

/// Whether a local branch named `branch` exists.
pub fn branch_exists(repo: &Path, branch: &str) -> bool {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("refs/heads/{branch}"),
        ],
    )
    .is_ok()
}

/// The branch `refs/remotes/origin/HEAD` points at (`master`), if set.
/// Read locally; nothing is fetched.
pub fn origin_head(repo: &Path) -> Option<String> {
    git(repo, &["symbolic-ref", "-q", "refs/remotes/origin/HEAD"])
        .ok()?
        .trim()
        .strip_prefix("refs/remotes/origin/")
        .map(str::to_string)
        .filter(|branch| !branch.is_empty())
}

/// `git for-each-ref --format=<format> <patterns>`: one line per ref.
pub fn for_each_ref(repo: &Path, format: &str, patterns: &[&str]) -> Result<String, String> {
    let format = format!("--format={format}");
    let mut args = vec!["for-each-ref", format.as_str()];
    args.extend_from_slice(patterns);
    git(repo, &args)
}

/// Whether the remote-tracking ref `origin/<branch>` exists.
pub fn remote_branch_exists(repo: &Path, branch: &str) -> bool {
    rev_parse(repo, &format!("refs/remotes/origin/{branch}")).is_ok()
}

/// Create the local `branch` from `origin/<branch>` without fetching.
pub fn create_from_remote(repo: &Path, branch: &str) -> Result<(), String> {
    git(
        repo,
        &["branch", branch, &format!("refs/remotes/origin/{branch}")],
    )
    .map(|_| ())
}

/// Commits in `range` (`a..b`), newest first, as (sha, subject).
pub fn log(repo: &Path, range: &str) -> Result<Vec<(String, String)>, String> {
    Ok(git(repo, &["log", "--format=%H%x09%s", range])?
        .lines()
        .filter_map(|line| {
            let (sha, subject) = line.split_once('\t')?;
            Some((sha.to_string(), subject.to_string()))
        })
        .collect())
}

/// Commits of `tip` since `verified` that `base` does not have; 0 when
/// `tip` has the tree `verified` had (a merge that changed nothing).
pub fn unverified_commits(
    repo: &Path,
    verified: &str,
    tip: &str,
    base: &str,
) -> Result<u32, String> {
    let tree = |rev: &str| rev_parse_tree(repo, rev);
    if tree(verified)? == tree(tip)? {
        return Ok(0);
    }
    let count = git(
        repo,
        &[
            "rev-list",
            "--count",
            tip,
            &format!("^{verified}"),
            &format!("^{base}"),
        ],
    )?;
    count
        .trim()
        .parse()
        .map_err(|error| format!("git rev-list --count: {error}"))
}

fn rev_parse_tree(repo: &Path, rev: &str) -> Result<String, String> {
    git(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{tree}}"),
        ],
    )
    .map(|out| out.trim().to_string())
    .map_err(|_| format!("{rev} does not name a commit"))
}

/// Files changed in `range` (`a...b`).
pub fn changed_files(repo: &Path, range: &str) -> Result<Vec<String>, String> {
    Ok(git(repo, &["diff", "--name-only", range])?
        .lines()
        .map(str::trim)
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect())
}

/// Added and removed lines between `from` and `to` (`git diff -U0`),
/// without their `+`/`-` and without file headers.
pub fn changed_lines(repo: &Path, from: &str, to: &str) -> Result<Vec<String>, String> {
    Ok(git(
        repo,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "-U0",
            "--no-color",
            "--no-ext-diff",
            from,
            to,
        ],
    )?
    .lines()
    .filter(|line| !line.starts_with("+++") && !line.starts_with("---"))
    .filter_map(|line| line.strip_prefix('+').or_else(|| line.strip_prefix('-')))
    .map(str::to_string)
    .collect())
}

/// Files `head` changed since it forked from `base` (`base...head`), a
/// rename counting as its old and its new path, unquoted.
pub fn changed_since_fork(repo: &Path, base: &str, head: &str) -> Result<Vec<String>, String> {
    let range = format!("{base}...{head}");
    Ok(git(
        repo,
        &[
            "-c",
            "core.quotePath=false",
            "diff",
            "--name-only",
            "--no-renames",
            &range,
        ],
    )?
    .lines()
    .map(str::trim)
    .filter(|path| !path.is_empty())
    .map(str::to_string)
    .collect())
}

/// Merges in `base..head` that brought in commits `base` lacks, named by
/// the branch their message names (`Merge branch 'main' into ...`), else
/// by the merged commit's short SHA. Each name once, oldest first.
pub fn merges_since(repo: &Path, base: &str, head: &str) -> Result<Vec<String>, String> {
    let range = format!("{base}..{head}");
    let out = git(
        repo,
        &["log", "--merges", "--reverse", "--format=%P%x09%s", &range],
    )?;
    let mut names: Vec<String> = Vec::new();
    for line in out.lines() {
        let (parents, subject) = line.split_once('\t').unwrap_or((line, ""));
        let Some(foreign) = parents
            .split_whitespace()
            .skip(1)
            .find(|parent| !is_merged_into(repo, parent, base))
        else {
            continue;
        };
        let name = merged_name(subject).unwrap_or_else(|| foreign.chars().take(7).collect());
        if !names.contains(&name) {
            names.push(name);
        }
    }
    Ok(names)
}

/// The branch a merge commit's message names: Git's own `Merge branch 'x'`
/// (also remote-tracking branches, tags and commits) or Sambl's `merge x`.
fn merged_name(subject: &str) -> Option<String> {
    for prefix in [
        "Merge branch '",
        "Merge remote-tracking branch '",
        "Merge tag '",
        "Merge commit '",
    ] {
        if let Some(rest) = subject.strip_prefix(prefix) {
            return rest.split_once('\'').map(|(name, _)| name.to_string());
        }
    }
    subject
        .strip_prefix("merge ")
        .and_then(|rest| rest.split_whitespace().next())
        .map(str::to_string)
}

/// Whether `path` is currently a registered worktree of `repo`.
pub fn is_registered(repo: &Path, path: &Path) -> Result<bool, String> {
    Ok(list(repo)?.iter().any(|tree| Path::new(&tree.path) == path))
}

/// Best-effort removal of a worker checkout whose branch is fully merged.
/// Returns true once nothing is left. A branch with unmerged commits is never
/// touched. A removal that fails (typically a live process still using the
/// checkout on Windows) is logged and can simply be retried later.
pub fn cleanup_merged(repo: &Path, path: &Path, branch: &str) -> bool {
    cleanup_merged_into(repo, path, branch, "HEAD")
}

/// [`cleanup_merged`] for a branch whose merge target is `target`.
pub fn cleanup_merged_into(repo: &Path, path: &Path, branch: &str, target: &str) -> bool {
    if !path.exists() {
        return true;
    }
    if !is_merged_into(repo, branch, target) {
        return false;
    }
    match remove_checkout(repo, path) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(path = %path.display(), %branch, %error, "merged worktree cleanup deferred");
            false
        }
    }
}

/// Remove a worker or plan checkout. A registered checkout must be clean
/// (untracked files count, ignored ones such as `node_modules` don't), and
/// neither locked nor the repo's main working tree: the rules
/// `git worktree remove` applies. An unregistered one is residue of a removal
/// already vetted and started, so whatever is left is deleted. Either way the
/// files go through [`remove_tree_link_safe`], never git's recursive delete.
fn remove_checkout(repo: &Path, path: &Path) -> Result<(), String> {
    if let Some(registration) = registration(repo, path)? {
        if registration.main {
            return Err(format!("{} is a main working tree", path.display()));
        }
        if registration.locked {
            return Err(format!("{} is locked", path.display()));
        }
        if !is_clean(path)? {
            return Err(format!(
                "{} has uncommitted or untracked changes",
                path.display()
            ));
        }
    }
    remove_tree_link_safe(repo, path)
}

/// Remove a finished worker checkout the caller found merged. Same rules as
/// [`cleanup_merged`] minus the merge check.
pub fn remove_worker_checkout(repo: &Path, path: &Path) -> Result<(), String> {
    remove_checkout(repo, path)
}

/// Remove a plan worktree whose checkout is clean (or is unregistered
/// residue). The plan branch itself survives; deleting it is the caller's
/// decision.
pub fn remove_plan_worktree(repo: &Path, path: &Path) -> Result<(), String> {
    remove_checkout(repo, path)
}

/// Remove a checkout the user chose to prune (`WorktreePrune`), dirty or
/// not. The repo's main working tree and locked worktrees are refused.
/// `repo` is `None` for a folder that belongs to no known repository; it is
/// removed link-safely all the same.
pub fn prune_checkout(repo: Option<&Path>, path: &Path) -> Result<(), String> {
    let Some(repo) = repo else {
        return remove_entry_link_safe(path, true);
    };
    if let Some(registration) = registration(repo, path)? {
        if registration.main {
            return Err(format!("{} is a main working tree", path.display()));
        }
        if registration.locked {
            return Err(format!("{} is locked", path.display()));
        }
    }
    remove_tree_link_safe(repo, path)
}

/// The repository `path` is a linked checkout of: its common Git dir's
/// parent. `None` unless `path` is itself the top of a Git work tree.
pub fn owning_repo(path: &Path) -> Option<std::path::PathBuf> {
    let (top, prefix) = toplevel(path)?;
    if !prefix.is_empty() || !same_file(&top, path) {
        return None;
    }
    let common = git(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
    .ok()?;
    let common = std::path::PathBuf::from(common.trim());
    common
        .file_name()
        .is_some_and(|name| name == ".git")
        .then(|| common.parent().map(Path::to_path_buf))
        .flatten()
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Switch a clean, finished worker checkout to a new worker branch at
/// `start`: `git checkout -B <branch> <start>`. Ignored files such as
/// `node_modules` and build caches survive.
pub fn recycle(path: &Path, branch: &str, start: &str) -> Result<(), String> {
    git(path, &["checkout", "-B", branch, start]).map(|_| ())
}

/// Delete `refs/heads/<branch>` only while it still points at `sha`.
pub fn delete_branch(repo: &Path, branch: &str, sha: &str) -> Result<(), String> {
    git(
        repo,
        &["update-ref", "-d", &format!("refs/heads/{branch}"), sha],
    )
    .map(|_| ())
}

/// Sum of the blob sizes tracked at `rev` (`git ls-tree -r -l`).
pub fn tracked_size(repo: &Path, rev: &str) -> Result<u64, String> {
    Ok(git(repo, &["ls-tree", "-r", "-l", rev])?
        .lines()
        .filter_map(|line| {
            let (meta, _) = line.split_once('\t')?;
            meta.split_whitespace().nth(3)?.parse::<u64>().ok()
        })
        .sum())
}

/// Lockfiles whose dependency directory is installed next to them.
const LOCKFILES: [&str; 5] = [
    "package-lock.json",
    "pnpm-lock.yaml",
    "yarn.lock",
    "bun.lock",
    "bun.lockb",
];

/// Dependency directories a fresh checkout has to install.
const DEPENDENCY_DIRS: [&str; 1] = ["node_modules"];

/// The lockfiles tracked at `rev` with their blob ids, as one key
/// (`package-lock.json=<sha>`); `None` without a lockfile.
pub fn lockfile_key(repo: &Path, rev: &str) -> Option<String> {
    let parts: Vec<String> = LOCKFILES
        .iter()
        .filter_map(|file| {
            // A blob, not a commit: `rev_parse` would find none.
            let sha = git(
                repo,
                &["rev-parse", "--verify", "--quiet", &format!("{rev}:{file}")],
            )
            .ok()?;
            Some(format!("{file}={}", sha.trim()))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(";"))
}

/// [`lockfile_key`] of the lockfiles as they are on disk in `checkout`.
pub fn checkout_lockfile_key(checkout: &Path) -> Option<String> {
    let parts: Vec<String> = LOCKFILES
        .iter()
        .filter(|file| checkout.join(file).is_file())
        .filter_map(|file| {
            let sha = git(checkout, &["hash-object", "--", file]).ok()?;
            Some(format!("{file}={}", sha.trim()))
        })
        .collect();
    (!parts.is_empty()).then(|| parts.join(";"))
}

/// Size of the installed dependency directories of `checkout`, measured
/// without following links.
pub fn dependency_size(checkout: &Path) -> u64 {
    DEPENDENCY_DIRS
        .iter()
        .map(|dir| tree_size_link_safe(&checkout.join(dir)))
        .sum()
}

/// Folder names of build caches: a Cargo `target` (only with Cargo's
/// `CACHEDIR.TAG`), Angular's `.angular`, and the caches of Next, Nuxt,
/// SvelteKit, Turborepo and Parcel. Recycling keeps them, so they grow
/// without bound (a booking checkout's `.angular` once held 108 GB).
pub const CACHE_DIRS: [&str; 7] = [
    "target",
    ".angular",
    ".next",
    ".nuxt",
    ".svelte-kit",
    ".turbo",
    ".parcel-cache",
];

/// How deep below a checkout [`build_caches`] looks: the root, and a
/// project or package two folders down (`packages/ui/.angular`).
const CACHE_DEPTH: usize = 3;

/// What Cargo writes at the top of `target/CACHEDIR.TAG`.
const CARGO_CACHEDIR_TAG: &str = "Signature: 8a477f597d28d172789f06886806bc55";

/// The build caches in `checkout` (a worker or plan checkout, or a
/// multi-repo mirror holding several): folders named in [`CACHE_DIRS`] that
/// are no links, are ignored by Git and hold no tracked file, a `target`
/// also Cargo's `CACHEDIR.TAG`. Links, `.git` and `node_modules` are never
/// entered, nor are the caches found.
pub fn build_caches(checkout: &Path) -> Vec<std::path::PathBuf> {
    fn walk(dir: &Path, depth: usize, found: &mut Vec<std::path::PathBuf>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_link(&meta) || !meta.is_dir() {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if CACHE_DIRS.contains(&name.as_str()) {
                if is_build_cache(&path, &name) {
                    found.push(path);
                }
                continue;
            }
            if name == ".git" || name.eq_ignore_ascii_case("node_modules") || depth <= 1 {
                continue;
            }
            walk(&path, depth - 1, found);
        }
    }
    let mut found = Vec::new();
    walk(checkout, CACHE_DEPTH, &mut found);
    found.sort();
    found
}

/// Whether `path` (named `name`) is a build cache Git ignores and tracks
/// nothing in; see [`build_caches`].
fn is_build_cache(path: &Path, name: &str) -> bool {
    if name == "target"
        && !std::fs::read_to_string(path.join("CACHEDIR.TAG"))
            .is_ok_and(|tag| tag.starts_with(CARGO_CACHEDIR_TAG))
    {
        return false;
    }
    let Some(parent) = path.parent() else {
        return false;
    };
    // Asked of the repo the folder is in, whatever the nesting.
    let ignored = git_command()
        .arg("-C")
        .arg(parent)
        .args(["check-ignore", "-q", "--", name])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|status| status.success());
    ignored && git(parent, &["ls-files", "--", name]).is_ok_and(|tracked| tracked.trim().is_empty())
}

/// Bytes in the build caches of `checkout`, measured without following
/// links.
pub fn cache_size(checkout: &Path) -> u64 {
    build_caches(checkout)
        .iter()
        .map(|cache| tree_size_link_safe(cache))
        .sum()
}

/// Delete one build cache of `checkout` that [`build_caches`] found, link
/// safely, after checking again that it still is one. Logged with its size.
pub fn remove_build_cache(checkout: &Path, cache: &Path) -> Result<u64, String> {
    let name = cache
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let meta = std::fs::symlink_metadata(cache)
        .map_err(|error| format!("inspect {}: {error}", cache.display()))?;
    if !cache.starts_with(checkout)
        || is_link(&meta)
        || !meta.is_dir()
        || !CACHE_DIRS.contains(&name.as_str())
        || !is_build_cache(cache, &name)
    {
        return Err(format!(
            "{} is no build cache of {}",
            cache.display(),
            checkout.display()
        ));
    }
    let bytes = tree_size_link_safe(cache);
    remove_entry_link_safe(cache, true)?;
    tracing::info!(cache = %cache.display(), bytes, "build cache removed");
    Ok(bytes)
}

/// When the checkout at `dir` last changed in Git: the newest of its
/// `HEAD`, `index` and `logs/HEAD` (a commit, merge, checkout or reset).
pub fn last_git_activity(dir: &Path) -> Option<std::time::SystemTime> {
    let git_dir = git_dir(dir)?;
    ["HEAD", "index", "logs/HEAD"]
        .iter()
        .filter_map(|file| std::fs::metadata(git_dir.join(file)).ok()?.modified().ok())
        .max()
}

/// A checkout whose `.git` file names a Git dir that is gone: no repository
/// knows it any more (its worktree registration was pruned or its repo
/// deleted). `false` for a `.git` directory, a live link, or no `.git`.
pub fn is_dangling_checkout(dir: &Path) -> bool {
    let dot_git = dir.join(".git");
    let Ok(meta) = std::fs::symlink_metadata(&dot_git) else {
        return false;
    };
    if !meta.is_file() {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(&dot_git) else {
        return false;
    };
    let Some(target) = text.trim().strip_prefix("gitdir:") else {
        return false;
    };
    !dir.join(target.trim()).exists()
}

/// Bytes of the files under `path`. Links (any reparse point on Windows) are
/// never followed and count as nothing, so a `node_modules` junction into a
/// sibling repo isn't counted twice.
pub fn tree_size_link_safe(path: &Path) -> u64 {
    tree_size_except(path, &[])
}

/// [`tree_size_link_safe`] of `path` without the folders in `skip` (paths
/// as the walk meets them, e.g. from [`build_caches`]).
pub fn tree_size_except(path: &Path, skip: &[PathBuf]) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if is_link(&meta) {
        return 0;
    }
    if !meta.is_dir() {
        return meta.len();
    }
    dir_size(path, skip)
}

thread_local! {
    static ENTRIES_WALKED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// Entries the size walks of this thread read so far: a slow sizing pass
/// logs how many it read.
pub fn entries_walked() -> u64 {
    ENTRIES_WALKED.with(std::cell::Cell::get)
}

fn dir_size(dir: &Path, skip: &[PathBuf]) -> u64 {
    if skip.iter().any(|skipped| skipped == dir) {
        return 0;
    }
    // Sizing a checkout with its caches reads millions of files on a busy
    // disk: each folder is progress, not a stuck maintenance round.
    crate::background::progress();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let mut bytes = 0;
    let mut read = 0;
    for entry in entries.filter_map(Result::ok) {
        read += 1;
        // On Windows the listing carries each entry's metadata: no call per
        // file (it was one `symlink_metadata` each). Never follows a link.
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if is_link(&meta) {
            continue;
        }
        bytes += if meta.is_dir() {
            dir_size(&entry.path(), skip)
        } else {
            meta.len()
        };
    }
    ENTRIES_WALKED.with(|walked| walked.set(walked.get() + read));
    bytes
}

struct Registration {
    main: bool,
    locked: bool,
}

/// How `path` is registered among `repo`'s worktrees, detached ones included.
fn registration(repo: &Path, path: &Path) -> Result<Option<Registration>, String> {
    let out = git(repo, &["worktree", "list", "--porcelain"])?;
    let mut found = None;
    for (index, record) in out
        .split(
            "

",
        )
        .enumerate()
    {
        let mut lines = record.lines();
        let Some(tree) = lines.next().and_then(|line| line.strip_prefix("worktree ")) else {
            continue;
        };
        if Path::new(tree) == path {
            found = Some(Registration {
                main: index == 0,
                locked: lines.any(|line| line == "locked" || line.starts_with("locked ")),
            });
        }
    }
    Ok(found)
}

/// Delete the tree at `path` without ever following a link, then drop
/// stale worktree registrations with `git worktree prune`.
///
/// Every entry is judged by its own metadata only. A link (on Windows any
/// reparse point: junction, symlink, whatever the tag) is unlinked and never
/// descended into, so a `node_modules` junction into a sibling repo loses the
/// junction and nothing else. If `path` itself is a link, only the link goes.
/// All links are unlinked before anything is deleted, so a removal cut short
/// leaves no link that a later, less careful delete could follow. The
/// checkout's `.git` entry goes next, so a removal cut short (a process
/// still holding the directory on Windows) leaves unregistered residue that
/// the prune drops and a later sweep finishes.
pub fn remove_tree_link_safe(repo: &Path, path: &Path) -> Result<(), String> {
    let result = remove_entry_link_safe(path, true);
    prune(repo);
    result
}

/// Remove a folder that is no checkout (the warm build's cache) the same
/// link-safe way.
pub fn remove_folder_link_safe(path: &Path) -> Result<(), String> {
    remove_entry_link_safe(path, true)
}

/// Remove a multi-repo mirror at `root` (a plan root or an isolated
/// worker's root) without ever following a link: first each repo checkout
/// in `checkouts` (`(repo, checkout)`, removal already vetted by the caller)
/// with [`remove_tree_link_safe`], then what is left of the mirror, whose
/// links to user checkouts or plan worktrees are unlinked, never entered.
pub fn remove_mirror_link_safe(
    root: &Path,
    checkouts: &[(std::path::PathBuf, std::path::PathBuf)],
) -> Result<(), String> {
    for (repo, checkout) in checkouts {
        remove_tree_link_safe(repo, checkout)?;
    }
    remove_entry_link_safe(root, true)
}

/// Unlink every link (on Windows any reparse point) at or below `path`,
/// never following one. Returns how many were unlinked.
pub fn unlink_links_within(path: &Path) -> Result<usize, String> {
    let fail =
        |action: &str, error: std::io::Error| format!("{action} {}: {error}", path.display());
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(error) => return Err(fail("inspect", error)),
    };
    if is_link(&meta) {
        unlink(path, &meta).map_err(|error| fail("unlink", error))?;
        return Ok(1);
    }
    if !meta.is_dir() {
        return Ok(0);
    }
    let mut unlinked = 0;
    crate::background::progress();
    for entry in std::fs::read_dir(path).map_err(|error| fail("read", error))? {
        let entry = entry.map_err(|error| fail("read", error))?;
        unlinked += unlink_links_within(&entry.path())?;
    }
    Ok(unlinked)
}

/// The first link (on Windows any reparse point) at or below `path`, found
/// without following any.
pub fn find_link(path: &Path) -> Option<std::path::PathBuf> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    if is_link(&meta) {
        return Some(path.to_path_buf());
    }
    if !meta.is_dir() {
        return None;
    }
    std::fs::read_dir(path)
        .ok()?
        .filter_map(Result::ok)
        .find_map(|entry| find_link(&entry.path()))
}

/// Whether `path` itself is a link (on Windows any reparse point), judged
/// without following it.
pub fn is_link_path(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| is_link(&meta))
}

/// Remove `path` if it is a link (the link only). Returns whether it was one.
pub fn unlink_if_link(path: &Path) -> Result<bool, String> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if is_link(&meta) => unlink(path, &meta)
            .map(|()| true)
            .map_err(|error| format!("unlink {}: {error}", path.display())),
        _ => Ok(false),
    }
}

/// Create `link` as a directory link to `target`: a junction on Windows
/// (`mklink /J`, no privilege needed), a symlink elsewhere. Parents are
/// created.
pub fn link_dir(target: &Path, link: &Path) -> Result<(), String> {
    if let Some(parent) = link.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    #[cfg(windows)]
    {
        // `mklink` reads a `/` inside a path as a switch.
        let native = |path: &Path| path.to_string_lossy().replace('/', "\\");
        let out = quiet_command("cmd")
            .args(["/D", "/C", "mklink", "/J"])
            .arg(native(link))
            .arg(native(target))
            .output()
            .map_err(|error| format!("spawn mklink: {error}"))?;
        if !out.status.success() {
            return Err(format!(
                "mklink /J {} {} failed: {}{}",
                link.display(),
                target.display(),
                String::from_utf8_lossy(&out.stdout).trim(),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
        Ok(())
    }
    #[cfg(not(windows))]
    std::os::unix::fs::symlink(target, link)
        .map_err(|error| format!("link {} -> {}: {error}", link.display(), target.display()))
}

/// Limits on one repo scan ([`discover_repos_within`]): a root such as
/// `%TEMP%` or a home folder can hold thousands of directories.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScanBudget {
    /// Directories looked at (checked for `.git`) before the scan stops.
    pub max_dirs: usize,
    /// Wall-clock time before the scan stops.
    pub max_time: std::time::Duration,
}

impl Default for ScanBudget {
    fn default() -> Self {
        Self {
            max_dirs: 5_000,
            max_time: std::time::Duration::from_secs(2),
        }
    }
}

/// What a bounded repo scan found.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RepoDiscovery {
    /// Repos found, as [`discover_repos`] returns them.
    pub repos: Vec<String>,
    /// Directories looked at.
    pub visited: usize,
    /// The scan hit its [`ScanBudget`] and stopped early: `repos` is
    /// what it found until then.
    pub cut_short: bool,
}

/// Git repos below `root`, which is not itself in one, as `/`-separated
/// paths relative to it, sorted. A directory holding a `.git` directory or
/// file is a checkout and is not descended into (submodules and nested
/// repos belong to it). Checkouts are deduplicated by their common Git
/// dir: a linked worktree (a `.git` file) of a repo already found is no
/// repo of its own, and of several linked worktrees of a repo outside
/// `root` only the first counts. A `.git` file naming a Git dir that is
/// gone is skipped. Links (reparse points), hidden directories,
/// `node_modules` and the daemon's own `sambl-worktrees`/`sambl-plans`
/// folders are skipped. Looks `depth` levels deep, within the default
/// [`ScanBudget`].
pub fn discover_repos(root: &Path, depth: usize) -> Vec<String> {
    discover_repos_within(root, depth, ScanBudget::default()).repos
}

/// [`discover_repos`], stopping once `budget` is spent.
pub fn discover_repos_within(root: &Path, depth: usize, budget: ScanBudget) -> RepoDiscovery {
    fn hidden(name: &str, meta: &std::fs::Metadata) -> bool {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_HIDDEN: u32 = 0x2;
            if meta.file_attributes() & FILE_ATTRIBUTE_HIDDEN != 0 {
                return true;
            }
        }
        #[cfg(not(windows))]
        let _ = meta;
        name.starts_with('.')
    }
    struct Scan {
        budget: ScanBudget,
        started: std::time::Instant,
        found: RepoDiscovery,
    }
    impl Scan {
        /// Count one more directory; false once the budget is spent.
        fn visit(&mut self) -> bool {
            if self.found.visited >= self.budget.max_dirs
                || self.started.elapsed() >= self.budget.max_time
            {
                self.found.cut_short = true;
                return false;
            }
            self.found.visited += 1;
            true
        }
    }
    fn scan(dir: &Path, rel: &str, depth: usize, state: &mut Scan) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            if state.found.cut_short {
                return;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_link(&meta)
                || !meta.is_dir()
                || hidden(&name, &meta)
                || name.eq_ignore_ascii_case("node_modules")
                || name.eq_ignore_ascii_case("sambl-worktrees")
                || name.eq_ignore_ascii_case("sambl-plans")
            {
                continue;
            }
            if !state.visit() {
                return;
            }
            let child = if rel.is_empty() {
                name.clone()
            } else {
                format!("{rel}/{name}")
            };
            if std::fs::symlink_metadata(path.join(".git")).is_ok() {
                state.found.repos.push(child);
            } else if depth > 1 {
                scan(&path, &child, depth - 1, state);
            }
        }
    }
    let mut state = Scan {
        budget,
        started: std::time::Instant::now(),
        found: RepoDiscovery::default(),
    };
    if depth > 0 {
        scan(root, "", depth, &mut state);
    }
    let mut found = state.found;
    found.repos = dedupe_by_common_dir(root, std::mem::take(&mut found.repos));
    found
}

/// The canonical common Git dir of the checkout at `dir`, and whether `dir`
/// is the repo's main checkout (its `.git` is a directory). `None` for a
/// `.git` file whose Git dir is gone (a removed linked worktree).
fn checkout_identity(dir: &Path) -> Option<(std::path::PathBuf, bool)> {
    let dot_git = dir.join(".git");
    let meta = std::fs::symlink_metadata(&dot_git).ok()?;
    if meta.is_dir() {
        return Some((dot_git.canonicalize().unwrap_or(dot_git), true));
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
    let target = dir.join(text.trim().strip_prefix("gitdir:")?.trim());
    if !target.is_dir() {
        return None;
    }
    let common = match std::fs::read_to_string(target.join("commondir")) {
        Ok(common) => target.join(common.trim()),
        Err(_) => target,
    };
    Some((common.canonicalize().ok()?, false))
}

/// `repos` (relative to `root`) with one checkout per repository, sorted:
/// main checkouts win over linked worktrees of the same repository.
fn dedupe_by_common_dir(root: &Path, repos: Vec<String>) -> Vec<String> {
    let mut found: Vec<(String, std::path::PathBuf, bool)> = repos
        .into_iter()
        .filter_map(|rel| {
            let identity = checkout_identity(&root.join(&rel));
            if identity.is_none() {
                tracing::debug!(repo = %rel, "skipped a checkout whose Git dir is gone");
            }
            identity.map(|(common, main)| (rel, common, main))
        })
        .collect();
    found.sort_by(|a, b| b.2.cmp(&a.2).then_with(|| a.0.cmp(&b.0)));
    let mut seen = std::collections::HashSet::new();
    let mut kept: Vec<String> = found
        .into_iter()
        .filter(|(_, common, _)| seen.insert(common.clone()))
        .map(|(rel, _, _)| rel)
        .collect();
    kept.sort();
    kept
}

/// Reset the branch checked out in a clean daemon-owned `worktree` to `rev`
/// (`git reset --hard`). Ignored files stay.
pub fn reset_hard(worktree: &Path, rev: &str) -> Result<(), String> {
    git(worktree, &["reset", "--hard", "-q", rev]).map(|_| ())
}

fn remove_entry_link_safe(path: &Path, root: bool) -> Result<(), String> {
    let fail =
        |action: &str, error: std::io::Error| format!("{action} {}: {error}", path.display());
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(fail("inspect", error)),
    };
    if is_link(&meta) {
        return unlink(path, &meta).map_err(|error| fail("unlink", error));
    }
    if !meta.is_dir() {
        return remove_file(path, &meta).map_err(|error| fail("delete", error));
    }
    if root {
        let unlinked = unlink_links_within(path)?;
        if unlinked > 0 {
            tracing::info!(path = %path.display(), unlinked, "links unlinked before removal");
        }
        remove_entry_link_safe(&path.join(".git"), false)?;
    }
    crate::background::progress();
    let entries = std::fs::read_dir(path).map_err(|error| fail("read", error))?;
    for entry in entries {
        let entry = entry.map_err(|error| fail("read", error))?;
        remove_entry_link_safe(&entry.path(), false)?;
    }
    std::fs::remove_dir(path).map_err(|error| fail("delete", error))
}

use sambl_natives::scratch::{is_link, remove_file, unlink};

/// Remove a worktree checkout with `git worktree remove`. Test-only: git's
/// delete recurses into ignored directories and follows junctions, so the
/// daemon removes checkouts with [`remove_tree_link_safe`] instead. Refused
/// for a checkout that holds a link.
#[cfg(test)]
pub fn remove(repo: &Path, path: &Path, force: bool) -> Result<(), String> {
    if let Some(link) = find_link(path) {
        return Err(format!(
            "refusing `git worktree remove` of {}: it holds the link {}",
            path.display(),
            link.display()
        ));
    }
    let p = path_to_str(path)?;
    let mut args = vec!["worktree", "remove", p.as_str()];
    if force {
        args.push("--force");
    }
    git(repo, &args).map(|_| ())
}

fn path_to_str(p: &Path) -> Result<String, String> {
    p.to_str()
        .map(str::to_string)
        .ok_or_else(|| "non-utf8 path".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A repo at `<temp folder>/repo`; its checkouts and outside folders
    /// ([`worktree_path`]) are its siblings in the same temp folder, so the
    /// guard removes them all.
    fn repo() -> (sambl_natives::scratch::TempGuard, std::path::PathBuf) {
        let temp = sambl_natives::scratch::TempGuard::unique("wtmod");
        let dir = temp.join("repo");
        std::fs::create_dir_all(&dir).unwrap();
        let git = |args: &[&str]| {
            let out = std::process::Command::new("git")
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

        (temp, dir)
    }

    fn worktree_path(repo: &Path, label: &str) -> std::path::PathBuf {
        repo.parent().unwrap().join(format!(
            "{}-{label}",
            repo.file_name().unwrap().to_string_lossy()
        ))
    }

    /// F3 (docs/verification/sessions): status checks never take index.lock.
    #[test]
    fn status_checks_skip_optional_locks() {
        assert_eq!(
            status_argv(&["--porcelain", "-z"]),
            ["--no-optional-locks", "status", "--porcelain", "-z"]
        );
        // A stale stat makes plain `git status` refresh and rewrite the
        // index, which needs index.lock; the daemon's checks must not.
        let (_temp, repo) = repo();
        let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_600_000_000);
        std::fs::File::options()
            .write(true)
            .open(repo.join("f.txt"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let index = std::fs::read(repo.join(".git/index")).unwrap();
        assert!(is_clean(&repo).unwrap());
        assert!(!has_tracked_changes(&repo).unwrap());
        assert!(dirty_paths(&repo).unwrap().0.is_empty());
        assert_eq!(std::fs::read(repo.join(".git/index")).unwrap(), index);
    }

    /// F2 (docs/verification/sessions): the UI polls branch tips to know
    /// when a session's landing preview is stale, so they come from ref
    /// files, loose or packed, through a linked worktree or the main one.
    #[test]
    fn branch_tip_from_files_matches_git() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "tip");
        create(&repo, &wt, "sambl/session-1").unwrap();
        std::fs::create_dir_all(wt.join("sub")).unwrap();
        std::fs::write(wt.join("sub/g.txt"), "y").unwrap();
        assert!(commit_all(&wt, "work").unwrap().is_some());
        let tip = rev_parse(&repo, "sambl/session-1").unwrap();
        assert_ne!(tip, rev_parse(&repo, "main").unwrap());
        for dir in [&wt, &wt.join("sub"), &repo] {
            assert_eq!(
                branch_tip_from_files(dir, "sambl/session-1").as_deref(),
                Some(tip.as_str()),
                "{}",
                dir.display()
            );
        }
        git(&repo, &["pack-refs", "--all"]).unwrap();
        assert!(!repo.join(".git/refs/heads/sambl/session-1").exists());
        assert_eq!(
            branch_tip_from_files(&wt, "sambl/session-1").as_deref(),
            Some(tip.as_str())
        );
        assert_eq!(branch_tip_from_files(&wt, "sambl/none"), None);
        let _ = remove(&repo, &wt, true);
    }

    /// The stall check reads each worker checkout's HEAD commit this way:
    /// a linked worktree's own HEAD, the main checkout's, and a detached one.
    #[test]
    fn head_tip_from_files_follows_each_checkouts_head() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "head");
        create(&repo, &wt, "sambl/stall-1").unwrap();
        let main = rev_parse(&repo, "main").unwrap();
        assert_eq!(head_tip_from_files(&repo).as_deref(), Some(main.as_str()));
        assert_eq!(head_tip_from_files(&wt).as_deref(), Some(main.as_str()));
        std::fs::write(wt.join("g.txt"), "y").unwrap();
        assert!(commit_all(&wt, "work").unwrap().is_some());
        let tip = rev_parse(&repo, "sambl/stall-1").unwrap();
        assert_eq!(head_tip_from_files(&wt).as_deref(), Some(tip.as_str()));
        assert_eq!(head_tip_from_files(&repo).as_deref(), Some(main.as_str()));
        git(&wt, &["checkout", "--detach", &main]).unwrap();
        assert_eq!(head_tip_from_files(&wt).as_deref(), Some(main.as_str()));
        let _ = remove(&repo, &wt, true);
    }

    /// Knowledge asks whether a base contains each unlanded origin commit
    /// on every brief: the batch answers like `merge-base --is-ancestor`,
    /// and what it remembers follows the base when it moves.
    #[test]
    fn contained_in_base_answers_like_is_ancestor_and_follows_the_base() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "ancestry");
        create(&repo, &wt, "sambl/plan-a").unwrap();
        assert_eq!(current_branch_from_files(&repo).as_deref(), Some("main"));
        assert_eq!(
            current_branch_from_files(&wt).as_deref(),
            Some("sambl/plan-a")
        );
        let main = rev_parse(&repo, "main").unwrap();
        std::fs::write(wt.join("a1.txt"), "1").unwrap();
        commit_all(&wt, "a1").unwrap();
        let a1 = rev_parse(&wt, "HEAD").unwrap();
        std::fs::write(wt.join("a2.txt"), "2").unwrap();
        commit_all(&wt, "a2").unwrap();
        let a2 = rev_parse(&wt, "HEAD").unwrap();
        let unknown = "0".repeat(40);
        let short = &a1[..12];
        let ask = |base: &str| contained_in_base(&repo, base, &[&main, &a1, &a2, &unknown, short]);

        let before = ask("main");
        for (commit, has) in [(&main, true), (&a1, false), (&a2, false), (&unknown, false)] {
            assert_eq!(before[commit.as_str()], has, "{commit}");
            assert_eq!(is_merged_into(&repo, commit, "main"), has, "{commit}");
        }
        assert!(!before[short]);
        // Asked again: the same, from memory.
        assert_eq!(ask("main"), before);

        git(
            &repo,
            &["merge", "-q", "--no-ff", "-m", "land", "sambl/plan-a"],
        )
        .unwrap();
        let after = ask("main");
        assert!(after[main.as_str()] && after[a1.as_str()] && after[a2.as_str()]);
        assert!(after[short]);
        assert!(!after[unknown.as_str()]);

        // A commit as the base, and a base that doesn't exist.
        assert!(base_has(&repo, &a2, &a1));
        assert!(!base_has(&repo, &a1, &a2));
        assert!(!base_has(&repo, "sambl/none", &main));
        let _ = remove(&repo, &wt, true);
    }

    #[test]
    fn lifecycle_create_list_merge_remove() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "lifecycle");
        create(&repo, &wt, "sambl-feat").unwrap();
        assert!(wt.join("f.txt").exists());
        let rows = list(&repo).unwrap();
        assert!(rows.iter().any(|r| r.branch == "sambl-feat"));
        // Second create on the same branch must fail loudly, not silently.
        assert!(create(&repo, &worktree_path(&repo, "second"), "sambl-feat").is_err());
        std::fs::write(wt.join("g.txt"), "y").unwrap();
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&wt)
            .args(["add", "."])
            .output()
            .unwrap();
        assert!(out.status.success());
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&wt)
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                "work",
            ])
            .output()
            .unwrap();
        assert!(out.status.success(), "commit in worktree");
        merge(&repo, &wt, "sambl-feat", "main").unwrap();
        assert!(repo.join("g.txt").exists());
        assert!(!wt.exists());
    }

    #[test]
    fn main_checkout_edits_to_files_the_branch_changes_block_the_merge() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "dirty");
        create(&repo, &wt, "sambl-dirty").unwrap();
        std::fs::write(wt.join("f.txt"), "worker\n").unwrap();
        std::fs::write(wt.join("new.txt"), "worker\n").unwrap();
        commit(&wt, "worker change");
        // A tracked edit and an untracked file, both on paths the branch writes.
        std::fs::write(repo.join("f.txt"), "main, uncommitted\n").unwrap();
        std::fs::write(repo.join("new.txt"), "main, untracked\n").unwrap();
        let error = merge(&repo, &wt, "sambl-dirty", "main").unwrap_err();
        assert!(error.starts_with(DIRTY_MAIN), "{error}");
        assert!(error.contains("uncommitted changes to files this branch also changes"));
        assert!(
            error.contains("f.txt") && error.contains("new.txt"),
            "{error}"
        );
        assert_eq!(
            std::fs::read_to_string(repo.join("f.txt")).unwrap(),
            "main, uncommitted\n"
        );
        assert!(!is_merged(&repo, "sambl-dirty"), "nothing was merged");
        assert!(wt.exists());
        remove(&repo, &wt, true).unwrap();
    }

    #[test]
    fn unrelated_main_checkout_edits_do_not_block_the_merge() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "unrelated");
        create(&repo, &wt, "sambl-unrelated").unwrap();
        std::fs::write(wt.join("g.txt"), "worker\n").unwrap();
        commit(&wt, "worker change");
        // Another worker is editing the main checkout, in other files.
        std::fs::write(repo.join("f.txt"), "main, uncommitted\n").unwrap();
        std::fs::create_dir_all(repo.join("src")).unwrap();
        std::fs::write(repo.join("src").join("wip.txt"), "untracked\n").unwrap();
        merge(&repo, &wt, "sambl-unrelated", "main").unwrap();
        assert!(merged_by_daemon(&repo, "sambl-unrelated"));
        assert!(repo.join("g.txt").exists());
        assert_eq!(
            std::fs::read_to_string(repo.join("f.txt")).unwrap(),
            "main, uncommitted\n",
            "the other worker's edit is untouched"
        );
        assert!(repo.join("src").join("wip.txt").exists());
        assert!(!wt.exists());
    }

    #[test]
    fn staged_main_checkout_changes_block_the_merge() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "staged");
        create(&repo, &wt, "sambl-staged").unwrap();
        std::fs::write(wt.join("g.txt"), "worker\n").unwrap();
        commit(&wt, "worker change");
        std::fs::write(repo.join("s.txt"), "staged\n").unwrap();
        git(&repo, &["add", "s.txt"]).unwrap();
        let error = merge(&repo, &wt, "sambl-staged", "main").unwrap_err();
        assert!(error.starts_with(DIRTY_MAIN), "{error}");
        assert!(error.contains("staged changes (s.txt)"), "{error}");
        assert!(!is_merged(&repo, "sambl-staged"));
        remove(&repo, &wt, true).unwrap();
    }

    #[test]
    fn aborted_conflicting_merge_keeps_unrelated_main_checkout_edits() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "conflict-dirty");
        create(&repo, &wt, "sambl-conflict-dirty").unwrap();
        std::fs::write(wt.join("f.txt"), "worker\n").unwrap();
        commit(&wt, "worker change");
        std::fs::write(repo.join("f.txt"), "main\n").unwrap();
        commit(&repo, "main change");
        std::fs::write(repo.join("u.txt"), "unrelated\n").unwrap();
        let error = merge(&repo, &wt, "sambl-conflict-dirty", "main").unwrap_err();
        assert!(error.contains("merge conflict"), "{error}");
        assert_eq!(
            std::fs::read_to_string(repo.join("u.txt")).unwrap(),
            "unrelated\n"
        );
        // Compared trimmed: the merge's checkout may apply core.autocrlf.
        assert_eq!(
            std::fs::read_to_string(repo.join("f.txt")).unwrap().trim(),
            "main"
        );
        assert!(wt.exists());
        remove(&repo, &wt, true).unwrap();
    }

    #[test]
    fn merge_conflict_preserves_branch_and_worktree() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "conflict");
        create(&repo, &wt, "sambl-conflict").unwrap();
        std::fs::write(wt.join("f.txt"), "worker\n").unwrap();
        commit(&wt, "worker change");
        std::fs::write(repo.join("f.txt"), "main\n").unwrap();
        commit(&repo, "main change");
        let error = merge(&repo, &wt, "sambl-conflict", "main").unwrap_err();
        assert!(error.contains("merge conflict"));
        assert!(
            git(&repo, &["status", "--porcelain"])
                .unwrap()
                .trim()
                .is_empty(),
            "failed merge is aborted instead of leaving main checkout conflicted"
        );
        assert!(!error.is_empty());
        assert!(wt.exists(), "conflicting worktree remains available");
        assert!(list(&repo)
            .unwrap()
            .iter()
            .any(|tree| tree.branch == "sambl-conflict"));
    }

    #[test]
    fn merge_succeeds_when_checkout_cleanup_must_be_deferred() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "held");
        create(&repo, &wt, "sambl-held").unwrap();
        std::fs::write(wt.join("h.txt"), "held\n").unwrap();
        commit(&wt, "worker change");
        // A locked worktree refuses removal, standing in for a live process
        // that still holds the checkout as its working directory.
        git(&repo, &["worktree", "lock", wt.to_str().unwrap()]).unwrap();
        assert!(
            !merge(&repo, &wt, "sambl-held", "main").unwrap(),
            "refused before it started: an intact checkout, no residue"
        );
        assert!(
            repo.join("h.txt").exists(),
            "merge landed despite cleanup failure"
        );
        assert!(wt.exists(), "cleanup is deferred, not forced");
        git(&repo, &["worktree", "unlock", wt.to_str().unwrap()]).unwrap();
        remove(&repo, &wt, false).unwrap();
    }

    #[test]
    fn dirty_worker_checkout_is_refused_before_merging() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "dirty-worker");
        create(&repo, &wt, "sambl-dirty-worker").unwrap();
        std::fs::write(wt.join("d.txt"), "committed\n").unwrap();
        commit(&wt, "worker change");
        std::fs::write(wt.join("uncommitted.txt"), "keep").unwrap();
        let error = merge(&repo, &wt, "sambl-dirty-worker", "main").unwrap_err();
        assert!(error.contains("worker checkout has uncommitted changes"));
        assert!(!repo.join("d.txt").exists(), "nothing was merged");
        assert!(wt.join("uncommitted.txt").exists());
        remove(&repo, &wt, true).unwrap();
    }

    #[test]
    fn only_the_daemons_own_merge_counts_as_landed() {
        let (_temp, repo) = repo();
        let wt = worktree_path(&repo, "landed");
        create(&repo, &wt, "sambl-landed").unwrap();
        assert!(
            !merged_by_daemon(&repo, "sambl-landed"),
            "a branch without commits is an ancestor of HEAD but never landed"
        );
        std::fs::write(
            wt.join("l.txt"),
            "l
",
        )
        .unwrap();
        commit(&wt, "worker change");
        assert!(!merged_by_daemon(&repo, "sambl-landed"));
        git(&repo, &["worktree", "lock", wt.to_str().unwrap()]).unwrap();
        merge(&repo, &wt, "sambl-landed", "main").unwrap();
        assert!(merged_by_daemon(&repo, "sambl-landed"));
        assert!(
            !merged_by_daemon(&repo, "sambl-land"),
            "branch names match exactly"
        );
        git(&repo, &["worktree", "unlock", wt.to_str().unwrap()]).unwrap();
        remove(&repo, &wt, false).unwrap();
    }

    #[test]
    fn cleanup_removes_merged_checkouts_and_residue_but_never_unmerged_work() {
        let (_temp, repo) = repo();
        // Registered, unmerged: untouched.
        let wt = worktree_path(&repo, "cleanup");
        create(&repo, &wt, "sambl-cleanup").unwrap();
        std::fs::write(
            wt.join("c.txt"),
            "c
",
        )
        .unwrap();
        commit(&wt, "worker change");
        assert!(!cleanup_merged(&repo, &wt, "sambl-cleanup"));
        assert!(wt.join("c.txt").exists());
        // Registered, merged but held: deferred, then removed once released.
        git(&repo, &["worktree", "lock", wt.to_str().unwrap()]).unwrap();
        merge(&repo, &wt, "sambl-cleanup", "main").unwrap();
        assert!(!cleanup_merged(&repo, &wt, "sambl-cleanup"));
        assert!(wt.exists());
        git(&repo, &["worktree", "unlock", wt.to_str().unwrap()]).unwrap();
        assert!(cleanup_merged(&repo, &wt, "sambl-cleanup"));
        assert!(!wt.exists());
        // Unregistered residue of a merged branch: deleted outright.
        std::fs::create_dir_all(wt.join("node_modules")).unwrap();
        std::fs::write(wt.join("node_modules").join("x.js"), "x").unwrap();
        assert!(cleanup_merged(&repo, &wt, "sambl-cleanup"));
        assert!(!wt.exists());
        assert!(
            cleanup_merged(&repo, &wt, "sambl-cleanup"),
            "nothing left is done"
        );
    }

    #[test]
    fn worktrees_fork_from_a_start_point_and_merge_into_a_named_target() {
        let (_temp, repo) = repo();
        let plan = worktree_path(&repo, "plan");
        let base = rev_parse(&repo, "main").unwrap();
        create_from(&repo, &plan, "sambl-plan", &base).unwrap();
        std::fs::write(plan.join("p.txt"), "plan\n").unwrap();
        commit(&plan, "plan work");
        let worker = worktree_path(&repo, "from-plan");
        create_from(&repo, &worker, "sambl-worker", "sambl-plan").unwrap();
        assert!(worker.join("p.txt").exists(), "forked from the plan tip");
        std::fs::write(worker.join("w.txt"), "worker\n").unwrap();
        commit(&worker, "worker work");
        // The user's checkout is dirty on the very file the worker changed.
        std::fs::write(repo.join("w.txt"), "user, untracked\n").unwrap();
        assert!(merge_branch_into(&plan, "main", &worker, "sambl-worker")
            .unwrap_err()
            .contains("instead of main"));
        merge_branch_into(&plan, "sambl-plan", &worker, "sambl-worker").unwrap();
        assert!(merged_by_daemon_into(&repo, "sambl-worker", "sambl-plan"));
        assert!(
            !merged_by_daemon(&repo, "sambl-worker"),
            "HEAD is untouched"
        );
        assert!(!is_merged(&repo, "sambl-worker"));
        assert_eq!(rev_parse(&repo, "main").unwrap(), base);
        assert_eq!(
            std::fs::read_to_string(repo.join("w.txt")).unwrap(),
            "user, untracked\n"
        );
        assert!(!cleanup_merged(&repo, &worker, "sambl-worker"));
        assert!(cleanup_merged_into(
            &repo,
            &worker,
            "sambl-worker",
            "sambl-plan"
        ));
        assert!(!worker.exists());
        // A plan worktree removed from disk is re-attached to its branch.
        remove(&repo, &plan, true).unwrap();
        attach(&repo, &plan, "sambl-plan").unwrap();
        assert!(plan.join("w.txt").exists());
        assert_eq!(current_branch(&plan).as_deref(), Some("sambl-plan"));
        assert!(is_clean(&plan).unwrap());
        remove(&repo, &plan, true).unwrap();
    }

    /// A directory outside every checkout, holding one file that no removal
    /// may touch.
    fn outside_dir(repo: &Path) -> std::path::PathBuf {
        let outside = worktree_path(repo, "outside");
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(
            outside.join("keep.txt"),
            "sibling repo
",
        )
        .unwrap();
        outside
    }

    fn assert_outside_untouched(outside: &Path) {
        let names: Vec<_> = std::fs::read_dir(outside)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["keep.txt"], "nothing added or removed outside");
        assert_eq!(
            std::fs::read_to_string(outside.join("keep.txt")).unwrap(),
            "sibling repo
"
        );
    }

    /// `link` → `target` as a directory link: a junction (`mklink /J`, which
    /// needs no privilege) on Windows, a symlink on unix.
    fn dir_link(target: &Path, link: &Path) {
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        #[cfg(windows)]
        {
            let out = Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(link)
                .arg(target)
                .output()
                .unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
        }
        #[cfg(unix)]
        std::os::unix::fs::symlink(target, link).unwrap();
        assert!(link.join("keep.txt").exists(), "the link resolves");
    }

    /// A checkout of `branch` that ignores `node_modules/` and `linked.txt`,
    /// so links there leave it clean.
    fn ignoring_checkout(repo: &Path, label: &str, branch: &str) -> std::path::PathBuf {
        let wt = worktree_path(repo, label);
        create(repo, &wt, branch).unwrap();
        std::fs::write(
            wt.join(".gitignore"),
            "node_modules/
linked.txt
",
        )
        .unwrap();
        commit(&wt, "ignore dependencies");
        wt
    }

    #[test]
    fn removing_a_worktree_unlinks_a_junction_and_leaves_its_target_untouched() {
        let (_temp, repo) = repo();
        let outside = outside_dir(&repo);
        let wt = ignoring_checkout(&repo, "junction", "sambl-junction");
        dir_link(&outside, &wt.join("node_modules").join("dep"));
        assert!(is_clean(&wt).unwrap());
        merge_branch(&repo, &wt, "sambl-junction").unwrap();
        assert!(cleanup_merged(&repo, &wt, "sambl-junction"));
        assert!(!wt.exists(), "the worktree is gone");
        assert!(!is_registered(&repo, &wt).unwrap());
        assert_outside_untouched(&outside);
    }

    #[test]
    fn git_worktree_remove_is_refused_while_the_checkout_holds_a_link() {
        let (_temp, repo) = repo();
        let outside = outside_dir(&repo);
        let wt = ignoring_checkout(&repo, "forced", "sambl-forced");
        let link = wt.join("node_modules").join("dep");
        dir_link(&outside, &link);
        let refused = remove(&repo, &wt, true).unwrap_err();
        assert!(refused.contains("holds the link"), "{refused}");
        assert_eq!(find_link(&wt).as_deref(), Some(link.as_path()));
        assert!(wt.exists(), "nothing was removed");
        remove_worker_checkout(&repo, &wt).unwrap();
        assert!(!wt.exists());
        assert_outside_untouched(&outside);
    }

    #[test]
    fn nested_links_are_unlinked_before_anything_is_deleted() {
        let (_temp, repo) = repo();
        let outside = outside_dir(&repo);
        let wt = ignoring_checkout(&repo, "nested", "sambl-nested");
        let modules = wt.join("node_modules");
        std::fs::create_dir_all(modules.join("pkg")).unwrap();
        std::fs::write(modules.join("pkg").join("index.js"), "x").unwrap();
        // A workspace package link deep inside, and one at the top.
        dir_link(
            &outside,
            &modules
                .join(".pnpm")
                .join("a")
                .join("node_modules")
                .join("b"),
        );
        dir_link(&outside, &modules.join("dep"));
        assert_eq!(unlink_links_within(&wt).unwrap(), 2);
        assert_eq!(find_link(&wt), None);
        assert!(
            modules.join("pkg").join("index.js").exists(),
            "real files stay"
        );
        assert_outside_untouched(&outside);
        remove_worker_checkout(&repo, &wt).unwrap();
        assert!(!wt.exists());
        assert_outside_untouched(&outside);
    }

    #[test]
    fn removing_unregistered_residue_unlinks_a_junction_and_leaves_its_target_untouched() {
        let (_temp, repo) = repo();
        let outside = outside_dir(&repo);
        git(&repo, &["branch", "sambl-residue"]).unwrap();
        let residue = worktree_path(&repo, "residue");
        std::fs::create_dir_all(residue.join("node_modules").join("pkg")).unwrap();
        std::fs::write(residue.join("node_modules").join("pkg").join("i.js"), "x").unwrap();
        dir_link(&outside, &residue.join("node_modules").join("dep"));
        assert!(!is_registered(&repo, &residue).unwrap());
        assert!(cleanup_merged(&repo, &residue, "sambl-residue"));
        assert!(!residue.exists(), "the residue is gone");
        assert_outside_untouched(&outside);
    }

    #[test]
    fn removing_a_plan_worktree_unlinks_a_junction_and_leaves_its_target_untouched() {
        let (_temp, repo) = repo();
        let outside = outside_dir(&repo);
        let plan = ignoring_checkout(&repo, "plan-junction", "sambl-plan-junction");
        dir_link(&outside, &plan.join("node_modules").join("dep"));
        // Uncommitted work keeps a plan worktree.
        std::fs::write(
            plan.join("wip.txt"),
            "wip
",
        )
        .unwrap();
        assert!(remove_plan_worktree(&repo, &plan).is_err());
        assert!(plan.join("wip.txt").exists() && plan.join("node_modules").exists());
        std::fs::remove_file(plan.join("wip.txt")).unwrap();
        remove_plan_worktree(&repo, &plan).unwrap();
        assert!(!plan.exists(), "the plan worktree is gone");
        assert!(!is_registered(&repo, &plan).unwrap());
        assert!(
            branch_exists(&repo, "sambl-plan-junction"),
            "the plan branch survives"
        );
        assert_outside_untouched(&outside);
    }

    #[test]
    fn removing_a_worktree_unlinks_a_file_symlink_and_leaves_its_target_untouched() {
        let (_temp, repo) = repo();
        let outside = outside_dir(&repo);
        let wt = ignoring_checkout(&repo, "file-link", "sambl-file-link");
        let link = wt.join("linked.txt");
        #[cfg(windows)]
        let created = std::os::windows::fs::symlink_file(outside.join("keep.txt"), &link);
        #[cfg(unix)]
        let created = std::os::unix::fs::symlink(outside.join("keep.txt"), &link);
        if let Err(error) = created {
            // Windows file symlinks need Developer Mode or elevation.
            eprintln!("skipped: cannot create a file symlink: {error}");
            let _ = remove(&repo, &wt, true);
            return;
        }
        merge_branch(&repo, &wt, "sambl-file-link").unwrap();
        assert!(cleanup_merged(&repo, &wt, "sambl-file-link"));
        assert!(!wt.exists(), "the worktree is gone");
        assert_outside_untouched(&outside);
    }

    #[test]
    fn removing_a_mirror_unlinks_links_to_user_checkouts_and_leaves_them_untouched() {
        let (_temp, repo) = repo();
        let outside = outside_dir(&repo);
        let mirror = worktree_path(&repo, "mirror");
        let app = mirror.join("apps").join("app");
        std::fs::create_dir_all(app.parent().unwrap()).unwrap();
        create(&repo, &app, "sambl-mirror").unwrap();
        std::fs::write(
            app.join(".gitignore"),
            "node_modules/
",
        )
        .unwrap();
        commit(&app, "ignore dependencies");
        // A sibling repo outside the plan is linked into the mirror, and the
        // checkout's `node_modules` links into it too (`file:../lib`).
        link_dir(&outside, &mirror.join("lib")).unwrap();
        assert!(is_link_path(&mirror.join("lib")));
        assert!(mirror.join("lib").join("keep.txt").exists());
        dir_link(&outside, &app.join("node_modules").join("lib"));
        assert!(is_clean(&app).unwrap());
        remove_mirror_link_safe(&mirror, &[(repo.clone(), app.clone())]).unwrap();
        assert!(!mirror.exists(), "the mirror is gone");
        assert!(!is_registered(&repo, &app).unwrap());
        assert_outside_untouched(&outside);
    }

    #[test]
    fn repos_are_discovered_two_levels_deep_skipping_links_hidden_and_dependencies() {
        let temp = sambl_natives::scratch::TempGuard::new("discover");
        let root = temp.join("root");
        for dir in [
            "acme-web/.git",
            "acme-web/packages/nested/.git",
            "group/acme-booking/.git",
            "group/deeper/too-deep/.git",
            ".hidden/.git",
            "node_modules/pkg/.git",
            "plain",
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        // A linked worktree of a repo outside the root counts as a repo...
        let outside = temp.join("outside");
        let private = outside.join(".git").join("worktrees").join("local-dev");
        std::fs::create_dir_all(&private).unwrap();
        std::fs::write(private.join("commondir"), "../..\n").unwrap();
        std::fs::create_dir_all(root.join("local-dev")).unwrap();
        std::fs::write(
            root.join("local-dev").join(".git"),
            format!("gitdir: {}\n", private.display()),
        )
        .unwrap();
        // ...once: a second worktree of it does not.
        let second = outside.join(".git").join("worktrees").join("local-dev-2");
        std::fs::create_dir_all(&second).unwrap();
        std::fs::write(second.join("commondir"), "../..\n").unwrap();
        std::fs::create_dir_all(root.join("local-dev-2")).unwrap();
        std::fs::write(
            root.join("local-dev-2").join(".git"),
            format!("gitdir: {}\n", second.display()),
        )
        .unwrap();
        // A linked worktree of a repo found here is no repo of its own, even
        // sorted before it; nor is one whose Git dir is gone.
        let acme_web_private = root
            .join("acme-web")
            .join(".git")
            .join("worktrees")
            .join("wt");
        std::fs::create_dir_all(&acme_web_private).unwrap();
        std::fs::write(acme_web_private.join("commondir"), "../..\n").unwrap();
        std::fs::create_dir_all(root.join("a-worktree")).unwrap();
        std::fs::write(
            root.join("a-worktree").join(".git"),
            "gitdir: ../acme-web/.git/worktrees/wt\n",
        )
        .unwrap();
        std::fs::create_dir_all(root.join("gone")).unwrap();
        std::fs::write(root.join("gone").join(".git"), "gitdir: elsewhere\n").unwrap();
        link_dir(&root.join("acme-web"), &root.join("linked")).unwrap();
        assert_eq!(
            discover_repos(&root, 2),
            ["acme-web", "group/acme-booking", "local-dev"]
        );
        assert_eq!(discover_repos(&root, 1), ["acme-web", "local-dev"]);
        remove_entry_link_safe(&root, true).unwrap();
        remove_entry_link_safe(&outside, true).unwrap();
    }

    #[test]
    fn a_root_that_is_a_link_loses_only_the_link() {
        let (_temp, repo) = repo();
        let outside = outside_dir(&repo);
        let link = worktree_path(&repo, "root-link");
        dir_link(&outside, &link);
        remove_tree_link_safe(&repo, &link).unwrap();
        assert!(
            std::fs::symlink_metadata(&link).is_err(),
            "the link is gone"
        );
        assert_outside_untouched(&outside);
    }

    #[test]
    fn locked_or_main_checkouts_are_never_removed() {
        let (_temp, repo) = repo();
        assert!(remove_plan_worktree(&repo, &repo)
            .unwrap_err()
            .contains("main working tree"));
        assert!(repo.join("f.txt").exists());
        let wt = worktree_path(&repo, "locked");
        create(&repo, &wt, "sambl-locked").unwrap();
        git(&repo, &["worktree", "lock", wt.to_str().unwrap()]).unwrap();
        assert!(remove_plan_worktree(&repo, &wt)
            .unwrap_err()
            .contains("locked"));
        assert!(wt.join("f.txt").exists());
        git(&repo, &["worktree", "unlock", wt.to_str().unwrap()]).unwrap();
        remove_plan_worktree(&repo, &wt).unwrap();
        assert!(!wt.exists());
    }

    fn commit(repo: &Path, message: &str) {
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["add", "."])
            .output()
            .unwrap();
        assert!(out.status.success());
        let out = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args([
                "-c",
                "user.email=t@t",
                "-c",
                "user.name=t",
                "-c",
                "commit.gpgsign=false",
                "commit",
                "-m",
                message,
            ])
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

/// `text` with the user and password of every URL in it cut.
pub(crate) fn without_userinfo(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| c == '/' || c == '\'' || c == '"' || c.is_whitespace())
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        out.push_str(authority.rsplit('@').next().unwrap_or(authority));
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}
