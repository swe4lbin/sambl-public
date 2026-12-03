//! Cloud workers, build stage 2 (docs/adr/009-cloud-workers.md, sections 1,
//! 4 and 8): what a cloud attempt sends to GitHub and the rules it passes
//! first. The preflight ([`cloud_preflight`]) is pure; the brief commit
//! ([`brief_commit`]) and the guarded push ([`guarded_push`]) run Git and
//! are called between looks at the daemon (`cloud::hold_cloud_stage`).
//!
//! Everything that leaves the machine is one commit: the plan tip plus
//! `.sambl-cloud/brief.md`, pushed as `sambl/cloud/<run>/<attempt>` with an
//! explicit refspec, never forced, never to another ref. In test mode the
//! push only ever goes to a local bare repo carrying [`FAKE_ORIGIN_MARKER`]
//! (standing in for GitHub); a real origin is refused.

use crate::knowledge::secret_findings;
use crate::worktrees::quiet_command;
use sambl_wire::{CloudPushApproval, PushTrigger};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Stdio;

/// Where the brief lies in the brief commit.
pub(crate) const BRIEF_PATH: &str = ".sambl-cloud/brief.md";

/// The only refs a cloud push may write.
pub(crate) const CLOUD_REF_PREFIX: &str = "refs/heads/sambl/cloud/";

/// In test mode, the file a bare repo standing in for GitHub holds, with
/// [`FAKE_ORIGIN_MARKER`] in it.
pub(crate) const FAKE_ORIGIN_FILE: &str = "sambl-fake-origin";
pub(crate) const FAKE_ORIGIN_MARKER: &str = "sambl-test-fake-origin-marker:1";

/// Git's empty tree: the status branch's commits all have it.
pub(crate) const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// Most bytes of files new to origin the secret scan reads.
const SCAN_BUDGET: usize = 64 << 20;
/// Larger files are skipped by the scan (built output, media).
const SCAN_FILE_MAX: usize = 1 << 20;

/// The branches of one cloud attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CloudBranches {
    /// `sambl/cloud/<run>/<attempt>`: Sambl pushes the brief commit here.
    pub base: String,
    /// `<base>-result`: the session pushes its work here.
    pub result: String,
    /// `<base>-status`: the session's orphan status branch.
    pub status: String,
}

pub(crate) fn branches(run_id: &str, attempt_id: &str) -> CloudBranches {
    let base = format!("sambl/cloud/{run_id}/{attempt_id}");
    CloudBranches {
        result: format!("{base}-result"),
        status: format!("{base}-status"),
        base,
    }
}

/// Why the preflight refused a push.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    /// The user has not approved pushing to this origin (the approval
    /// brief asks).
    NotApproved,
    /// Anything else, said for the step's wait: kinds and paths, never a
    /// value.
    Blocked(String),
}

/// What the preflight looks at for one push.
pub(crate) struct PreflightInput<'a> {
    /// `git remote get-url --push origin`, as Git resolves it.
    pub origin: &'a str,
    /// Test mode (`test_mode::active`): only a fake origin is allowed.
    pub test_mode: bool,
    /// The origin is a local bare repo holding [`FAKE_ORIGIN_MARKER`].
    pub fake_origin: bool,
    /// The workspace's push approval, if any.
    pub approval: Option<&'a CloudPushApproval>,
    /// Every path of the tree to push.
    pub paths: &'a [String],
    /// The workspace's own extra secret paths
    /// (`WorkspaceCloudWorkers::deny_paths`), refused like the built-in ones.
    pub deny_paths: &'a [String],
    /// `.npmrc` and `.pypirc` files of that tree, with their text.
    pub registry_files: &'a [(String, String)],
    /// Text files new to origin (`git rev-list --objects <tip> --not
    /// --remotes=origin`), with a path each.
    pub new_files: &'a [(String, String)],
    /// Whether `new_files` stopped short of every new file (over the scan
    /// budget).
    pub scan_cut: bool,
    /// The brief text.
    pub brief: &'a str,
    /// Workflows a push of the attempt's branches would run.
    pub triggers: &'a [PushTrigger],
}

/// The origin URL without credentials: `https://user:token@host/x` and
/// `https://token@host/x` become `https://host/x`; `git@host:x` and
/// `ssh://git@host/x` stay (a user name is no credential).
pub(crate) fn redact_origin(url: &str) -> String {
    let url = url.trim();
    let Some((scheme, rest)) = url.split_once("://") else {
        return url.to_string();
    };
    let end = rest.find('/').unwrap_or(rest.len());
    let (authority, path) = rest.split_at(end);
    let Some((userinfo, host)) = authority.rsplit_once('@') else {
        return url.to_string();
    };
    let ssh = scheme.eq_ignore_ascii_case("ssh");
    if ssh && !userinfo.contains(':') {
        return url.to_string();
    }
    format!("{scheme}://{host}{path}")
}

/// Whether the origin URL carries credentials (rule 4).
pub(crate) fn has_credentials(url: &str) -> bool {
    redact_origin(url) != url.trim()
}

/// Whether `url` names a local bare repo holding the fake origin marker.
pub(crate) fn is_fake_origin(url: &str) -> bool {
    let Some(dir) = local_path(url) else {
        return false;
    };
    std::fs::read_to_string(dir.join(FAKE_ORIGIN_FILE))
        .is_ok_and(|text| text.contains(FAKE_ORIGIN_MARKER))
}

/// The folder of a local remote URL (`C:\x`, `/x`, `file:///C:/x`).
fn local_path(url: &str) -> Option<PathBuf> {
    let url = url.trim();
    let path = match url.strip_prefix("file://") {
        // `file:///C:/x` names `C:/x`, `file:///srv/x` names `/srv/x`.
        Some(rest) if rest.as_bytes().get(2) == Some(&b':') => &rest[1..],
        Some(rest) => rest,
        None if crate::cloud::origin_host(url).is_none() => url,
        None => return None,
    };
    Some(PathBuf::from(path)).filter(|path| path.is_absolute())
}

/// A file name that must never reach GitHub (rule 1), with its kind.
pub(crate) fn denied_kind(path: &str) -> Option<&'static str> {
    let path = path.replace('\\', "/");
    if path
        .split('/')
        .any(|part| part.eq_ignore_ascii_case("check-hosts"))
    {
        return Some("check host keys");
    }
    let name = path
        .rsplit('/')
        .next()
        .unwrap_or(&path)
        .to_ascii_lowercase();
    let ends = |suffixes: &[&str]| suffixes.iter().any(|suffix| name.ends_with(suffix));
    let starts = |prefixes: &[&str]| prefixes.iter().any(|prefix| name.starts_with(prefix));
    if name == "secrets.env" || name.ends_with(".env") {
        return Some("environment file");
    }
    if let Some(rest) = name.strip_prefix(".env.") {
        if !matches!(rest, "example" | "sample" | "template") {
            return Some("environment file");
        }
    }
    if ends(&[".pem", ".key", ".p12", ".pfx"]) || starts(&["id_rsa", "id_ed25519", "id_ecdsa"]) {
        return Some("key file");
    }
    if name.contains("credentials") && name.ends_with(".json") {
        return Some("credentials file");
    }
    if name == "daemon-token" || name.ends_with("-token") {
        return Some("token file");
    }
    if name.ends_with(".kdbx") {
        return Some("password database");
    }
    None
}

/// Whether `pattern` (`*` within one path part, `**` across parts, `?` one
/// character) matches the whole of `text`, ignoring ASCII case.
fn glob_matches(pattern: &[u8], text: &[u8]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some((b'*', rest)) if rest.first() == Some(&b'*') => {
            let rest = &rest[1..];
            let rest = rest.strip_prefix(b"/").unwrap_or(rest);
            (0..=text.len()).any(|at| glob_matches(rest, &text[at..]))
        }
        Some((b'*', rest)) => (0..=text.len())
            .take_while(|&at| at == 0 || text[at - 1] != b'/')
            .any(|at| glob_matches(rest, &text[at..])),
        Some((b'?', rest)) => {
            text.first().is_some_and(|&ch| ch != b'/') && glob_matches(rest, &text[1..])
        }
        Some((&ch, rest)) => {
            text.first()
                .is_some_and(|&first| first.eq_ignore_ascii_case(&ch))
                && glob_matches(rest, &text[1..])
        }
    }
}

/// The workspace deny path (`WorkspaceCloudWorkers::deny_paths`) that
/// `path` falls under, like a `.gitignore` line: one without a `/` but at
/// its end matches a file or folder name at any depth (`*.secret`,
/// `vault`), one with a `/` matches from the repo root
/// (`config/prod.yml`, `private/**`), and a trailing `/` matches a folder
/// and everything in it (`private/`).
pub(crate) fn workspace_denied<'p>(path: &str, patterns: &'p [String]) -> Option<&'p str> {
    let path = path.replace('\\', "/");
    let path = path.trim_start_matches('/');
    patterns.iter().map(String::as_str).find(|raw| {
        let pattern = raw.trim().replace('\\', "/");
        let folder = pattern.ends_with('/');
        let pattern = pattern.trim_end_matches('/').trim_start_matches("./");
        if pattern.is_empty() {
            return false;
        }
        let anchored = pattern.contains('/');
        let pattern = pattern.trim_start_matches('/').as_bytes();
        // Every prefix of the path that ends at a part boundary: a folder
        // pattern (or any pattern naming a folder) covers what is under it.
        let parts: Vec<&str> = path.split('/').collect();
        (1..=parts.len()).any(|end| {
            let whole = end == parts.len();
            if folder && whole {
                return false;
            }
            if anchored {
                glob_matches(pattern, parts[..end].join("/").as_bytes())
            } else {
                glob_matches(pattern, parts[end - 1].as_bytes())
            }
        })
    })
}

/// Whether a `.npmrc` or `.pypirc` holds a registry login.
fn holds_registry_login(text: &str) -> bool {
    text.lines().any(|line| {
        let line = line.trim();
        if line.starts_with('#') || line.starts_with(';') {
            return false;
        }
        let lower = line.to_ascii_lowercase();
        lower.contains("_authtoken") || lower.contains("_auth") || lower.starts_with("password")
    })
}

/// Paths, at most three, then how many more.
fn some_paths(paths: &[String]) -> String {
    let shown = paths.iter().take(3).cloned().collect::<Vec<_>>().join(", ");
    match paths.len() {
        0..=3 => shown,
        n => format!("{shown} and {} more", n - 3),
    }
}

/// The first rules of [`cloud_preflight`], which need no look at the tree:
/// the origin (rule 4: github.com without credentials; in test mode only a
/// fake origin) and the user's approval to push to it.
pub(crate) fn origin_rules(
    url: &str,
    test_mode: bool,
    fake_origin: bool,
    approval: Option<&CloudPushApproval>,
) -> Result<(), Refusal> {
    let blocked = |why: String| Err(Refusal::Blocked(why));
    let origin = redact_origin(url);
    if has_credentials(url) {
        return blocked(format!(
            "the origin URL {origin} carries credentials; set it without them (Git's credential manager keeps the login)"
        ));
    }
    if test_mode && !fake_origin {
        return blocked(format!(
            "test mode pushes only to a fake origin (a local bare repo marked {FAKE_ORIGIN_FILE}), not {origin}"
        ));
    }
    if !test_mode && !crate::cloud::is_github(url) {
        return blocked(format!("the origin {origin} is not on github.com"));
    }
    if approval.is_none_or(|approval| approval.origin != origin) {
        return Err(Refusal::NotApproved);
    }
    Ok(())
}

/// The rules a push passes (ADR-009 section 4), in order: the origin, the
/// user's approval, secret files and registry logins in the tree,
/// credential-looking text in files new to origin and in the brief, and
/// workflows that may deploy. The first broken rule is the refusal.
pub(crate) fn cloud_preflight(input: &PreflightInput) -> Result<(), Refusal> {
    let blocked = |why: String| Err(Refusal::Blocked(why));
    origin_rules(
        input.origin,
        input.test_mode,
        input.fake_origin,
        input.approval,
    )?;
    let mut denied: Vec<String> = Vec::new();
    let mut kinds: Vec<&str> = Vec::new();
    for path in input.paths {
        if let Some(kind) = denied_kind(path) {
            denied.push(path.clone());
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
    }
    if !denied.is_empty() {
        return blocked(format!(
            "the preflight found secret files that would reach GitHub: {} ({}); untrack them",
            some_paths(&denied),
            kinds.join(", ")
        ));
    }
    let mut patterns: Vec<&str> = Vec::new();
    for path in input.paths {
        if let Some(pattern) = workspace_denied(path, input.deny_paths) {
            denied.push(path.clone());
            if !patterns.contains(&pattern) {
                patterns.push(pattern);
            }
        }
    }
    if !denied.is_empty() {
        return blocked(format!(
            "the preflight found files under the workspace's cloud deny paths that would reach GitHub: {} (deny paths {}); untrack them or change the deny paths",
            some_paths(&denied),
            patterns.join(", ")
        ));
    }
    let logins: Vec<String> = input
        .registry_files
        .iter()
        .filter(|(_, text)| holds_registry_login(text))
        .map(|(path, _)| path.clone())
        .collect();
    if !logins.is_empty() {
        return blocked(format!(
            "the preflight found a registry login (_authToken, _auth or password) in {}",
            some_paths(&logins)
        ));
    }
    let mut found: Vec<String> = Vec::new();
    let mut labels: Vec<&str> = Vec::new();
    for (path, text) in input.new_files {
        let hits = secret_findings(text);
        if !hits.is_empty() && !found.contains(path) {
            found.push(path.clone());
        }
        for label in hits {
            if !labels.contains(&label) {
                labels.push(label);
            }
        }
    }
    if !found.is_empty() {
        return blocked(format!(
            "the preflight found what looks like a secret ({}) in files new to origin: {}",
            labels.join(", "),
            some_paths(&found)
        ));
    }
    if input.scan_cut {
        return blocked(format!(
            "more than {} MiB of files are new to origin, too much to scan for secrets; fetch origin first",
            SCAN_BUDGET >> 20
        ));
    }
    let hits = secret_findings(input.brief);
    if !hits.is_empty() {
        return blocked(format!(
            "the cloud brief looks like it holds a secret ({}); take it out of the step spec or plan notes",
            hits.join(", ")
        ));
    }
    if let Some(trigger) = input.triggers.iter().find(|t| crate::deploy::may_deploy(t)) {
        let what = match trigger.class {
            sambl_wire::TriggerClass::Deploy => "may deploy",
            _ => "cannot be classified (it may deploy)",
        };
        return blocked(format!(
            "workflow {} ({}) runs on a push of sambl/cloud/* branches and {what}: {}",
            trigger.name, trigger.file, trigger.evidence
        ));
    }
    Ok(())
}

/// What the approval brief says about CI: the workflows a push runs.
pub(crate) fn ci_line(triggers: &[PushTrigger]) -> String {
    if triggers.is_empty() {
        return "no GitHub Actions workflow runs on a push of these branches (read at the plan tip)"
            .into();
    }
    let runs: Vec<String> = triggers
        .iter()
        .map(|t| format!("{} ({})", t.name, t.file))
        .collect();
    format!("a push of these branches runs: {}", runs.join(", "))
}

/// `git push origin <sha>:<dest>` as a refspec, when `dest` is a branch
/// under `refs/heads/sambl/cloud/` and `sha` a full commit id. Never a
/// force (`+`), a pattern, a deletion or another ref.
pub(crate) fn push_refspec(sha: &str, dest: &str) -> Result<String, String> {
    let full = matches!(sha.len(), 40 | 64) && sha.bytes().all(|b| b.is_ascii_hexdigit());
    if !full {
        return Err(format!("not a full commit id: {sha:?}"));
    }
    let Some(name) = dest.strip_prefix(CLOUD_REF_PREFIX) else {
        return Err(format!(
            "refusing to push to {dest}: cloud workers push only {CLOUD_REF_PREFIX}*"
        ));
    };
    let bad = name.is_empty()
        || name.contains("..")
        || name.contains("//")
        || name.ends_with('/')
        || name.ends_with(".lock")
        || name.contains("@{")
        || name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\+".contains(c));
    if bad {
        return Err(format!(
            "refusing to push to {dest}: not a plain branch name"
        ));
    }
    Ok(format!("{sha}:{dest}"))
}

// -- Git ------------------------------------------------------------------------

/// `git <args>` in `dir`; with `index`, against that index file; with
/// `stdin`, fed it. Its stdout as bytes.
fn git_bytes(
    dir: &Path,
    index: Option<&Path>,
    stdin: Option<&[u8]>,
    args: &[&str],
) -> Result<Vec<u8>, String> {
    let mut command = quiet_command("git");
    command.arg("-C").arg(dir).args(args);
    if let Some(index) = index {
        command.env("GIT_INDEX_FILE", index);
    }
    if args.first() == Some(&"commit-tree") {
        for (key, value) in [
            ("GIT_AUTHOR_NAME", "sambl"),
            ("GIT_AUTHOR_EMAIL", "sambl@localhost"),
            ("GIT_COMMITTER_NAME", "sambl"),
            ("GIT_COMMITTER_EMAIL", "sambl@localhost"),
        ] {
            command.env(key, value);
        }
    }
    command
        .stdin(if stdin.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let name = args.first().copied().unwrap_or_default();
    let mut child = command
        .spawn()
        .map_err(|error| format!("spawn git: {error}"))?;
    if let (Some(bytes), Some(mut pipe)) = (stdin, child.stdin.take()) {
        let bytes = bytes.to_vec();
        std::thread::spawn(move || {
            let _ = pipe.write_all(&bytes);
        });
    }
    let out = child
        .wait_with_output()
        .map_err(|error| format!("git {name}: {error}"))?;
    if !out.status.success() {
        return Err(format!(
            "git {name} failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(out.stdout)
}

fn git(
    dir: &Path,
    index: Option<&Path>,
    stdin: Option<&[u8]>,
    args: &[&str],
) -> Result<String, String> {
    git_bytes(dir, index, stdin, args).map(|out| String::from_utf8_lossy(&out).into_owned())
}

/// The commit `rev` names.
pub(crate) fn commit_of(dir: &Path, rev: &str) -> Result<String, String> {
    Ok(git(
        dir,
        None,
        None,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            &format!("{rev}^{{commit}}"),
        ],
    )
    .map_err(|_| format!("{rev} is not a commit in {}", dir.display()))?
    .trim()
    .to_string())
}

/// `git remote get-url --push origin`: the URL a push goes to, with
/// `insteadOf`/`pushInsteadOf` applied.
pub(crate) fn push_url(dir: &Path) -> Option<String> {
    git(dir, None, None, &["remote", "get-url", "--push", "origin"])
        .ok()
        .map(|url| url.trim().to_string())
        .filter(|url| !url.is_empty())
}

/// The ref keeping a brief commit until its attempt is done with it.
pub(crate) fn brief_ref(attempt_id: &str) -> String {
    format!("refs/sambl/cloud-brief/{attempt_id}")
}

/// The brief commit: `tip`'s tree plus [`BRIEF_PATH`] holding `brief`, its
/// parent `tip`. Built in a temporary index in the Git dir (like the check
/// host's `snapshot_commit`): the work tree, the real index, HEAD and every
/// branch stay as they are. Kept by [`brief_ref`].
pub(crate) fn brief_commit(
    dir: &Path,
    tip: &str,
    attempt_id: &str,
    brief: &str,
) -> Result<String, String> {
    let index = git(
        dir,
        None,
        None,
        &[
            "rev-parse",
            "--path-format=absolute",
            "--git-path",
            &format!("sambl-cloud-{attempt_id}.index"),
        ],
    )
    .map(|path| PathBuf::from(path.trim()))?;
    let _ = std::fs::remove_file(&index);
    let result = (|| {
        git(dir, Some(&index), None, &["read-tree", tip])?;
        let blob = git(
            dir,
            None,
            Some(brief.as_bytes()),
            &["hash-object", "-w", "--stdin"],
        )?;
        git(
            dir,
            Some(&index),
            None,
            &[
                "update-index",
                "--add",
                "--cacheinfo",
                &format!("100644,{},{BRIEF_PATH}", blob.trim()),
            ],
        )?;
        let tree = git(dir, Some(&index), None, &["write-tree"])?;
        let message = format!("Sambl cloud brief for {attempt_id}\n\nOnly {BRIEF_PATH} changes.");
        let commit = git(
            dir,
            None,
            None,
            &["commit-tree", tree.trim(), "-p", tip, "-m", &message],
        )?;
        let commit = commit.trim().to_string();
        git(
            dir,
            None,
            None,
            &["update-ref", &brief_ref(attempt_id), &commit],
        )?;
        Ok(commit)
    })();
    let _ = std::fs::remove_file(&index);
    result
}

/// What the preflight reads from the tree at `tip`.
#[derive(Default)]
pub(crate) struct TreeLook {
    pub paths: Vec<String>,
    pub registry_files: Vec<(String, String)>,
    pub new_files: Vec<(String, String)>,
    pub scan_cut: bool,
}

/// Read `tip`'s paths, its `.npmrc`/`.pypirc` files and the text of every
/// blob origin lacks (`--not --remotes=origin`: history already published
/// is not scanned again).
pub(crate) fn look_at_tree(dir: &Path, tip: &str) -> Result<TreeLook, String> {
    let mut look = TreeLook {
        paths: git(
            dir,
            None,
            None,
            &["ls-tree", "-r", "-z", "--name-only", tip],
        )?
        .split('\0')
        .filter(|path| !path.is_empty())
        .map(str::to_string)
        .collect(),
        ..TreeLook::default()
    };
    for path in &look.paths {
        let name = path.rsplit('/').next().unwrap_or(path);
        if name == ".npmrc" || name == ".pypirc" {
            let text = git(dir, None, None, &["show", &format!("{tip}:{path}")])?;
            look.registry_files.push((path.clone(), text));
        }
    }
    // Blobs new to origin, with the first path each was seen at.
    let objects = git(
        dir,
        None,
        None,
        &["rev-list", "--objects", tip, "--not", "--remotes=origin"],
    )?;
    let named: Vec<(&str, &str)> = objects
        .lines()
        .filter_map(|line| line.split_once(' '))
        .filter(|(_, path)| !path.is_empty())
        .collect();
    if named.is_empty() {
        return Ok(look);
    }
    let query: String = named.iter().map(|(sha, _)| format!("{sha}\n")).collect();
    let types = git(
        dir,
        None,
        Some(query.as_bytes()),
        &["cat-file", "--batch-check=%(objecttype) %(objectsize)"],
    )?;
    let mut budget = SCAN_BUDGET;
    let mut blobs: Vec<(&str, &str)> = Vec::new();
    for ((sha, path), kind) in named.iter().zip(types.lines()) {
        let mut parts = kind.split(' ');
        if parts.next() != Some("blob") {
            continue;
        }
        let size: usize = parts.next().and_then(|n| n.parse().ok()).unwrap_or(0);
        if size > SCAN_FILE_MAX {
            continue;
        }
        if size > budget {
            look.scan_cut = true;
            break;
        }
        budget -= size;
        blobs.push((sha, path));
    }
    if blobs.is_empty() {
        return Ok(look);
    }
    // One `cat-file --batch`: `<sha> blob <size>\n<bytes>\n` per blob.
    let query: String = blobs.iter().map(|(sha, _)| format!("{sha}\n")).collect();
    let out = git_bytes(dir, None, Some(query.as_bytes()), &["cat-file", "--batch"])?;
    let mut at = 0;
    for (_, path) in blobs {
        let Some(end) = out[at..].iter().position(|b| *b == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&out[at..at + end]).into_owned();
        at += end + 1;
        let size: usize = header
            .rsplit(' ')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        let bytes = &out[at..(at + size).min(out.len())];
        at = (at + size + 1).min(out.len());
        if bytes.contains(&0) {
            continue;
        }
        look.new_files.push((
            path.to_string(),
            String::from_utf8_lossy(bytes).into_owned(),
        ));
    }
    Ok(look)
}

/// Push `sha` to `dest` on origin: only under [`CLOUD_REF_PREFIX`], no
/// force, only to a GitHub origin without credentials, and in test mode
/// only to a fake origin. Network: call it between looks.
pub(crate) fn guarded_push(
    dir: &Path,
    sha: &str,
    dest: &str,
    test_mode: bool,
) -> Result<(), String> {
    let refspec = push_refspec(sha, dest)?;
    let url = push_url(dir).ok_or("the repo has no origin remote")?;
    let origin = redact_origin(&url);
    if has_credentials(&url) {
        return Err(format!(
            "refusing to push: the origin URL {origin} carries credentials"
        ));
    }
    if test_mode && !is_fake_origin(&url) {
        return Err(format!(
            "refusing to push to {origin} in test mode: only a fake origin (a local bare repo marked {FAKE_ORIGIN_FILE}) is allowed"
        ));
    }
    if !test_mode && !crate::cloud::is_github(&url) {
        return Err(format!(
            "refusing to push: the origin {origin} is not on github.com"
        ));
    }
    tracing::info!(repo = %dir.display(), %origin, %refspec, "cloud push");
    crate::release::git_timed(
        dir,
        &["push", "--porcelain", "origin", &refspec],
        crate::release::NETWORK_TIMEOUT,
    )
    .map(|_| ())
    .map_err(|error| format!("git push to {origin} failed: {}", redact_text(&error, &url)))
}

/// `text` with `url`'s credentials replaced by its redacted form.
fn redact_text(text: &str, url: &str) -> String {
    text.replace(url.trim(), &redact_origin(url))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_wire::TriggerClass;

    fn approved(origin: &str) -> CloudPushApproval {
        CloudPushApproval {
            origin: origin.into(),
            approved_at: "1".into(),
        }
    }

    const GITHUB: &str = "https://github.com/o/r.git";

    struct Case {
        origin: &'static str,
        test_mode: bool,
        fake_origin: bool,
        approval: Option<CloudPushApproval>,
        paths: Vec<String>,
        deny_paths: Vec<String>,
        registry_files: Vec<(String, String)>,
        new_files: Vec<(String, String)>,
        scan_cut: bool,
        brief: String,
        triggers: Vec<PushTrigger>,
    }

    impl Case {
        fn ok() -> Case {
            Case {
                origin: GITHUB,
                test_mode: false,
                fake_origin: false,
                approval: Some(approved(GITHUB)),
                paths: vec![
                    "README.md".into(),
                    "src/main.rs".into(),
                    ".env.example".into(),
                ],
                deny_paths: Vec::new(),
                registry_files: Vec::new(),
                new_files: vec![("src/main.rs".into(), "fn main() {}\n".into())],
                scan_cut: false,
                brief: "do the thing".into(),
                triggers: Vec::new(),
            }
        }

        fn run(&self) -> Result<(), Refusal> {
            cloud_preflight(&PreflightInput {
                origin: self.origin,
                test_mode: self.test_mode,
                fake_origin: self.fake_origin,
                approval: self.approval.as_ref(),
                paths: &self.paths,
                deny_paths: &self.deny_paths,
                registry_files: &self.registry_files,
                new_files: &self.new_files,
                scan_cut: self.scan_cut,
                brief: &self.brief,
                triggers: &self.triggers,
            })
        }

        fn why(&self) -> String {
            match self.run() {
                Err(Refusal::Blocked(why)) => why,
                other => panic!("expected a refusal, got {other:?}"),
            }
        }
    }

    fn trigger(class: TriggerClass) -> PushTrigger {
        PushTrigger {
            file: ".github/workflows/deploy.yml".into(),
            name: "deploy".into(),
            class,
            evidence: ".github/workflows/deploy.yml:9: run: firebase deploy".into(),
        }
    }

    #[test]
    fn a_clean_approved_push_passes() {
        assert_eq!(Case::ok().run(), Ok(()));
        let ci = Case {
            triggers: vec![PushTrigger {
                class: TriggerClass::Ci,
                ..trigger(TriggerClass::Ci)
            }],
            ..Case::ok()
        };
        assert_eq!(ci.run(), Ok(()));
    }

    #[test]
    fn origins_with_credentials_or_off_github_are_refused() {
        let token = Case {
            origin: "https://user:s3cretvalue@github.com/o/r.git",
            ..Case::ok()
        };
        let why = token.why();
        assert!(why.contains("carries credentials"), "{why}");
        assert!(why.contains("https://github.com/o/r.git"), "{why}");
        assert!(!why.contains("s3cret"), "{why}");
        let bare_token = Case {
            origin: "https://ghp_abcdefabcdefabcdefabcdef@github.com/o/r.git",
            ..Case::ok()
        };
        assert!(!bare_token.why().contains("ghp_"));
        let gitlab = Case {
            origin: "https://gitlab.com/o/r.git",
            ..Case::ok()
        };
        assert_eq!(
            gitlab.why(),
            "the origin https://gitlab.com/o/r.git is not on github.com"
        );
    }

    #[test]
    fn test_mode_allows_only_a_fake_origin() {
        let github = Case {
            test_mode: true,
            ..Case::ok()
        };
        let why = github.why();
        assert!(
            why.starts_with("test mode pushes only to a fake origin"),
            "{why}"
        );
        let fake = Case {
            origin: "C:\\t\\origin.git",
            test_mode: true,
            fake_origin: true,
            approval: Some(approved("C:\\t\\origin.git")),
            ..Case::ok()
        };
        assert_eq!(fake.run(), Ok(()));
        // Outside test mode a fake origin is just a local path.
        let local = Case {
            test_mode: false,
            ..fake
        };
        assert!(local.why().ends_with("is not on github.com"));
    }

    #[test]
    fn a_push_without_approval_for_this_origin_is_refused() {
        let none = Case {
            approval: None,
            ..Case::ok()
        };
        assert_eq!(none.run(), Err(Refusal::NotApproved));
        let other = Case {
            approval: Some(approved("https://github.com/o/other.git")),
            ..Case::ok()
        };
        assert_eq!(other.run(), Err(Refusal::NotApproved));
        // Approved without credentials, the same origin read with them is
        // refused for those, not for the approval.
        let creds = Case {
            origin: "https://x:longpassword@github.com/o/r.git",
            ..Case::ok()
        };
        assert!(creds.why().contains("carries credentials"));
    }

    #[test]
    fn secret_files_in_the_tree_are_refused_by_path_and_kind() {
        for (path, kind) in [
            ("secrets.env", "environment file"),
            ("acme-web/.env", "environment file"),
            ("config/prod.env", "environment file"),
            (".env.local", "environment file"),
            ("certs/server.pem", "key file"),
            ("keys/signing.key", "key file"),
            ("a/b.p12", "key file"),
            ("a/b.PFX", "key file"),
            ("home/.ssh/id_rsa", "key file"),
            ("id_ed25519.pub", "key file"),
            ("id_ecdsa", "key file"),
            ("gcp-credentials.json", "credentials file"),
            ("daemon-token", "token file"),
            ("deploy-token", "token file"),
            ("data/check-hosts/aws/key", "check host keys"),
            ("vault.kdbx", "password database"),
        ] {
            assert_eq!(denied_kind(path), Some(kind), "{path}");
            let case = Case {
                paths: vec!["README.md".into(), path.into()],
                ..Case::ok()
            };
            let why = case.why();
            assert!(why.contains(path) && why.contains(kind), "{why}");
            assert!(why.starts_with("the preflight found secret files"), "{why}");
        }
        for path in [
            ".env.example",
            ".env.sample",
            ".env.template",
            "src/env.rs",
            "docs/keys.md",
            "token.rs",
            "credentials.md",
            "environment.ts",
        ] {
            assert_eq!(denied_kind(path), None, "{path}");
        }
        let many = Case {
            paths: ["a.pem", "b.pem", "c.pem", "d.pem", "e.pem"]
                .map(String::from)
                .to_vec(),
            ..Case::ok()
        };
        assert!(many.why().contains("a.pem, b.pem, c.pem and 2 more"));
    }

    #[test]
    fn the_workspaces_own_deny_paths_are_refused_like_secret_files() {
        let deny: Vec<String> = [
            "*.secret",
            "config/prod.yml",
            "private/",
            "vault",
            "ops/**/keys.txt",
        ]
        .map(String::from)
        .to_vec();
        for (path, pattern) in [
            ("db.secret", "*.secret"),
            ("deep/in/API.SECRET", "*.secret"),
            ("config/prod.yml", "config/prod.yml"),
            ("private/notes.md", "private/"),
            ("a/private/b/c.txt", "private/"),
            ("vault", "vault"),
            ("src/vault/x.rs", "vault"),
            ("ops/keys.txt", "ops/**/keys.txt"),
            ("ops/eu/west/keys.txt", "ops/**/keys.txt"),
        ] {
            assert_eq!(workspace_denied(path, &deny), Some(pattern), "{path}");
            let case = Case {
                paths: vec!["README.md".into(), path.into()],
                deny_paths: deny.clone(),
                ..Case::ok()
            };
            let why = case.why();
            assert!(
                why.contains(path) && why.contains(pattern) && why.contains("deny paths"),
                "{why}"
            );
        }
        for path in [
            "secret.rs",
            "x.secret.md",
            "src/config/prod.yml",
            "private",
            "privately/x",
            "vaults/x",
            "ops/keys.txt.bak",
        ] {
            assert_eq!(workspace_denied(path, &deny), None, "{path}");
        }
        // Without deny paths the same tree passes; blank lines match nothing.
        let case = Case {
            paths: vec!["db.secret".into()],
            deny_paths: vec!["".into(), "  ".into(), "/".into()],
            ..Case::ok()
        };
        assert_eq!(case.run(), Ok(()));
    }

    #[test]
    fn registry_logins_are_refused() {
        for text in [
            "//registry.npmjs.org/:_authToken=${NPM_TOKEN}\n",
            "_auth = abc\n",
            "[pypi]\nusername = me\npassword = hunter22\n",
        ] {
            let case = Case {
                paths: vec![".npmrc".into()],
                registry_files: vec![("web/.npmrc".into(), text.into())],
                ..Case::ok()
            };
            let why = case.why();
            assert!(
                why.contains("registry login") && why.contains("web/.npmrc"),
                "{why}"
            );
            assert!(!why.contains("hunter22"), "{why}");
        }
        let plain = Case {
            registry_files: vec![(
                ".npmrc".into(),
                "registry=https://registry.npmjs.org/\n# _authToken goes in the user config\n"
                    .into(),
            )],
            ..Case::ok()
        };
        assert_eq!(plain.run(), Ok(()));
    }

    #[test]
    fn planted_secrets_in_new_files_are_refused_without_their_value() {
        let value = "ghp_0123456789abcdefghij0123456789ABCD";
        let case = Case {
            new_files: vec![
                ("src/main.rs".into(), "fn main() {}".into()),
                ("src/config.ts".into(), format!("const key = '{value}';\n")),
            ],
            ..Case::ok()
        };
        let why = case.why();
        assert!(
            why.contains("API token") && why.contains("src/config.ts"),
            "{why}"
        );
        assert!(!why.contains(value), "{why}");
        let key = Case {
            new_files: vec![(
                "deploy/key.txt".into(),
                "-----BEGIN OPENSSH PRIVATE KEY-----\nabc\n-----END OPENSSH PRIVATE KEY-----\n"
                    .into(),
            )],
            ..Case::ok()
        };
        assert!(key.why().contains("private key"));
        let cut = Case {
            scan_cut: true,
            ..Case::ok()
        };
        assert!(cut.why().contains("too much to scan"));
    }

    #[test]
    fn a_secret_in_the_brief_is_refused() {
        let case = Case {
            brief: "Use password=Sup3rS3cretPass to log in".into(),
            ..Case::ok()
        };
        let why = case.why();
        assert!(
            why.starts_with("the cloud brief looks like it holds a secret (password)"),
            "{why}"
        );
        assert!(!why.contains("Sup3r"), "{why}");
    }

    #[test]
    fn deploying_or_unclassified_workflows_are_refused() {
        let deploy = Case {
            triggers: vec![trigger(TriggerClass::Deploy)],
            ..Case::ok()
        };
        let why = deploy.why();
        assert!(
            why.contains("deploy (.github/workflows/deploy.yml)") && why.contains("may deploy"),
            "{why}"
        );
        let unknown = Case {
            triggers: vec![trigger(TriggerClass::Unknown)],
            ..Case::ok()
        };
        assert!(unknown.why().contains("cannot be classified"));
    }

    #[test]
    fn rules_apply_in_order() {
        // Not approved comes before what the tree holds: nothing is read
        // out to the user before they said yes.
        let case = Case {
            approval: None,
            paths: vec!["secrets.env".into()],
            triggers: vec![trigger(TriggerClass::Deploy)],
            ..Case::ok()
        };
        assert_eq!(case.run(), Err(Refusal::NotApproved));
        let case = Case {
            paths: vec!["secrets.env".into()],
            triggers: vec![trigger(TriggerClass::Deploy)],
            ..Case::ok()
        };
        assert!(case.why().contains("secrets.env"));
    }

    #[test]
    fn the_refspec_guard_allows_only_plain_cloud_branches() {
        let sha = "0123456789abcdef0123456789abcdef01234567";
        assert_eq!(
            push_refspec(sha, "refs/heads/sambl/cloud/run-1/attempt-2"),
            Ok(format!("{sha}:refs/heads/sambl/cloud/run-1/attempt-2"))
        );
        for dest in [
            "refs/heads/main",
            "main",
            "refs/heads/sambl/plan/1/run-1",
            "refs/tags/sambl/cloud/x",
            "refs/heads/sambl/cloudy/x",
            "refs/heads/sambl/cloud/",
            "refs/heads/sambl/cloud/../main",
            "refs/heads/sambl/cloud/x:refs/heads/main",
            "refs/heads/sambl/cloud/*",
            "refs/heads/sambl/cloud/a b",
            "refs/heads/sambl/cloud/x.lock",
            "+refs/heads/sambl/cloud/x",
            "refs/heads/sambl/cloud/+x",
            "refs/heads/sambl/cloud/x@{1}",
        ] {
            assert!(push_refspec(sha, dest).is_err(), "{dest}");
        }
        for bad in [
            "",
            "HEAD",
            "main",
            "+0123456789abcdef0123456789abcdef01234567",
            "0123456",
        ] {
            assert!(
                push_refspec(bad, "refs/heads/sambl/cloud/run-1/attempt-2").is_err(),
                "{bad}"
            );
        }
    }

    #[test]
    fn origins_are_shown_without_credentials() {
        for (url, shown) in [
            (
                "https://user:tok@github.com/o/r.git",
                "https://github.com/o/r.git",
            ),
            (
                "https://tok@github.com/o/r.git",
                "https://github.com/o/r.git",
            ),
            ("https://github.com/o/r.git", "https://github.com/o/r.git"),
            ("git@github.com:o/r.git", "git@github.com:o/r.git"),
            (
                "ssh://git@github.com/o/r.git",
                "ssh://git@github.com/o/r.git",
            ),
            (
                "ssh://git:pw@github.com/o/r.git",
                "ssh://github.com/o/r.git",
            ),
            ("C:\\repos\\origin.git", "C:\\repos\\origin.git"),
        ] {
            assert_eq!(redact_origin(url), shown, "{url}");
            assert_eq!(has_credentials(url), url != shown, "{url}");
        }
    }

    #[test]
    fn only_a_marked_local_repo_is_a_fake_origin() {
        let dir = sambl_natives::scratch::TempGuard::new("cloud-fake-origin");
        let path = dir.to_string_lossy().into_owned();
        assert!(!is_fake_origin(&path));
        std::fs::write(dir.join(FAKE_ORIGIN_FILE), "something else").unwrap();
        assert!(!is_fake_origin(&path));
        std::fs::write(dir.join(FAKE_ORIGIN_FILE), FAKE_ORIGIN_MARKER).unwrap();
        assert!(is_fake_origin(&path));
        let file_url = format!(
            "file:///{}",
            path.replace('\\', "/").trim_start_matches('/')
        );
        assert!(is_fake_origin(&file_url), "{file_url}");
        assert!(!is_fake_origin("https://github.com/o/r.git"));
        assert!(!is_fake_origin("git@github.com:o/r.git"));
    }

    #[test]
    fn the_ci_line_names_each_workflow() {
        assert!(ci_line(&[]).starts_with("no GitHub Actions workflow runs"));
        let ci = PushTrigger {
            file: ".github/workflows/ci.yml".into(),
            name: "ci".into(),
            class: TriggerClass::Ci,
            evidence: String::new(),
        };
        assert_eq!(
            ci_line(&[ci]),
            "a push of these branches runs: ci (.github/workflows/ci.yml)"
        );
    }
}
