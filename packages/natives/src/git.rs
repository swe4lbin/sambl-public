//! The git program Sambl starts.
//!
//! On Windows `git` on PATH is usually Git for Windows' launcher
//! (`<root>\cmd\git.exe`), which starts the real git as its child. Each child
//! the launcher creates leaks about one kernel token that only a reboot frees
//! (docs/investigations/oom-2026-12-04.md, "Does Sambl drive the token
//! leak?"), and the daemon starts git thousands of times an hour. Starting
//! the real binary behind the launcher leaks nothing. The real git puts its
//! own `usr\bin` on its children's PATH, so hooks, aliases and ssh resolve
//! as they do through the launcher.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The git to start, resolved from PATH once per process: the real binary
/// when `git` on PATH is Git for Windows' launcher, else plain `git`.
pub fn program() -> &'static Path {
    static PROGRAM: OnceLock<PathBuf> = OnceLock::new();
    PROGRAM.get_or_init(|| resolve(std::env::var_os("PATH").as_deref()))
}

/// The git `path_env` would start, past Git for Windows' launcher. `git`
/// when PATH has none; always `git` off Windows.
#[cfg(windows)]
pub fn resolve(path_env: Option<&OsStr>) -> PathBuf {
    let found = path_env.and_then(|path| {
        std::env::split_paths(path)
            .map(|dir| dir.join("git.exe"))
            .find(|candidate| candidate.is_file())
    });
    match found {
        Some(found) => behind_launcher(&found).unwrap_or(found),
        None => PathBuf::from("git"),
    }
}

#[cfg(not(windows))]
pub fn resolve(_path_env: Option<&OsStr>) -> PathBuf {
    PathBuf::from("git")
}

/// `path` for a child Sambl starts (pane, worker, check, setup command):
/// the folder of the real git [`program`] goes first among Git's entries,
/// so a `git` the child runs skips the launcher too. See [`with_git_first`].
pub fn child_path(path: &OsStr) -> OsString {
    with_git_first(path, program())
}

/// `path` with `git`'s folder (`<root>\ucrt64\bin` or `<root>\mingw64\bin`
/// of a Git for Windows install) right before the first launcher entry
/// (`<root>\cmd`, `<root>\bin`), or right after the last Windows entry
/// (`%SystemRoot%\...`) when there is none. Nothing else moves, so Git's
/// `usr\bin` (GNU sort, timeout) never gets ahead of System32. Unchanged
/// when `git` is no Git for Windows binary or its folder already comes
/// before the launcher; always unchanged off Windows.
#[cfg(windows)]
pub fn with_git_first(path: &OsStr, git: &Path) -> OsString {
    let Some(bin) = git_for_windows_bin(git) else {
        return path.to_os_string();
    };
    let Some(root) = bin.parent().and_then(Path::parent) else {
        return path.to_os_string();
    };
    let key = |dir: &Path| {
        dir.to_string_lossy()
            .trim_end_matches(['\\', '/'])
            .replace('/', "\\")
            .to_lowercase()
    };
    let bin_key = key(bin);
    let launchers = [key(&root.join("cmd")), key(&root.join("bin"))];
    let entries: Vec<PathBuf> = std::env::split_paths(path).collect();
    let is_launcher = |dir: &PathBuf| launchers.contains(&key(dir));
    let first_launcher = entries.iter().position(is_launcher);
    let first_bin = entries.iter().position(|dir| key(dir) == bin_key);
    match (first_bin, first_launcher) {
        (Some(_), None) => return path.to_os_string(),
        (Some(bin_at), Some(launcher_at)) if bin_at < launcher_at => {
            return path.to_os_string();
        }
        _ => {}
    }
    let mut kept: Vec<PathBuf> = entries
        .into_iter()
        .filter(|dir| key(dir) != bin_key)
        .collect();
    let at = kept.iter().position(is_launcher).unwrap_or_else(|| {
        let windows = key(Path::new(
            &std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()),
        ));
        kept.iter()
            .rposition(|dir| {
                let dir = key(dir);
                dir == windows || dir.starts_with(&format!("{windows}\\"))
            })
            .map_or(kept.len(), |last| last + 1)
    });
    kept.insert(at, bin.to_path_buf());
    // An entry `join_paths` cannot write (a `"` in it): leave PATH as it was.
    std::env::join_paths(kept).unwrap_or_else(|_| path.to_os_string())
}

#[cfg(not(windows))]
pub fn with_git_first(path: &OsStr, _git: &Path) -> OsString {
    path.to_os_string()
}

/// The folder of `git` when it is Git for Windows' real binary,
/// `<root>\ucrt64\bin\git.exe` or `<root>\mingw64\bin\git.exe`.
#[cfg(windows)]
fn git_for_windows_bin(git: &Path) -> Option<&Path> {
    if !git.is_absolute() {
        return None;
    }
    let bin = git.parent()?;
    let prefix = bin.parent()?.file_name()?.to_str()?;
    let is_bin = bin.file_name()?.to_str()?.eq_ignore_ascii_case("bin");
    let known = ["ucrt64", "mingw64"]
        .iter()
        .any(|known| prefix.eq_ignore_ascii_case(known));
    (is_bin && known).then_some(bin)
}

/// The real git behind `found` when it is Git for Windows' launcher
/// (`<root>\cmd\git.exe` or `<root>\bin\git.exe` next to `<root>\ucrt64` or
/// `<root>\mingw64`); `None` when `found` is no launcher.
#[cfg(windows)]
fn behind_launcher(found: &Path) -> Option<PathBuf> {
    let dir = found.parent()?;
    let name = dir.file_name()?.to_str()?;
    if !name.eq_ignore_ascii_case("cmd") && !name.eq_ignore_ascii_case("bin") {
        return None;
    }
    let root = dir.parent()?;
    let prefixes: Vec<PathBuf> = ["ucrt64", "mingw64"]
        .iter()
        .map(|prefix| root.join(prefix))
        .filter(|prefix| prefix.is_dir())
        .collect();
    if prefixes.is_empty() {
        return None;
    }
    prefixes
        .iter()
        .map(|prefix| prefix.join("bin").join("git.exe"))
        .find(|real| real.is_file())
        .or_else(|| from_exec_path(found))
}

/// Ask the launcher where git's programs live (`<prefix>\libexec\git-core`)
/// and take `<prefix>\bin\git.exe`: for a layout this file does not know.
#[cfg(windows)]
fn from_exec_path(launcher: &Path) -> Option<PathBuf> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new(launcher)
        .arg("--exec-path")
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let exec_path = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    let real = exec_path.parent()?.parent()?.join("bin").join("git.exe");
    real.is_file().then_some(real)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::scratch::TempGuard;
    use std::ffi::OsString;

    /// A fake Git install: empty files are enough for the lookup, and
    /// nothing in it is ever started.
    struct Tree(TempGuard);

    impl Tree {
        fn new(tag: &str) -> Tree {
            Tree(TempGuard::new(&format!("git-resolve-{tag}")))
        }

        fn file(&self, rel: &str) -> PathBuf {
            let path = self.0.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, b"").unwrap();
            path
        }

        fn path(&self, dirs: &[&str]) -> OsString {
            std::env::join_paths(dirs.iter().map(|dir| self.0.join(dir))).unwrap()
        }
    }

    #[test]
    fn the_launcher_resolves_to_the_ucrt64_git() {
        let tree = Tree::new("ucrt64");
        tree.file(r"Git\cmd\git.exe");
        let real = tree.file(r"Git\ucrt64\bin\git.exe");
        tree.file(r"Git\mingw64\bin\git.exe");
        let path = tree.path(&["empty", r"Git\cmd"]);
        assert_eq!(resolve(Some(&path)), real);
    }

    #[test]
    fn the_launcher_resolves_to_the_mingw64_git_without_ucrt64() {
        let tree = Tree::new("mingw64");
        tree.file(r"Git\cmd\git.exe");
        let real = tree.file(r"Git\mingw64\bin\git.exe");
        let path = tree.path(&[r"Git\cmd"]);
        assert_eq!(resolve(Some(&path)), real);
    }

    #[test]
    fn the_bin_launcher_resolves_too() {
        let tree = Tree::new("bin");
        tree.file(r"Git\bin\git.exe");
        let real = tree.file(r"Git\ucrt64\bin\git.exe");
        let path = tree.path(&[r"Git\bin"]);
        assert_eq!(resolve(Some(&path)), real);
    }

    #[test]
    fn a_real_git_on_path_is_used_as_is() {
        let tree = Tree::new("real");
        let real = tree.file(r"Git\ucrt64\bin\git.exe");
        tree.file(r"Git\cmd\git.exe");
        let path = tree.path(&[r"Git\ucrt64\bin", r"Git\cmd"]);
        assert_eq!(resolve(Some(&path)), real);
        let other = tree.file(r"tools\bin\git.exe");
        let path = tree.path(&[r"tools\bin"]);
        assert_eq!(resolve(Some(&path)), other);
    }

    #[test]
    fn no_git_on_path_falls_back_to_plain_git() {
        let tree = Tree::new("none");
        tree.file(r"Git\cmd\git-gui.exe");
        let path = tree.path(&[r"Git\cmd", "empty"]);
        assert_eq!(resolve(Some(&path)), PathBuf::from("git"));
        assert_eq!(resolve(None), PathBuf::from("git"));
    }

    #[test]
    fn the_resolved_git_runs() {
        let out = std::process::Command::new(program())
            .arg("--version")
            .output()
            .unwrap();
        assert!(out.status.success(), "{} --version", program().display());
    }

    const REAL: &str = r"C:\Program Files\Git\ucrt64\bin\git.exe";

    fn system32() -> String {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        format!(r"{root}\System32")
    }

    /// `with_git_first` of `dirs` joined, split again.
    fn child(dirs: &[&str], git: &str) -> Vec<String> {
        let path = std::env::join_paths(dirs).unwrap();
        std::env::split_paths(&with_git_first(&path, Path::new(git)))
            .map(|dir| dir.to_string_lossy().into_owned())
            .collect()
    }

    #[test]
    fn the_real_git_folder_goes_right_before_the_launcher() {
        let system32 = system32();
        let system32 = system32.as_str();
        let dirs = [
            r"C:\tools",
            system32,
            r"C:\Program Files\nodejs",
            r"C:\Program Files\Git\cmd",
            r"C:\Users\me\.cargo\bin",
        ];
        assert_eq!(
            child(&dirs, REAL),
            [
                r"C:\tools",
                system32,
                r"C:\Program Files\nodejs",
                r"C:\Program Files\Git\ucrt64\bin",
                r"C:\Program Files\Git\cmd",
                r"C:\Users\me\.cargo\bin",
            ]
        );
        // The bin launcher counts too, and so does a mingw64 git.
        let dirs = [system32, r"D:\Git\bin"];
        assert_eq!(
            child(&dirs, r"D:\Git\mingw64\bin\git.exe"),
            [system32, r"D:\Git\mingw64\bin", r"D:\Git\bin"]
        );
    }

    #[test]
    fn a_real_git_folder_already_ahead_of_the_launcher_changes_nothing() {
        let system32 = system32();
        let system32 = system32.as_str();
        let dirs = [
            r"C:\Program Files\Git\ucrt64\bin\",
            system32,
            r"C:\Program Files\Git\cmd",
        ];
        assert_eq!(child(&dirs, REAL), dirs);
        let dirs = [system32, r"c:\program files\git\UCRT64\bin"];
        assert_eq!(child(&dirs, REAL), dirs);
    }

    #[test]
    fn a_real_git_folder_behind_the_launcher_moves_ahead_of_it_once() {
        let system32 = system32();
        let system32 = system32.as_str();
        let dirs = [
            system32,
            r"C:\Program Files\Git\cmd",
            r"C:\Program Files\Git\ucrt64\bin",
            r"C:\other",
            r"C:\Program Files\Git\ucrt64\bin",
        ];
        assert_eq!(
            child(&dirs, REAL),
            [
                system32,
                r"C:\Program Files\Git\ucrt64\bin",
                r"C:\Program Files\Git\cmd",
                r"C:\other",
            ]
        );
    }

    #[test]
    fn without_a_launcher_entry_the_folder_follows_the_windows_entries() {
        let system32 = system32();
        let system32 = system32.as_str();
        let wbem = format!(r"{system32}\Wbem");
        let wbem = wbem.as_str();
        let dirs = [r"C:\tools", system32, wbem, r"C:\later"];
        assert_eq!(
            child(&dirs, REAL),
            [
                r"C:\tools",
                system32,
                wbem,
                r"C:\Program Files\Git\ucrt64\bin",
                r"C:\later",
            ]
        );
        assert_eq!(
            child(&[r"C:\tools"], REAL),
            [r"C:\tools", r"C:\Program Files\Git\ucrt64\bin"]
        );
    }

    #[test]
    fn no_git_for_windows_binary_leaves_path_unchanged() {
        let system32 = system32();
        let system32 = system32.as_str();
        let dirs = [system32, r"C:\Program Files\Git\cmd", r"C:\x"];
        for git in [
            "git",
            r"C:\tools\bin\git.exe",
            r"C:\Program Files\Git\usr\bin\git.exe",
            r"C:\Program Files\Git\cmd\git.exe",
        ] {
            assert_eq!(child(&dirs, git), dirs, "{git}");
        }
    }

    #[test]
    fn git_usr_bin_never_gets_ahead_of_system32() {
        let system32 = system32();
        let system32 = system32.as_str();
        let dirs = [
            r"C:\Users\me\bin",
            system32,
            r"C:\Program Files\Git\cmd",
            r"C:\Program Files\Git\usr\bin",
        ];
        let out = child(&dirs, REAL);
        let at = |dir: &str| out.iter().position(|entry| entry == dir).unwrap();
        assert!(
            at(system32) < at(r"C:\Program Files\Git\usr\bin"),
            "{out:?}"
        );
        assert!(
            at(system32) < at(r"C:\Program Files\Git\ucrt64\bin"),
            "{out:?}"
        );
        assert_eq!(out.len(), dirs.len() + 1);
    }

    #[test]
    fn the_child_path_finds_the_resolved_git_first() {
        let path = std::env::var_os("PATH").unwrap_or_default();
        if !program().is_absolute() {
            return;
        }
        let first = std::env::split_paths(&child_path(&path))
            .map(|dir| dir.join("git.exe"))
            .find(|git| git.is_file());
        assert_eq!(first.as_deref(), Some(program()));
    }

    #[test]
    fn the_first_git_on_path_wins() {
        let tree = Tree::new("order");
        let first = tree.file(r"a\git.exe");
        tree.file(r"Git\cmd\git.exe");
        tree.file(r"Git\ucrt64\bin\git.exe");
        let path = tree.path(&["a", r"Git\cmd"]);
        assert_eq!(resolve(Some(&path)), first);
    }
}
