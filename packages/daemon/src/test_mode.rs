//! Test mode: a daemon under test never launches a real agent CLI.
//!
//! Active in this crate's unit tests (`cfg(test)`), in any cargo test binary
//! (an executable in `target/<profile>/deps`), after [`enable`], and in a
//! `sambld` started with `SAMBL_TEST_MODE` set (the test helpers in
//! `sambl-test-fakes` set it). While active:
//!
//! - a profile naming an agent CLI by its bare name (`omp`, `claude`,
//!   `codex`) launches the fake of that name from a fake folder instead
//!   ([`fake_launch`]);
//! - [`guard`] panics, naming the test, when a launch (or a command a shell
//!   it launches runs) still resolves to an agent CLI that is not a test
//!   fake, wherever it lies, or names an agent CLI's npm package;
//! - every launched process joins the daemon's kill-on-close job, and
//!   dropping the daemon fails the test if one survives (`Daemon::drop`).
//!
//! See docs/testing.md.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

pub const TEST_MODE_ENV: &str = "SAMBL_TEST_MODE";
/// Folders (PATH syntax) holding fake agent CLIs.
pub const FAKE_DIR_ENV: &str = "SAMBL_TEST_FAKE_DIR";
/// Test name for guard messages from a `sambld` a test started.
pub const TEST_NAME_ENV: &str = "SAMBL_TEST_NAME";

/// Executable names of real agent CLIs.
const AGENT_CLIS: [&str; 3] = ["omp", "claude", "codex"];

static FAKE_DIRS: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// Turn test mode on for this process, with fakes from `fake_dir`
/// (normally `sambl_test_fakes::fake_bin_dir()`). Integration tests that
/// run a `Daemon` in-process call this first.
pub fn enable(fake_dir: impl Into<PathBuf>) {
    let fake_dir = fake_dir.into();
    let mut dirs = FAKE_DIRS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner());
    if !dirs.contains(&fake_dir) {
        dirs.push(fake_dir);
    }
}

pub fn active() -> bool {
    cfg!(test)
        || !FAKE_DIRS
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
            .is_empty()
        || std::env::var_os(TEST_MODE_ENV).is_some_and(|value| !value.is_empty() && value != "0")
        || cargo_test_binary()
}

/// Cargo puts unit and integration test executables in
/// `target/<profile>/deps`, beside `.fingerprint`; `sambld` never runs there.
fn cargo_test_binary() -> bool {
    static TEST_BINARY: OnceLock<bool> = OnceLock::new();
    *TEST_BINARY.get_or_init(|| {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let Some(dir) = exe.parent() else {
            return false;
        };
        dir.file_name() == Some(OsStr::new("deps"))
            && dir
                .parent()
                .is_some_and(|profile| profile.join(".fingerprint").is_dir())
    })
}

fn fake_dirs() -> Vec<PathBuf> {
    let mut dirs = FAKE_DIRS
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
        .clone();
    if let Some(env) = std::env::var_os(FAKE_DIR_ENV) {
        dirs.extend(std::env::split_paths(&env).filter(|dir| !dir.as_os_str().is_empty()));
    }
    #[cfg(test)]
    dirs.push(sambl_test_fakes::fake_bin_dir());
    dirs
}

fn agent_name(path: &Path) -> Option<&'static str> {
    let stem = path.file_stem()?.to_str()?;
    AGENT_CLIS
        .into_iter()
        .find(|cli| stem.eq_ignore_ascii_case(cli))
}

/// In test mode, the fake to launch for a bare agent CLI name.
pub(crate) fn fake_launch(binary: &str) -> Option<String> {
    let binary = binary.trim();
    let path = Path::new(binary);
    if !active() || path.components().count() != 1 {
        return None;
    }
    let name = agent_name(path)?;
    let file = format!("{name}{}", std::env::consts::EXE_SUFFIX);
    fake_dirs()
        .into_iter()
        .map(|dir| dir.join(&file))
        .find(|fake| fake.is_file())
        .map(|fake| fake.to_string_lossy().into_owned())
}

/// Name of the test that is running, for guard messages.
pub fn test_name() -> String {
    if let Some(name) = std::env::var_os(TEST_NAME_ENV) {
        return name.to_string_lossy().into_owned();
    }
    let exe = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.file_stem()?.to_string_lossy().into_owned()))
        .unwrap_or_default();
    match std::thread::current().name() {
        Some(name) if name != "main" => name.to_owned(),
        Some(name) => format!("{exe} (thread {name})"),
        None => format!("{exe} (unnamed thread)"),
    }
}

/// What `program` would launch: a path as given (relative to `cwd`), else
/// the first match on `path_env`, trying PATHEXT extensions on Windows.
fn resolve(program: &str, path_env: &OsStr, cwd: Option<&Path>) -> Option<PathBuf> {
    let program = Path::new(program.trim());
    let candidates = |base: PathBuf| {
        let mut all = vec![base.clone()];
        if cfg!(windows) && base.extension().is_none() {
            let exts = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".into());
            all.extend(
                exts.split(';')
                    .filter(|ext| !ext.is_empty())
                    .map(|ext| base.with_extension(ext.trim_start_matches('.'))),
            );
        }
        all.into_iter().find(|candidate| candidate.is_file())
    };
    if program.components().count() > 1 || program.is_absolute() {
        let full = match cwd {
            Some(cwd) if program.is_relative() => cwd.join(program),
            _ => program.to_path_buf(),
        };
        return candidates(full);
    }
    std::env::split_paths(path_env).find_map(|dir| candidates(dir.join(program)))
}

/// Bytes every test fake holds (`sambl_test_fakes::FAKE_AGENT_MARKER`).
const FAKE_AGENT_MARKER: &[u8] = b"sambl-test-fake-agent-marker:1";

/// Whether `path` is a test fake: its file holds [`FAKE_AGENT_MARKER`].
/// Where it lies does not matter, so neither a real agent under the temp dir
/// nor a copied `cmd.exe` named `omp.exe` passes as one.
fn is_fake(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|bytes| {
        bytes
            .windows(FAKE_AGENT_MARKER.len())
            .any(|window| window == FAKE_AGENT_MARKER)
    })
}

/// npm packages of agent CLIs, refused when a launch names them (as `npx
/// @anthropic-ai/claude-code` or `node .../@anthropic-ai/claude-code/cli.js`).
const AGENT_PACKAGES: [&str; 2] = ["@anthropic-ai/claude-code", "@openai/codex"];

/// Shells whose arguments are command lines of their own.
const SHELLS: [&str; 6] = ["cmd", "powershell", "pwsh", "sh", "bash", "zsh"];

/// The program of each command in a shell's command line: the first word
/// after the start and after each `&`, `|`, `;` or line break.
fn shell_programs(args: &[&str]) -> Vec<String> {
    args.iter()
        .flat_map(|arg| arg.split(['&', '|', ';', '\n', '(', ')']))
        .filter_map(|command| command.split_whitespace().next())
        .map(|word| word.trim_matches(['"', '\'']).to_owned())
        .filter(|word| !word.is_empty())
        .collect()
}

fn refuse(resolved: &Path, program: &str) -> ! {
    let message = format!(
        "sambl test guard: test `{}` tried to launch the real agent CLI {} ({program}). \
         Tests must never run real agents: name the agent by its bare name so test mode \
         launches the fake from {:?}, or point the profile at a fake (a copy made with \
         sambl_test_fakes::copy_fake_agent, never a copy of cmd.exe). See docs/testing.md.",
        test_name(),
        resolved.display(),
        fake_dirs(),
    );
    tracing::error!("{message}");
    panic!("{message}");
}

/// Panic if `program` resolves to an agent CLI that is not a test fake.
fn check(program: &str, path_env: &OsStr, cwd: Option<&Path>) {
    let Some(resolved) = resolve(program, path_env, cwd) else {
        return;
    };
    let canonical = resolved.canonicalize().unwrap_or_else(|_| resolved.clone());
    if agent_name(&resolved).is_none() && agent_name(&canonical).is_none() {
        return;
    }
    if !is_fake(&canonical) {
        refuse(&resolved, program);
    }
}

/// In test mode, panic if a launch would run a real agent CLI: `program`,
/// or a command a shell `program` runs, resolves to an `omp`, `claude` or
/// `codex` that is not a test fake ([`is_fake`]), or the launch names an
/// agent CLI's npm package.
pub(crate) fn guard(program: &str, args: &[&str], path_env: &OsStr, cwd: Option<&Path>) {
    if !active() {
        return;
    }
    check(program, path_env, cwd);
    let shell = Path::new(program.trim())
        .file_stem()
        .and_then(OsStr::to_str)
        .is_some_and(|stem| SHELLS.iter().any(|shell| stem.eq_ignore_ascii_case(shell)));
    if shell {
        for inner in shell_programs(args) {
            check(&inner, path_env, cwd);
        }
    }
    for text in std::iter::once(program).chain(args.iter().copied()) {
        let text = text.replace('\\', "/").to_ascii_lowercase();
        if let Some(package) = AGENT_PACKAGES
            .iter()
            .find(|package| text.contains(*package))
        {
            refuse(Path::new(package), program);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of its own for planted programs.
    fn probe_dir(tag: &str) -> Probe {
        Probe(sambl_natives::scratch::TempGuard::unique(&format!(
            "guard-probe-{tag}"
        )))
    }

    struct Probe(sambl_natives::scratch::TempGuard);

    fn path_of(probe: &Probe) -> std::ffi::OsString {
        std::env::join_paths([probe.0.path()]).unwrap()
    }

    /// A stand-in for a real agent CLI named `name` in `dir`: any program
    /// that is not a test fake. Never run.
    fn plant(dir: &Path, name: &str) -> PathBuf {
        let target = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&target, b"real agent stand-in").unwrap();
        target
    }

    /// A test daemon's panes never call back to the live daemon, and it
    /// never uses the user's worktree root or Claude Code projects.
    #[test]
    fn test_daemons_stay_off_the_live_daemon_and_user_folders() {
        let dir = sambl_natives::scratch::TempGuard::new("test-mode-open");
        let opened = crate::Daemon::open(&dir.join("journal.db")).unwrap();
        for daemon in [crate::Daemon::in_memory().unwrap(), opened] {
            assert!(
                !daemon.daemon_url.contains(":4499"),
                "{}",
                daemon.daemon_url
            );
            assert_eq!(daemon.daemon_url, crate::TEST_DAEMON_URL);
            assert_ne!(daemon.worktree_root, crate::disk::default_worktree_root());
            assert_ne!(daemon.claude_config, sambl_harness_claude::config_dir());
        }
    }

    #[test]
    fn bare_agent_names_launch_the_fakes() {
        for name in AGENT_CLIS {
            let fake = fake_launch(name).unwrap();
            assert_eq!(Path::new(&fake), sambl_test_fakes::fake_agent(name));
        }
        assert_eq!(fake_launch("cmd"), None);
        assert_eq!(fake_launch("C:/tools/omp.exe"), None);
        assert_eq!(fake_launch("bin/omp"), None);
    }

    #[test]
    fn the_fakes_carry_the_marker() {
        assert_eq!(FAKE_AGENT_MARKER, sambl_test_fakes::FAKE_AGENT_MARKER);
        for name in AGENT_CLIS {
            assert!(is_fake(&sambl_test_fakes::fake_agent(name)), "{name}");
        }
    }

    #[test]
    fn guard_allows_fakes_and_other_programs() {
        let fakes = std::env::join_paths([sambl_test_fakes::fake_bin_dir()]).unwrap();
        guard("omp", &[], &fakes, None);
        guard(
            sambl_test_fakes::fake_agent("claude").to_str().unwrap(),
            &[],
            OsStr::new(""),
            None,
        );
        // A copy of the fake at a path of its own, anywhere.
        let probe = probe_dir("copy");
        let copy = sambl_test_fakes::copy_fake_agent("omp", &probe.0);
        guard(copy.to_str().unwrap(), &[], OsStr::new(""), None);
        guard(
            "cmd",
            &["/c", "omp --version & exit"],
            &path_of(&probe),
            None,
        );
        // Programs that are no agent CLI run as they are.
        let other = probe
            .0
            .join(format!("tool{}", std::env::consts::EXE_SUFFIX));
        std::fs::write(&other, b"some tool").unwrap();
        guard("tool", &["echo omp claude"], &path_of(&probe), None);
        guard("cmd", &["/c", "echo omp & tool"], &path_of(&probe), None);
    }

    #[test]
    #[should_panic(
        expected = "test `test_mode::tests::guard_refuses_real_omp_on_path` tried to launch the real agent CLI"
    )]
    fn guard_refuses_real_omp_on_path() {
        let probe = probe_dir("omp");
        plant(&probe.0, "omp");
        // Stands in for %LOCALAPPDATA%\omp on PATH. The temp dir is no
        // excuse: only a fake passes.
        guard("omp", &[], &path_of(&probe), None);
    }

    /// The copy of System32's cmd.exe the daemon tests used as `omp` before
    /// commit 58ba677 (kn-77702) must not come back.
    #[test]
    #[should_panic(expected = "never a copy of cmd.exe")]
    fn guard_refuses_a_copied_system_program_as_a_fake_agent() {
        let probe = probe_dir("cmd-copy");
        let system = if cfg!(windows) {
            PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_else(|| r"C:\Windows".into()))
                .join("System32")
                .join("cmd.exe")
        } else {
            PathBuf::from("/bin/sh")
        };
        let omp = probe.0.join(format!("omp{}", std::env::consts::EXE_SUFFIX));
        std::fs::copy(system, &omp).unwrap();
        guard(omp.to_str().unwrap(), &[], OsStr::new(""), None);
    }

    #[test]
    #[should_panic(expected = "tried to launch the real agent CLI")]
    fn guard_refuses_an_agent_a_shell_would_run() {
        let probe = probe_dir("shell");
        plant(&probe.0, "omp");
        guard(
            "cmd",
            &["/c", "echo start & omp --model default"],
            &path_of(&probe),
            None,
        );
    }

    #[test]
    #[should_panic(expected = "tried to launch the real agent CLI @anthropic-ai/claude-code")]
    fn guard_refuses_an_agent_npm_package() {
        guard(
            "npx",
            &["-y", "@anthropic-ai/claude-code"],
            OsStr::new(""),
            None,
        );
    }

    #[test]
    #[should_panic(expected = "tried to launch the real agent CLI")]
    fn daemon_refuses_to_spawn_a_real_agent() {
        let probe = probe_dir("spawn");
        let omp = plant(&probe.0, "omp");
        let mut daemon = crate::Daemon::in_memory().unwrap();
        let _ = daemon.execute(sambl_wire::Command::AgentSpawn {
            run_id: sambl_wire::RunId("run-1".into()),
            pane_id: sambl_wire::PaneId("pane-1".into()),
            profile: sambl_wire::AgentProfile {
                skip_permissions: None,
                permission_mode: None,
                allowed_tools: Vec::new(),
                name: "omp".into(),
                binary: omp.to_string_lossy().into_owned(),
                args: Vec::new(),
                profile: String::new(),
                native_session: None,
                claude_account: None,
                claude_fork_from: None,
            },
        });
    }

    #[test]
    #[should_panic(expected = "Tests must never run real agents")]
    fn guard_refuses_real_claude_by_path() {
        let probe = probe_dir("claude");
        let claude = plant(&probe.0, "claude");
        guard(claude.to_str().unwrap(), &[], OsStr::new(""), None);
    }
}
