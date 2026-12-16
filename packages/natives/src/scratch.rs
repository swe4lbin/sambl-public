//! Scratch folders and the one removal function every cleanup uses
//! (docs/daemon-ops.md, "Scratch").
//!
//! Scratch always has an owner, a known location, a visible size and an
//! end of life. Each scratch folder holds a marker file ([`MARKER`]) naming
//! its owner, kind, creation time and creating process. [`remove_owned`]
//! deletes a folder only when it sits below an allowed root, ownership is
//! proven (the marker, or a journal record the caller vouches for), and it
//! is none of the protected places (drive roots, the home folder, the data
//! folder, a repository). Links (on Windows any reparse point: junction,
//! symlink) are unlinked, never followed, and every removal is logged.
//! Unmarked `%TEMP%` folders from before markers go only through the
//! user-run legacy cleanup ([`legacy`], [`Proof::LegacyTemp`]).

use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub mod legacy;

/// Marker file at the top of every scratch folder.
pub const MARKER: &str = ".sambl-scratch";

/// Environment variable naming an agent pane's scratch folder.
pub const SCRATCH_ENV: &str = "SAMBL_SCRATCH_DIR";

/// Prefix of every temp folder a Sambl test or e2e script creates under
/// `%TEMP%`. Only folders with this prefix AND a test marker whose process
/// is gone are ever removed there.
pub const TEMP_PREFIX: &str = "sambl-";

/// Marker kinds a test or e2e script writes. `test-repo` folders are Git
/// repositories themselves, which [`remove_owned`] otherwise refuses.
pub const TEST_KINDS: [&str; 3] = ["test", "test-repo", "e2e"];

/// Who owns a scratch folder (the contents of its [`MARKER`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Marker {
    /// The pane ID for a daemon-managed scratch folder; a free-form tag for
    /// test folders.
    pub owner: String,
    /// `worker`, `orchestrator`, `session`, `agent`, or one of
    /// [`TEST_KINDS`].
    pub kind: String,
    /// Epoch milliseconds.
    pub created_ms: u64,
    /// The process that created the folder (the daemon, the test).
    pub pid: u32,
    pub run_id: Option<String>,
    pub attempt_id: Option<String>,
}

const MARKER_HEADER: &str = "sambl-scratch 1";

impl Marker {
    /// A marker created now by this process.
    pub fn new(owner: impl Into<String>, kind: impl Into<String>) -> Self {
        Self {
            owner: owner.into(),
            kind: kind.into(),
            created_ms: now_ms(),
            pid: std::process::id(),
            run_id: None,
            attempt_id: None,
        }
    }

    pub fn render(&self) -> String {
        let mut text = format!(
            "{MARKER_HEADER}\nowner={}\nkind={}\ncreated={}\npid={}\n",
            one_line(&self.owner),
            one_line(&self.kind),
            self.created_ms,
            self.pid
        );
        if let Some(run) = &self.run_id {
            text.push_str(&format!("run={}\n", one_line(run)));
        }
        if let Some(attempt) = &self.attempt_id {
            text.push_str(&format!("attempt={}\n", one_line(attempt)));
        }
        text
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut lines = text.lines();
        if lines.next()?.trim() != MARKER_HEADER {
            return None;
        }
        let mut marker = Marker {
            owner: String::new(),
            kind: String::new(),
            created_ms: 0,
            pid: 0,
            run_id: None,
            attempt_id: None,
        };
        for line in lines {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().to_string();
            match key.trim() {
                "owner" => marker.owner = value,
                "kind" => marker.kind = value,
                "created" => marker.created_ms = value.parse().ok()?,
                "pid" => marker.pid = value.parse().ok()?,
                "run" => marker.run_id = Some(value).filter(|v| !v.is_empty()),
                "attempt" => marker.attempt_id = Some(value).filter(|v| !v.is_empty()),
                _ => {}
            }
        }
        (!marker.owner.is_empty() && !marker.kind.is_empty()).then_some(marker)
    }

    /// The marker of `dir`, read only when both `dir` and the marker are
    /// real (no link anywhere on the way).
    pub fn read(dir: &Path) -> Option<Self> {
        let dir_meta = std::fs::symlink_metadata(dir).ok()?;
        if is_link(&dir_meta) || !dir_meta.is_dir() {
            return None;
        }
        let file = dir.join(MARKER);
        let meta = std::fs::symlink_metadata(&file).ok()?;
        if is_link(&meta) || !meta.is_file() || meta.len() > 4096 {
            return None;
        }
        Self::parse(&std::fs::read_to_string(file).ok()?)
    }

    /// Write the marker into `dir` (created if missing).
    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        std::fs::write(dir.join(MARKER), self.render())
    }

    pub fn is_test(&self) -> bool {
        TEST_KINDS.contains(&self.kind.as_str())
    }

    /// Age at `now` (zero for a marker from the future).
    pub fn age(&self, now_ms: u64) -> Duration {
        Duration::from_millis(now_ms.saturating_sub(self.created_ms))
    }
}

fn one_line(value: &str) -> String {
    value.replace(['\r', '\n'], " ")
}

pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// What proves the caller may remove a folder.
#[derive(Debug, Clone, Copy)]
pub enum Proof<'a> {
    /// The folder's own [`MARKER`]; `owner` set: it must name that owner.
    Marker { owner: Option<&'a str> },
    /// A journal record the caller checked (the folder is the recorded
    /// scratch folder of an owner that ended). The marker, if present,
    /// must still name `owner`.
    Journal { owner: &'a str },
    /// An unmarked `%TEMP%` folder from before markers, removed only by
    /// the user's `sambl scratch clean --temp --legacy --apply`: it must
    /// pass every rule of [`legacy::check`] (a known test or worker name,
    /// no marker, no link, no running process in its name, unchanged for
    /// `min_age`, no registered worktree of a live repository).
    LegacyTemp { min_age: Duration },
}

/// One removal request for [`remove_owned`].
#[derive(Debug, Clone, Copy)]
pub struct Removal<'a> {
    /// The folder must sit strictly below one of these.
    pub allowed_roots: &'a [PathBuf],
    /// Never removed, nor anything holding them (workspace roots, plan
    /// checkouts). The home folder, the temp folder, the data folder and
    /// drive roots are always protected.
    pub protected: &'a [PathBuf],
    pub proof: Proof<'a>,
    /// Why, for the log ("owner ended", "test process gone").
    pub reason: &'a str,
    /// Where each removal is appended as a line; `None` = tracing only.
    pub log_file: Option<&'a Path>,
}

/// Why [`remove_owned`] refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    NotAbsolute,
    /// `..` or `.` in the path: refused rather than resolved.
    Relative,
    DriveRoot,
    NotUnderAllowedRoot,
    /// One of the always-protected places, or the caller's, or holds one.
    Protected(PathBuf),
    /// A Git repository (a `.git` entry), and no test-repo marker.
    RepoRoot,
    NoMarker,
    WrongOwner {
        found: String,
        expected: String,
    },
    Missing,
    /// A rule of [`Proof::LegacyTemp`].
    Legacy(legacy::LegacyRefusal),
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAbsolute => f.write_str("not an absolute path"),
            Self::Relative => f.write_str("path has . or .. components"),
            Self::DriveRoot => f.write_str("a drive or filesystem root"),
            Self::NotUnderAllowedRoot => f.write_str("not below an allowed scratch root"),
            Self::Protected(path) => write!(f, "protected: holds {}", path.display()),
            Self::RepoRoot => f.write_str("a Git repository"),
            Self::NoMarker => write!(f, "no {MARKER} marker proving ownership"),
            Self::WrongOwner { found, expected } => {
                write!(f, "marker names owner {found}, not {expected}")
            }
            Self::Missing => f.write_str("does not exist"),
            Self::Legacy(why) => why.fmt(f),
        }
    }
}

/// What [`remove_owned`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Removed {
    pub path: PathBuf,
    /// Link-safe size before removal.
    pub bytes: u64,
    /// The path was itself a link: only the link went.
    pub link_only: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoveError {
    Refused(Refusal),
    /// Allowed, but the delete failed part-way (a file in use on Windows);
    /// what is left is retried later.
    Failed(String),
}

impl std::fmt::Display for RemoveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Refused(refusal) => write!(f, "refused: {refusal}"),
            Self::Failed(error) => f.write_str(error),
        }
    }
}

/// Places never removed by any cleanup, nor anything holding them.
pub fn always_protected() -> Vec<PathBuf> {
    let mut places = vec![std::env::temp_dir(), crate::data_dir()];
    for var in [
        "USERPROFILE",
        "HOME",
        "LOCALAPPDATA",
        "APPDATA",
        "SystemRoot",
    ] {
        if let Some(value) = std::env::var_os(var).filter(|value| !value.is_empty()) {
            places.push(PathBuf::from(value));
        }
    }
    places
}

/// Check, without touching anything, whether [`remove_owned`] would remove
/// `path`; `Ok` carries its marker if it has one. Dry runs use this.
pub fn check_removal(path: &Path, request: &Removal) -> Result<Option<Marker>, Refusal> {
    if !path.is_absolute() {
        return Err(Refusal::NotAbsolute);
    }
    if path
        .components()
        .any(|part| matches!(part, Component::ParentDir | Component::CurDir))
    {
        return Err(Refusal::Relative);
    }
    if !path
        .components()
        .any(|part| matches!(part, Component::Normal(_)))
    {
        return Err(Refusal::DriveRoot);
    }
    if !request
        .allowed_roots
        .iter()
        .any(|root| strictly_within(path, root))
    {
        return Err(Refusal::NotUnderAllowedRoot);
    }
    for place in always_protected().iter().chain(request.protected) {
        if within(place, path) {
            return Err(Refusal::Protected(place.clone()));
        }
    }
    let meta = std::fs::symlink_metadata(path).map_err(|_| Refusal::Missing)?;
    if let Proof::LegacyTemp { min_age } = request.proof {
        let root = request
            .allowed_roots
            .iter()
            .find(|root| strictly_within(path, root))
            .ok_or(Refusal::NotUnderAllowedRoot)?;
        legacy::check(path, root, min_age, crate::kill::is_running).map_err(Refusal::Legacy)?;
        return Ok(None);
    }
    if is_link(&meta) {
        // Only the link goes, never its target: no marker to read through
        // it, so the journal must vouch.
        return match request.proof {
            Proof::Journal { .. } => Ok(None),
            Proof::Marker { .. } | Proof::LegacyTemp { .. } => Err(Refusal::NoMarker),
        };
    }
    let marker = Marker::read(path);
    match (request.proof, &marker) {
        (Proof::Marker { .. }, None) => return Err(Refusal::NoMarker),
        (
            Proof::Marker {
                owner: Some(expected),
            },
            Some(found),
        )
        | (Proof::Journal { owner: expected }, Some(found))
            if found.owner != expected =>
        {
            return Err(Refusal::WrongOwner {
                found: found.owner.clone(),
                expected: expected.to_string(),
            });
        }
        _ => {}
    }
    let test_repo = marker.as_ref().is_some_and(|m| m.kind == "test-repo");
    if !test_repo && std::fs::symlink_metadata(path.join(".git")).is_ok() {
        return Err(Refusal::RepoRoot);
    }
    Ok(marker)
}

/// The one removal every scratch cleanup uses: [`check_removal`], then
/// delete without following any link, then log it (tracing, and a line in
/// `log_file`).
pub fn remove_owned(path: &Path, request: &Removal) -> Result<Removed, RemoveError> {
    let marker = check_removal(path, request).map_err(RemoveError::Refused)?;
    let link_only = is_link_path(path);
    let bytes = tree_size_link_safe(path);
    let owner = marker.as_ref().map_or_else(
        || match request.proof {
            Proof::Journal { owner } => owner.to_string(),
            Proof::Marker { owner } => owner.unwrap_or_default().to_string(),
            Proof::LegacyTemp { .. } => "legacy-temp".to_string(),
        },
        |marker| marker.owner.clone(),
    );
    let result = remove_tree_no_follow(path);
    // Part-way (a file in use): the marker may be gone already, and an
    // unmarked rest would never be removed. Put it back.
    if let (Err(_), Some(marker)) = (&result, &marker) {
        if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir() && !is_link(&meta)) {
            let _ = marker.write(path);
        }
    }
    let outcome = match &result {
        Ok(()) => "removed".to_string(),
        Err(error) => format!("failed: {error}"),
    };
    tracing::info!(
        path = %path.display(),
        owner,
        bytes,
        link_only,
        reason = request.reason,
        outcome,
        "scratch removal"
    );
    if let Some(log) = request.log_file {
        let line = format!(
            "{}\t{outcome}\t{}\towner={owner}\tbytes={bytes}\treason={}\n",
            now_ms(),
            path.display(),
            request.reason
        );
        let _ = log.parent().map(std::fs::create_dir_all);
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
        {
            let _ = file.write_all(line.as_bytes());
        }
    }
    result.map_err(RemoveError::Failed)?;
    Ok(Removed {
        path: path.to_path_buf(),
        bytes,
        link_only,
    })
}

/// A path compared component by component, case-insensitively on Windows,
/// with `/` and `\` alike and any `\\?\` prefix dropped.
fn key(path: &Path) -> String {
    let text = path.to_string_lossy().replace('/', "\\");
    let text = text.strip_prefix(r"\\?\").unwrap_or(&text);
    let text = text.trim_end_matches('\\');
    if cfg!(windows) {
        text.to_ascii_lowercase()
    } else {
        text.replace('\\', "/")
    }
}

/// Whether `inner` is `outer` or below it.
pub fn within(inner: &Path, outer: &Path) -> bool {
    let (inner, outer) = (key(inner), key(outer));
    let sep = if cfg!(windows) { '\\' } else { '/' };
    inner == outer
        || (inner.starts_with(&outer) && inner[outer.len()..].starts_with(sep))
        || (outer.is_empty() && !inner.is_empty())
}

/// Whether `inner` is strictly below `outer`.
pub fn strictly_within(inner: &Path, outer: &Path) -> bool {
    within(inner, outer) && key(inner) != key(outer)
}

/// Bytes of the files under `path`. Links are never followed and count as
/// nothing.
pub fn tree_size_link_safe(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if is_link(&meta) {
        return 0;
    }
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path)
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| tree_size_link_safe(&entry.path()))
                .sum()
        })
        .unwrap_or(0)
}

/// Delete `path` without ever following a link: a link is unlinked (only
/// the link goes), a folder is emptied entry by entry, each judged by its
/// own metadata. A missing path is fine.
pub fn remove_tree_no_follow(path: &Path) -> Result<(), String> {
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
    let entries = std::fs::read_dir(path).map_err(|error| fail("read", error))?;
    for entry in entries {
        let entry = entry.map_err(|error| fail("read", error))?;
        remove_tree_no_follow(&entry.path())?;
    }
    std::fs::remove_dir(path).map_err(|error| fail("delete", error))
}

/// Whether `path` itself is a link (on Windows any reparse point), judged
/// without following it.
pub fn is_link_path(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|meta| is_link(&meta))
}

#[cfg(windows)]
pub fn is_link(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
pub fn is_link(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Remove the link itself. A Windows directory reparse point is a directory
/// entry (`RemoveDirectoryW` drops the reparse point, not its target); a unix
/// symlink is always unlinked as a file.
pub fn unlink(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
        if meta.file_attributes() & FILE_ATTRIBUTE_DIRECTORY != 0 {
            return std::fs::remove_dir(path);
        }
    }
    #[cfg(not(windows))]
    let _ = meta;
    std::fs::remove_file(path)
}

/// Delete an ordinary file. Windows refuses to delete read-only files (npm
/// packages ship some), so the attribute is cleared and the delete retried.
pub fn remove_file(path: &Path, meta: &std::fs::Metadata) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error)
            if cfg!(windows)
                && error.kind() == std::io::ErrorKind::PermissionDenied
                && meta.permissions().readonly() =>
        {
            let mut permissions = meta.permissions();
            #[allow(clippy::permissions_set_readonly_false)]
            permissions.set_readonly(false);
            std::fs::set_permissions(path, permissions)?;
            std::fs::remove_file(path)
        }
        result => result,
    }
}

/// A test's temp folder: created fresh under `%TEMP%` as
/// `sambl-<tag>-<pid>[-<n>]` with a test marker, removed on drop through
/// [`remove_owned`]. If the test process dies before dropping it, the
/// daemon's janitor removes it once the process is gone and a day passed.
#[derive(Debug)]
pub struct TempGuard {
    path: PathBuf,
}

impl TempGuard {
    /// `sambl-<tag>-<pid>` (unique per process and tag), marked `test`.
    pub fn new(tag: &str) -> Self {
        Self::with_kind(tag, "test", false)
    }

    /// Like [`TempGuard::new`] with a counter appended, so a tag can be
    /// reused within a process.
    pub fn unique(tag: &str) -> Self {
        Self::with_kind(tag, "test", true)
    }

    /// A folder that becomes a Git repository (`test-repo`).
    pub fn repo(tag: &str) -> Self {
        Self::with_kind(tag, "test-repo", false)
    }

    /// Adopt `path` (under `%TEMP%`, name starting `sambl-`): remove what
    /// is there and recreate it with a marker of `kind`.
    pub fn at(path: PathBuf, kind: &str) -> Self {
        let tag = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        assert!(
            tag.starts_with(TEMP_PREFIX) && strictly_within(&path, &std::env::temp_dir()),
            "a test temp folder is a {TEMP_PREFIX}* folder under the temp folder, not {}",
            path.display()
        );
        let _ = remove_tree_no_follow(&path);
        let guard = Self { path };
        Marker::new(tag, kind)
            .write(&guard.path)
            .expect("create the test's temp folder");
        guard
    }

    fn with_kind(tag: &str, kind: &str, unique: bool) -> Self {
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let mut name = format!("{TEMP_PREFIX}{tag}-{}", std::process::id());
        if unique {
            let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            name.push_str(&format!("-{n}"));
        }
        Self::at(std::env::temp_dir().join(name), kind)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Keep the folder (for a test that hands it to something outliving
    /// it); the janitor removes it later.
    pub fn keep(self) -> PathBuf {
        let path = self.path.clone();
        std::mem::forget(self);
        path
    }
}

impl std::ops::Deref for TempGuard {
    type Target = PathBuf;

    fn deref(&self) -> &PathBuf {
        &self.path
    }
}

impl AsRef<Path> for TempGuard {
    fn as_ref(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempGuard {
    fn drop(&mut self) {
        let roots = [std::env::temp_dir()];
        let removal = Removal {
            allowed_roots: &roots,
            protected: &[],
            proof: Proof::Marker { owner: None },
            reason: "test finished",
            log_file: None,
        };
        // A process the test just killed (a pane) can hold a file or its
        // working folder there a moment longer; what still fails keeps its
        // marker for the janitor.
        for _ in 0..20 {
            match remove_owned(&self.path, &removal) {
                Err(RemoveError::Failed(_)) => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                _ => break,
            }
        }
    }
}

/// Mark an existing test folder (under `%TEMP%`, created by the caller) so
/// the janitor can remove it once this process is gone.
pub fn mark_test_dir(dir: &Path, kind: &str) {
    let owner = dir
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let _ = Marker::new(owner, kind).write(dir);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request<'a>(roots: &'a [PathBuf], proof: Proof<'a>) -> Removal<'a> {
        Removal {
            allowed_roots: roots,
            protected: &[],
            proof,
            reason: "test",
            log_file: None,
        }
    }

    fn marker_proof() -> Proof<'static> {
        Proof::Marker { owner: None }
    }

    #[test]
    fn marker_round_trips_and_rejects_garbage() {
        let mut marker = Marker::new("pane-attempt-1", "worker");
        marker.run_id = Some("run-1".into());
        marker.attempt_id = Some("attempt-1".into());
        assert_eq!(Marker::parse(&marker.render()), Some(marker));
        assert_eq!(Marker::parse("owner=x\nkind=y\n"), None);
        assert_eq!(Marker::parse("sambl-scratch 1\nkind=y\n"), None);
    }

    #[test]
    fn scratch_refuses_relative_parent_and_drive_roots() {
        let base = TempGuard::unique("scratch-refuse");
        let roots = [base.to_path_buf()];
        let r = request(&roots, marker_proof());
        assert_eq!(
            check_removal(Path::new("relative/dir"), &r),
            Err(Refusal::NotAbsolute)
        );
        assert_eq!(
            check_removal(&base.join("a").join("..").join("b"), &r),
            Err(Refusal::Relative)
        );
        let root = if cfg!(windows) { r"C:\" } else { "/" };
        let roots_with_root = [PathBuf::from(root)];
        assert_eq!(
            check_removal(Path::new(root), &request(&roots_with_root, marker_proof())),
            Err(Refusal::DriveRoot)
        );
    }

    #[test]
    fn scratch_refuses_paths_outside_or_equal_to_allowed_roots() {
        let base = TempGuard::unique("scratch-roots");
        let roots = [base.join("scratch")];
        let outside = base.join("other");
        Marker::new("o", "worker").write(&outside).unwrap();
        let r = request(&roots, marker_proof());
        assert_eq!(
            check_removal(&outside, &r),
            Err(Refusal::NotUnderAllowedRoot)
        );
        Marker::new("o", "worker").write(&roots[0]).unwrap();
        assert_eq!(
            check_removal(&roots[0], &r),
            Err(Refusal::NotUnderAllowedRoot)
        );
        // A sibling whose name only starts like the root is outside it.
        let sibling = base.join("scratch-not");
        Marker::new("o", "worker").write(&sibling).unwrap();
        assert_eq!(
            check_removal(&sibling, &r),
            Err(Refusal::NotUnderAllowedRoot)
        );
        assert!(remove_owned(&outside, &r).is_err());
        assert!(outside.join(MARKER).exists());
    }

    #[test]
    fn scratch_refuses_home_temp_and_protected_paths() {
        let temp = std::env::temp_dir();
        let parent = temp.parent().unwrap().to_path_buf();
        // Linux's /tmp sits right under /, its parent the root itself.
        let roots = [parent.parent().unwrap_or(&parent).to_path_buf()];
        // The temp folder itself, and its parent (it holds the temp folder).
        let r = request(&roots, marker_proof());
        assert!(matches!(
            check_removal(&temp, &r),
            Err(Refusal::Protected(_)) | Err(Refusal::NotUnderAllowedRoot)
        ));
        if parent.parent().is_some() {
            assert!(matches!(
                check_removal(&parent, &r),
                Err(Refusal::Protected(_))
            ));
        } else {
            assert_eq!(check_removal(&parent, &r), Err(Refusal::DriveRoot));
        }
        if let Some(home) = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }) {
            let home = PathBuf::from(home);
            let roots = [home.parent().unwrap().to_path_buf()];
            assert!(matches!(
                check_removal(&home, &request(&roots, marker_proof())),
                Err(Refusal::Protected(_))
            ));
        }
        let base = TempGuard::unique("scratch-protected");
        let workspace = base.join("ws");
        let holder = base.join("holder");
        Marker::new("o", "worker").write(&holder).unwrap();
        std::fs::create_dir_all(holder.join("inner")).unwrap();
        let roots = [base.to_path_buf()];
        let protected = [holder.join("inner"), workspace];
        let r = Removal {
            protected: &protected,
            ..request(&roots, marker_proof())
        };
        assert_eq!(
            check_removal(&holder, &r),
            Err(Refusal::Protected(holder.join("inner")))
        );
    }

    #[test]
    fn scratch_refuses_unmarked_and_foreign_folders() {
        let base = TempGuard::unique("scratch-owner");
        let roots = [base.to_path_buf()];
        let bare = base.join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(bare.join("keep.txt"), "x").unwrap();
        assert_eq!(
            remove_owned(&bare, &request(&roots, marker_proof())),
            Err(RemoveError::Refused(Refusal::NoMarker))
        );
        assert!(bare.join("keep.txt").exists());
        let owned = base.join("owned");
        Marker::new("pane-a", "worker").write(&owned).unwrap();
        let wrong = Proof::Marker {
            owner: Some("pane-b"),
        };
        assert!(matches!(
            check_removal(&owned, &request(&roots, wrong)),
            Err(Refusal::WrongOwner { .. })
        ));
        let journal = Proof::Journal { owner: "pane-b" };
        assert!(matches!(
            check_removal(&owned, &request(&roots, journal)),
            Err(Refusal::WrongOwner { .. })
        ));
        assert_eq!(
            check_removal(&base.join("missing"), &request(&roots, marker_proof())),
            Err(Refusal::Missing)
        );
    }

    #[test]
    fn scratch_refuses_repo_roots_without_a_test_repo_marker() {
        let base = TempGuard::unique("scratch-repo");
        let roots = [base.to_path_buf()];
        let repo = base.join("repo");
        Marker::new("o", "worker").write(&repo).unwrap();
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        assert_eq!(
            check_removal(&repo, &request(&roots, marker_proof())),
            Err(Refusal::RepoRoot)
        );
        Marker::new("o", "test-repo").write(&repo).unwrap();
        assert!(check_removal(&repo, &request(&roots, marker_proof())).is_ok());
    }

    #[test]
    fn scratch_removal_unlinks_links_and_never_touches_their_targets() {
        let base = TempGuard::unique("scratch-links");
        let roots = [base.join("scratch")];
        let target = base.join("target");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join("precious.txt"), "keep").unwrap();
        let owned = roots[0].join("pane-a");
        Marker::new("pane-a", "worker").write(&owned).unwrap();
        std::fs::write(owned.join("build.bin"), "12345").unwrap();
        if !link_dir(&target, &owned.join("node_modules")) {
            return;
        }
        // A link at the top: the marker can't be read through it.
        let top_link = roots[0].join("pane-b");
        assert!(link_dir(&target, &top_link));
        assert_eq!(
            check_removal(&top_link, &request(&roots, marker_proof())),
            Err(Refusal::NoMarker)
        );
        let removed = remove_owned(&owned, &request(&roots, marker_proof())).unwrap();
        assert!(!owned.exists());
        assert!(removed.bytes >= 5);
        assert!(target.join("precious.txt").exists());
        let journal = Proof::Journal { owner: "pane-b" };
        let removed = remove_owned(&top_link, &request(&roots, journal)).unwrap();
        assert!(removed.link_only);
        assert!(!top_link.exists());
        assert!(target.join("precious.txt").exists());
    }

    #[test]
    fn scratch_removals_are_logged() {
        let base = TempGuard::unique("scratch-log");
        let roots = [base.join("scratch")];
        let owned = roots[0].join("pane-a");
        Marker::new("pane-a", "worker").write(&owned).unwrap();
        let log = base.join("removals.log");
        let r = Removal {
            log_file: Some(&log),
            ..request(&roots, marker_proof())
        };
        remove_owned(&owned, &r).unwrap();
        let text = std::fs::read_to_string(&log).unwrap();
        assert!(
            text.contains("removed") && text.contains("owner=pane-a"),
            "{text}"
        );
    }

    #[cfg(windows)]
    #[test]
    fn scratch_removal_that_fails_part_way_keeps_the_marker() {
        use std::os::windows::fs::OpenOptionsExt;
        let base = TempGuard::unique("scratch-in-use");
        let roots = [base.to_path_buf()];
        let owned = base.join("pane-a");
        Marker::new("pane-a", "worker").write(&owned).unwrap();
        let busy = owned.join("zz-busy.db");
        // No sharing at all: the delete fails while this is open.
        let held = std::fs::OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .share_mode(0)
            .open(&busy)
            .unwrap();
        assert!(matches!(
            remove_owned(&owned, &request(&roots, marker_proof())),
            Err(RemoveError::Failed(_))
        ));
        assert_eq!(Marker::read(&owned).map(|m| m.owner), Some("pane-a".into()));
        drop(held);
        remove_owned(&owned, &request(&roots, marker_proof())).unwrap();
        assert!(!owned.exists());
    }

    #[test]
    fn temp_guard_marks_and_removes_its_folder() {
        let guard = TempGuard::unique("guard-check");
        let path = guard.to_path_buf();
        assert!(Marker::read(&path).is_some_and(|m| m.is_test()));
        std::fs::write(path.join("x"), "y").unwrap();
        drop(guard);
        assert!(!path.exists());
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
}
