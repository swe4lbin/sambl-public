//! Disk usage (docs/plan-branches.md, "Disk usage"): the free-space check
//! before every new plan or worker worktree, recycling of finished worker
//! checkouts, and the stale-worktree sweep that removes what is safe to
//! remove and only reports the rest: it also trims the build caches of idle
//! checkouts, deletes worker branches merged into their plan branch, and
//! reports checkouts other journals left behind.

use crate::awake::{self, AwakeClock};
use crate::{worktrees, Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Free bytes on the volume holding an existing path; `None` = unknown,
/// which never blocks anything.
pub(crate) type FreeSpaceProbe = Arc<dyn Fn(&Path) -> Option<u64> + Send + Sync>;

/// Test hook: a file whose number replaces the probed free bytes.
pub const FREE_BYTES_FILE_ENV: &str = "SAMBL_TEST_FREE_BYTES_FILE";

pub(crate) fn default_probe() -> FreeSpaceProbe {
    if cfg!(test) {
        // Unit tests never depend on the build machine's free space; the
        // disk tests inject their own probe.
        Arc::new(|_| None)
    } else if let Some(file) = std::env::var_os(FREE_BYTES_FILE_ENV) {
        // End-to-end checks: the free space is the number in this file,
        // read on every probe; without a number the real probe answers.
        let file = PathBuf::from(file);
        Arc::new(move |path| {
            std::fs::read_to_string(&file)
                .ok()
                .and_then(|text| text.trim().parse().ok())
                .or_else(|| sambl_natives::disk::free_bytes(path).ok())
        })
    } else {
        Arc::new(|path| sambl_natives::disk::free_bytes(path).ok())
    }
}

/// Daemon-wide override of the default worktree root (an absolute path).
/// A workspace's `worktree_root` still wins.
pub const WORKTREE_ROOT_ENV: &str = "SAMBL_WORKTREE_ROOT";

/// The default folder holding `sambl-worktrees/` and `sambl-plans/`:
/// `SAMBL_WORKTREE_ROOT`, else `%LOCALAPPDATA%\Sambl\worktrees` on Windows
/// and `$XDG_STATE_HOME/sambl/worktrees` (else
/// `~/.local/state/sambl/worktrees`) on unix. Never `%TEMP%`: a cleaner on
/// the user's machine removes empty folders there and follows junctions
/// (docs/plan-branches.md, "Disk usage").
pub fn default_worktree_root() -> PathBuf {
    worktree_root_from(|name| std::env::var_os(name), cfg!(windows))
}

/// [`default_worktree_root`] with the environment given by `var`.
pub(crate) fn worktree_root_from(var: impl Fn(&str) -> Option<OsString>, windows: bool) -> PathBuf {
    // Relative values are ignored, as the XDG spec asks.
    let absolute = |name: &str| {
        var(name)
            .map(|value| PathBuf::from(value.to_string_lossy().trim()))
            .filter(|path| path.has_root())
    };
    if let Some(root) = absolute(WORKTREE_ROOT_ENV) {
        return root;
    }
    if var(WORKTREE_ROOT_ENV).is_some_and(|value| !value.to_string_lossy().trim().is_empty()) {
        tracing::warn!(
            "{WORKTREE_ROOT_ENV} is not an absolute path; using the default worktree root"
        );
    }
    let default = if windows {
        absolute("LOCALAPPDATA")
            .or_else(|| absolute("USERPROFILE").map(|home| home.join("AppData").join("Local")))
            .map(|local| local.join("Sambl").join("worktrees"))
    } else {
        absolute("XDG_STATE_HOME")
            .or_else(|| absolute("HOME").map(|home| home.join(".local").join("state")))
            .map(|state| state.join("sambl").join("worktrees"))
    };
    default.unwrap_or_else(|| {
        tracing::warn!("no user data folder found; worktrees go to the temp dir");
        temp_worktree_base()
    })
}

/// The worktree base before worktrees moved off `%TEMP%`. Only searched for
/// checkouts created there; nothing new is created below it.
pub(crate) fn temp_worktree_base() -> PathBuf {
    std::env::temp_dir()
}

/// The daemon's initial worktree root. Under test it is never the user's
/// data folder: unit tests use a folder of their own, and integration tests
/// and test `sambld`s use `SAMBL_WORKTREE_ROOT` (`sambl_test_fakes::isolate`
/// sets it) or a folder of their own like unit tests.
pub(crate) fn initial_worktree_root() -> PathBuf {
    // A marked folder per test process, which the scratch janitor of the
    // user's daemon removes once the process is gone.
    let test_root = || {
        let root = temp_worktree_base()
            .join(crate::scratch::TEST_WORKTREE_ROOT)
            .join(std::process::id().to_string());
        if sambl_natives::scratch::Marker::read(&root).is_none() {
            let _ = sambl_natives::scratch::Marker::new(std::process::id().to_string(), "test")
                .write(&root);
        }
        root
    };
    if cfg!(test) {
        test_root()
    } else if crate::test_mode::active() {
        std::env::var_os(WORKTREE_ROOT_ENV)
            .map(|root| PathBuf::from(root.to_string_lossy().trim()))
            .filter(|root| root.has_root())
            .unwrap_or_else(test_root)
    } else {
        default_worktree_root()
    }
}

/// How often `poll_exits` runs the free-space check.
const DISK_CHECK_INTERVAL: Duration = Duration::from_secs(60);

/// How many of the largest reclaimable worktrees a low-disk item lists.
const RECLAIMABLE_LISTED: usize = 5;

/// How many of the largest scratch folders it lists besides.
const SCRATCH_LISTED: usize = 3;

/// Serving, a sweep runs at least this often, so checkouts that went idle
/// get their build caches trimmed with no worker finishing.
const PERIODIC_SWEEP: Duration = Duration::from_secs(60 * 60);

/// A checkout of another journal is reported as orphaned only once its
/// `.git` file is this old: a live test daemon may be creating or removing
/// it right now.
const ORPHAN_MIN_AGE: Duration = Duration::from_secs(60 * 60);

/// Why a folder of this journal's worktree bases is reported stale when no
/// record names it.
const UNREFERENCED_REASON: &str = "not referenced by any journal record";

/// How long a checkout estimate is used before it is measured again, and
/// how long one nobody asked for is kept.
const ESTIMATE_TTL: Duration = Duration::from_secs(10 * 60);
const ESTIMATE_KEEP: Duration = Duration::from_secs(30 * 60);

/// While a low-disk item shows, how often the folders it lists are looked
/// at again (changed ones measured again) and the checkout estimates
/// measured again.
const FOLDERS_TTL: Duration = Duration::from_secs(3 * 60);

/// A listed folder whose [`Stamp`] did not change is walked again only
/// this often: a build deep in its caches leaves the stamp alone.
const FOLDER_FRESH: Duration = Duration::from_secs(60 * 60);

/// How long a measured folder size is kept for the next low-disk item.
const FOLDER_KEEP: Duration = Duration::from_secs(2 * 60 * 60);

/// A sizing pass walks no further folder past this; the rest wait for the
/// next pass.
const WALK_BUDGET: Duration = Duration::from_secs(5);

/// The share of a core sizing may take: after a pass of T it rests
/// T × (100 − share) / share before measuring again.
const WALK_SHARE_PERCENT: u32 = 10;

/// A sizing pass this long is logged, at most every [`SLOW_PASS_LOG_EVERY`]
/// with the count of slow passes since.
const SLOW_PASS: Duration = Duration::from_secs(5);
const SLOW_PASS_LOG_EVERY: Duration = Duration::from_secs(60 * 60);

/// Sizes measured outside the daemon lock by the maintenance thread
/// (`Daemon::take_sizing`), read by the free-space check and dispatch
/// instead of walking folders and running Git under the lock. Serving only.
#[derive(Default)]
pub(crate) struct SizeCache {
    /// Link-safe folder sizes and the part in build caches, for the
    /// worktrees a low-disk item lists.
    folders: HashMap<PathBuf, FolderSize>,
    /// Folders listed before their size was known: measured next.
    wanted: HashSet<PathBuf>,
    /// Nothing is measured before then: the last pass was long
    /// ([`WALK_SHARE_PERCENT`]).
    rest_until: Option<Instant>,
    /// Slow passes not logged yet, and when one last was.
    slow_passes: u32,
    slow_logged: Option<Instant>,
    /// Checkout estimates by repo, revision and whether installed
    /// dependencies count (a session worktree installs none).
    estimates: HashMap<(PathBuf, String, bool), CachedEstimate>,
    /// Link-safe sizes of this daemon's scratch folders, measured by the
    /// last sweep.
    pub(crate) scratch: HashMap<PathBuf, u64>,
}

struct CachedEstimate {
    /// The installed checkouts it was measured against.
    sources: Vec<PathBuf>,
    bytes: u64,
    measured: Instant,
    used: Instant,
}

/// A measured folder of [`SizeCache::folders`].
#[derive(Clone, Debug)]
pub(crate) struct FolderSize {
    bytes: u64,
    caches: u64,
    /// Its build caches, looked at by [`Stamp::of`].
    cache_dirs: Vec<PathBuf>,
    stamp: Stamp,
    /// When it was walked.
    measured: Instant,
    /// When its stamp was last compared (or it was walked).
    checked: Instant,
}

/// What changes in a checkout as it is used, read without walking it: the
/// newest modification time and the number of entries of the folder and
/// its top-level entries, of its build caches two levels down, and its last
/// Git activity. A new or removed `target`, `node_modules` or cache, a
/// commit or a cargo run changes it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Stamp {
    newest: Option<std::time::SystemTime>,
    entries: u64,
}

impl Stamp {
    pub(crate) fn of(folder: &Path, cache_dirs: &[PathBuf]) -> Stamp {
        let mut stamp = Stamp::default();
        stamp.look(folder, 1);
        for cache in cache_dirs {
            stamp.look(cache, 2);
        }
        stamp.see(worktrees::last_git_activity(folder));
        stamp
    }

    fn see(&mut self, modified: Option<std::time::SystemTime>) {
        self.newest = self.newest.max(modified);
    }

    /// `path` and, `depth` levels down, what is in it.
    fn look(&mut self, path: &Path, depth: usize) {
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return;
        };
        self.entries += 1;
        self.see(meta.modified().ok());
        if meta.is_dir() && !sambl_natives::scratch::is_link(&meta) {
            self.look_in(path, depth);
        }
    }

    fn look_in(&mut self, dir: &Path, depth: usize) {
        if depth == 0 {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.filter_map(Result::ok) {
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            self.entries += 1;
            self.see(meta.modified().ok());
            if meta.is_dir() && !sambl_natives::scratch::is_link(&meta) {
                self.look_in(&entry.path(), depth - 1);
            }
        }
    }
}

/// Sizes to measure without the daemon lock ([`Sizing::run`]), then hand to
/// `Daemon::apply_sizing`.
pub struct Sizing {
    /// Each with what was measured before, if anything: walked again only
    /// once its stamp changed or the size is older than [`FOLDER_FRESH`].
    folders: Vec<(PathBuf, Option<FolderSize>)>,
    estimates: Vec<(PathBuf, String, Vec<PathBuf>)>,
    dependency_sizes: HashMap<String, u64>,
    /// What the walk budget and [`Sized::took`] count: awake time, so a
    /// pass the PC slept through does not rest sizing for many hours.
    awake: AwakeClock,
}

/// What [`Sizing::run`] measured.
pub struct Sized {
    /// Walked again (`Some`) or found unchanged (`None`).
    folders: Vec<(PathBuf, Option<FolderSize>)>,
    /// Folders that are gone: forgotten.
    gone: Vec<PathBuf>,
    /// Not walked within [`WALK_BUDGET`]: wanted next pass.
    left: Vec<PathBuf>,
    estimates: Vec<((PathBuf, String, bool), u64)>,
    dependency_sizes: HashMap<String, u64>,
    /// Folders walked, entries read, and how long the pass took (awake).
    walked: usize,
    entries: u64,
    took: Duration,
}

impl Sizing {
    pub fn run(self) -> Sized {
        self.run_at(Instant::now())
    }

    /// [`Sizing::run`] with sizes aged as of `now`. Tests pass a later
    /// `now` rather than an earlier `measured`: on Windows an `Instant` an
    /// hour back does not exist on a PC booted within the hour.
    fn run_at(mut self, now: Instant) -> Sized {
        let started = awake::stopwatch(&self.awake);
        let entries_before = worktrees::entries_walked();
        let mut folders = Vec::new();
        let mut gone = Vec::new();
        let mut left = Vec::new();
        let mut walked = 0;
        for (folder, known) in self.folders {
            if !folder.exists() {
                gone.push(folder);
                continue;
            }
            if let Some(known) =
                known.filter(|known| now.saturating_duration_since(known.measured) < FOLDER_FRESH)
            {
                if Stamp::of(&folder, &known.cache_dirs) == known.stamp {
                    folders.push((folder, None));
                    continue;
                }
            }
            // At least one folder a pass, so each gets its turn.
            if walked > 0 && started.awake() >= WALK_BUDGET {
                left.push(folder);
                continue;
            }
            walked += 1;
            let size = measure_folder(&folder);
            folders.push((folder, Some(size)));
        }
        let estimates = self
            .estimates
            .iter()
            .map(|(repo, rev, sources)| {
                let bytes = estimate_checkout(repo, rev, sources, &mut self.dependency_sizes);
                ((repo.clone(), rev.clone(), !sources.is_empty()), bytes)
            })
            .collect();
        Sized {
            folders,
            gone,
            left,
            estimates,
            dependency_sizes: self.dependency_sizes,
            walked,
            entries: worktrees::entries_walked() - entries_before,
            took: started.awake(),
        }
    }
}

/// Link-safe size of `folder` and the part of it in build caches, each
/// file read once (the caches were read twice: alone, then with the rest),
/// with the stamp it had before.
pub(crate) fn measure_folder(folder: &Path) -> FolderSize {
    let cache_dirs = worktrees::build_caches(folder);
    let stamp = Stamp::of(folder, &cache_dirs);
    let caches: u64 = cache_dirs
        .iter()
        .map(|cache| worktrees::tree_size_link_safe(cache))
        .sum();
    remember_cache_size(folder, caches);
    let rest = worktrees::tree_size_except(folder, &cache_dirs);
    let now = Instant::now();
    FolderSize {
        bytes: rest.saturating_add(caches),
        caches,
        cache_dirs,
        stamp,
        measured: now,
        checked: now,
    }
}

/// How long a checkout's measured build caches stand for it in
/// [`estimate_checkout`]: they grow over hours, and it is an estimate.
const CACHE_SIZE_FRESH: Duration = Duration::from_secs(30 * 60);

/// Build-cache sizes measured lately, by checkout.
static CACHE_SIZES: LazyLock<Mutex<HashMap<PathBuf, (u64, Instant)>>> =
    LazyLock::new(Default::default);

/// None is not remembered: an empty cache is quick to measure, and the
/// first build fills it.
fn remember_cache_size(checkout: &Path, bytes: u64) {
    let mut sizes = CACHE_SIZES.lock().unwrap_or_else(PoisonError::into_inner);
    if bytes == 0 {
        sizes.remove(checkout);
    } else {
        sizes.insert(checkout.to_path_buf(), (bytes, Instant::now()));
    }
}

/// How many checkouts whose cache size went stale one estimate walks
/// again; the others' last size stands until a later estimate.
const CACHE_WALKS_PER_ESTIMATE: usize = 2;

/// The smallest build caches a checkout of `installed_in` holds, each
/// measured at most every [`CACHE_SIZE_FRESH`]. Each new checkout walked
/// every other checkout's caches (16 GB of `.angular` each in booking): 84%
/// of a core on the prepare thread; and once their sizes went stale every
/// estimate walked all of them again (dozens of plan checkouts of a repo).
fn caches_estimate(installed_in: &[PathBuf]) -> u64 {
    let known: Vec<Option<(u64, Instant)>> = {
        let sizes = CACHE_SIZES.lock().unwrap_or_else(PoisonError::into_inner);
        installed_in
            .iter()
            .map(|dir| sizes.get(dir).copied())
            .collect()
    };
    let mut walks = 0;
    installed_in
        .iter()
        .zip(known)
        .map(|(dir, known)| match known {
            Some((bytes, at)) if at.elapsed() < CACHE_SIZE_FRESH => bytes,
            Some((bytes, _)) if walks >= CACHE_WALKS_PER_ESTIMATE => bytes,
            // Unknown is no cache (quick to find) or a first measure.
            _ => {
                if known.is_some() {
                    walks += 1;
                }
                let bytes = worktrees::cache_size(dir);
                remember_cache_size(dir, bytes);
                bytes
            }
        })
        .filter(|size| *size > 0)
        .min()
        .unwrap_or(0)
}

/// Estimated size of a new checkout of `rev`: its tracked blobs, the
/// installed dependencies, measured link-safely in a checkout with the same
/// lockfiles and cached per lockfile hash in `dependency_sizes`, and the
/// build caches a worker grows there: the smallest a checkout of
/// `installed_in` holds (a Cargo `target` or `.angular` is often larger
/// than everything else together).
pub(crate) fn estimate_checkout(
    repo: &Path,
    rev: &str,
    installed_in: &[PathBuf],
    dependency_sizes: &mut HashMap<String, u64>,
) -> u64 {
    let tracked = worktrees::tracked_size(repo, rev).unwrap_or(0);
    let caches = caches_estimate(installed_in);
    tracked
        .saturating_add(caches)
        .saturating_add(dependencies_estimate(
            repo,
            rev,
            installed_in,
            dependency_sizes,
        ))
}

/// The installed dependencies part of [`estimate_checkout`].
fn dependencies_estimate(
    repo: &Path,
    rev: &str,
    installed_in: &[PathBuf],
    dependency_sizes: &mut HashMap<String, u64>,
) -> u64 {
    // Nothing installed counts: no lockfiles to read.
    if installed_in.is_empty() {
        return 0;
    }
    let Some(key) = worktrees::lockfile_key(repo, rev) else {
        return 0;
    };
    if let Some(&size) = dependency_sizes.get(&key) {
        return size;
    }
    for dir in installed_in {
        if worktrees::checkout_lockfile_key(dir).as_deref() == Some(key.as_str()) {
            let size = worktrees::dependency_size(dir);
            if size > 0 {
                dependency_sizes.insert(key, size);
                return size;
            }
        }
    }
    // No install of these exact lockfiles: any install is a better
    // guess than none, but it isn't cached.
    installed_in
        .iter()
        .map(|dir| worktrees::dependency_size(dir))
        .find(|size| *size > 0)
        .unwrap_or(0)
}

/// Too little free space on the worktree volume.
#[derive(Debug, Clone)]
pub(crate) struct DiskShortage {
    pub root: PathBuf,
    pub free: u64,
    pub needed: u64,
}

/// Why a worker checkout could not be prepared.
#[derive(Debug)]
pub(crate) enum CheckoutError {
    Failed(String),
    /// Nothing was created; the stage waits for disk space.
    LowDisk(DiskShortage),
}

impl From<String> for CheckoutError {
    fn from(error: String) -> Self {
        Self::Failed(error)
    }
}

impl From<DiskShortage> for CheckoutError {
    fn from(shortage: DiskShortage) -> Self {
        Self::LowDisk(shortage)
    }
}

impl std::fmt::Display for CheckoutError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Failed(error) => f.write_str(error),
            Self::LowDisk(shortage) => write!(
                f,
                "waiting for disk space: {} free on {}, {} needed",
                gib(shortage.free),
                shortage.root.display(),
                gib(shortage.needed)
            ),
        }
    }
}

/// What a free-space check reads under the daemon lock; the probe and any
/// missing estimate run outside it (`prepare::ensure_disk_space`).
pub(crate) struct DiskInputs {
    pub root: PathBuf,
    probe: FreeSpaceProbe,
    pub reserve: u64,
    /// A recent estimate of the checkout (serving), else measured.
    pub estimate: Option<u64>,
    /// Installed checkouts the estimate is measured against.
    pub sources: Vec<PathBuf>,
    pub dependency_sizes: HashMap<String, u64>,
}

impl DiskInputs {
    /// Free bytes on the volume of the worktree root, probed at its nearest
    /// existing ancestor (the root is created with the first worktree).
    pub fn free_bytes(&self) -> Option<u64> {
        let existing = self.root.ancestors().find(|path| path.exists())?;
        (self.probe)(existing)
    }
}

/// Free bytes a new checkout of `estimate` bytes needs: its size and half
/// again for what a worker grows there, plus the reserve.
pub(crate) fn needed_bytes(estimate: u64, reserve: u64) -> u64 {
    (estimate.saturating_mul(3) / 2).saturating_add(reserve)
}

pub(crate) fn gib(bytes: u64) -> String {
    format!("{:.1} GiB", bytes as f64 / (1u64 << 30) as f64)
}

/// A worker worktree of a plan and every attempt that recorded it: a
/// recycled checkout serves several attempts over time.
pub(crate) struct WorkerCheckout {
    pub(crate) path: PathBuf,
    pub(crate) users: Vec<StageAttempt>,
}

impl WorkerCheckout {
    /// The attempt whose branch the checkout has checked out now (it was
    /// recycled to it last), else the last one recorded. A multi-repo
    /// mirror root is no checkout itself: its first repo checkout tells.
    pub(crate) fn owner(&self) -> &StageAttempt {
        let probe = self
            .users
            .last()
            .and_then(|user| Daemon::plan_checkout(user))
            .and_then(|checkout| checkout.repos.first())
            .map_or_else(|| self.path.clone(), |repo| PathBuf::from(&repo.path));
        let current = worktrees::current_branch(&probe);
        self.users
            .iter()
            .rev()
            .find(|user| {
                current.as_deref() == Daemon::plan_checkout(user).map(|c| c.branch.as_str())
            })
            .unwrap_or_else(|| self.users.last().expect("at least one user"))
    }
}

fn active(attempt: &StageAttempt) -> bool {
    matches!(
        attempt.status,
        AttemptStatus::Created | AttemptStatus::Running
    )
}

pub(crate) fn same_path(a: &Path, b: &Path) -> bool {
    if cfg!(windows) {
        a.to_string_lossy()
            .replace('/', "\\")
            .eq_ignore_ascii_case(&b.to_string_lossy().replace('/', "\\"))
    } else {
        a == b
    }
}

impl Daemon {
    /// Replace the daemon-wide default worktree root (tests, harnesses).
    pub fn set_worktree_root(&mut self, root: impl Into<PathBuf>) {
        self.worktree_root = root.into();
    }

    /// Replace the free-space probe (tests, harnesses).
    pub fn set_free_space_probe(
        &mut self,
        probe: impl Fn(&Path) -> Option<u64> + Send + Sync + 'static,
    ) {
        self.free_space = Arc::new(probe);
    }

    pub(crate) fn run_by_id(&self, run_id: &RunId) -> Option<Run> {
        self.journal
            .runs()
            .ok()?
            .into_iter()
            .find(|run| run.id == *run_id)
    }

    /// The workspace settings of `run`, defaults applied.
    pub(crate) fn workspace_settings_of(&self, run: &Run) -> WorkspaceSettings {
        let key = workspace_key(&run.root, &run.id);
        self.journal
            .workspace_settings()
            .unwrap_or_default()
            .into_iter()
            .find(|settings| settings.workspace_id == key)
            .unwrap_or(WorkspaceSettings {
                workspace_id: key,
                ..Default::default()
            })
    }

    /// The settings of `workspace_id`, defaults applied.
    pub(crate) fn settings_of_workspace(
        &self,
        workspace_id: &str,
    ) -> Result<WorkspaceSettings, DaemonError> {
        Ok(self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id: workspace_id.to_string(),
                ..Default::default()
            }))
    }

    fn configured_root(settings: &WorkspaceSettings) -> Option<PathBuf> {
        settings
            .worktree_root
            .as_deref()
            .map(str::trim)
            .filter(|root| !root.is_empty())
            .map(PathBuf::from)
    }

    /// The folder holding `sambl-plans/` and `sambl-worktrees/` for new
    /// worktrees of `run_id`: the workspace's `worktree_root`, else the
    /// daemon's default root (see [`default_worktree_root`]).
    pub(crate) fn worktree_base(&self, run_id: &RunId) -> PathBuf {
        match self.run_by_id(run_id) {
            Some(run) => self.worktree_base_of(&run),
            None => self.worktree_root.clone(),
        }
    }

    /// [`Self::worktree_base`] of `run`, journaled or not yet.
    pub(crate) fn worktree_base_of(&self, run: &Run) -> PathBuf {
        Self::configured_root(&self.workspace_settings_of(run))
            .unwrap_or_else(|| self.worktree_root.clone())
    }

    /// Every folder that may hold this daemon's worktrees: the default
    /// root, `%TEMP%` (the default before) and every configured root.
    pub(crate) fn worktree_bases(&self) -> Vec<PathBuf> {
        let mut bases = vec![self.worktree_root.clone()];
        let temp = temp_worktree_base();
        if !same_path(&bases[0], &temp) {
            bases.push(temp);
        }
        for settings in self.journal.workspace_settings().unwrap_or_default() {
            if let Some(root) = Self::configured_root(&settings) {
                if !bases.iter().any(|base| same_path(base, &root)) {
                    bases.push(root);
                }
            }
        }
        bases
    }

    /// Free bytes on the volume of `root`, probed at its nearest existing
    /// ancestor (the root is created with the first worktree).
    fn free_bytes_at(&self, root: &Path) -> Option<u64> {
        let existing = root.ancestors().find(|path| path.exists())?;
        (self.free_space)(existing)
    }

    fn reserve_of(&self, run_id: &RunId) -> u64 {
        self.run_by_id(run_id)
            .map_or(DEFAULT_MIN_FREE_BYTES, |run| {
                self.workspace_settings_of(&run).reserve()
            })
    }

    /// Checkouts whose installed dependencies stand in for a new one's: the
    /// plan worktrees of plans on the same root, then the user's checkout.
    fn dependency_sources(&self, run_id: &RunId, repo: &Path) -> Vec<PathBuf> {
        let runs = self.journal.runs().unwrap_or_default();
        let root = runs
            .iter()
            .find(|run| run.id == *run_id)
            .map(|run| run.root.clone())
            .unwrap_or_default();
        let mut sources: Vec<PathBuf> = runs
            .iter()
            .filter(|run| run.id == *run_id || (!root.is_empty() && run.root == root))
            .flat_map(|run| {
                run.branches
                    .iter()
                    .map(|plan| PathBuf::from(&plan.worktree))
            })
            .filter(|path| path.exists())
            .collect();
        sources.push(repo.to_path_buf());
        sources
    }

    /// A recent estimate of a new checkout of `rev` (see `estimate_checkout`).
    /// Serving only: the maintenance thread refreshes it outside the lock;
    /// direct callers measure every time.
    fn cached_estimate(&mut self, repo: &Path, rev: &str, installed_in: &[PathBuf]) -> Option<u64> {
        if !self.serving {
            return None;
        }
        let key = (
            repo.to_path_buf(),
            rev.to_string(),
            !installed_in.is_empty(),
        );
        let cached = self
            .sizes
            .estimates
            .get_mut(&key)
            .filter(|cached| cached.measured.elapsed() < ESTIMATE_TTL)?;
        cached.used = Instant::now();
        cached.sources = installed_in.to_vec();
        Some(cached.bytes)
    }

    /// Keep what an estimate measured: the dependency sizes, and serving,
    /// the estimate itself.
    pub(crate) fn store_estimate(
        &mut self,
        repo: &Path,
        rev: &str,
        sources: Vec<PathBuf>,
        bytes: u64,
        dependency_sizes: HashMap<String, u64>,
    ) {
        self.dependency_sizes.extend(dependency_sizes);
        if !self.serving {
            return;
        }
        let now = Instant::now();
        self.sizes.estimates.insert(
            (repo.to_path_buf(), rev.to_string(), !sources.is_empty()),
            CachedEstimate {
                sources,
                bytes,
                measured: now,
                used: now,
            },
        );
    }

    /// What a free-space check for a new checkout of `rev` in `repo` (or,
    /// for `None`, the reserve alone) reads under the lock.
    pub(crate) fn disk_inputs(
        &mut self,
        run_id: &RunId,
        checkout: Option<(&Path, &str)>,
        dependencies: bool,
    ) -> DiskInputs {
        let root = self.worktree_base(run_id);
        let reserve = self.reserve_of(run_id);
        let (estimate, sources) = match checkout {
            Some((repo, rev)) => {
                let sources = if dependencies {
                    self.dependency_sources(run_id, repo)
                } else {
                    Vec::new()
                };
                (self.cached_estimate(repo, rev, &sources), sources)
            }
            None => (None, Vec::new()),
        };
        let dependency_sizes = if checkout.is_some() && estimate.is_none() {
            self.dependency_sizes.clone()
        } else {
            HashMap::new()
        };
        DiskInputs {
            root,
            probe: Arc::clone(&self.free_space),
            reserve,
            estimate,
            sources,
            dependency_sizes,
        }
    }

    /// [`crate::prepare::ensure_disk_space`] for a checkout of `rev` that installs no
    /// dependencies (a session worktree): only its tracked files count, so
    /// no lockfiles are read and no `node_modules` is measured.
    pub(crate) fn ensure_disk_space_tracked(
        &mut self,
        run_id: &RunId,
        repo: &Path,
        rev: &str,
    ) -> Result<(), DiskShortage> {
        crate::prepare::ensure_space_for(self, run_id, Some((repo, rev)), false)
    }

    /// Raise (or refresh) the plan's `low-disk` item. `waiting`: a stage of
    /// the plan waits for space for a new worktree; otherwise running
    /// workers took free space below the reserve.
    pub(crate) fn raise_low_disk(
        &mut self,
        run_id: &RunId,
        stage_id: Option<&StageId>,
        shortage: &DiskShortage,
        waiting: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let reserve = self.reserve_of(run_id);
        let label = if waiting {
            format!(
                "Waiting for disk space: {} free on the worktree volume ({}), a new worktree needs {} (estimated size × 1.5 + {} reserve). Free space, prune worktrees, or move worktrees to another drive (worktree_root)",
                gib(shortage.free),
                shortage.root.display(),
                gib(shortage.needed),
                gib(reserve)
            )
        } else {
            format!(
                "Low disk space: {} free on the worktree volume ({}), below the {} reserve. New workers wait until space is freed",
                gib(shortage.free),
                shortage.root.display(),
                gib(reserve)
            )
        };
        let id = low_disk_attention_id(run_id);
        let existing = self
            .journal
            .attention()?
            .into_iter()
            .find(|item| item.id == id && item.label == label);
        // Serving, sizes arrive from the maintenance thread: an item listed
        // before they did is refreshed once they have.
        if !self.serving && existing.is_some() {
            return Ok(Vec::new());
        }
        let worktrees = self.reclaimable_worktrees();
        if existing.is_some_and(|item| item.worktrees == worktrees) {
            return Ok(Vec::new());
        }
        Ok(vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id,
                label,
                run_id: Some(run_id.clone()),
                kind: Some(ATTENTION_LOW_DISK.into()),
                stage_id: stage_id.cloned(),
                free_bytes: Some(shortage.free),
                needed_bytes: Some(shortage.needed),
                worktrees,
                ..Default::default()
            },
        })?])
    }

    /// Record why a created, not yet launched attempt waits.
    pub(crate) fn set_waiting_reason(
        &mut self,
        attempt: &StageAttempt,
        reason: String,
    ) -> Result<Vec<u64>, DaemonError> {
        if attempt.exit_reason.as_deref() == Some(reason.as_str()) {
            return Ok(Vec::new());
        }
        let mut attempt = attempt.clone();
        attempt.exit_reason = Some(reason);
        Ok(vec![self
            .journal
            .append(&Event::AttemptCreated { attempt })?])
    }

    /// The largest worktrees of this daemon not in use by a running
    /// worker, measured without following links.
    fn reclaimable_worktrees(&mut self) -> Vec<WorktreeEntry> {
        let attempts = self.journal.attempts().unwrap_or_default();
        let runs = self.journal.runs().unwrap_or_default();
        let stale: Vec<WorktreeEntry> = self
            .journal
            .attention()
            .unwrap_or_default()
            .into_iter()
            .find(|item| item.id == STALE_WORKTREES_ATTENTION_ID)
            .map(|item| item.worktrees)
            .unwrap_or_default();
        let in_use: Vec<PathBuf> = attempts
            .iter()
            .filter(|attempt| active(attempt))
            .filter_map(|attempt| attempt.worktree.as_ref())
            .map(|checkout| PathBuf::from(&checkout.path))
            .collect();
        let mut entries = Vec::new();
        for folder in self.worktree_folders() {
            if in_use.iter().any(|path| same_path(path, &folder)) {
                // A worker changes it: measured again once it is free.
                self.sizes.folders.remove(&folder);
                continue;
            }
            let plan = runs.iter().find(|run| {
                run.branches
                    .iter()
                    .any(|plan| same_path(Path::new(&plan.worktree), &folder))
            });
            let reason = if let Some(entry) = stale
                .iter()
                .find(|entry| same_path(Path::new(&entry.path), &folder))
            {
                entry.reason.clone()
            } else if let Some(run) = plan {
                format!(
                    "plan checkout of '{}'; removed when the plan is archived",
                    run.title
                )
            } else {
                "finished worker checkout kept for recycling".into()
            };
            let size = self.folder_size(&folder);
            entries.push(WorktreeEntry {
                path: folder.to_string_lossy().into_owned(),
                run_id: plan.map(|run| run.id.clone()),
                reason,
                bytes: size.map(|(bytes, _)| bytes),
                cache_bytes: size.map(|(_, caches)| caches),
                ..Default::default()
            });
        }
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.bytes));
        entries.truncate(RECLAIMABLE_LISTED);
        // The biggest scratch folders, listed even when worktrees are bigger.
        let scratch = self.scratch_worktree_entries();
        entries.extend(scratch.into_iter().take(SCRATCH_LISTED));
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.bytes));
        entries
    }

    /// Every folder under `sambl-worktrees/<inst>/` and `sambl-plans/<inst>/`
    /// of every worktree base.
    fn worktree_folders(&self) -> Vec<PathBuf> {
        worktree_folders_in(&self.worktree_bases(), &self.instance_id)
    }

    /// Link-safe size of `folder` and the part in build caches. Serving,
    /// only a size the maintenance thread measured; an unknown one is
    /// measured on its next round.
    fn folder_size(&mut self, folder: &Path) -> Option<(u64, u64)> {
        if !self.serving {
            let size = measure_folder(folder);
            return Some((size.bytes, size.caches));
        }
        let size = self
            .sizes
            .folders
            .get(folder)
            .map(|size| (size.bytes, size.caches));
        if size.is_none() {
            self.sizes.wanted.insert(folder.to_path_buf());
        }
        size
    }

    /// Serving: when the free-space check is due, what it will read, to be
    /// measured outside the lock ([`Sizing::run`]) before `apply_sizing`
    /// runs the check.
    pub fn take_sizing(&mut self) -> Option<Sizing> {
        if self
            .last_disk_check
            .is_some_and(|at| at.elapsed() < DISK_CHECK_INTERVAL)
        {
            return None;
        }
        self.sizes
            .estimates
            .retain(|_, cached| cached.used.elapsed() < ESTIMATE_KEEP);
        self.sizes
            .folders
            .retain(|_, size| size.measured.elapsed() < FOLDER_KEEP);
        // The last pass was long: only the free-space check this time.
        if self
            .sizes
            .rest_until
            .is_some_and(|until| Instant::now() < until)
        {
            return Some(Sizing {
                folders: Vec::new(),
                estimates: Vec::new(),
                dependency_sizes: HashMap::new(),
                awake: self.checks.awake.clone(),
            });
        }
        let low_disk = self.journal.attention().is_ok_and(|items| {
            items
                .iter()
                .any(|item| item.kind.as_deref() == Some(ATTENTION_LOW_DISK))
        });
        let mut folders: Vec<(PathBuf, Option<FolderSize>)> = self
            .sizes
            .wanted
            .drain()
            .map(|folder| (folder, None))
            .collect();
        // Listed sizes only matter while a low-disk item shows them. Walking
        // every checkout with its build caches takes many minutes on a full,
        // busy disk (2026-11-01: back to back while the low-disk item
        // showed; 2026-11-24: 85% of a core): a listed folder is looked at
        // now and then, and walked again only once it changed
        // ([`Sizing::run`]), the longest unchecked first.
        if low_disk {
            let mut due: Vec<(&PathBuf, &FolderSize)> = self
                .sizes
                .folders
                .iter()
                .filter(|(_, size)| size.checked.elapsed() >= FOLDERS_TTL)
                .collect();
            due.sort_by_key(|(_, size)| size.checked);
            folders.extend(
                due.into_iter()
                    .map(|(folder, size)| (folder.clone(), Some(size.clone()))),
            );
        }
        let estimates = self
            .sizes
            .estimates
            .iter()
            .filter(|(_, cached)| {
                let every = if low_disk {
                    FOLDERS_TTL
                } else {
                    ESTIMATE_TTL / 2
                };
                cached.measured.elapsed() >= every
            })
            .map(|((repo, rev, _), cached)| (repo.clone(), rev.clone(), cached.sources.clone()))
            .collect();
        Some(Sizing {
            folders,
            estimates,
            dependency_sizes: self.dependency_sizes.clone(),
            awake: self.checks.awake.clone(),
        })
    }

    /// Store what [`Sizing::run`] measured, then run the free-space check.
    pub fn apply_sizing(&mut self, sized: Sized) -> Result<Vec<u64>, DaemonError> {
        let now = Instant::now();
        for (folder, size) in sized.folders {
            match size {
                Some(size) => {
                    self.sizes.folders.insert(folder, size);
                }
                None => {
                    if let Some(known) = self.sizes.folders.get_mut(&folder) {
                        known.checked = now;
                    }
                }
            }
        }
        for folder in &sized.gone {
            self.sizes.folders.remove(folder);
        }
        self.sizes.wanted.extend(sized.left);
        self.note_sizing_pass(sized.walked, sized.entries, sized.took);
        for (key, bytes) in sized.estimates {
            if let Some(cached) = self.sizes.estimates.get_mut(&key) {
                cached.bytes = bytes;
                cached.measured = now;
            }
        }
        self.dependency_sizes.extend(sized.dependency_sizes);
        self.check_disk_space()
    }

    /// After a long sizing pass: rest so sizing keeps to its share of a
    /// core, and log it (one line an hour, counting the slow passes since).
    fn note_sizing_pass(&mut self, walked: usize, entries: u64, took: Duration) {
        let rest = took * (100 - WALK_SHARE_PERCENT) / WALK_SHARE_PERCENT;
        // Passes are a minute apart anyway.
        if rest >= DISK_CHECK_INTERVAL {
            self.sizes.rest_until = Some(Instant::now() + rest);
        }
        if took < SLOW_PASS {
            return;
        }
        self.sizes.slow_passes += 1;
        if self
            .sizes
            .slow_logged
            .is_some_and(|at| at.elapsed() < SLOW_PASS_LOG_EVERY)
        {
            return;
        }
        tracing::warn!(
            folders = walked,
            entries,
            ms = took.as_millis() as u64,
            slow_passes = self.sizes.slow_passes,
            rest_s = rest.as_secs(),
            "disk sizing pass was slow"
        );
        self.sizes.slow_passes = 0;
        self.sizes.slow_logged = Some(Instant::now());
    }

    /// Run the free-space check at most every minute (from `poll_exits`).
    pub(crate) fn check_disk_space_periodically(&mut self) -> Result<Vec<u64>, DaemonError> {
        if self
            .last_disk_check
            .is_some_and(|at| at.elapsed() < DISK_CHECK_INTERVAL)
        {
            return Ok(Vec::new());
        }
        self.check_disk_space()
    }

    /// The free-space check. A plan with running workers whose volume fell
    /// below the reserve gets a `low-disk` item, and its next dispatch waits
    /// at the reserve. A plan with an open item is retried: its stage
    /// waiting for space is dispatched again, and an item nothing waits on
    /// clears once space is back.
    pub fn check_disk_space(&mut self) -> Result<Vec<u64>, DaemonError> {
        self.last_disk_check = Some(Instant::now());
        let mut seqs = Vec::new();
        let open: HashSet<String> = self
            .journal
            .attention()?
            .into_iter()
            .filter(|item| item.kind.as_deref() == Some(ATTENTION_LOW_DISK))
            .map(|item| item.id)
            .collect();
        let mut attempts = self.journal.attempts()?;
        for run in self.journal.runs()? {
            let working = attempts.iter().any(|attempt| {
                attempt.run_id == run.id && attempt.agent_id.is_some() && active(attempt)
            });
            let id = low_disk_attention_id(&run.id);
            let is_open = open.contains(&id);
            if !working && !is_open {
                continue;
            }
            let root = self.worktree_base(&run.id);
            let Some(free) = self.free_bytes_at(&root) else {
                continue;
            };
            let waiting = attempts
                .iter()
                .rev()
                .find(|attempt| {
                    attempt.run_id == run.id
                        && attempt.status == AttemptStatus::Created
                        && attempt.agent_id.is_none()
                })
                .cloned();
            if let (true, false, Some(attempt)) = (is_open, run.paused, waiting) {
                // The dispatch checks again: it clears the item or refreshes it.
                // Reconciling also starts the parallel peers held behind it.
                if run.settings.start_policy == StartPolicy::Manual {
                    let stage = self.stage_for_run(&run.id, &attempt.stage_id)?;
                    seqs.extend(self.dispatch_stage(&run.id, &stage)?);
                } else {
                    seqs.extend(self.reconcile_runnable_stage(&run.id)?);
                }
                attempts = self.journal.attempts()?;
                continue;
            }
            let reserve = self.workspace_settings_of(&run).reserve();
            if free < reserve {
                if working {
                    let shortage = DiskShortage {
                        root,
                        free,
                        needed: reserve,
                    };
                    seqs.extend(self.raise_low_disk(&run.id, None, &shortage, false)?);
                }
            } else if is_open {
                seqs.extend(self.clear_attention(&id)?);
            }
        }
        Ok(seqs)
    }

    /// Worker worktrees of single-repo plan attempts, each with the attempts
    /// using it. Multi-repo mirrors are swept separately and never recycled.
    pub(crate) fn worker_checkouts(attempts: &[StageAttempt]) -> Vec<WorkerCheckout> {
        Self::checkouts_where(attempts, |checkout| checkout.repos.is_empty())
    }

    /// Isolated multi-repo worker mirrors, each with the attempts using it.
    pub(crate) fn worker_mirrors(attempts: &[StageAttempt]) -> Vec<WorkerCheckout> {
        Self::checkouts_where(attempts, |checkout| !checkout.repos.is_empty())
    }

    fn checkouts_where(
        attempts: &[StageAttempt],
        keep: impl Fn(&AttemptWorktree) -> bool,
    ) -> Vec<WorkerCheckout> {
        let mut checkouts: Vec<WorkerCheckout> = Vec::new();
        for attempt in attempts {
            let Some(checkout) =
                Self::plan_checkout(attempt).filter(|c| !c.in_plan_worktree() && keep(c))
            else {
                continue;
            };
            let path = PathBuf::from(&checkout.path);
            match checkouts
                .iter_mut()
                .find(|known| same_path(&known.path, &path))
            {
                Some(known) => known.users.push(attempt.clone()),
                None => checkouts.push(WorkerCheckout {
                    path,
                    users: vec![attempt.clone()],
                }),
            }
        }
        checkouts
    }

    /// In use by an attempt or its live agent, or being removed by a sweep
    /// outside the lock: not recyclable.
    pub(crate) fn checkout_in_use(&self, checkout: &WorkerCheckout) -> bool {
        self.being_removed(&checkout.path)
            || checkout.users.iter().any(|user| {
                active(user)
                    || user
                        .agent_id
                        .as_ref()
                        .is_some_and(|agent| self.ptys.contains_key(&agent.0))
            })
    }

    /// How many worker worktrees a plan may keep: its widest parallel
    /// group (at least one), capped at its worker cap (`worker_cap`).
    fn plan_width(run: &Run, stages: &[Stage]) -> usize {
        let mut groups: HashMap<&str, usize> = HashMap::new();
        for stage in stages
            .iter()
            .filter(|stage| run.pipeline.stages.contains(&stage.id))
        {
            if let Some(group) = stage.parallel_group.as_deref() {
                *groups.entry(group).or_default() += 1;
            }
        }
        groups
            .values()
            .copied()
            .max()
            .unwrap_or(1)
            .clamp(1, crate::worker_cap(&run.settings))
    }

    /// Whether a plan may still dispatch work that could recycle a checkout.
    fn plan_going(run: &Run, stages: &[Stage]) -> bool {
        !run.archived
            && stages.iter().any(|stage| {
                run.pipeline.stages.contains(&stage.id)
                    && !matches!(stage.status, StageStatus::Done | StageStatus::Skipped)
            })
    }

    /// Remove isolated checkouts that are safe to remove and report the rest
    /// (`stale-worktrees`). Runs on startup, after every worker completion,
    /// on archive and when disk space runs low. On Windows a checkout cannot
    /// be deleted while its worker still runs in it, so removal is simply
    /// retried by the next sweep.
    ///
    /// Removed: worker worktrees merged into their plan branch beyond the
    /// plan's recycle pool (none once the plan is finished or archived),
    /// legacy checkouts merged into HEAD, and clean plan worktrees of
    /// archived plans (with the plan branch, once landed). Only reported:
    /// kept checkouts of cancelled attempts whose stage later succeeded,
    /// unreferenced folders, and anything with unmerged or uncommitted work.
    ///
    /// Inline, under the lock. A serving daemon sweeps after worker
    /// completions outside it instead (`sweep_soon`, `take_sweep`).
    pub(crate) fn sweep_merged_worktrees(&mut self) -> Vec<u64> {
        self.sweep_now(false)
    }

    /// [`Self::sweep_merged_worktrees`]; `short_of_space`: the build caches
    /// of every checkout not in use above the threshold go, idle or not.
    pub(crate) fn sweep_now(&mut self, short_of_space: bool) -> Vec<u64> {
        let Some(mut sweep) = self.sweep_job() else {
            return Vec::new();
        };
        sweep.short_of_space = short_of_space;
        let outcome = sweep.run(&mut Unclaimed(&self.removing));
        self.apply_sweep(outcome)
    }

    /// A worker finished or exited, or a plan was archived: sweep now, or,
    /// serving, have the maintenance thread sweep outside the lock (`take_sweep`).
    pub(crate) fn sweep_soon(&mut self) -> Vec<u64> {
        if self.serving {
            self.sweep_due = true;
            Vec::new()
        } else {
            self.sweep_merged_worktrees()
        }
    }

    /// The sweep owed since `sweep_soon`, for [`Sweep::run`] outside the
    /// lock with [`Daemon::claim_removal`] claims; then `apply_sweep`.
    /// Serving, at least one sweep an hour is owed ([`PERIODIC_SWEEP`]).
    pub fn take_sweep(&mut self) -> Option<Sweep> {
        let periodic = *self.last_sweep.get_or_insert_with(Instant::now);
        let due = std::mem::take(&mut self.sweep_due) || periodic.elapsed() >= PERIODIC_SWEEP;
        if !due {
            return None;
        }
        self.sweep_job()
    }

    /// Bases where checkouts of other journals are looked for: every base
    /// but `%TEMP%` (its test leftovers are not this sweep's), and under
    /// test not the folder all unit-test daemons share.
    fn orphan_bases(&self, bases: &[PathBuf]) -> Vec<PathBuf> {
        let temp = temp_worktree_base();
        let shared_test_root = temp.join("sambl-test-worktree-root");
        bases
            .iter()
            .filter(|base| {
                !same_path(base, &temp)
                    && !((cfg!(test) || crate::test_mode::active())
                        && within(base, &shared_test_root))
            })
            .cloned()
            .collect()
    }

    /// Everything a sweep reads from the journal and the live processes,
    /// taken without touching the disk.
    pub(crate) fn sweep_job(&mut self) -> Option<Sweep> {
        self.last_sweep = Some(Instant::now());
        let (Ok(attempts), Ok(runs), Ok(stages), Ok(panes), Ok(settings), Ok(checks)) = (
            self.journal.attempts(),
            self.journal.runs(),
            self.journal.stages(),
            self.journal.panes(),
            self.journal.global_settings(),
            self.journal.running_checks(),
        ) else {
            return None;
        };
        let live: HashSet<String> = self.ptys.keys().cloned().collect();
        let bases = self.worktree_bases();
        let base_of: HashMap<RunId, PathBuf> = runs
            .iter()
            .map(|run| (run.id.clone(), self.worktree_base_of(run)))
            .collect();
        let mut launched: HashMap<String, String> = panes
            .into_iter()
            .filter_map(|pane| Some((pane.id.0, pane.restart?.cwd)))
            .collect();
        let legacy = attempts
            .iter()
            .filter(|attempt| {
                Self::plan_checkout(attempt).is_none()
                    && !active(attempt)
                    && !attempt
                        .agent_id
                        .as_ref()
                        .is_some_and(|agent| live.contains(&agent.0))
            })
            .map(|attempt| {
                let run = runs.iter().find(|run| run.id == attempt.run_id);
                let base = base_of
                    .get(&attempt.run_id)
                    .cloned()
                    .unwrap_or_else(|| self.worktree_root.clone());
                let layout = self.attempt_layout_with(
                    attempt,
                    &base,
                    &bases,
                    launched.remove(&format!("pane-{}", attempt.id)),
                    Self::cwd_of(run),
                );
                (attempt.clone(), layout)
            })
            .collect();
        let fresh_plan_roots = runs
            .iter()
            .filter(|run| run.archived && !run.branches.is_empty())
            .map(|run| (run.id.clone(), self.fresh_plan_worktree_path(&run.id)))
            .collect();
        Some(Sweep {
            runs,
            stages,
            attempts,
            live,
            legacy,
            orphan_bases: self.orphan_bases(&bases),
            bases,
            instance_id: self.instance_id.clone(),
            fresh_plan_roots,
            checking: check_dirs(&checks),
            cache_trim_bytes: settings.cache_trim_bytes(),
            cache_idle: Duration::from_secs(u64::from(settings.cache_trim_idle_hours()) * 3600),
            warm: self.warm_sweep(&settings),
            checks_running: checks.iter().any(|check| !check.status.finished()),
            short_of_space: false,
            scratch: self.scratch_sweep(false),
        })
    }

    /// Record what a sweep did: the plan branches it deleted and the
    /// `stale-worktrees` report, without the entries that stopped being
    /// stale while it ran (`still_stale`).
    pub fn apply_sweep(&mut self, outcome: SweepOutcome) -> Vec<u64> {
        let mut seqs = Vec::new();
        self.sizes.scratch = outcome.scratch_sizes;
        for checkout in &outcome.trimmed {
            self.sizes.folders.remove(checkout);
        }
        for event in outcome.events {
            match self.journal.append(&event) {
                Ok(seq) => seqs.push(seq),
                Err(error) => tracing::warn!(%error, "archived plan cleanup failed"),
            }
        }
        let report = self.still_stale(outcome.report);
        match self.update_stale_report(report) {
            Ok(more) => seqs.extend(more),
            Err(error) => tracing::warn!(%error, "stale worktree report failed"),
        }
        seqs
    }

    /// Claim `path` for a sweep removing it outside the lock. Refused while
    /// an attempt that is in flight, or whose agent still runs, works in or
    /// below it, a plan with work in flight has its plan worktree there, or
    /// a check runs a command in, below or above it (`checked_in`).
    /// Granted, nothing recycles or re-attaches it until `release_removal`.
    pub fn claim_removal(&mut self, path: &Path) -> bool {
        let (Ok(attempts), Ok(runs), Ok(checks)) = (
            self.journal.attempts(),
            self.journal.runs(),
            self.journal.running_checks(),
        ) else {
            return false;
        };
        let working: HashSet<&RunId> = attempts
            .iter()
            .filter(|attempt| active(attempt))
            .map(|attempt| &attempt.run_id)
            .collect();
        let uses = |attempt: &StageAttempt| {
            attempt.worktree.as_ref().is_some_and(|checkout| {
                within(Path::new(&checkout.path), path)
                    || checkout
                        .repos
                        .iter()
                        .any(|repo| within(Path::new(&repo.path), path))
            })
        };
        let busy = attempts.iter().any(|attempt| {
            (active(attempt)
                || attempt
                    .agent_id
                    .as_ref()
                    .is_some_and(|agent| self.ptys.contains_key(&agent.0)))
                && uses(attempt)
        }) || runs.iter().any(|run| {
            working.contains(&run.id)
                && run
                    .branches
                    .iter()
                    .any(|plan| within(Path::new(&plan.worktree), path))
        });
        let busy = busy || checked_in(&check_dirs(&checks), path);
        // Any running check may have commands using the warm build's cache.
        let busy = busy
            || (checks.iter().any(|check| !check.status.finished()) && self.touches_warm_dir(path));
        // A dispatch is looking at it to recycle it, or another sweep or a
        // prune is removing it (or a folder in or around it).
        if busy || self.reserved_for_recycling(path) || self.removal_overlaps(path) {
            return false;
        }
        self.removing.insert(path.to_path_buf());
        true
    }

    /// The sweep is done removing `path`.
    pub fn release_removal(&mut self, path: &Path) {
        self.removing.retain(|claimed| !same_path(claimed, path));
    }

    /// Whether a sweep outside the lock is removing `path` or a folder
    /// holding it.
    pub(crate) fn being_removed(&self, path: &Path) -> bool {
        self.removing.iter().any(|claimed| within(path, claimed))
    }

    /// Whether a claimed removal is of `path`, a folder holding it, or a
    /// folder in it.
    fn removal_overlaps(&self, path: &Path) -> bool {
        self.removing
            .iter()
            .any(|claimed| within(path, claimed) || within(claimed, path))
    }

    /// Why a `stale-worktrees` entry is no longer one, if it isn't: it is
    /// gone, being removed, an attempt in flight or with a live agent works
    /// in it (its recorded checkout, or the folder named after it that a
    /// dispatch is still creating), the plan worktree of a plan with work in
    /// flight, or an unreferenced folder a journal record names now. Journal
    /// reads and a stat: cheap under the lock.
    pub(crate) fn not_stale_now(
        &self,
        entry: &WorktreeEntry,
        attempts: &[StageAttempt],
        runs: &[Run],
    ) -> Option<String> {
        let path = Path::new(&entry.path);
        if std::fs::symlink_metadata(path).is_err() {
            return Some("it is gone already".into());
        }
        if self.removal_overlaps(path) {
            return Some("a sweep is removing it".into());
        }
        let name = |path: &Path| {
            path.file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
        };
        let named = |other: &str| name(Path::new(other)).is_some_and(|n| name(path) == Some(n));
        let overlaps = |other: &str| {
            let other = Path::new(other);
            within(other, path) || within(path, other)
        };
        let uses = |attempt: &StageAttempt| {
            named(&format!("{}-{}", attempt.run_id.0, attempt.id))
                || attempt.worktree.as_ref().is_some_and(|checkout| {
                    overlaps(&checkout.path)
                        || checkout.repos.iter().any(|repo| overlaps(&repo.path))
                })
        };
        let working = |attempt: &StageAttempt| {
            active(attempt)
                || attempt
                    .agent_id
                    .as_ref()
                    .is_some_and(|agent| self.ptys.contains_key(&agent.0))
        };
        if let Some(attempt) = attempts
            .iter()
            .find(|attempt| working(attempt) && uses(attempt))
        {
            return Some(format!(
                "{} works in it ({})",
                attempt.id,
                if active(attempt) {
                    "in flight"
                } else {
                    "its agent is live"
                }
            ));
        }
        if let Some(run) = runs.iter().find(|run| {
            attempts
                .iter()
                .any(|attempt| attempt.run_id == run.id && active(attempt))
                && run.branches.iter().any(|plan| overlaps(&plan.worktree))
        }) {
            return Some(format!(
                "it is the plan worktree of {}, which has work in flight",
                run.id.0
            ));
        }
        if entry.reason == UNREFERENCED_REASON {
            if let Some(attempt) = attempts.iter().find(|attempt| uses(attempt)) {
                return Some(format!("{} refers to it now", attempt.id));
            }
            if let Some(run) = runs.iter().find(|run| {
                named(&run.id.0) || run.branches.iter().any(|plan| named(&plan.worktree))
            }) {
                return Some(format!("{} refers to it now", run.id.0));
            }
        }
        None
    }

    /// The entries of a sweep's `report` that are still stale. A sweep
    /// outside the lock looks at the journal and the disk as they were when
    /// it was taken, minutes before it is applied under load: meanwhile a
    /// dispatch may have created a checkout it then saw as unreferenced, and
    /// another sweep or a prune may have removed one it saw half deleted
    /// (dirty) or whole. Listing those offered a live attempt's checkout for
    /// pruning, and brought back paths a prune had just removed.
    fn still_stale(&self, report: Vec<WorktreeEntry>) -> Vec<WorktreeEntry> {
        let (Ok(attempts), Ok(runs)) = (self.journal.attempts(), self.journal.runs()) else {
            return report;
        };
        report
            .into_iter()
            .filter(|entry| match self.not_stale_now(entry, &attempts, &runs) {
                Some(why) => {
                    tracing::info!(path = %entry.path, %why, "worktree left out of the stale report");
                    false
                }
                None => true,
            })
            .collect()
    }

    /// Upsert the `stale-worktrees` item with `report`, or clear it.
    fn update_stale_report(
        &mut self,
        mut report: Vec<WorktreeEntry>,
    ) -> Result<Vec<u64>, DaemonError> {
        report.sort_by(|a, b| a.path.cmp(&b.path));
        report.dedup_by(|a, b| same_path(Path::new(&a.path), Path::new(&b.path)));
        let existing = self
            .journal
            .attention()?
            .into_iter()
            .find(|item| item.id == STALE_WORKTREES_ATTENTION_ID);
        if report.is_empty() {
            return self.clear_attention(STALE_WORKTREES_ATTENTION_ID);
        }
        if existing.is_some_and(|item| item.worktrees == report) {
            return Ok(Vec::new());
        }
        let label = format!(
            "{} worktree{} kept: {} may hold work or {} not referenced by Sambl. Prune the ones you don't need",
            report.len(),
            if report.len() == 1 { "" } else { "s" },
            if report.len() == 1 { "it" } else { "they" },
            if report.len() == 1 { "is" } else { "are" },
        );
        Ok(vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: STALE_WORKTREES_ATTENTION_ID.into(),
                label,
                kind: Some(ATTENTION_STALE_WORKTREES.into()),
                worktrees: report,
                ..Default::default()
            },
        })?])
    }

    /// Whether a later attempt of `attempt`'s stage succeeded.
    fn stage_later_succeeded(attempts: &[StageAttempt], attempt: &StageAttempt) -> bool {
        attempts.iter().any(|other| {
            other.run_id == attempt.run_id
                && other.stage_id == attempt.stage_id
                && other.number > attempt.number
                && other.status == AttemptStatus::Succeeded
        })
    }

    /// How many idle worker checkouts (or mirrors) a plan keeps to recycle:
    /// its width minus the busy ones while it still has work to dispatch
    /// and isn't on the Main policy, else none.
    fn recycle_pool(run: &Run, stages: &[Stage], busy: usize) -> usize {
        if Self::plan_going(run, stages) && run.settings.worktree_policy != WorktreePolicy::Main {
            Self::plan_width(run, stages).saturating_sub(busy)
        } else {
            0
        }
    }

    /// `WorktreePrune` under the lock throughout (not serving, tests): the
    /// served command, and a brief's Remove answer, run [`prune`] with the
    /// lock taken per look, since a big checkout takes minutes and stalled
    /// the whole daemon until its supervisor killed it.
    pub(crate) fn prune_worktrees(&mut self, paths: &[String]) -> Result<Vec<u64>, DaemonError> {
        prune(self, paths)
    }

    /// The entries of the stored `stale-worktrees` report that `paths`
    /// name, as the user saw them: no sweep (a full one ran Git in every
    /// checkout under the lock for minutes). A path the report does not
    /// list, or that is no longer stale (`not_stale_now`), is skipped with
    /// why; the rest are pruned.
    fn prune_selection(&self, paths: &[String]) -> Result<PruneSelection, DaemonError> {
        if paths.is_empty() {
            return Err(DaemonError::Rejected("worktree-prune needs paths".into()));
        }
        let listed = self.stale_listed()?;
        let (attempts, runs) = (self.journal.attempts()?, self.journal.runs()?);
        let mut selection = PruneSelection::default();
        for path in paths {
            if selection
                .requested
                .iter()
                .any(|seen| same_path(Path::new(seen), Path::new(path)))
            {
                continue;
            }
            selection.requested.push(path.clone());
            let Some(entry) = listed
                .iter()
                .find(|entry| same_path(Path::new(&entry.path), Path::new(path)))
            else {
                selection
                    .skipped
                    .push((path.clone(), "not listed as a stale worktree".into()));
                continue;
            };
            match self.not_stale_now(entry, &attempts, &runs) {
                Some(why) => selection.skipped.push((path.clone(), why)),
                None => selection.selected.push(entry.clone()),
            }
        }
        Ok(selection)
    }

    /// The stored `stale-worktrees` entries.
    fn stale_listed(&self) -> Result<Vec<WorktreeEntry>, DaemonError> {
        Ok(self
            .journal
            .attention()?
            .into_iter()
            .find(|item| item.id == STALE_WORKTREES_ATTENTION_ID)
            .map(|item| item.worktrees)
            .unwrap_or_default())
    }

    /// Right before removing `entry`: still stale, and claimed so nothing
    /// recycles, re-attaches or removes it meanwhile (`claim_removal`).
    fn prune_claim(&mut self, entry: &WorktreeEntry) -> Result<(), String> {
        let (attempts, runs) = (
            self.journal.attempts().map_err(|e| e.to_string())?,
            self.journal.runs().map_err(|e| e.to_string())?,
        );
        if let Some(why) = self.not_stale_now(entry, &attempts, &runs) {
            return Err(why);
        }
        if !self.claim_removal(Path::new(&entry.path)) {
            return Err("in use: an attempt, a check or a dispatch works there".into());
        }
        Ok(())
    }

    /// After a prune: the stored report without what was removed and what
    /// stopped being stale, so the item and its brief count and list what
    /// is left. The sweep a prune owes (merged branches, what else may go
    /// now) runs inline for a direct caller, else on the maintenance thread
    /// outside the lock (`take_sweep`). Skipped paths and failed removals
    /// are named, with what was removed.
    fn prune_finish(
        &mut self,
        selection: PruneSelection,
        removed: &[String],
        failures: Vec<String>,
        inline: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let (attempts, runs) = (self.journal.attempts()?, self.journal.runs()?);
        let left: Vec<WorktreeEntry> = self
            .stale_listed()?
            .into_iter()
            .filter(|entry| {
                !removed
                    .iter()
                    .any(|path| same_path(Path::new(path), Path::new(&entry.path)))
                    && self.not_stale_now(entry, &attempts, &runs).is_none()
            })
            .collect();
        let mut seqs = self.update_stale_report(left)?;
        if inline {
            seqs.extend(self.sweep_merged_worktrees());
        } else {
            self.sweep_due = true;
        }
        for (path, why) in &selection.skipped {
            tracing::info!(%path, %why, "stale worktree not pruned");
        }
        let mut problems: Vec<String> = selection
            .skipped
            .iter()
            .map(|(path, why)| format!("{path} kept: {why}"))
            .collect();
        problems.extend(failures);
        if problems.is_empty() {
            return Ok(seqs);
        }
        let asked = selection.requested.len();
        Err(DaemonError::Rejected(format!(
            "removed {} of {asked} selected worktree{}; {}",
            removed.len(),
            if asked == 1 { "" } else { "s" },
            problems.join("; ")
        )))
    }

    /// `WorkspaceRename`: the display name only, read-modify-write like
    /// `set_disk_settings`. The workspace id, plan roots, plan branches and
    /// worktree paths all derive from the root, so none of them change.
    pub(crate) fn rename_workspace(
        &mut self,
        workspace_id: String,
        name: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        if !self
            .journal
            .runs()?
            .iter()
            .any(|run| workspace_key(&run.root, &run.id) == workspace_id)
        {
            return Err(DaemonError::Rejected(format!(
                "unknown workspace {workspace_id}"
            )));
        }
        let name = name.trim();
        if name.chars().count() > WORKSPACE_NAME_MAX {
            return Err(DaemonError::Rejected(format!(
                "workspace name is longer than {WORKSPACE_NAME_MAX} characters"
            )));
        }
        let mut settings = self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id: workspace_id.clone(),
                ..Default::default()
            });
        // "" restores the folder name.
        let display_name = (!name.is_empty()).then(|| name.to_string());
        if settings.display_name == display_name {
            return Ok(Vec::new());
        }
        settings.display_name = display_name;
        Ok(vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?])
    }

    /// `WorkspaceSetDiskSettings`.
    pub(crate) fn set_disk_settings(
        &mut self,
        workspace_id: String,
        min_free_bytes: Option<u64>,
        worktree_root: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        if !self
            .journal
            .runs()?
            .iter()
            .any(|run| workspace_key(&run.root, &run.id) == workspace_id)
        {
            return Err(DaemonError::Rejected(format!(
                "unknown workspace {workspace_id}"
            )));
        }
        let worktree_root = worktree_root
            .map(|root| root.trim().to_string())
            .filter(|root| !root.is_empty());
        if let Some(root) = &worktree_root {
            let path = Path::new(root);
            if !path.is_absolute() {
                return Err(DaemonError::Rejected(format!(
                    "worktree root must be an absolute path: {root}"
                )));
            }
            std::fs::create_dir_all(path).map_err(|error| {
                DaemonError::Rejected(format!("cannot create worktree root {root}: {error}"))
            })?;
        }
        let mut settings = self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id: workspace_id.clone(),
                ..Default::default()
            });
        settings.min_free_bytes = min_free_bytes;
        settings.worktree_root = worktree_root;
        let mut seqs = vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?];
        // A smaller reserve or another drive may let waiting stages start.
        seqs.extend(self.check_disk_space()?);
        Ok(seqs)
    }
}

/// What a `WorktreePrune` removes and what it leaves.
#[derive(Default)]
struct PruneSelection {
    /// The distinct paths asked for.
    requested: Vec<String>,
    /// Listed and still stale.
    selected: Vec<WorktreeEntry>,
    /// Paths left on disk, with why.
    skipped: Vec<(String, String)>,
}

/// `WorktreePrune`: remove the stored `stale-worktrees` entries `paths`
/// name. The selection reads only the stored report; each removal is
/// checked again and claimed under the lock, then runs without it when
/// serving (big checkouts take minutes); the report is then cut to what is
/// left. A path not listed, no longer stale, or in use is skipped and
/// named instead of refusing the whole prune.
pub(crate) fn prune<A: crate::prepare::Access>(
    d: &mut A,
    paths: &[String],
) -> Result<Vec<u64>, DaemonError> {
    let mut selection = d.with(|d| d.prune_selection(paths))?;
    let (mut removed, mut failures) = (Vec::new(), Vec::new());
    for entry in std::mem::take(&mut selection.selected) {
        if let Err(why) = d.with(|d| d.prune_claim(&entry)) {
            selection.skipped.push((entry.path, why));
            continue;
        }
        let path = Path::new(&entry.path);
        // Tests hold a removal here to see the lock free meanwhile.
        #[cfg(test)]
        crate::prepare::test_gate::pass(path);
        let result = worktrees::prune_checkout(entry.repo.as_deref().map(Path::new), path);
        d.with(|d| d.release_removal(path));
        match result {
            Ok(()) => {
                tracing::info!(path = %entry.path, "stale worktree pruned");
                removed.push(entry.path);
            }
            Err(error) => failures.push(error),
        }
    }
    let inline = !d.outside_lock();
    d.with(|d| d.prune_finish(selection, &removed, failures, inline))
}

/// Whether `inner` is `outer` or lies below it (by path text, as recorded).
pub(crate) fn within(inner: &Path, outer: &Path) -> bool {
    let norm = |path: &Path| {
        let text = path.to_string_lossy().replace('/', "\\");
        let text = text.trim_end_matches('\\').to_string();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    let (inner, outer) = (norm(inner), norm(outer));
    inner == outer || inner.starts_with(&format!("{outer}\\"))
}

/// Where running checks run their commands.
fn check_dirs(checks: &[Check]) -> Vec<PathBuf> {
    checks
        .iter()
        .filter(|check| !check.status.finished())
        .flat_map(|check| check.commands.iter().map(|step| PathBuf::from(&step.dir)))
        .collect()
}

/// Whether a check runs a command in `path`, below it, or in a folder
/// holding it (a multi-repo plan root holds its repo checkouts).
fn checked_in(dirs: &[PathBuf], path: &Path) -> bool {
    dirs.iter()
        .any(|dir| within(dir, path) || within(path, dir))
}

/// Permission to remove a path, asked right before each removal.
pub trait RemovalClaims {
    /// Whether `path` may be removed now. A granted claim holds until
    /// `release`.
    fn claim(&mut self, path: &Path) -> bool;
    fn release(&mut self, path: &Path);
}

/// A sweep that runs under the daemon lock: nothing changes meanwhile,
/// except what a sweep outside the lock is removing (these paths).
struct Unclaimed<'a>(&'a HashSet<PathBuf>);

impl RemovalClaims for Unclaimed<'_> {
    fn claim(&mut self, path: &Path) -> bool {
        !self
            .0
            .iter()
            .any(|claimed| within(path, claimed) || within(claimed, path))
    }
    fn release(&mut self, _: &Path) {}
}

/// Remove `path` with `remove` if the claim is granted. `None`: refused,
/// the path is in use again.
fn claimed(
    claims: &mut dyn RemovalClaims,
    path: &Path,
    remove: impl FnOnce() -> Result<(), String>,
) -> Option<Result<(), String>> {
    if !claims.claim(path) {
        tracing::debug!(path = %path.display(), "sweep skipped a checkout in use again");
        return None;
    }
    let result = remove();
    claims.release(path);
    Some(result)
}

/// Whether `attempt`'s checkout is recorded as merged residue whose
/// removal is pending (`AttemptWorktree::pending_removal`).
pub(crate) fn pending_removal(attempt: &StageAttempt) -> bool {
    Daemon::plan_checkout(attempt).is_some_and(|checkout| checkout.pending_removal)
}

/// Record (`pending`) or clear the merged residue of `owner`'s checkout at
/// `path` of `repo` (empty for a multi-repo mirror).
pub(crate) fn residue_event(
    owner: &StageAttempt,
    path: &Path,
    repo: &Path,
    pending: bool,
) -> Event {
    Event::AttemptCheckoutResidue {
        attempt_id: owner.id.clone(),
        path: path.to_string_lossy().into_owned(),
        repo: repo.to_string_lossy().into_owned(),
        branch: owner
            .worktree
            .as_ref()
            .map(|checkout| checkout.branch.clone())
            .unwrap_or_default(),
        pending,
    }
}

/// Clear the residue records of `checkout`'s attempts: its folder is gone.
fn residue_cleared(checkout: &WorkerCheckout) -> impl Iterator<Item = Event> + '_ {
    checkout
        .users
        .iter()
        .filter(|user| pending_removal(user))
        .map(|user| residue_event(user, &checkout.path, Path::new(""), false))
}

/// What a sweep did that the journal must record.
pub struct SweepOutcome {
    /// `plan-branch-deleted` for landed plan branches of archived plans, and
    /// `attempt-checkout-residue` for worker checkouts whose removal was
    /// deferred or has finished.
    events: Vec<Event>,
    /// What stays on disk and why (`stale-worktrees`).
    report: Vec<WorktreeEntry>,
    /// Sizes of the scratch folders left after the janitor ran.
    scratch_sizes: HashMap<PathBuf, u64>,
    /// Checkouts whose build caches it trimmed: their listed size is gone.
    trimmed: Vec<PathBuf>,
}

/// One worktree sweep (see `Daemon::sweep_merged_worktrees`): the journal
/// state and live agents it was taken with. [`Sweep::run`] does every Git
/// check and removal without the daemon lock; each removal is claimed
/// first, so a checkout that came back into use meanwhile is left alone.
pub struct Sweep {
    runs: Vec<Run>,
    stages: Vec<Stage>,
    attempts: Vec<StageAttempt>,
    /// Agents with a live process.
    live: HashSet<String>,
    /// Finished attempts outside plan branches, with where their checkout
    /// may be.
    legacy: Vec<(StageAttempt, crate::AttemptLayout)>,
    /// Every worktree base (see `Daemon::worktree_bases`).
    bases: Vec<PathBuf>,
    /// The bases searched for checkouts other journals left behind.
    orphan_bases: Vec<PathBuf>,
    instance_id: String,
    /// Where each archived plan's plan root goes when none was recorded.
    fresh_plan_roots: HashMap<RunId, PathBuf>,
    /// Where running checks run their commands (`check_dirs`): those
    /// checkouts are in use.
    checking: Vec<PathBuf>,
    /// Build caches of an idle checkout above this many bytes are trimmed;
    /// 0 = never (`GlobalSettings::cache_trim_mb`).
    cache_trim_bytes: u64,
    /// How long a checkout of a plan with work left must see no Git
    /// activity to count as idle.
    cache_idle: Duration,
    /// The warm Rust build's cache folder and cap (`warm_build`).
    warm: crate::warm_build::WarmSweep,
    /// A check is running: the warm build's cache stays.
    checks_running: bool,
    /// Free space ran short: trim every checkout not in use, idle or not.
    pub(crate) short_of_space: bool,
    /// The scratch janitor's round.
    scratch: crate::scratch::ScratchSweep,
}

impl Sweep {
    pub fn run(&self, claims: &mut dyn RemovalClaims) -> SweepOutcome {
        let mut report = Vec::new();
        let mut events = Vec::new();
        self.sweep_landed_plan_worktrees(claims);
        self.sweep_worker_checkouts(&mut report, &mut events, claims);
        self.sweep_worker_mirrors(&mut report, &mut events, claims);
        self.sweep_legacy_checkouts(&mut report, claims);
        // Before archived plans lose their plan branches: a worker branch
        // is judged against its plan branch.
        self.prune_worker_branches();
        if let Err(error) = self.sweep_archived_plans(&mut report, &mut events, claims) {
            tracing::warn!(%error, "archived plan cleanup failed");
        }
        let trimmed = self.trim_caches(claims);
        self.trim_warm_build(claims);
        self.report_unreferenced(&mut report);
        self.report_orphans(&mut report);
        // Scratch whose owner ended (crate::scratch).
        self.scratch.run();
        SweepOutcome {
            events,
            report,
            scratch_sizes: self.scratch.measure(),
            trimmed,
        }
    }

    /// Delete the branches of settled worker attempts that are fully merged
    /// into their plan branch (`update-ref -d` at the SHA just read) and
    /// checked out nowhere: a checkout still on its branch (waiting for its
    /// merge, kept after a cancel, or dirty) keeps it. A branch with a
    /// commit its plan branch lacks is never touched, nor is any branch of
    /// a plan whose plan branch is gone, of a cancelled attempt before its
    /// stage succeeded, or of a worker on the plan branch itself. Nor is the
    /// branch of a checkout whose folder is still there unregistered (a
    /// removal that failed) until that folder is recorded as merged residue
    /// (`AttemptWorktree::pending_removal`): until then the branch is the
    /// sweep's only proof that the folder's work is merged.
    fn prune_worker_branches(&self) {
        // Per repo: its `sambl/*` branches, and its worktrees' branches and
        // paths (`None`: unknown, so nothing is deleted there).
        type Trees = Option<(HashSet<String>, Vec<PathBuf>)>;
        let mut existing: HashMap<PathBuf, HashSet<String>> = HashMap::new();
        let mut checked_out: HashMap<PathBuf, Trees> = HashMap::new();
        for attempt in &self.attempts {
            let Some(recorded) = Daemon::plan_checkout(attempt) else {
                continue;
            };
            if recorded.in_plan_worktree()
                || active(attempt)
                || attempt
                    .agent_id
                    .as_ref()
                    .is_some_and(|agent| self.live.contains(&agent.0))
                || (attempt.status == AttemptStatus::Cancelled
                    && !Daemon::stage_later_succeeded(&self.attempts, attempt))
            {
                continue;
            }
            let Some(run) = self.runs.iter().find(|run| run.id == attempt.run_id) else {
                continue;
            };
            let repos: Vec<&str> = if recorded.repos.is_empty() {
                vec![""]
            } else {
                recorded
                    .repos
                    .iter()
                    .map(|repo| repo.repo.as_str())
                    .collect()
            };
            for rel in repos {
                let folder = recorded
                    .repos
                    .iter()
                    .find(|repo| repo.repo == rel)
                    .map_or(recorded.path.as_str(), |repo| repo.path.as_str());
                let (Some(plan), Some(dir)) = (
                    run.branches.iter().find(|plan| plan.repo == rel),
                    Daemon::repo_dir(run, rel),
                ) else {
                    continue;
                };
                let branch = &recorded.branch;
                if *branch == plan.plan_branch {
                    continue;
                }
                let branches = existing.entry(dir.clone()).or_insert_with(|| {
                    worktrees::for_each_ref(&dir, "%(refname:short)", &["refs/heads/sambl/"])
                        .map(|out| out.lines().map(|line| line.trim().to_string()).collect())
                        .unwrap_or_default()
                });
                if !branches.contains(branch) {
                    continue;
                }
                let trees = checked_out.entry(dir.clone()).or_insert_with(|| {
                    worktrees::list(&dir).ok().map(|trees| {
                        trees
                            .into_iter()
                            .map(|tree| (tree.branch, PathBuf::from(tree.path)))
                            .unzip()
                    })
                });
                let Some((busy, paths)) = trees.as_ref() else {
                    continue;
                };
                let folder = Path::new(folder);
                let unrecorded_residue = !recorded.pending_removal
                    && folder.exists()
                    && !paths.iter().any(|path| same_path(path, folder));
                if busy.contains(branch)
                    || unrecorded_residue
                    || !worktrees::is_merged_into(&dir, branch, &plan.plan_branch)
                {
                    continue;
                }
                let deleted = worktrees::rev_parse(&dir, branch)
                    .and_then(|sha| worktrees::delete_branch(&dir, branch, &sha).map(|()| sha));
                match deleted {
                    Ok(sha) => {
                        tracing::info!(repo = %dir.display(), %branch, %sha, plan_branch = %plan.plan_branch, attempt = %attempt.id, "merged worker branch deleted");
                        branches.remove(branch);
                    }
                    Err(error) => {
                        tracing::warn!(repo = %dir.display(), %branch, %error, "merged worker branch kept")
                    }
                }
            }
        }
    }

    /// Delete the build caches (`worktrees::build_caches`) of plan and
    /// worker checkouts not in use once they hold at least
    /// `cache_trim_bytes`: a plan's checkouts once it is finished, landed
    /// with no stage going again, or archived, others after `cache_idle`
    /// without Git activity (at once when free space runs short). In use,
    /// even short of space: a checkout with an attempt in flight or a live
    /// agent, one a running check has a command dir in (`checked_in`), and
    /// the plan worktrees of a plan whose Verify plan stage is queued or
    /// running (its merge, then its check). Each checkout is claimed while
    /// its caches go, so nothing recycles it meanwhile; each removal is
    /// logged.
    fn trim_caches(&self, claims: &mut dyn RemovalClaims) -> Vec<PathBuf> {
        let mut trimmed = Vec::new();
        if self.cache_trim_bytes == 0 {
            return trimmed;
        }
        let now = std::time::SystemTime::now();
        let idle = |probes: &[PathBuf]| {
            self.short_of_space
                || probes
                    .iter()
                    .filter_map(|probe| worktrees::last_git_activity(probe))
                    .max()
                    .is_some_and(|at| now.duration_since(at).unwrap_or_default() >= self.cache_idle)
        };
        let stages_of = |run: &Run| {
            self.stages
                .iter()
                .filter(|stage| run.pipeline.stages.contains(&stage.id))
                .collect::<Vec<_>>()
        };
        // Landed counts only while no stage is queued or started again.
        let finished = |run: &Run| {
            run.archived
                || !Daemon::plan_going(run, &self.stages)
                || (!run.branches.is_empty()
                    && run.branches.iter().all(|plan| plan.landed.is_some())
                    && !stages_of(run).iter().any(|stage| {
                        matches!(
                            stage.status,
                            StageStatus::Queued | StageStatus::Running | StageStatus::Blocked
                        )
                    }))
        };
        let verifying = |run: &Run| {
            !run.archived
                && stages_of(run).iter().any(|stage| {
                    Daemon::is_auto_verify(stage)
                        && matches!(stage.status, StageStatus::Queued | StageStatus::Running)
                })
        };
        let mut candidates: Vec<PathBuf> = Vec::new();
        // A kept plan's caches go as any plan's: the pin keeps its worktree
        // and branch, not caches that rebuild.
        for run in &self.runs {
            if verifying(run)
                || self
                    .attempts
                    .iter()
                    .any(|attempt| attempt.run_id == run.id && active(attempt))
            {
                continue;
            }
            let done = finished(run);
            for plan in &run.branches {
                let path = PathBuf::from(&plan.worktree);
                if path.exists() && (done || idle(std::slice::from_ref(&path))) {
                    candidates.push(path);
                }
            }
        }
        let checkouts = Daemon::worker_checkouts(&self.attempts)
            .into_iter()
            .chain(Daemon::worker_mirrors(&self.attempts));
        for checkout in checkouts {
            if !checkout.path.exists() || self.checkout_in_use(&checkout) {
                continue;
            }
            let last = checkout.users.last().expect("at least one user");
            let done = self
                .runs
                .iter()
                .find(|run| run.id == last.run_id)
                .is_none_or(finished);
            let probes: Vec<PathBuf> = match Daemon::plan_checkout(last) {
                Some(recorded) if !recorded.repos.is_empty() => recorded
                    .repos
                    .iter()
                    .map(|repo| PathBuf::from(&repo.path))
                    .collect(),
                _ => vec![checkout.path.clone()],
            };
            if done || idle(&probes) {
                candidates.push(checkout.path);
            }
        }
        for checkout in candidates {
            if checked_in(&self.checking, &checkout) {
                tracing::debug!(checkout = %checkout.display(), "build caches kept: a check runs there");
                continue;
            }
            let caches = worktrees::build_caches(&checkout);
            let bytes: u64 = caches
                .iter()
                .map(|cache| worktrees::tree_size_link_safe(cache))
                .sum();
            // Estimates read it instead of walking these caches again.
            remember_cache_size(&checkout, bytes);
            if caches.is_empty() || bytes < self.cache_trim_bytes {
                continue;
            }
            let outcome = claimed(claims, &checkout, || {
                caches
                    .iter()
                    .try_for_each(|cache| worktrees::remove_build_cache(&checkout, cache).map(drop))
            });
            match outcome {
                Some(Ok(())) => {
                    tracing::info!(checkout = %checkout.display(), bytes, caches = caches.len(), "build caches of an idle checkout trimmed");
                    remember_cache_size(&checkout, 0);
                    trimmed.push(checkout);
                }
                Some(Err(error)) => {
                    tracing::warn!(checkout = %checkout.display(), %error, "build cache trim deferred")
                }
                None => {}
            }
        }
        trimmed
    }

    /// Delete the warm Rust build's cache folder (`warm_build`) when the
    /// warm build is off, free space ran short, or it holds more than its
    /// cap and a quarter (sccache keeps it under the cap itself; this is the
    /// backstop). Never while a check runs: its commands may be using it.
    /// The claim keeps a check that starts meanwhile off it. Logged.
    fn trim_warm_build(&self, claims: &mut dyn RemovalClaims) {
        let dir = &self.warm.dir;
        if self.checks_running || !dir.is_dir() {
            return;
        }
        let bytes = worktrees::tree_size_link_safe(dir);
        let Some(why) = self.warm.trim_reason(bytes, self.short_of_space) else {
            return;
        };
        match claimed(claims, dir, || worktrees::remove_folder_link_safe(dir)) {
            Some(Ok(())) => {
                tracing::info!(dir = %dir.display(), bytes, why, "warm build cache deleted")
            }
            Some(Err(error)) => {
                tracing::warn!(dir = %dir.display(), %error, why, "warm build cache deletion deferred")
            }
            None => {}
        }
    }

    /// Checkouts under `sambl-worktrees/<other>/` and `sambl-plans/<other>/`
    /// (other journals: test daemons, an older data folder) that no
    /// repository knows any more: a `.git` file naming a Git dir that is
    /// gone, or a mirror or plan root whose repo checkouts all are. Only
    /// reported, never removed here: `WorktreePrune` removes a listed one,
    /// link-safely.
    fn report_orphans(&self, report: &mut Vec<WorktreeEntry>) {
        let dirs = |dir: &Path| -> Vec<PathBuf> {
            std::fs::read_dir(dir)
                .map(|entries| {
                    entries
                        .filter_map(Result::ok)
                        .map(|entry| entry.path())
                        .filter(|path| {
                            std::fs::symlink_metadata(path)
                                .is_ok_and(|meta| meta.is_dir() && !worktrees::is_link_path(path))
                        })
                        .collect()
                })
                .unwrap_or_default()
        };
        for base in &self.orphan_bases {
            for kind in ["sambl-worktrees", "sambl-plans"] {
                for journal in dirs(&base.join(kind)) {
                    let id = journal
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_default();
                    if id.eq_ignore_ascii_case(&self.instance_id) {
                        continue;
                    }
                    for folder in dirs(&journal) {
                        if orphaned_checkout(&folder, &dirs) {
                            report.push(WorktreeEntry {
                                path: folder.to_string_lossy().into_owned(),
                                repo: None,
                                branch: None,
                                run_id: None,
                                reason: format!(
                                    "left by another Sambl journal ({id}): no repository knows this checkout any more"
                                ),
                                bytes: None,
                                cache_bytes: None,
                            });
                        }
                    }
                }
            }
        }
    }

    /// In use by an attempt or its live agent, or being removed by a sweep
    /// outside the lock: not recyclable.
    fn checkout_in_use(&self, checkout: &WorkerCheckout) -> bool {
        checkout.users.iter().any(|user| {
            active(user)
                || user
                    .agent_id
                    .as_ref()
                    .is_some_and(|agent| self.live.contains(&agent.0))
        })
    }

    /// Finish deferred plan-worktree removals: the plan worktree of a plan
    /// that landed and has nothing unlanded since, with no attempt in flight,
    /// is removed if clean. The plan branch stays; the next dispatch
    /// re-attaches the worktree. A kept plan (`Run::kept`) keeps it.
    fn sweep_landed_plan_worktrees(&self, claims: &mut dyn RemovalClaims) {
        for run in self.runs.iter().filter(|run| !run.kept) {
            let busy = self
                .attempts
                .iter()
                .any(|attempt| attempt.run_id == run.id && active(attempt));
            if busy {
                continue;
            }
            for plan in run.branches.iter().filter(|plan| plan.landed.is_some()) {
                let path = Path::new(&plan.worktree);
                if !path.exists() {
                    continue;
                }
                let Some(repo) = Daemon::repo_dir(run, &plan.repo) else {
                    continue;
                };
                if !worktrees::is_merged_into(&repo, &plan.plan_branch, &plan.base_branch) {
                    continue;
                }
                if let Some(Err(error)) = claimed(claims, path, || {
                    worktrees::remove_plan_worktree(&repo, path)
                }) {
                    tracing::warn!(path = %plan.worktree, %error, "landed plan worktree cleanup deferred");
                }
            }
        }
    }

    /// Worker checkouts of single-repo plans. A checkout recorded as merged
    /// residue (`AttemptWorktree::pending_removal`) is removed without
    /// asking Git again, and its record cleared once the folder is gone;
    /// every removal that fails is recorded so (`events`).
    fn sweep_worker_checkouts(
        &self,
        report: &mut Vec<WorktreeEntry>,
        events: &mut Vec<Event>,
        claims: &mut dyn RemovalClaims,
    ) {
        let (runs, stages, attempts) = (&self.runs, &self.stages, &self.attempts);
        // Per plan: idle checkouts whose work is merged, oldest first.
        let mut idle: HashMap<RunId, Vec<(PathBuf, PathBuf, StageAttempt)>> = HashMap::new();
        let mut busy: HashMap<RunId, usize> = HashMap::new();
        for checkout in Daemon::worker_checkouts(attempts) {
            if !checkout.path.exists() {
                events.extend(residue_cleared(&checkout));
                continue;
            }
            let owner = checkout.owner().clone();
            if self.checkout_in_use(&checkout) {
                *busy.entry(owner.run_id.clone()).or_default() += 1;
                continue;
            }
            let Some(run) = runs.iter().find(|run| run.id == owner.run_id) else {
                continue;
            };
            let Some((repo, _)) = worktrees::toplevel(Path::new(&run.root)) else {
                continue;
            };
            if checkout.users.iter().any(pending_removal) {
                // Vetted (merged, clean) when its removal started: whatever
                // is left goes, registered or not, branch or not.
                match claimed(claims, &checkout.path, || {
                    worktrees::prune_checkout(Some(&repo), &checkout.path)
                }) {
                    Some(Ok(())) => {
                        tracing::info!(path = %checkout.path.display(), "merged worktree residue removed");
                        events.extend(residue_cleared(&checkout));
                    }
                    Some(Err(error)) => {
                        tracing::debug!(path = %checkout.path.display(), %error, "merged worktree residue still held");
                    }
                    None => {}
                }
                continue;
            }
            let recorded = Daemon::plan_checkout(&owner).expect("worker checkout");
            let branch = recorded.branch.clone();
            let target = recorded.plan_branch.clone().expect("plan checkout");
            let entry = |reason: String| WorktreeEntry {
                path: checkout.path.to_string_lossy().into_owned(),
                repo: Some(repo.to_string_lossy().into_owned()),
                branch: Some(branch.clone()),
                run_id: Some(run.id.clone()),
                reason,
                bytes: None,
                cache_bytes: None,
            };
            if owner.status == AttemptStatus::Cancelled {
                // Kept for the next attempt of its stage until that succeeds.
                if Daemon::stage_later_succeeded(attempts, &owner) {
                    report.push(entry(format!(
                        "kept checkout of cancelled attempt {}; its stage has since succeeded",
                        owner.id
                    )));
                }
                continue;
            }
            let registered = worktrees::is_registered(&repo, &checkout.path).unwrap_or(true);
            let merged = if registered {
                worktrees::is_merged_into(&checkout.path, "HEAD", &target)
            } else {
                worktrees::branch_exists(&repo, &branch)
                    && worktrees::is_merged_into(&repo, &branch, &target)
            };
            if !merged {
                report.push(entry(format!("unmerged commits on {branch}")));
                continue;
            }
            if !registered {
                // Residue of a removal already started: finish it.
                if let Some(Err(error)) = claimed(claims, &checkout.path, || {
                    worktrees::remove_worker_checkout(&repo, &checkout.path)
                }) {
                    tracing::warn!(path = %checkout.path.display(), %error, "worktree residue cleanup deferred");
                    events.push(residue_event(&owner, &checkout.path, &repo, true));
                }
                continue;
            }
            if !worktrees::is_clean(&checkout.path).unwrap_or(false) {
                report.push(entry("uncommitted changes".into()));
                continue;
            }
            idle.entry(run.id.clone())
                .or_default()
                .push((repo, checkout.path.clone(), owner));
        }
        for (run_id, checkouts) in idle {
            let Some(run) = runs.iter().find(|run| run.id == run_id) else {
                continue;
            };
            let pool = Daemon::recycle_pool(run, stages, busy.get(&run_id).copied().unwrap_or(0));
            let remove = checkouts.len().saturating_sub(pool);
            for (repo, path, owner) in checkouts.into_iter().take(remove) {
                // Merged and clean was just checked.
                if let Some(Err(error)) = claimed(claims, &path, || {
                    worktrees::remove_worker_checkout(&repo, &path)
                }) {
                    let event = residue_event(&owner, &path, &repo, true);
                    if let Event::AttemptCheckoutResidue { branch, .. } = &event {
                        tracing::warn!(path = %path.display(), %branch, %error, "merged worktree cleanup deferred");
                    }
                    // `.git` goes first: unregistered, the removal started
                    // (a lock or new changes refuse it before that).
                    if !worktrees::is_registered(&repo, &path).unwrap_or(true) {
                        events.push(event);
                    }
                }
            }
        }
    }

    /// Isolated multi-repo worker mirrors whose worker is done: once every
    /// repo checkout is clean and merged into its plan branch, the plan's
    /// recycle pool keeps the newest and the rest are removed. The mirror's
    /// links to plan worktrees and user checkouts are unlinked, never
    /// followed. Anything else is reported.
    fn sweep_worker_mirrors(
        &self,
        report: &mut Vec<WorktreeEntry>,
        events: &mut Vec<Event>,
        claims: &mut dyn RemovalClaims,
    ) {
        type Checkouts = Vec<(PathBuf, PathBuf)>;
        let (runs, stages, attempts) = (&self.runs, &self.stages, &self.attempts);
        // Per plan: idle mirrors whose work is merged, oldest first.
        let mut idle: HashMap<RunId, Vec<(PathBuf, Checkouts, StageAttempt)>> = HashMap::new();
        let mut busy: HashMap<RunId, usize> = HashMap::new();
        for mirror in Daemon::worker_mirrors(attempts) {
            if !mirror.path.exists() {
                events.extend(residue_cleared(&mirror));
                continue;
            }
            let owner = mirror.owner().clone();
            if self.checkout_in_use(&mirror) {
                *busy.entry(owner.run_id.clone()).or_default() += 1;
                continue;
            }
            let Some(run) = runs.iter().find(|run| run.id == owner.run_id) else {
                continue;
            };
            let recorded = Daemon::plan_checkout(&owner).expect("worker mirror");
            if mirror.users.iter().any(pending_removal) {
                // Recorded merged residue (see `sweep_worker_checkouts`).
                let checkouts: Checkouts = recorded
                    .repos
                    .iter()
                    .filter_map(|repo| {
                        Some((
                            Daemon::repo_dir(run, &repo.repo)?,
                            PathBuf::from(&repo.path),
                        ))
                    })
                    .collect();
                match claimed(claims, &mirror.path, || {
                    worktrees::remove_mirror_link_safe(&mirror.path, &checkouts)
                }) {
                    Some(Ok(())) => {
                        tracing::info!(path = %mirror.path.display(), "merged worker mirror residue removed");
                        events.extend(residue_cleared(&mirror));
                    }
                    Some(Err(error)) => {
                        tracing::debug!(path = %mirror.path.display(), %error, "merged worker mirror residue still held");
                    }
                    None => {}
                }
                continue;
            }
            let entry = |reason: String| WorktreeEntry {
                path: mirror.path.to_string_lossy().into_owned(),
                repo: None,
                branch: Some(recorded.branch.clone()),
                run_id: Some(run.id.clone()),
                reason,
                bytes: None,
                cache_bytes: None,
            };
            if owner.status == AttemptStatus::Cancelled {
                // Kept for the next attempt of its stage until that succeeds.
                if Daemon::stage_later_succeeded(attempts, &owner) {
                    report.push(entry(format!(
                        "kept checkout of cancelled attempt {}; its stage has since succeeded",
                        owner.id
                    )));
                }
                continue;
            }
            let mut checkouts = Vec::new();
            let mut problem = None;
            let mut residue = false;
            for repo in &recorded.repos {
                let Some(plan) = run.branches.iter().find(|plan| plan.repo == repo.repo) else {
                    problem = Some(format!("no plan branch recorded for {}", repo.repo));
                    break;
                };
                let Some(dir) = Daemon::repo_dir(run, &repo.repo) else {
                    problem = Some(format!("repo {} is missing from the workspace", repo.repo));
                    break;
                };
                let path = PathBuf::from(&repo.path);
                let registered = worktrees::is_registered(&dir, &path).unwrap_or(true);
                residue |= !registered;
                let merged = if registered {
                    worktrees::is_merged_into(&path, "HEAD", &plan.plan_branch)
                } else {
                    !worktrees::branch_exists(&dir, &recorded.branch)
                        || worktrees::is_merged_into(&dir, &recorded.branch, &plan.plan_branch)
                };
                if !merged {
                    problem = Some(format!(
                        "unmerged commits on {} in {}",
                        recorded.branch, repo.repo
                    ));
                    break;
                }
                if registered && !worktrees::is_clean(&path).unwrap_or(false) {
                    problem = Some(format!("uncommitted changes in {}", repo.repo));
                    break;
                }
                checkouts.push((dir, path));
            }
            if let Some(reason) = problem {
                report.push(entry(reason));
                continue;
            }
            if residue {
                // A removal already started, so it can't be recycled: finish it.
                if let Some(Err(error)) = claimed(claims, &mirror.path, || {
                    worktrees::remove_mirror_link_safe(&mirror.path, &checkouts)
                }) {
                    tracing::warn!(path = %mirror.path.display(), %error, "worker mirror residue cleanup deferred");
                    events.push(residue_event(&owner, &mirror.path, Path::new(""), true));
                }
                continue;
            }
            idle.entry(run.id.clone())
                .or_default()
                .push((mirror.path.clone(), checkouts, owner));
        }
        for (run_id, mirrors) in idle {
            let Some(run) = runs.iter().find(|run| run.id == run_id) else {
                continue;
            };
            let pool = Daemon::recycle_pool(run, stages, busy.get(&run_id).copied().unwrap_or(0));
            let remove = mirrors.len().saturating_sub(pool);
            for (path, checkouts, owner) in mirrors.into_iter().take(remove) {
                // Merged and clean was just checked.
                if let Some(Err(error)) = claimed(claims, &path, || {
                    worktrees::remove_mirror_link_safe(&path, &checkouts)
                }) {
                    tracing::warn!(path = %path.display(), %error, "merged worker mirror cleanup deferred");
                    events.push(residue_event(&owner, &path, Path::new(""), true));
                }
            }
        }
    }

    /// Legacy attempts fork from and merge into the user's checkout: remove
    /// checkouts merged into HEAD, report finished ones that are not.
    fn sweep_legacy_checkouts(
        &self,
        report: &mut Vec<WorktreeEntry>,
        claims: &mut dyn RemovalClaims,
    ) {
        for (attempt, layout) in &self.legacy {
            // Most finished attempts have nothing left on disk: skip them
            // without resolving their layout.
            if !layout.on_disk() {
                continue;
            }
            let (path, branch) = layout.checkout();
            if !path.exists() {
                continue;
            }
            let root = Path::new(layout.root());
            let reason = if attempt.status == AttemptStatus::Cancelled {
                // Kept for the next attempt of its stage until that succeeds.
                if !Daemon::stage_later_succeeded(&self.attempts, attempt) {
                    continue;
                }
                format!(
                    "kept checkout of cancelled attempt {}; its stage has since succeeded",
                    attempt.id
                )
            } else if claimed(claims, &path, || {
                if worktrees::cleanup_merged(root, &path, &branch) {
                    Ok(())
                } else {
                    Err(String::new())
                }
            }) == Some(Ok(()))
            {
                continue;
            } else if worktrees::branch_exists(root, &branch)
                && !worktrees::is_merged(root, &branch)
            {
                format!("unmerged commits on {branch}")
            } else if !path.exists() {
                continue;
            } else {
                "uncommitted changes".into()
            };
            report.push(WorktreeEntry {
                path: path.to_string_lossy().into_owned(),
                repo: worktrees::toplevel(root).map(|(top, _)| top.to_string_lossy().into_owned()),
                branch: Some(branch),
                run_id: Some(attempt.run_id.clone()),
                reason,
                bytes: None,
                cache_bytes: None,
            });
        }
    }

    /// Plan worktrees of archived plans with nothing in flight: a clean one
    /// is removed, a dirty one reported. A plan branch that is landed (an
    /// ancestor of its base) and checked out nowhere is deleted with
    /// `update-ref -d` at its SHA, and its record dropped (`events`).
    fn sweep_archived_plans(
        &self,
        report: &mut Vec<WorktreeEntry>,
        events: &mut Vec<Event>,
        claims: &mut dyn RemovalClaims,
    ) -> Result<(), String> {
        // A kept plan archived keeps its plan worktree and branch until
        // its pin is taken off.
        for run in self
            .runs
            .iter()
            .filter(|run| run.archived && !run.kept && !run.branches.is_empty())
        {
            if self
                .attempts
                .iter()
                .any(|attempt| attempt.run_id == run.id && active(attempt))
            {
                continue;
            }
            let multi = run.branches.iter().any(|plan| !plan.repo.is_empty());
            for plan in &run.branches {
                let Some(repo) = Daemon::repo_dir(run, &plan.repo) else {
                    continue;
                };
                let path = Path::new(&plan.worktree);
                if path.exists() {
                    let registered = worktrees::is_registered(&repo, path).unwrap_or(true);
                    if registered && !worktrees::is_clean(path).unwrap_or(false) {
                        report.push(WorktreeEntry {
                            path: plan.worktree.clone(),
                            repo: Some(repo.to_string_lossy().into_owned()),
                            branch: Some(plan.plan_branch.clone()),
                            run_id: Some(run.id.clone()),
                            reason: "uncommitted changes in the plan checkout of an archived plan"
                                .into(),
                            bytes: None,
                            cache_bytes: None,
                        });
                        continue;
                    }
                    match claimed(claims, path, || {
                        worktrees::remove_plan_worktree(&repo, path)
                    }) {
                        Some(Ok(())) => {}
                        Some(Err(error)) => {
                            tracing::warn!(path = %plan.worktree, %error, "archived plan worktree cleanup deferred");
                            continue;
                        }
                        None => continue,
                    }
                }
                if !worktrees::branch_exists(&repo, &plan.plan_branch)
                    || !worktrees::is_merged_into(&repo, &plan.plan_branch, &plan.base_branch)
                    || worktrees::list(&repo)?
                        .iter()
                        .any(|tree| tree.branch == plan.plan_branch)
                {
                    continue;
                }
                let sha = worktrees::rev_parse(&repo, &plan.plan_branch)?;
                worktrees::delete_branch(&repo, &plan.plan_branch, &sha)?;
                tracing::info!(run = %run.id.0, branch = %plan.plan_branch, %sha, "landed plan branch deleted on archive");
                events.push(Event::PlanBranchDeleted {
                    run_id: run.id.clone(),
                    repo: plan.repo.clone(),
                    plan_branch: plan.plan_branch.clone(),
                    sha,
                });
            }
            // Once every plan worktree is gone, the rest of a multi-repo
            // plan root is links to user checkouts and empty folders: the
            // links are unlinked, never followed.
            // The root the plan's worktrees were recorded in (`%TEMP%` for an
            // older plan), not where a new one would go.
            let root = run
                .branches
                .iter()
                .find_map(Daemon::recorded_plan_root)
                .or_else(|| self.fresh_plan_roots.get(&run.id).cloned());
            let Some(root) = root else {
                continue;
            };
            if multi
                && root.exists()
                && run
                    .branches
                    .iter()
                    .all(|plan| !Path::new(&plan.worktree).exists())
            {
                if let Some(Err(error)) = claimed(claims, &root, || {
                    worktrees::remove_mirror_link_safe(&root, &[])
                }) {
                    tracing::warn!(path = %root.display(), %error, "archived plan mirror cleanup deferred");
                }
            }
        }
        Ok(())
    }

    /// Folders under `sambl-worktrees/<inst>/` and `sambl-plans/<inst>/`
    /// that no journal record references.
    fn report_unreferenced(&self, report: &mut Vec<WorktreeEntry>) {
        let mut names: HashSet<String> = HashSet::new();
        let mut add = |path: &Path| {
            if let Some(name) = path.file_name() {
                names.insert(name.to_string_lossy().to_lowercase());
            }
        };
        for attempt in &self.attempts {
            add(Path::new(&format!("{}-{}", attempt.run_id.0, attempt.id)));
            if let Some(checkout) = &attempt.worktree {
                add(Path::new(&checkout.path));
            }
        }
        for run in &self.runs {
            add(Path::new(&run.id.0));
            for plan in &run.branches {
                add(Path::new(&plan.worktree));
            }
        }
        for folder in worktree_folders_in(&self.bases, &self.instance_id) {
            let name = folder
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if names.contains(&name) {
                continue;
            }
            report.push(WorktreeEntry {
                path: folder.to_string_lossy().into_owned(),
                repo: worktrees::owning_repo(&folder)
                    .map(|repo| repo.to_string_lossy().into_owned()),
                branch: worktrees::current_branch(&folder)
                    .filter(|_| worktrees::owning_repo(&folder).is_some()),
                run_id: None,
                reason: UNREFERENCED_REASON.into(),
                bytes: None,
                cache_bytes: None,
            });
        }
    }
}

/// Whether `folder` is a checkout no repository knows (see
/// `Sweep::report_orphans`), its `.git` older than [`ORPHAN_MIN_AGE`]. A
/// folder without `.git` counts when it holds such checkouts and no live
/// one; links in it don't count.
fn orphaned_checkout(folder: &Path, dirs: &dyn Fn(&Path) -> Vec<PathBuf>) -> bool {
    let old = |checkout: &Path| {
        std::fs::symlink_metadata(checkout.join(".git"))
            .and_then(|meta| meta.modified())
            .is_ok_and(|at| at.elapsed().unwrap_or_default() >= ORPHAN_MIN_AGE)
    };
    let dangling = |checkout: &Path| worktrees::is_dangling_checkout(checkout) && old(checkout);
    if std::fs::symlink_metadata(folder.join(".git")).is_ok() {
        return dangling(folder);
    }
    let mut found = false;
    for child in dirs(folder) {
        if std::fs::symlink_metadata(child.join(".git")).is_ok() {
            if !dangling(&child) {
                return false;
            }
            found = true;
        }
    }
    found
}

/// Every folder under `sambl-worktrees/<inst>/` and `sambl-plans/<inst>/`
/// of every worktree base.
fn worktree_folders_in(bases: &[PathBuf], instance_id: &str) -> Vec<PathBuf> {
    let mut folders = Vec::new();
    for base in bases {
        for kind in ["sambl-worktrees", "sambl-plans"] {
            let Ok(entries) = std::fs::read_dir(base.join(kind).join(instance_id)) else {
                continue;
            };
            folders.extend(
                entries
                    .filter_map(Result::ok)
                    .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
                    .map(|entry| entry.path()),
            );
        }
    }
    folders
}

#[cfg(test)]
#[path = "disk_sizing_tests.rs"]
mod sizing_tests;
