//! Test-only fakes shared by the daemon, CLI and natives tests. Tests must
//! never run a real agent CLI (see docs/testing.md), so:
//!
//! - [`fake_bin_dir`] holds `omp`, `claude` and `codex` executables built from
//!   `src/fake_agent.rs`: each prints its arguments and echoes stdin;
//!   [`copy_fake_agent`] puts a copy where a test wants its own path.
//! - [`isolate`] points a `sambl`/`sambld` child at those fakes and turns on
//!   the daemon's test mode (fake substitution, the real-agent guard, and a
//!   kill-on-close job for every agent it launches), with a data folder
//!   and worktree root of its own and no way to reach the live daemon.
//! - [`TestProcesses`] owns the processes a test starts itself: dropping it
//!   kills them and everything they spawned, and fails the test if any
//!   survive.

pub mod fake_scaleway;
pub use fake_scaleway::FakeScaleway;

use sambl_natives::job::ReapJob;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::Duration;

/// Turns on the daemon's test mode in a `sambld` (any non-empty value but `0`).
pub const TEST_MODE_ENV: &str = "SAMBL_TEST_MODE";
/// Folders (PATH syntax) holding fake agent CLIs a test daemon may launch.
pub const FAKE_DIR_ENV: &str = "SAMBL_TEST_FAKE_DIR";
/// Test name the daemon's guard messages name.
pub const TEST_NAME_ENV: &str = "SAMBL_TEST_NAME";

/// Bytes every fake agent executable holds (`src/fake_agent.rs`). The
/// daemon's real-agent guard refuses an `omp`/`claude`/`codex` without them,
/// wherever it lies: a real agent, or a copied `cmd.exe` posing as a fake.
pub const FAKE_AGENT_MARKER: &[u8] = b"sambl-test-fake-agent-marker:1";

/// Folder with the fake `omp`, `claude` and `codex`.
pub fn fake_bin_dir() -> PathBuf {
    PathBuf::from(env!("SAMBL_FAKE_BIN_DIR"))
}

/// Bytes the fake `ssh` holds (`src/fake_ssh.rs`): in test mode the daemon
/// runs no ssh without them.
pub const FAKE_SSH_MARKER: &[u8] = b"sambl-test-fake-ssh-marker:1";

/// The fake `ssh` (`src/fake_ssh.rs`): runs a check host's commands
/// locally, in a folder per host under [`fake_remote_root`].
pub fn fake_ssh() -> PathBuf {
    fake_bin_dir().join(format!("ssh{}", std::env::consts::EXE_SUFFIX))
}

/// The host key the fake `ssh` offers unless the host's folder has a
/// `host-key` file (a public key; its private half was thrown away).
pub const FAKE_HOST_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILxLS/X4u0aU8ihNvY/VvfhtE/oyYpJ90fn92dXrXM93";

/// Its fingerprint, as `ssh-keygen -l` prints it.
pub const FAKE_HOST_KEY_FINGERPRINT: &str = "SHA256:PSHySnD5MseTs/eiiQHLVvJB9bD/rP6VLTMmz799nRQ";

/// Another key, for a host that changed its key.
pub const OTHER_HOST_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAICyc3maxQcwjJTR8O7dNKP83v55CqW5nzFT4TKNgGBIC";

/// Where the fake `ssh` keeps its hosts when `SAMBL_FAKE_REMOTE_ROOT` is
/// unset: `<fake bin dir>/../fake-remote/<host>`.
pub fn fake_remote_root() -> PathBuf {
    fake_bin_dir()
        .parent()
        .expect("fake bin dir has a parent")
        .join("fake-remote")
}

/// `C:\a\b` as the fake host's `sh` sees it (`/c/a/b`); unchanged elsewhere.
/// A test's check host base folder is a folder of its fake host this way.
pub fn sh_path(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let bytes = text.as_bytes();
    if cfg!(windows) && bytes.len() >= 2 && bytes[1] == b':' {
        format!("/{}{}", text[..1].to_lowercase(), &text[2..])
    } else {
        text
    }
}

/// The fake for `name` (`omp`, `claude` or `codex`).
pub fn fake_agent(name: &str) -> PathBuf {
    fake_bin_dir().join(format!("{name}{}", std::env::consts::EXE_SUFFIX))
}

/// A copy of the fake `name` in `dir` (created if missing), for a test that
/// launches an agent CLI by a path of its own under the temp dir. Unlike a
/// copy of cmd.exe it takes any command line, however long (a prompt passed
/// as an argument), and needs no language resources beside it.
pub fn copy_fake_agent(name: &str, dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir).expect("create the fake agent's folder");
    let copy = dir.join(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(fake_agent(name), &copy).expect("copy the fake agent");
    copy
}

/// The running test's name: libtest names each test's thread after it.
pub fn current_test() -> String {
    std::thread::current()
        .name()
        .filter(|name| *name != "main")
        .map(str::to_owned)
        .unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.file_stem()?.to_string_lossy().into_owned()))
                .unwrap_or_else(|| "unknown test".into())
        })
}

/// Variables a worker pane hands its shell. A test started from a pane
/// inherits them, and a child that kept `SAMBL_DAEMON_URL` would talk to the
/// live daemon (as cmd_roundtrip.rs did before 2026-09-26: the
/// "integration-run" and "sambl-it @ ..." plans in the live journal).
pub const PANE_ENV: [&str; 9] = [
    "SAMBL_DAEMON_URL",
    "SAMBL_DAEMON_TOKEN",
    "SAMBL_RUN_ID",
    "SAMBL_AGENT_ID",
    "SAMBL_ATTEMPT_ID",
    "SAMBL_TRACE_ID",
    "SAMBL_ROLE",
    "SAMBL_SESSION_ID",
    "SAMBL_SCRATCH_DIR",
];

/// A scratch folder of the running test, created if missing:
/// `<fake bin dir>/../scratch/<pid>-<hash of the test name>` in the cargo
/// target dir, so it is never the user's data folder and `cargo clean`
/// removes it. Short, as worktrees go below it.
pub fn scratch_dir() -> PathBuf {
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    current_test().hash(&mut hash);
    let dir = fake_bin_dir()
        .parent()
        .expect("fake bin dir has a parent")
        .join("scratch")
        .join(format!(
            "{}-{:08x}",
            std::process::id(),
            hash.finish() as u32
        ));
    std::fs::create_dir_all(&dir).expect("create the test's scratch folder");
    dir
}

/// Environment for a `sambl` or `sambld` a test starts: daemon test mode,
/// the fakes first on PATH and as `SAMBL_CLAUDE_BIN`, the test's name, a
/// data folder and worktree root of its own ([`scratch_dir`]), and none of
/// a worker pane's variables ([`PANE_ENV`]): without `SAMBL_DAEMON_URL` the
/// child can only reach a daemon the test points it at. Variables the test
/// already set on `cmd`, before or after this, win.
pub fn isolate(cmd: &mut Command) -> &mut Command {
    // What the test set on `cmd` before calling this stays.
    let chosen: Vec<OsString> = cmd.get_envs().map(|(key, _)| key.to_owned()).collect();
    let unset = |name: &str| !chosen.iter().any(|key| key.eq_ignore_ascii_case(name));
    for name in PANE_ENV.into_iter().filter(|name| unset(name)) {
        cmd.env_remove(name);
    }
    // The fakes go first on the PATH the test chose, else on ours.
    let base = cmd
        .get_envs()
        .find(|(key, _)| key.eq_ignore_ascii_case("PATH"))
        .map(|(_, value)| value.map(OsStr::to_owned).unwrap_or_default())
        .or_else(|| std::env::var_os("PATH"))
        .unwrap_or_default();
    let path =
        std::env::join_paths(std::iter::once(fake_bin_dir()).chain(std::env::split_paths(&base)))
            .expect("fake bin dir joins PATH");
    let scratch = scratch_dir();
    let vars = [
        (TEST_MODE_ENV, "1".into()),
        (FAKE_DIR_ENV, fake_bin_dir().into_os_string()),
        (TEST_NAME_ENV, current_test().into()),
        ("SAMBL_CLAUDE_BIN", fake_agent("claude").into_os_string()),
        // Check hosts are reached through the fake ssh only.
        ("SAMBL_SSH", fake_ssh().into_os_string()),
        ("SAMBL_DATA_DIR", scratch.join("data").into_os_string()),
        (
            "SAMBL_WORKTREE_ROOT",
            scratch.join("worktrees").into_os_string(),
        ),
        // `sambl daemon autostart` writes here, never the real sign-in list.
        (
            "SAMBL_AUTOSTART_KEY",
            format!(r"Software\SamblTest\autostart-{}", std::process::id()).into(),
        ),
    ];
    for (name, value) in vars {
        if unset(name) {
            cmd.env(name, value);
        }
    }
    cmd.env("PATH", path)
}

/// Processes a test started, in a kill-on-close job (Windows) or their own
/// process groups (unix). On Windows everything they spawn joins too.
/// Dropping it kills them all and fails the test if one survives.
pub struct TestProcesses {
    job: ReapJob,
    test: String,
}

impl TestProcesses {
    pub fn new() -> Self {
        Self {
            job: ReapJob::new().expect("create test process job"),
            test: current_test(),
        }
    }

    /// Spawn `cmd` with [`isolate`]'s environment, inside the job. On
    /// Windows it starts suspended and joins the job before it runs, so
    /// nothing it starts can escape the job (it replaces `cmd`'s creation
    /// flags).
    pub fn spawn(&self, cmd: &mut Command) -> std::io::Result<Child> {
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(cmd, 0);
        #[cfg(windows)]
        {
            const CREATE_SUSPENDED: u32 = 0x0000_0004;
            std::os::windows::process::CommandExt::creation_flags(cmd, CREATE_SUSPENDED);
            let mut child = isolate(cmd).spawn()?;
            let joined = self
                .job
                .adopt(child.id())
                .map_err(|error| std::io::Error::other(error.to_string()))
                .and_then(|()| resume(&child));
            if let Err(error) = joined {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            Ok(child)
        }
        #[cfg(not(windows))]
        {
            let child = isolate(cmd).spawn()?;
            self.adopt(&child);
            Ok(child)
        }
    }

    /// Put an already running child in the job.
    pub fn adopt(&self, child: &Child) {
        // A child that already exited cannot join; nothing is left to reap.
        let _ = self.job.adopt(child.id());
    }
}

/// Resume a child started with `CREATE_SUSPENDED` (std keeps no handle to
/// its main thread).
#[cfg(windows)]
fn resume(child: &Child) -> std::io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    #[link(name = "ntdll", kind = "raw-dylib")]
    extern "system" {
        fn NtResumeProcess(process: *mut core::ffi::c_void) -> i32;
    }
    // SAFETY: the handle is the live child's, with PROCESS_SUSPEND_RESUME.
    let status = unsafe { NtResumeProcess(child.as_raw_handle()) };
    if status < 0 {
        return Err(std::io::Error::other(format!(
            "NtResumeProcess failed: {status:#x}"
        )));
    }
    Ok(())
}

impl Default for TestProcesses {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for TestProcesses {
    fn drop(&mut self) {
        let survivors = self
            .job
            .reap(Duration::from_secs(10), || {})
            .expect("reap test processes");
        if !survivors.is_empty() && !std::thread::panicking() {
            panic!(
                "test `{}` leaked child processes {survivors:?} that survived being killed",
                self.test
            );
        }
    }
}

/// `Command::new(program)` with [`isolate`]'s environment, for `sambl` and
/// `sambld` children that may start a daemon.
pub fn command(program: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut cmd = Command::new(program);
    isolate(&mut cmd);
    cmd
}

/// `sambld` built from this checkout into the running test's target dir,
/// so tests never run a stale or missing one (they used to skip silently
/// when `target/<profile>/sambld` was not built). Built once per test
/// binary with the cargo that builds the tests; a no-op when it is fresh.
pub fn sambld() -> PathBuf {
    static BUILT: std::sync::OnceLock<Result<PathBuf, String>> = std::sync::OnceLock::new();
    BUILT
        .get_or_init(build_sambld)
        .clone()
        .unwrap_or_else(|error| panic!("cannot build sambld for this test: {error}"))
}

fn build_sambld() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // Test binaries run from <target dir>/<profile>/deps.
    let profile_dir = exe
        .parent()
        .and_then(Path::parent)
        .ok_or("test binary has no profile dir")?;
    let target_dir = profile_dir.parent().ok_or("profile dir has no parent")?;
    let profile = profile_dir
        .file_name()
        .and_then(OsStr::to_str)
        .ok_or("profile dir name")?;
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../Cargo.toml");
    let mut cargo = Command::new(env!("CARGO"));
    cargo
        .args(["build", "--quiet", "-p", "sambl-daemon", "--bin", "sambld"])
        .arg("--manifest-path")
        .arg(&manifest)
        .arg("--target-dir")
        .arg(target_dir);
    match profile {
        "debug" => {}
        "release" => {
            cargo.arg("--release");
        }
        other => {
            cargo.args(["--profile", other]);
        }
    }
    let out = cargo.output().map_err(|e| format!("run cargo: {e}"))?;
    if !out.status.success() {
        return Err(format!(
            "cargo build -p sambl-daemon --bin sambld failed: {}",
            String::from_utf8_lossy(&out.stderr)
        ));
    }
    let bin = profile_dir.join(format!("sambld{}", std::env::consts::EXE_SUFFIX));
    if bin.is_file() {
        Ok(bin)
    } else {
        Err(format!("cargo built sambld, but not at {}", bin.display()))
    }
}

/// A free port on 127.0.0.1 for a daemon a test starts, never the live
/// daemon's 4499. Taken from 20000..32000, below the ranges the OS hands out
/// for port 0 and outgoing connections (49152 and up on Windows and macOS,
/// 32768 and up on Linux): binding port 0 and releasing it let any other
/// test's bind or connection take the port before the daemon bound it.
/// Each call in a process tries a different port.
pub fn free_port() -> u16 {
    use std::sync::atomic::{AtomicU32, Ordering};
    const FIRST: u32 = 20000;
    const COUNT: u32 = 12000;
    static NEXT: AtomicU32 = AtomicU32::new(0);
    // Test binaries running side by side start at different ports.
    let start = std::process::id().wrapping_mul(7919);
    for _ in 0..COUNT {
        let port =
            (FIRST + start.wrapping_add(NEXT.fetch_add(1, Ordering::Relaxed)) % COUNT) as u16;
        if std::net::TcpListener::bind(("127.0.0.1", port)).is_ok() {
            return port;
        }
    }
    panic!("no free port in {FIRST}..{}", FIRST + COUNT);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_of(cmd: &Command, name: &str) -> Option<Option<OsString>> {
        cmd.get_envs()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.map(OsStr::to_owned))
    }

    #[test]
    fn isolate_cuts_the_live_daemon_and_user_folders() {
        // What a test started from a worker pane inherits.
        std::env::set_var("SAMBL_DAEMON_URL", "http://127.0.0.1:4499");
        let mut cmd = Command::new("sambl");
        isolate(&mut cmd);
        for name in PANE_ENV {
            assert_eq!(env_of(&cmd, name), Some(None), "{name} is removed");
        }
        let scratch = scratch_dir();
        assert_eq!(
            env_of(&cmd, "SAMBL_DATA_DIR"),
            Some(Some(scratch.join("data").into_os_string()))
        );
        assert_eq!(
            env_of(&cmd, "SAMBL_WORKTREE_ROOT"),
            Some(Some(scratch.join("worktrees").into_os_string()))
        );
        assert!(scratch.starts_with(fake_bin_dir().parent().unwrap()));
    }

    /// The child is in the job before it runs, and then runs normally.
    #[test]
    fn spawned_children_join_the_job_and_run() {
        use std::io::{Read, Write};
        use std::process::Stdio;
        let processes = TestProcesses::new();
        let mut child = processes
            .spawn(
                Command::new(fake_agent("omp"))
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped()),
            )
            .unwrap();
        #[cfg(windows)]
        assert!(processes.job.live().unwrap().contains(&child.id()));
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(b"ping\n").unwrap();
        drop(stdin);
        let mut out = String::new();
        child
            .stdout
            .take()
            .unwrap()
            .read_to_string(&mut out)
            .unwrap();
        assert!(out.contains("fake omp got: ping"), "{out}");
        assert!(child.wait().unwrap().success());
    }

    #[test]
    fn isolate_keeps_what_the_test_set() {
        let mut cmd = Command::new("sambl");
        cmd.env("SAMBL_DAEMON_URL", "http://127.0.0.1:1")
            .env("SAMBL_DATA_DIR", "own-data")
            .env("PATH", "own-bin");
        isolate(&mut cmd);
        assert_eq!(
            env_of(&cmd, "SAMBL_DAEMON_URL"),
            Some(Some("http://127.0.0.1:1".into()))
        );
        assert_eq!(
            env_of(&cmd, "SAMBL_DATA_DIR"),
            Some(Some("own-data".into()))
        );
        let path = env_of(&cmd, "PATH").flatten().unwrap();
        let dirs: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(dirs, [fake_bin_dir(), PathBuf::from("own-bin")]);
    }
}
