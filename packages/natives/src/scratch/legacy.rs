//! The one-time cleanup of unmarked `%TEMP%\sambl-*` folders: test folders
//! and worker build targets from before scratch markers existed
//! (docs/daemon-ops.md, "Scratch"). The janitor never removes them; only
//! `sambl scratch clean --temp --legacy --apply`, run by the user, does,
//! through [`super::remove_owned`] with [`super::Proof::LegacyTemp`].
//!
//! A folder qualifies only when it sits directly in `%TEMP%` (or is a
//! per-process folder of [`TEST_WORKTREE_ROOT`]), its name belongs to a
//! [`FAMILIES`] entry, it has no marker (marked folders follow the
//! janitor's rules), it is no link, no process named by a number in its
//! name runs, nothing in its top levels changed for the given age, and no
//! `.git` in it is a registered worktree of a repository that still exists
//! outside these folders. The caller adds the targets of links pointing
//! into a folder to the protected places ([`link_targets`]).

use super::{is_link, within, Marker, MARKER, TEMP_PREFIX};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

/// The shared root of unit-test daemons' worktrees under `%TEMP%`; its
/// children are named after the test process.
pub const TEST_WORKTREE_ROOT: &str = "sambl-test-worktree-root";

/// How deep the age, link and worktree checks look into a folder (a cargo
/// target's `debug/deps` changes with every build, at depth 2).
pub const INSPECT_DEPTH: usize = 3;

/// How deep the worktree check looks for `.git` files: deeper than the
/// age check, since an e2e root nests its checkouts
/// (`wt/sambl-worktrees/<key>/<attempt>/.git`).
pub const GIT_DEPTH: usize = 8;

/// How a folder name is matched.
#[derive(Debug, Clone, Copy)]
pub enum Pattern {
    /// `sambl-<word>-...` with a number segment (the test's pid) after it.
    Test(&'static str),
    /// `sambl-<digits><suffix>`, e.g. `sambl-80805-target`.
    DigitsThen(&'static str),
    /// `<prefix><digits>`, e.g. `sambl-target-80865`.
    ThenDigits(&'static str),
    /// `sambl-<digits><prefix>...`, e.g. `sambl-55473-chrome-2fWoBI`.
    DigitsThenPrefix(&'static str),
    /// A `-e2e` segment: an e2e script's scratch (`sambl-checks-e2e`).
    E2e,
    /// `<prefix>...` with anything after it (mkdtemp names).
    Prefix(&'static str),
}

/// One kind of legacy folder.
#[derive(Debug, Clone, Copy)]
pub struct Family {
    /// Shown in the summary, e.g. `sambl-wt-*`.
    pub label: &'static str,
    pub pattern: Pattern,
}

const fn test(label: &'static str, word: &'static str) -> Family {
    Family {
        label,
        pattern: Pattern::Test(word),
    }
}

/// Every name the tests, e2e scripts and workers used under `%TEMP%`
/// before markers (taken from the test code and scripts at f2a36e0, and
/// the worker build targets found there). New test folders carry a marker
/// and never need this list.
pub const FAMILIES: &[Family] = &[
    Family {
        label: "sambl-<n>-target",
        pattern: Pattern::DigitsThen("-target"),
    },
    Family {
        label: "sambl-target-<n>",
        pattern: Pattern::ThenDigits("sambl-target-"),
    },
    Family {
        label: "sambl-<n>-chrome-*",
        pattern: Pattern::DigitsThenPrefix("-chrome-"),
    },
    Family {
        label: "sambl-verify-pwa-*",
        pattern: Pattern::Prefix("sambl-verify-pwa-"),
    },
    Family {
        label: "sambl-*-e2e*",
        pattern: Pattern::E2e,
    },
    test("sambl-wt-*", "wt"),
    test("sambl-wtmod-*", "wtmod"),
    test("sambl-it-*", "it"),
    test("sambl-pipe-*", "pipe"),
    test("sambl-trust-*", "trust"),
    test("sambl-spine-*", "spine"),
    test("sambl-pane-cli-*", "pane-cli"),
    test("sambl-orch-restart-*", "orch-restart"),
    test("sambl-orchestrator-*", "orchestrator"),
    test("sambl-cli-*", "cli"),
    test("sambl-worker-restart-*", "worker-restart"),
    test("sambl-restart-*", "restart"),
    test("sambl-stale-*", "stale"),
    test("sambl-memory-*", "memory"),
    test("sambl-stall-*", "stall"),
    test("sambl-sleep-*", "sleep"),
    test("sambl-root-*", "root"),
    test("sambl-reuse-*", "reuse"),
    test("sambl-http-root-*", "http-root"),
    test("sambl-risky-*", "risky"),
    test("sambl-suggest-cli-*", "suggest-cli"),
    test("sambl-session-*", "session"),
    test("sambl-promote-cli-*", "promote-cli"),
    test("sambl-test-levels-*", "test-levels"),
    test("sambl-test-mode-open-*", "test-mode-open"),
    test("sambl-test-commands-cli-*", "test-commands-cli"),
    test("sambl-testing-*", "testing"),
    test("sambl-stage-level-cli-*", "stage-level-cli"),
    test("sambl-preset-cli-*", "preset-cli"),
    test("sambl-run-archive-*", "run-archive"),
    test("sambl-pause-*", "pause"),
    test("sambl-main-landed-*", "main-landed"),
    test("sambl-main-busy-*", "main-busy"),
    test("sambl-knowledge-*", "knowledge"),
    test("sambl-kn-*", "kn"),
    test("sambl-journal-*", "journal"),
    test("sambl-plan-*", "plan"),
    test("sambl-multi-*", "multi"),
    test("sambl-non-git-*", "non-git"),
    test("sambl-manual-non-git-*", "manual-non-git"),
    test("sambl-briefs-*", "briefs"),
    test("sambl-brief-cli-*", "brief-cli"),
    test("sambl-barrier-*", "barrier"),
    test("sambl-checks-*", "checks"),
    test("sambl-check-cli-*", "check-cli"),
    test("sambl-daemon-cli-*", "daemon-cli"),
    test("sambl-daemon-log-*", "daemon-log"),
    test("sambl-disk-root-*", "disk-root"),
    test("sambl-discover-*", "discover"),
    test("sambl-env-root-*", "env-root"),
    test("sambl-env-loses-*", "env-loses"),
    test("sambl-workspace-*", "workspace"),
    test("sambl-ws-rename-*", "ws-rename"),
    test("sambl-up-name-cli-*", "up-name-cli"),
    test("sambl-peer-root-*", "peer-root"),
    test("sambl-orphan-*", "orphan"),
    test("sambl-cache-outside-*", "cache-outside"),
    test("sambl-cross-plan-*", "cross-plan"),
    test("sambl-rb-empty-*", "rb-empty"),
    test("sambl-legacy-*", "legacy"),
    test("sambl-auto-accept-*", "auto-accept"),
    test("sambl-any-dir-*", "any-dir"),
    test("sambl-scoped-omp-*", "scoped-omp"),
    test("sambl-harness-claude-*", "harness-claude"),
    test("sambl-claude-recovery-*", "claude-recovery"),
    test("sambl-guard-probe-*", "guard-probe"),
    test("sambl-stream-replay-*", "stream-replay"),
    test("sambl-token-*", "token"),
    test("sambl-lock-*", "lock"),
    test("sambl-notes-cli-*", "notes-cli"),
    test("sambl-branches-cli-*", "branches-cli"),
    test("sambl-new-default-*", "new-default"),
    test("sambl-family-*", "family"),
    test("sambl-reattach-*", "reattach"),
    test("sambl-suspended-*", "suspended"),
    test("sambl-test-fakes-*", "test-fakes"),
    test("sambl-perf-*", "perf"),
    test("sambl-redesign-3-*", "redesign-3"),
];

/// Label of the per-process folders of [`TEST_WORKTREE_ROOT`].
pub const TEST_WORKTREE_LABEL: &str = "sambl-test-worktree-root/<pid>";

fn digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit())
}

/// The numbers in a name (split at `-` and `.`): the pid of a test folder.
pub fn numbers(name: &str) -> Vec<u32> {
    name.split(['-', '.'])
        .filter(|part| digits(part))
        .filter_map(|part| part.parse().ok())
        .filter(|&n| n != 0)
        .collect()
}

impl Pattern {
    fn matches(&self, name: &str) -> bool {
        let Some(rest) = name.strip_prefix(TEMP_PREFIX) else {
            return false;
        };
        let lead_digits = |rest: &str| rest.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
        match *self {
            Pattern::Test(word) => rest
                .strip_prefix(word)
                .and_then(|tail| tail.strip_prefix('-'))
                .is_some_and(|tail| !numbers(tail).is_empty()),
            Pattern::DigitsThen(suffix) => {
                let n = lead_digits(rest);
                n > 0 && &rest[n..] == suffix
            }
            Pattern::ThenDigits(prefix) => name.strip_prefix(prefix).is_some_and(digits),
            Pattern::DigitsThenPrefix(prefix) => {
                let n = lead_digits(rest);
                n > 0 && rest[n..].starts_with(prefix) && rest.len() > n + prefix.len()
            }
            Pattern::E2e => rest
                .split('-')
                .any(|part| part == "e2e" || part.starts_with("e2e")),
            Pattern::Prefix(prefix) => name.len() > prefix.len() && name.starts_with(prefix),
        }
    }
}

/// The family of a top-level `%TEMP%` folder name, if it is a known one.
pub fn family_of(name: &str) -> Option<&'static Family> {
    FAMILIES.iter().find(|family| family.pattern.matches(name))
}

/// The family label of `path` judged by where it sits: a per-process
/// folder of [`TEST_WORKTREE_ROOT`] directly in `root`, or a top-level
/// folder of `root` with a known name.
pub fn label_in(path: &Path, root: &Path) -> Option<&'static str> {
    let name = path.file_name()?.to_string_lossy();
    let parent = path.parent()?;
    if same(parent, root) {
        return family_of(&name).map(|family| family.label);
    }
    let holder = parent.file_name()?.to_string_lossy();
    (holder == TEST_WORKTREE_ROOT
        && parent.parent().is_some_and(|up| same(up, root))
        && digits(&name))
    .then_some(TEST_WORKTREE_LABEL)
}

fn same(a: &Path, b: &Path) -> bool {
    within(a, b) && within(b, a)
}

/// What a bounded look into a folder found (links never followed).
#[derive(Debug, Clone, Default)]
pub struct Inspection {
    /// The newest modification time of the folder and its entries up to
    /// [`INSPECT_DEPTH`].
    pub newest: Option<SystemTime>,
    /// `.git` files (worktree checkouts) found.
    pub git_files: Vec<PathBuf>,
    /// Links found, with their targets where readable.
    pub links: Vec<(PathBuf, Option<PathBuf>)>,
}

/// Look into `dir` up to `depth` levels without following links.
pub fn inspect(dir: &Path, depth: usize) -> Inspection {
    let mut found = Inspection::default();
    if let Ok(meta) = std::fs::symlink_metadata(dir) {
        found.newest = meta.modified().ok();
    }
    walk(dir, depth, &mut found);
    found
}

fn walk(dir: &Path, depth: usize, found: &mut Inspection) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.filter_map(Result::ok) {
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        if let Ok(modified) = meta.modified() {
            if found.newest.is_none_or(|newest| modified > newest) {
                found.newest = Some(modified);
            }
        }
        if is_link(&meta) {
            let target = std::fs::read_link(&path).ok();
            found.links.push((path, target));
            continue;
        }
        if meta.is_dir() {
            walk(&path, depth - 1, found);
        } else if entry.file_name() == ".git" {
            found.git_files.push(path);
        }
    }
}

/// `.git` files (worktree checkouts) in `dir` up to `depth` levels, links
/// never followed. A worktree checkout's own content, `.git` folders and
/// `node_modules` are not looked into.
pub fn git_files(dir: &Path, depth: usize) -> Vec<PathBuf> {
    let mut found = Vec::new();
    let mut pending = vec![(dir.to_path_buf(), depth)];
    while let Some((dir, depth)) = pending.pop() {
        if depth == 0 {
            continue;
        }
        let git = dir.join(".git");
        if std::fs::symlink_metadata(&git).is_ok_and(|meta| meta.is_file()) {
            found.push(git);
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.filter_map(Result::ok) {
            let path = entry.path();
            let is_dir =
                std::fs::symlink_metadata(&path).is_ok_and(|meta| meta.is_dir() && !is_link(&meta));
            let skipped = entry.file_name() == "node_modules" || entry.file_name() == ".git";
            if is_dir && !skipped {
                pending.push((path, depth - 1));
            }
        }
    }
    found
}

/// The repository folder a worktree's `.git` file points at (its
/// `gitdir:` line), if that still exists.
pub fn live_gitdir(git_file: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(git_file).ok()?;
    let line = text
        .lines()
        .find_map(|line| line.trim().strip_prefix("gitdir:"))?;
    let mut gitdir = PathBuf::from(line.trim());
    if gitdir.is_relative() {
        gitdir = git_file.parent()?.join(gitdir);
    }
    gitdir.exists().then_some(gitdir)
}

/// Why a legacy folder is not removed (beyond the general refusals).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LegacyRefusal {
    /// Not directly in `%TEMP%`, nor a per-process test worktree folder.
    NotTopLevel,
    UnknownPrefix,
    /// It has a marker: the janitor's rules apply.
    Marked,
    Link,
    /// A number in its name is a running process.
    LivePid(u32),
    /// Changed within the age limit; carries the age of its newest entry.
    Young(Duration),
    /// A `.git` in it is a registered worktree of a repository that still
    /// exists outside the legacy folders.
    RegisteredWorktree {
        git_file: PathBuf,
        gitdir: PathBuf,
    },
    /// A link that stays points at this place in it ([`scan`]).
    LinkTarget(PathBuf),
}

impl LegacyRefusal {
    /// A short label for summaries.
    pub fn label(&self) -> &'static str {
        match self {
            Self::NotTopLevel => "not top-level",
            Self::UnknownPrefix => "unknown name",
            Self::Marked => "marked (janitor's rules)",
            Self::Link => "a link",
            Self::LivePid(_) => "process running",
            Self::Young(_) => "changed recently",
            Self::RegisteredWorktree { .. } => "registered worktree",
            Self::LinkTarget(_) => "a link points into it",
        }
    }
}

impl std::fmt::Display for LegacyRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotTopLevel => f.write_str("not a top-level temp folder"),
            Self::UnknownPrefix => f.write_str("not a known Sambl test or worker folder name"),
            Self::Marked => write!(f, "has a {MARKER} marker: the janitor's rules apply"),
            Self::Link => f.write_str("a link"),
            Self::LivePid(pid) => write!(f, "process {pid} is running"),
            Self::Young(age) => write!(f, "changed {:.1} days ago", days(*age)),
            Self::RegisteredWorktree { git_file, gitdir } => write!(
                f,
                "{} is a registered worktree of {}",
                git_file.display(),
                gitdir.display()
            ),
            Self::LinkTarget(target) => {
                write!(f, "a link points into it (at {})", target.display())
            }
        }
    }
}

/// Days in `age`.
pub fn days(age: Duration) -> f64 {
    age.as_secs_f64() / 86_400.0
}

/// The legacy rules for `path` in `root` (`%TEMP%`): see the module docs.
/// `running` says whether a pid is a live process.
pub fn check(
    path: &Path,
    root: &Path,
    min_age: Duration,
    running: impl Fn(u32) -> bool,
) -> Result<&'static str, LegacyRefusal> {
    let meta = std::fs::symlink_metadata(path).map_err(|_| LegacyRefusal::NotTopLevel)?;
    if is_link(&meta) {
        return Err(LegacyRefusal::Link);
    }
    let Some(label) = label_in(path, root) else {
        let top = path.parent().is_some_and(|parent| same(parent, root));
        return Err(if top {
            LegacyRefusal::UnknownPrefix
        } else {
            LegacyRefusal::NotTopLevel
        });
    };
    if std::fs::symlink_metadata(path.join(MARKER)).is_ok() {
        return Err(LegacyRefusal::Marked);
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    if let Some(pid) = numbers(&name).into_iter().find(|&pid| running(pid)) {
        return Err(LegacyRefusal::LivePid(pid));
    }
    let found = inspect(path, INSPECT_DEPTH);
    let now = SystemTime::now();
    let age = found.newest.map_or(Duration::MAX, |newest| {
        now.duration_since(newest).unwrap_or_default()
    });
    if age < min_age {
        return Err(LegacyRefusal::Young(age));
    }
    for git_file in &git_files(path, GIT_DEPTH) {
        let Some(gitdir) = live_gitdir(git_file) else {
            continue;
        };
        // A repository in a legacy folder is a test repository, not live.
        if within(&gitdir, path) || in_legacy_folder(&gitdir, root) {
            continue;
        }
        return Err(LegacyRefusal::RegisteredWorktree {
            git_file: git_file.clone(),
            gitdir,
        });
    }
    Ok(label)
}

/// Whether `path` lies in an unmarked top-level folder of `root` with a
/// known name.
fn in_legacy_folder(path: &Path, root: &Path) -> bool {
    let mut current = path;
    while let Some(parent) = current.parent() {
        if same(parent, root) {
            return label_in(current, root).is_some() && Marker::read(current).is_none();
        }
        current = parent;
    }
    false
}

/// One `%TEMP%` folder the legacy scan looked at.
#[derive(Debug, Clone)]
pub struct Candidate {
    pub path: PathBuf,
    /// The family label, or `None` for an unknown name.
    pub label: Option<&'static str>,
    pub verdict: Result<(), super::Refusal>,
}

/// What [`scan`] found.
#[derive(Debug, Clone, Default)]
pub struct Scan {
    pub candidates: Vec<Candidate>,
    /// Targets of links in the temp folder and in the folders that stay:
    /// pass them as protected places when removing.
    pub link_targets: Vec<PathBuf>,
}

/// Every unmarked `sambl-*` folder in `root` (and the per-process folders
/// of [`TEST_WORKTREE_ROOT`]), each judged by [`super::check_removal`]
/// with [`super::Proof::LegacyTemp`], and refused when a link outside the
/// removable folders points into it. Nothing is measured or changed.
pub fn scan(root: &Path, min_age: Duration) -> Scan {
    let mut paths = Vec::new();
    for dir in entries(root) {
        let name = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        if !name.starts_with(TEMP_PREFIX) {
            continue;
        }
        if name == TEST_WORKTREE_ROOT && !super::is_link_path(&dir) {
            paths.extend(entries(&dir));
        } else {
            paths.push(dir);
        }
    }
    // Links pointing into a folder protect it: links directly in the temp
    // folder, and those inside every sambl-* folder that stays. A folder
    // kept for that keeps what its own links point at, hence the loop.
    let top_links = link_targets(&entries_all(root));
    let mut candidates: Vec<Candidate> = paths
        .iter()
        .filter(|path| Marker::read(path).is_none())
        .map(|path| Candidate {
            label: label_in(path, root),
            path: path.clone(),
            verdict: removal_check(path, root, min_age, &top_links),
        })
        .collect();
    let mut inner_links: HashMap<PathBuf, Vec<PathBuf>> = HashMap::new();
    let mut targets_in = |dir: &Path| -> Vec<PathBuf> {
        inner_links
            .entry(dir.to_path_buf())
            .or_insert_with(|| {
                inspect(dir, INSPECT_DEPTH)
                    .links
                    .into_iter()
                    .filter_map(|(link, target)| {
                        let target = target?;
                        Some(if target.is_relative() {
                            link.parent()?.join(target)
                        } else {
                            target
                        })
                    })
                    .collect()
            })
            .clone()
    };
    let mut targets;
    loop {
        let going: HashSet<&PathBuf> = candidates
            .iter()
            .filter(|c| c.verdict.is_ok())
            .map(|c| &c.path)
            .collect();
        let staying: Vec<PathBuf> = paths
            .iter()
            .filter(|path| !going.contains(path))
            .cloned()
            .collect();
        targets = top_links.clone();
        for dir in &staying {
            targets.extend(targets_in(dir));
        }
        let mut changed = false;
        for candidate in candidates.iter_mut().filter(|c| c.verdict.is_ok()) {
            if let Some(target) = targets
                .iter()
                .find(|target| within(target, &candidate.path))
            {
                candidate.verdict = Err(super::Refusal::Legacy(LegacyRefusal::LinkTarget(
                    target.clone(),
                )));
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    candidates.sort_by(|a, b| a.path.cmp(&b.path));
    targets.sort();
    targets.dedup();
    Scan {
        candidates,
        link_targets: targets,
    }
}

/// [`super::check_removal`] as `sambl scratch clean --temp --legacy`
/// calls it.
pub fn removal_check(
    path: &Path,
    root: &Path,
    min_age: Duration,
    protected: &[PathBuf],
) -> Result<(), super::Refusal> {
    let roots = [root.to_path_buf()];
    super::check_removal(
        path,
        &super::Removal {
            allowed_roots: &roots,
            protected,
            proof: super::Proof::LegacyTemp { min_age },
            reason: "legacy temp",
            log_file: None,
        },
    )
    .map(|_| ())
}

/// The absolute targets of the links among `paths` (links themselves).
pub fn link_targets(paths: &[PathBuf]) -> Vec<PathBuf> {
    paths
        .iter()
        .filter(|path| super::is_link_path(path))
        .filter_map(|path| {
            let target = std::fs::read_link(path).ok()?;
            Some(if target.is_relative() {
                path.parent()?.join(target)
            } else {
                target
            })
        })
        .collect()
}

fn entries_all(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| entries.filter_map(Result::ok).map(|e| e.path()).collect())
        .unwrap_or_default()
}

/// Real (not linked) folders directly in `dir`, sorted.
fn entries(dir: &Path) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = entries_all(dir)
        .into_iter()
        .filter(|path| {
            std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !is_link(&meta))
                || super::is_link_path(path)
        })
        .collect();
    dirs.sort();
    dirs
}

/// Link-safe size of `path`, or what was counted when `deadline` passed
/// (`false`: partial).
pub fn size_until(path: &Path, deadline: Instant) -> (u64, bool) {
    let mut total = 0;
    let complete = add_size(path, deadline, &mut total);
    (total, complete)
}

fn add_size(path: &Path, deadline: Instant, total: &mut u64) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return true;
    };
    if is_link(&meta) {
        return true;
    }
    if !meta.is_dir() {
        *total += meta.len();
        return true;
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return true;
    };
    for entry in entries.filter_map(Result::ok) {
        if Instant::now() >= deadline || !add_size(&entry.path(), deadline, total) {
            return false;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scratch::{remove_owned, Proof, Refusal, Removal, RemoveError, TempGuard};

    /// A pid no process has.
    const DEAD: u32 = 999_999_999;
    const TWO_DAYS: Duration = Duration::from_secs(2 * 86_400);

    fn folder(root: &Path, name: &str) -> PathBuf {
        let dir = root.join(name);
        std::fs::create_dir_all(dir.join("debug")).unwrap();
        std::fs::write(dir.join("debug").join("big.bin"), vec![0u8; 64]).unwrap();
        dir
    }

    fn dead(_: u32) -> bool {
        false
    }

    #[test]
    fn legacy_names_follow_the_known_families() {
        for name in [
            "sambl-80805-target",
            "sambl-target-80865",
            "sambl-55473-chrome-2fWoBI",
            "sambl-checks-e2e",
            "sambl-term-e2e-out",
            "sambl-e2e-18029",
            "sambl-wt-replay-1234",
            "sambl-wtmod-1234-99-conflict",
            "sambl-it-create-77",
            "sambl-pane-cli-4",
            "sambl-orch-restart-8",
            "sambl-cli-resolution-12-ThreadId(3)",
            "sambl-run-archive-12.db.omp-sessions",
            "sambl-verify-pwa-abc123",
        ] {
            assert!(family_of(name).is_some(), "{name}");
        }
        for name in [
            "sambl-worktrees",
            "sambl-plans",
            "sambl-scratch",
            "sambl-inv-77187",
            "sambl-wt-no-pid",
            "sambl-trust-within",
            "sambl-target-",
            "sambl-x-target",
            "sambl-tldr-scratch",
            "other-80805-target",
        ] {
            assert!(family_of(name).is_none(), "{name}");
        }
        assert_eq!(numbers("sambl-wtmod-1234-99-conflict"), vec![1234, 99]);
    }

    #[test]
    fn legacy_cleanup_refuses_young_live_unknown_marked_and_nested_folders() {
        let base = TempGuard::unique("legacy-refusals");
        let root = base.to_path_buf();
        let old = folder(&root, "sambl-wt-old-1234");
        assert_eq!(check(&old, &root, Duration::ZERO, dead), Ok("sambl-wt-*"));
        assert!(matches!(
            check(&old, &root, TWO_DAYS, dead),
            Err(LegacyRefusal::Young(_))
        ));
        assert_eq!(
            check(&old, &root, Duration::ZERO, |pid| pid == 1234),
            Err(LegacyRefusal::LivePid(1234))
        );
        let unknown = folder(&root, "sambl-inv-77187");
        assert_eq!(
            check(&unknown, &root, Duration::ZERO, dead),
            Err(LegacyRefusal::UnknownPrefix)
        );
        let marked = folder(&root, "sambl-wt-marked-1234");
        Marker::new("x", "test").write(&marked).unwrap();
        assert_eq!(
            check(&marked, &root, Duration::ZERO, dead),
            Err(LegacyRefusal::Marked)
        );
        let nested = folder(&old, "sambl-wt-inner-1234");
        assert_eq!(
            check(&nested, &root, Duration::ZERO, dead),
            Err(LegacyRefusal::NotTopLevel)
        );
        // The per-process folders of the shared test worktree root qualify.
        let per_process = folder(&root.join(TEST_WORKTREE_ROOT), &DEAD.to_string());
        assert_eq!(
            check(&per_process, &root, Duration::ZERO, dead),
            Ok(TEST_WORKTREE_LABEL)
        );
        // Through remove_owned: refused, nothing touched, and the real
        // pid check sees this test process.
        let own = folder(&root, &format!("sambl-wt-own-{}", std::process::id()));
        let roots = [root.clone()];
        let removal = Removal {
            allowed_roots: &roots,
            protected: &[],
            proof: Proof::LegacyTemp {
                min_age: Duration::ZERO,
            },
            reason: "test",
            log_file: None,
        };
        assert_eq!(
            remove_owned(&own, &removal),
            Err(RemoveError::Refused(Refusal::Legacy(
                LegacyRefusal::LivePid(std::process::id())
            )))
        );
        assert!(own.join("debug").join("big.bin").exists());
        let young = Removal {
            proof: Proof::LegacyTemp { min_age: TWO_DAYS },
            ..removal
        };
        assert!(remove_owned(&old, &young).is_err());
        assert!(old.join("debug").join("big.bin").exists());
    }

    #[test]
    fn legacy_cleanup_removes_an_old_dead_folder_and_logs_it() {
        let base = TempGuard::unique("legacy-remove");
        let root = base.to_path_buf();
        let old = folder(&root, &format!("sambl-{DEAD}-target"));
        let log = root.join("removals.log");
        let roots = [root.clone()];
        let removal = Removal {
            allowed_roots: &roots,
            protected: &[],
            proof: Proof::LegacyTemp {
                min_age: Duration::ZERO,
            },
            reason: "sambl scratch clean --legacy",
            log_file: Some(&log),
        };
        let removed = remove_owned(&old, &removal).unwrap();
        assert!(removed.bytes >= 64 && !old.exists());
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(
            text.contains("removed") && text.contains("owner=legacy-temp"),
            "{text}"
        );
    }

    #[test]
    fn legacy_cleanup_never_removes_links_or_link_targets() {
        let base = TempGuard::unique("legacy-links");
        let root = base.to_path_buf();
        let target = folder(&root, &format!("sambl-wt-target-{DEAD}"));
        let link = root.join(format!("sambl-wt-link-{DEAD}"));
        if !link_dir(&target, &link) {
            return;
        }
        assert_eq!(
            check(&link, &root, Duration::ZERO, dead),
            Err(LegacyRefusal::Link)
        );
        // The scan sees the link and protects what it points at.
        let found = scan(&root, Duration::ZERO).candidates;
        let verdict = |path: &Path| {
            found
                .iter()
                .find(|c| c.path == path)
                .map(|c| c.verdict.clone())
        };
        assert!(verdict(&link).is_some_and(|v| v.is_err()));
        assert!(verdict(&target).is_some_and(|v| v.is_err()), "{found:?}");
        // A link inside a folder that stays (young) protects its target too.
        unlink_dir(&link);
        let other = folder(&root, &format!("sambl-wt-other-{DEAD}"));
        let holder = folder(&root, "sambl-inv-1");
        assert!(link_dir(&other, &holder.join("node_modules")));
        let found = scan(&root, Duration::ZERO).candidates;
        let verdict = |path: &Path| {
            found
                .iter()
                .find(|c| c.path == path)
                .map(|c| c.verdict.clone())
        };
        assert!(verdict(&other).is_some_and(|v| v.is_err()), "{found:?}");
        assert!(verdict(&target).is_some_and(|v| v.is_ok()), "{found:?}");
        assert!(other.join("debug").join("big.bin").exists());
    }

    #[test]
    fn legacy_cleanup_refuses_registered_worktrees_of_live_repos() {
        let base = TempGuard::unique("legacy-worktree");
        let root = base.join("temp");
        // A repository outside the legacy folders with a worktree in one.
        let repo_git = base.join("repo").join(".git").join("worktrees").join("w");
        std::fs::create_dir_all(&repo_git).unwrap();
        let checkout = folder(&root, &format!("sambl-wt-checkout-{DEAD}"));
        let worktree = checkout.join("w");
        std::fs::create_dir_all(&worktree).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", repo_git.display()),
        )
        .unwrap();
        assert!(matches!(
            check(&checkout, &root, Duration::ZERO, dead),
            Err(LegacyRefusal::RegisteredWorktree { .. })
        ));
        // A worktree of a test repository in another legacy folder is not.
        let test_repo = folder(&root, &format!("sambl-wt-repo-{DEAD}"));
        let test_git = test_repo.join(".git").join("worktrees").join("w");
        std::fs::create_dir_all(&test_git).unwrap();
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", test_git.display()),
        )
        .unwrap();
        assert!(check(&checkout, &root, Duration::ZERO, dead).is_ok());
        // Nor one whose repository is gone.
        std::fs::write(
            worktree.join(".git"),
            format!("gitdir: {}\n", base.join("gone").display()),
        )
        .unwrap();
        assert!(check(&checkout, &root, Duration::ZERO, dead).is_ok());
        // A test repository itself (a .git folder) qualifies.
        assert!(check(&test_repo, &root, Duration::ZERO, dead).is_ok());
        // A checkout nested as an e2e root nests them, past the age
        // check's depth, still counts.
        let nested = folder(&root, &format!("sambl-checks-e2e-{DEAD}"));
        let deep = nested
            .join("wt")
            .join("sambl-worktrees")
            .join("key")
            .join("attempt-1");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(
            deep.join(".git"),
            format!("gitdir: {}\n", repo_git.display()),
        )
        .unwrap();
        const { assert!(INSPECT_DEPTH < 5 && GIT_DEPTH >= 5) };
        assert!(matches!(
            check(&nested, &root, Duration::ZERO, dead),
            Err(LegacyRefusal::RegisteredWorktree { .. })
        ));
    }

    #[test]
    fn legacy_sizes_stop_at_the_deadline() {
        let base = TempGuard::unique("legacy-size");
        let dir = folder(&base, "sambl-wt-size-1");
        assert_eq!(
            size_until(&dir, Instant::now() + Duration::from_secs(60)),
            (64, true)
        );
        let (_, complete) = size_until(&dir, Instant::now() - Duration::from_secs(1));
        assert!(!complete);
    }

    /// A directory link (junction on Windows); false where none can be made.
    fn link_dir(target: &Path, link: &Path) -> bool {
        #[cfg(windows)]
        {
            std::process::Command::new("cmd")
                .args(["/D", "/C", "mklink", "/J"])
                .arg(link.to_string_lossy().replace('/', "\\"))
                .arg(target.to_string_lossy().replace('/', "\\"))
                .output()
                .is_ok_and(|out| out.status.success())
        }
        #[cfg(not(windows))]
        {
            std::os::unix::fs::symlink(target, link).is_ok()
        }
    }

    /// Remove a link of `link_dir`, never what it points at: a junction goes
    /// as a folder, a unix symlink as a file.
    fn unlink_dir(link: &Path) {
        #[cfg(windows)]
        std::fs::remove_dir(link).unwrap();
        #[cfg(not(windows))]
        std::fs::remove_file(link).unwrap();
    }
}
