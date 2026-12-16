//! `PathOpen`: a local path clicked in the desktop UI (a brief, a step
//! spec, a terminal) opens on this machine.
//!
//! - The path is a `file://` URI, an absolute path (`C:\x`, `C:/x`, Git
//!   Bash's `/c/x`) or one relative to `base` (the plan root, the pane's
//!   folder). A trailing `:line[:col]` (`src/a.rs:120:5`) is dropped when the
//!   path with it does not exist. The result must exist.
//! - `reveal` shows it selected in its folder. Otherwise a folder opens in
//!   Explorer and a file with a safe extension ([`SAFE_TO_OPEN`]) opens with
//!   its default app; anything else (programs, scripts, shortcuts, ...) is
//!   only revealed: a link in agent text must never run something.
//! - Explorer starts directly (`explorer.exe <path>`, `explorer.exe
//!   /select,<path>`), never through `cmd /c start`, so no shell parses the
//!   path. The opener is injectable ([`Opener`]): tests never launch it.
//! - Remote devices may not use it (`remote::access`): it acts on the PC.

use crate::{Daemon, DaemonError};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// Extensions a link opens with the default app; the rest are revealed.
pub(crate) const SAFE_TO_OPEN: [&str; 16] = [
    "html", "htm", "png", "jpg", "jpeg", "gif", "webp", "svg", "pdf", "md", "txt", "json", "log",
    "csv", "diff", "patch",
];

/// What happened to a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Action {
    /// Opened (a folder in Explorer, a file with its default app).
    Open,
    /// Shown selected in its folder.
    Reveal,
}

impl Action {
    fn as_str(self) -> &'static str {
        match self {
            Action::Open => "open",
            Action::Reveal => "reveal",
        }
    }
}

/// Opens and reveals paths; the system one launches Explorer.
pub(crate) trait Opener: Send + Sync {
    fn open(&self, path: &Path) -> std::io::Result<()>;
    fn reveal(&self, path: &Path) -> std::io::Result<()>;
    /// An http(s) URL ([`web_url`]) in the default browser.
    fn open_url(&self, url: &str) -> std::io::Result<()>;
}

/// `text` when it is an http(s) URL a link may open: the desktop app's
/// window opens no new windows itself, so its web links come here and go
/// to the default browser. Nothing else with a scheme is opened.
pub(crate) fn web_url(text: &str) -> Option<&str> {
    let text = text.trim();
    let lower = text.get(..8).unwrap_or(text).to_ascii_lowercase();
    let web = lower.starts_with("http://") || lower.starts_with("https://");
    let clean = text.len() <= 4096
        && !text
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || c == '"');
    (web && clean).then_some(text)
}

/// The machine's file manager and default apps.
pub(crate) struct SystemOpener;

#[cfg(windows)]
impl SystemOpener {
    fn explorer(arg: String) -> std::io::Result<()> {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};
        // Not from PATH: the Windows folder's own Explorer.
        let exe = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\Windows"))
            .join("explorer.exe");
        let spawn = |flags: u32| {
            Command::new(&exe)
                .raw_arg(&arg)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .creation_flags(flags)
                .spawn()
        };
        // Out of the daemon's job when it may leave it, so the window does
        // not close with the daemon.
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        spawn(CREATE_BREAKAWAY_FROM_JOB)
            .or_else(|_| spawn(0))
            .map(drop)
    }
}

/// `path` the way Explorer takes it: backslashes, quoted (a Windows path
/// has no `"` in it).
#[cfg(windows)]
fn explorer_path(path: &Path) -> String {
    format!("\"{}\"", path.to_string_lossy().replace('/', "\\"))
}

#[cfg(windows)]
impl Opener for SystemOpener {
    fn open(&self, path: &Path) -> std::io::Result<()> {
        Self::explorer(explorer_path(path))
    }

    fn reveal(&self, path: &Path) -> std::io::Result<()> {
        Self::explorer(format!("/select,{}", explorer_path(path)))
    }

    fn open_url(&self, url: &str) -> std::io::Result<()> {
        // Explorer hands a URL to the default browser.
        Self::explorer(format!("\"{url}\""))
    }
}

#[cfg(not(windows))]
impl Opener for SystemOpener {
    fn open(&self, path: &Path) -> std::io::Result<()> {
        let tool = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(tool).arg(path).spawn().map(drop)
    }

    fn reveal(&self, path: &Path) -> std::io::Result<()> {
        if cfg!(target_os = "macos") {
            return std::process::Command::new("open")
                .arg("-R")
                .arg(path)
                .spawn()
                .map(drop);
        }
        self.open(path.parent().unwrap_or(path))
    }

    fn open_url(&self, url: &str) -> std::io::Result<()> {
        self.open(Path::new(url))
    }
}

/// `text` without a trailing `:line` or `:line:col`, if it has one (never
/// down to a bare drive, `C:`).
pub(crate) fn strip_line_suffix(text: &str) -> Option<&str> {
    let mut rest = text;
    for _ in 0..2 {
        let Some((head, tail)) = rest.rsplit_once(':') else {
            break;
        };
        if tail.is_empty() || !tail.bytes().all(|b| b.is_ascii_digit()) {
            break;
        }
        rest = head;
    }
    let drive_only = rest.len() <= 2 && rest.ends_with(':') || rest.len() == 1;
    (rest.len() < text.len() && !rest.is_empty() && !drive_only).then_some(rest)
}

/// Git Bash's `/c/Users/...` as `C:/Users/...` (Windows only).
fn msys_drive(text: &str) -> Option<String> {
    if !cfg!(windows) {
        return None;
    }
    let bytes = text.as_bytes();
    let drive = bytes.get(1).filter(|b| b.is_ascii_alphabetic())?;
    (bytes[0] == b'/' && matches!(bytes.get(2), None | Some(b'/'))).then(|| {
        format!(
            "{}:/{}",
            (*drive as char).to_ascii_uppercase(),
            text.get(3..).unwrap_or("")
        )
    })
}

/// One path as given, without checking it exists.
fn as_path(text: &str, base: Option<&str>) -> Result<PathBuf, String> {
    let text = text.trim();
    if text
        .get(..7)
        .is_some_and(|s| s.eq_ignore_ascii_case("file://"))
    {
        return crate::brief_files::file_uri_path(text)
            .ok_or_else(|| format!("{text} is not a local file URI"));
    }
    let path = PathBuf::from(msys_drive(text).unwrap_or_else(|| text.to_owned()));
    if path.is_absolute() {
        return Ok(path);
    }
    let base = base
        .map(str::trim)
        .filter(|base| !base.is_empty())
        .ok_or_else(|| {
            format!("{text} is a relative path, and no folder was given to find it in")
        })?;
    let base = as_path(base, None)?;
    if !base.is_absolute() {
        return Err(format!("{} is not an absolute folder", base.display()));
    }
    Ok(base.join(path))
}

/// The existing file or folder `text` names (see the module docs),
/// absolute and normalized.
pub(crate) fn resolve(text: &str, base: Option<&str>) -> Result<PathBuf, String> {
    let text = text
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '<' | '>' | '`'));
    if text.is_empty() {
        return Err("no path given".into());
    }
    let mut candidates = vec![text];
    if let Some(stripped) = strip_line_suffix(text) {
        candidates.push(stripped);
    }
    let mut first_error = None;
    for candidate in candidates {
        match as_path(candidate, base) {
            Ok(path) => {
                let path = without_dots(&std::path::absolute(&path).unwrap_or(path));
                if path.exists() {
                    return Ok(path);
                }
            }
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    Err(first_error.unwrap_or_else(|| format!("{text}: no such file or folder on this computer")))
}

/// `path` with its `.` and `..` taken out as text, the way
/// `std::path::absolute` already does on Windows (on unix it keeps them).
fn without_dots(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            // `..` at the root stays at the root.
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// [`resolve`], then a relative path in each of `repos` in turn: in a
/// workspace of several repos the base is the folder holding them, and an
/// agent writes paths from inside a repo (`tests/a.test.ts` is
/// `<root>/acme-web/tests/a.test.ts`), or of a file only its plan branch has.
pub(crate) fn resolve_in(
    text: &str,
    base: Option<&str>,
    repos: &[PathBuf],
) -> Result<PathBuf, String> {
    let error = match resolve(text, base) {
        Ok(path) => return Ok(path),
        Err(error) => error,
    };
    // A diff names its files `a/<path>` and `b/<path>`.
    let trimmed = text.trim();
    let undiffed = trimmed
        .strip_prefix("a/")
        .or_else(|| trimmed.strip_prefix("b/"));
    if let Some(undiffed) = undiffed {
        if let Ok(path) = resolve(undiffed, base) {
            return Ok(path);
        }
    }
    for candidate in std::iter::once(text).chain(undiffed) {
        for repo in repos.iter().filter_map(|repo| repo.to_str()) {
            if let Ok(path) = resolve(candidate, Some(repo)) {
                return Ok(path);
            }
        }
    }
    Err(error)
}

/// Whether two folder paths name the same folder, however they are
/// written (slashes, case on Windows, a trailing separator).
fn same_folder(a: &str, b: &str) -> bool {
    let norm = |path: &str| {
        let path = msys_drive(path.trim()).unwrap_or_else(|| path.trim().to_owned());
        let path = path.replace('\\', "/");
        let path = path.trim_end_matches('/').to_owned();
        if cfg!(windows) {
            path.to_lowercase()
        } else {
            path
        }
    };
    !a.trim().is_empty() && norm(a) == norm(b)
}

/// Where a relative link under `base` may also be: for each plan rooted at
/// `base` (open plans first), its plan worktrees (work not landed yet), then
/// its repos' checkouts in the root.
pub(crate) fn repo_folders(runs: &[sambl_wire::Run], base: &str) -> Vec<PathBuf> {
    let mut rooted: Vec<&sambl_wire::Run> = runs
        .iter()
        .filter(|run| same_folder(&run.root, base))
        .collect();
    rooted.sort_by_key(|run| run.archived);
    let mut folders: Vec<PathBuf> = Vec::new();
    let mut add = |folder: PathBuf| {
        if !folders.contains(&folder) {
            folders.push(folder);
        }
    };
    for run in &rooted {
        for branch in &run.branches {
            if !branch.worktree.trim().is_empty() {
                add(PathBuf::from(&branch.worktree));
            }
        }
    }
    for run in &rooted {
        for branch in &run.branches {
            if !branch.repo.trim().is_empty() {
                add(Path::new(&run.root).join(&branch.repo));
            }
        }
    }
    folders
}

/// What a click on `path` (which exists) does, and why it was only
/// revealed when it was asked to open.
pub(crate) fn decide(path: &Path, reveal: bool) -> (Action, Option<String>) {
    if reveal {
        return (Action::Reveal, None);
    }
    if path.is_dir() {
        return (Action::Open, None);
    }
    let ext = path
        .extension()
        .and_then(|ext| ext.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if SAFE_TO_OPEN.contains(&ext.as_str()) {
        return (Action::Open, None);
    }
    let what = if ext.is_empty() {
        "a file without an extension".to_owned()
    } else {
        format!("a .{ext} file")
    };
    (
        Action::Reveal,
        Some(format!(
            "{what} is not opened from a link; it is shown in its folder instead"
        )),
    )
}

/// `PathOpen`: resolve, decide, then open or reveal through `opener`.
pub(crate) fn run(
    opener: &dyn Opener,
    path: &str,
    base: Option<&str>,
    repos: &[PathBuf],
    reveal: bool,
) -> Result<serde_json::Value, DaemonError> {
    if let Some(url) = web_url(path) {
        opener
            .open_url(url)
            .map_err(|error| DaemonError::Rejected(format!("could not open {url}: {error}")))?;
        tracing::info!(%url, "web link opened in the default browser");
        return Ok(serde_json::json!({ "path": url, "action": "open" }));
    }
    let resolved = resolve_in(path, base, repos).map_err(|error| {
        // A link that does nothing on screen leaves a trace here.
        tracing::warn!(%path, base = base.unwrap_or(""), %error, "a link did not open");
        DaemonError::Rejected(error)
    })?;
    let (action, note) = decide(&resolved, reveal);
    let done = match action {
        Action::Open => opener.open(&resolved),
        Action::Reveal => opener.reveal(&resolved),
    };
    done.map_err(|error| {
        DaemonError::Rejected(format!(
            "could not {} {}: {error}",
            action.as_str(),
            resolved.display()
        ))
    })?;
    tracing::info!(path = %resolved.display(), action = action.as_str(), "path opened from a link");
    let mut answer = serde_json::json!({
        "path": resolved.to_string_lossy(),
        "action": action.as_str(),
    });
    if let Some(note) = note {
        answer["note"] = note.into();
    }
    Ok(answer)
}

impl Daemon {
    /// The opener `PathOpen` uses, to call outside the daemon lock.
    pub(crate) fn path_opener(&self) -> Arc<dyn Opener> {
        Arc::clone(&self.path_opener)
    }

    /// The repo folders a relative link under `base` may also be in
    /// ([`repo_folders`]); read under the lock, searched outside it.
    pub(crate) fn path_repo_folders(&self, base: Option<&str>) -> Vec<PathBuf> {
        match (base, self.journal.runs()) {
            (Some(base), Ok(runs)) => repo_folders(&runs, base),
            _ => Vec::new(),
        }
    }

    /// Tests: open and reveal through `opener` instead of Explorer.
    #[cfg(test)]
    pub(crate) fn set_path_opener(&mut self, opener: Arc<dyn Opener>) {
        self.path_opener = opener;
    }

    pub(crate) fn path_open(
        &self,
        path: &str,
        base: Option<&str>,
        reveal: bool,
    ) -> Result<serde_json::Value, DaemonError> {
        let repos = self.path_repo_folders(base);
        run(&*self.path_opener, path, base, &repos, reveal)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sambl_natives::scratch::TempGuard;
    use std::sync::Mutex;

    /// Records what it was asked to do.
    #[derive(Default)]
    struct Recorder(Mutex<Vec<(&'static str, PathBuf)>>);

    impl Opener for Recorder {
        fn open(&self, path: &Path) -> std::io::Result<()> {
            self.0.lock().unwrap().push(("open", path.to_path_buf()));
            Ok(())
        }
        fn reveal(&self, path: &Path) -> std::io::Result<()> {
            self.0.lock().unwrap().push(("reveal", path.to_path_buf()));
            Ok(())
        }
        fn open_url(&self, url: &str) -> std::io::Result<()> {
            self.0.lock().unwrap().push(("url", PathBuf::from(url)));
            Ok(())
        }
    }

    impl Recorder {
        fn take(&self) -> Vec<(&'static str, PathBuf)> {
            std::mem::take(&mut self.0.lock().unwrap())
        }
    }

    #[test]
    fn line_suffixes_are_dropped_but_never_down_to_a_drive() {
        assert_eq!(strip_line_suffix("src/a.rs:120"), Some("src/a.rs"));
        assert_eq!(strip_line_suffix("src/a.rs:120:5"), Some("src/a.rs"));
        assert_eq!(strip_line_suffix(r"C:\x\a.rs:7"), Some(r"C:\x\a.rs"));
        assert_eq!(strip_line_suffix("src/a.rs"), None);
        assert_eq!(strip_line_suffix("C:"), None);
        assert_eq!(strip_line_suffix("C:12"), None);
        assert_eq!(strip_line_suffix("a.rs:x"), None);
    }

    #[test]
    fn a_relative_link_in_a_workspace_of_repos_is_found_in_a_repo_or_plan_worktree() {
        let dir = TempGuard::new("path-open-repos");
        let root = dir.join("workspace");
        let plan = dir.join("plan-worktree");
        std::fs::create_dir_all(root.join("app").join("tests")).unwrap();
        std::fs::create_dir_all(root.join("site").join("brand")).unwrap();
        std::fs::create_dir_all(plan.join("i18n")).unwrap();
        std::fs::write(root.join("app").join("tests").join("a.test.ts"), "").unwrap();
        std::fs::write(root.join("site").join("brand").join("README.md"), "").unwrap();
        std::fs::write(plan.join("i18n").join("new.ts"), "").unwrap();
        let root_text = root.to_string_lossy().into_owned();
        // Written another way than the base the UI sends: only Windows
        // paths ignore case.
        let run_root = if cfg!(windows) {
            root_text.replace('\\', "/").to_uppercase()
        } else {
            root_text.clone()
        };
        let run: sambl_wire::Run = serde_json::from_value(serde_json::json!({
            "id": "run-1",
            "title": "plan",
            "status": "running",
            "pipeline": { "stages": [] },
            "root": run_root,
            "branches": [
                { "repo": "app", "base_branch": "main", "plan_branch": "sambl/plan/run-1",
                  "worktree": plan.to_string_lossy(), "forked_from": "abc" },
                { "repo": "site", "base_branch": "main", "plan_branch": "sambl/plan/run-1",
                  "worktree": "", "forked_from": "abc" }
            ]
        }))
        .unwrap();
        let repos = repo_folders(std::slice::from_ref(&run), &root_text);
        assert_eq!(repos.len(), 3, "{repos:?}");
        let found = |text: &str| resolve_in(text, Some(&root_text), &repos);
        assert!(found("tests/a.test.ts:12").unwrap().ends_with("a.test.ts"));
        assert!(found("brand/README.md").unwrap().ends_with("README.md"));
        // A diff's `a/` and `b/` sides name the same file.
        assert!(found("b/app/tests/a.test.ts")
            .unwrap()
            .ends_with("a.test.ts"));
        assert!(found("a/brand/README.md").unwrap().ends_with("README.md"));
        // Only on the plan branch so far: its plan worktree has it.
        assert!(found("i18n/new.ts")
            .unwrap()
            .starts_with(std::path::absolute(&plan).unwrap()));
        let missing = found("nowhere/x.ts").unwrap_err();
        assert!(missing.contains("no such file or folder"), "{missing}");
        // Other plans' roots add nothing.
        assert!(repo_folders(std::slice::from_ref(&run), "C:/elsewhere").is_empty());
    }

    #[test]
    fn dots_are_taken_out_as_text_on_every_platform() {
        let root = std::path::absolute("/").unwrap();
        let path = |parts: &[&str]| {
            parts
                .iter()
                .fold(root.clone(), |path, part| path.join(part))
        };
        assert_eq!(
            without_dots(&path(&["w", "docs", "..", ".", "docs", "a.md"])),
            path(&["w", "docs", "a.md"])
        );
        assert_eq!(without_dots(&path(&["..", "..", "w"])), path(&["w"]));
        // A trailing `..` or `.` names the folder itself.
        assert_eq!(without_dots(&path(&["w", "docs", ".."])), path(&["w"]));
        assert_eq!(
            without_dots(&path(&["w", "docs", "."])),
            path(&["w", "docs"])
        );
    }

    #[test]
    fn relative_absolute_uri_and_line_forms_resolve_to_what_exists() {
        let dir = TempGuard::new("path-open-resolve");
        let docs = dir.join("docs").join("mockups");
        std::fs::create_dir_all(&docs).unwrap();
        std::fs::write(docs.join("index.html"), "<p>hi</p>").unwrap();
        let file = std::path::absolute(docs.join("index.html")).unwrap();
        let base = dir.to_string_lossy().into_owned();

        let resolved = resolve("docs/mockups/index.html", Some(&base)).unwrap();
        assert_eq!(resolved, file);
        let resolved = resolve("docs/mockups/index.html:12:3", Some(&base)).unwrap();
        assert_eq!(resolved, file);
        let forward = file.to_string_lossy().replace('\\', "/");
        assert_eq!(resolve(&forward, None).unwrap(), file);
        assert_eq!(resolve(&format!("{forward}:40"), None).unwrap(), file);
        let uri = crate::brief_files::file_uri(&file);
        assert_eq!(resolve(&uri, None).unwrap(), file);
        // `..` is normalized.
        assert_eq!(
            resolve("docs/mockups/../mockups/index.html", Some(&base)).unwrap(),
            file
        );

        let missing = resolve("docs/nope.html", Some(&base)).unwrap_err();
        assert!(missing.contains("no such file"), "{missing}");
        let no_base = resolve("docs/mockups/index.html", None).unwrap_err();
        assert!(no_base.contains("relative"), "{no_base}");
        assert!(resolve("  ", None).is_err());
    }

    #[test]
    fn safe_files_and_folders_open_and_everything_else_is_only_revealed() {
        let dir = TempGuard::new("path-open-policy");
        for name in [
            "page.html",
            "shot.PNG",
            "notes.md",
            "run.bat",
            "tool.exe",
            "x.ps1",
            "LICENSE",
        ] {
            std::fs::write(dir.join(name), "x").unwrap();
        }
        let base = dir.to_string_lossy().into_owned();
        let opener = Recorder::default();
        let run_one =
            |name: &str, reveal: bool| run(&opener, name, Some(&base), &[], reveal).unwrap();

        for safe in ["page.html", "shot.PNG", "notes.md"] {
            let answer = run_one(safe, false);
            assert_eq!(answer["action"], "open", "{safe}: {answer}");
            assert!(answer.get("note").is_none(), "{answer}");
        }
        let folder = run_one(".", false);
        assert_eq!(folder["action"], "open", "{folder}");
        let opened: Vec<_> = opener.take().into_iter().map(|(what, _)| what).collect();
        assert_eq!(opened, ["open"; 4]);

        for risky in ["run.bat", "tool.exe", "x.ps1", "LICENSE"] {
            let answer = run_one(risky, false);
            assert_eq!(answer["action"], "reveal", "{risky}: {answer}");
            let note = answer["note"].as_str().unwrap();
            assert!(note.contains("not opened"), "{note}");
        }
        let calls = opener.take();
        assert!(calls.iter().all(|(what, _)| *what == "reveal"), "{calls:?}");
        assert_eq!(calls.len(), 4);

        // Shift+click reveals even what would open.
        let answer = run_one("page.html", true);
        assert_eq!(answer["action"], "reveal");
        let calls = opener.take();
        assert_eq!(calls[0].0, "reveal");
        assert!(calls[0].1.ends_with("page.html"), "{calls:?}");

        // A missing path reaches no opener.
        assert!(run(&opener, "gone.html", Some(&base), &[], false).is_err());
        assert!(opener.take().is_empty());
    }

    #[test]
    fn web_links_go_to_the_default_browser_and_nothing_else_with_a_scheme_does() {
        let opener = Recorder::default();
        let answer = run(&opener, " https://example.com/a?b=1&c=2 ", None, &[], false).unwrap();
        assert_eq!(answer["action"], "open");
        run(&opener, "HTTP://localhost:5173/", None, &[], false).unwrap();
        assert_eq!(
            opener.take(),
            [
                ("url", PathBuf::from("https://example.com/a?b=1&c=2")),
                ("url", PathBuf::from("HTTP://localhost:5173/")),
            ]
        );
        for refused in [
            "javascript:alert(1)",
            "ftp://example.com/x",
            "https://example.com/a b",
            "https://example.com/\"&calc",
        ] {
            assert!(web_url(refused).is_none(), "{refused}");
            assert!(
                run(&opener, refused, None, &[], false).is_err(),
                "{refused}"
            );
        }
        assert!(opener.take().is_empty());
    }

    #[test]
    fn the_command_goes_through_the_daemons_injected_opener() {
        let dir = TempGuard::new("path-open-daemon");
        std::fs::write(dir.join("report.pdf"), "%PDF").unwrap();
        let mut daemon = Daemon::in_memory().unwrap();
        let opener = Arc::new(Recorder::default());
        daemon.set_path_opener(opener.clone());
        let response = daemon.handle_rpc(sambl_wire::RpcRequest {
            jsonrpc: "2.0".into(),
            id: 1,
            method: "cmd".into(),
            params: sambl_wire::Command::PathOpen {
                path: "report.pdf".into(),
                base: Some(dir.to_string_lossy().into_owned()),
                reveal: false,
            },
            trace_id: None,
            request_id: None,
        });
        assert!(response.error.is_none(), "{response:?}");
        assert_eq!(response.result.unwrap()["action"], "open");
        let calls = opener.take();
        assert_eq!(calls.len(), 1);
        assert!(calls[0].1.ends_with("report.pdf"));
    }
}
