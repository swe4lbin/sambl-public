//! `sambl-natives`: every platform `if` in the codebase lives here.
//!
//! Windows: ConPTY + Job Objects + named pipe + `%APPDATA%`.
//! macOS/Linux: forkpty + process groups + unix socket + app-support dir.
//! Real PTY backends land after the spine; the trait boundary is now.

// Private build only: build.rs sets the cfg when src/autostart.rs is in the tree.
#[cfg(sambl_autostart)]
pub mod autostart;
pub mod awake;
#[cfg(windows)]
mod conpty;
pub mod daemon_log;
pub mod disk;
pub mod dump;
pub mod elevation;
pub mod git;
pub mod health;
pub mod job;
pub mod kill;
pub mod lock;
pub mod memory;
pub mod pagefile;
pub mod pipe;
pub mod pty;
pub mod scratch;
pub mod supervise;
pub mod token;
pub mod token_leak;
pub use portable_pty::{Child as PtyChild, MasterPty as PtyMaster};

use std::path::PathBuf;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum NativeError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("pty not yet implemented on this platform")]
    NotImplemented,
}

/// OS app-data dir for sambl state. NEVER inside the project tree
/// (which may be cloud-synced — WAL + sync = corruption).
pub fn data_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("SAMBL_DATA_DIR") {
        return PathBuf::from(dir);
    }
    #[cfg(target_os = "windows")]
    {
        let base = std::env::var("APPDATA").unwrap_or_else(|_| ".".into());
        PathBuf::from(base).join("sambl")
    }
    #[cfg(target_os = "macos")]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        PathBuf::from(home).join("Library/Application Support/sambl")
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        let home = std::env::var("HOME").unwrap_or_else(|_| ".".into());
        PathBuf::from(home).join(".local/share/sambl")
    }
}

/// Stable, non-reversible key for a project path (8 hex chars of a hash).
pub fn project_key(project_path: &str) -> String {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    project_path.hash(&mut h);
    format!("{:08x}", h.finish() as u32)
}

/// Journal path for a project: `<data_dir>/journals/<key>.db`.
pub fn journal_path(project_path: &str) -> PathBuf {
    data_dir()
        .join("journals")
        .join(format!("{}.db", project_key(project_path)))
}

/// Daemon endpoint: named pipe on Windows, unix socket elsewhere.
pub fn endpoint() -> String {
    if let Ok(ep) = std::env::var("SAMBL_ENDPOINT") {
        return ep;
    }
    #[cfg(target_os = "windows")]
    {
        r"\\.\pipe\sambl-daemon".to_string()
    }
    #[cfg(not(target_os = "windows"))]
    {
        data_dir().join("sambl.sock").to_string_lossy().into_owned()
    }
}

/// Minimal PTY surface. The daemon owns every PTY; the UI never spawns.
pub trait Pty {
    fn spawn(&mut self, cmd: &str, args: &[&str], cwd: &str) -> Result<(), NativeError>;
    fn write(&mut self, data: &[u8]) -> Result<(), NativeError>;
    fn resize(&mut self, cols: u16, rows: u16) -> Result<(), NativeError>;
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NativeError>;
    fn wait(&mut self) -> Result<u32, NativeError>;
}

/// Spine stub: real ConPTY/forkpty backends replace this, same trait.
pub struct StubPty {
    pub written: Vec<u8>,
    pub cols: u16,
    pub rows: u16,
}

impl StubPty {
    pub fn new() -> Self {
        Self {
            written: Vec::new(),
            cols: 80,
            rows: 24,
        }
    }
}

impl Default for StubPty {
    fn default() -> Self {
        Self::new()
    }
}

impl Pty for StubPty {
    fn spawn(&mut self, _cmd: &str, _args: &[&str], _cwd: &str) -> Result<(), NativeError> {
        Ok(())
    }
    fn write(&mut self, data: &[u8]) -> Result<(), NativeError> {
        self.written.extend_from_slice(data);
        Ok(())
    }
    fn resize(&mut self, cols: u16, rows: u16) -> Result<(), NativeError> {
        self.cols = cols;
        self.rows = rows;
        Ok(())
    }
    fn read(&mut self, _buf: &mut [u8]) -> Result<usize, NativeError> {
        Ok(0)
    }
    fn wait(&mut self) -> Result<u32, NativeError> {
        Ok(0)
    }
}

/// Kill a process tree. Windows: Job Objects. Unix: process group + escalate.
pub fn kill_tree(pid: u32) -> Result<(), NativeError> {
    kill::kill_tree(pid)
}

/// Minutes the machine's local time is ahead of UTC right now (daylight
/// saving included); 0 where unknown.
pub fn local_utc_offset_minutes() -> i32 {
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::SYSTEMTIME;
        use windows_sys::Win32::System::SystemInformation::{GetLocalTime, GetSystemTime};
        let minutes = |time: &SYSTEMTIME| i32::from(time.wHour) * 60 + i32::from(time.wMinute);
        // SAFETY: both only write the SYSTEMTIME they are given.
        let (local, utc) = unsafe {
            let mut local: SYSTEMTIME = std::mem::zeroed();
            let mut utc: SYSTEMTIME = std::mem::zeroed();
            GetLocalTime(&mut local);
            GetSystemTime(&mut utc);
            (local, utc)
        };
        let mut offset = minutes(&local) - minutes(&utc);
        // Across midnight the dates differ by a day.
        if local.wDay != utc.wDay {
            let local_later =
                (local.wYear, local.wMonth, local.wDay) > (utc.wYear, utc.wMonth, utc.wDay);
            offset += if local_later { 1440 } else { -1440 };
        }
        offset
    }
    #[cfg(not(windows))]
    {
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn journal_path_is_outside_project() {
        let p = journal_path("C:/work/synced-project");
        let s = p.to_string_lossy();
        assert!(
            !s.contains("synced-project"),
            "journal must not live in synced tree: {s}"
        );
        assert!(s.ends_with(".db"));
    }
    #[cfg(target_os = "windows")]
    #[test]
    fn real_pty_echo_and_resize() {
        use super::pty::RealPty;
        use super::Pty;
        let mut pty = RealPty::spawn("cmd", &[], None, 80, 24, &[]).unwrap();
        pty.resize(120, 40).unwrap();
        // Blocking reads run on a thread; the main thread enforces the
        // deadline, because ConPTY keeps the pipe open with no data in it.
        // The thread owns the pty end to end: write, read to marker, exit.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            pty.write(b"echo sambl-pty-probe\r\n").unwrap();
            let mut buf = [0u8; 256];
            let mut out = Vec::new();
            loop {
                match pty.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        out.extend_from_slice(&buf[..n]);
                        if out.windows(15).any(|w| w == b"sambl-pty-probe") {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let _ = pty.write(b"exit\r\n");
            let code = pty.wait().unwrap_or(999);
            // Close the process handle before the caller goes on.
            drop(pty);
            let _ = tx.send((out, code));
        });
        match rx.recv_timeout(std::time::Duration::from_secs(20)) {
            Ok((out, code)) => {
                let text = String::from_utf8_lossy(&out);
                assert!(text.contains("sambl-pty-probe"), "pty output: {text:?}");
                assert_eq!(code, 0, "child must exit 0");
            }
            Err(_) => panic!("pty round trip timed out"),
        }
    }

    /// Run `script` in PowerShell in a PTY inside `job`; its output once it
    /// printed `ALLOC-` and a word, and its exit code.
    #[cfg(target_os = "windows")]
    fn powershell_in_job(script: &str, job: &super::memory::MemoryJob) -> (String, u32) {
        powershell_in_jobs(
            script,
            super::pty::SpawnJobs {
                memory: Some(job),
                ..super::pty::SpawnJobs::default()
            },
        )
    }

    /// [`powershell_in_job`] with any jobs.
    #[cfg(target_os = "windows")]
    fn powershell_in_jobs(script: &str, jobs: super::pty::SpawnJobs<'_>) -> (String, u32) {
        use super::pty::RealPty;
        let mut pty = RealPty::spawn_in(
            "powershell.exe",
            &[
                "-NoLogo",
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                script,
            ],
            None,
            120,
            24,
            &[],
            &[],
            jobs,
        )
        .unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 512];
            let mut out = Vec::new();
            while let Ok(n) = pty.read(&mut buf) {
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&out);
                if text.contains("ALLOC-OK") || text.contains("ALLOC-REFUSED") {
                    break;
                }
            }
            let code = pty.wait().unwrap_or(999);
            let _ = tx.send((String::from_utf8_lossy(&out).into_owned(), code));
        });
        rx.recv_timeout(std::time::Duration::from_secs(60))
            .expect("powershell in a job timed out")
    }

    #[cfg(target_os = "windows")]
    const ALLOC_512MB: &str =
        "try { $b = New-Object byte[] (512MB); $b[0] = 1; 'ALLOC-OK' } catch { 'ALLOC-REFUSED' }";

    #[cfg(target_os = "windows")]
    #[test]
    fn pty_child_past_its_job_cap_is_refused_and_reported() {
        let watch = super::memory::MemoryWatch::new().unwrap();
        let job = watch.job(42, 256 << 20).unwrap();
        let (out, _) = powershell_in_job(ALLOC_512MB, &job);
        assert!(out.contains("ALLOC-REFUSED"), "pty output: {out:?}");
        // Once the process has exited, its hit is there after a settle.
        assert!(job.settle(std::time::Duration::from_secs(10)));
        let hit = watch.take_hits().into_iter().next();
        let hit = super::memory::complete_hit(hit.expect("no memory-limit notification"), &job);
        assert_eq!(hit.key, 42);
        assert!(hit.image.eq_ignore_ascii_case("powershell.exe"), "{hit:?}");
        assert!(hit.peak_commit > 0, "{hit:?}");
        assert_eq!(hit.limit, 256 << 20);
    }

    /// On a busy machine the watch thread may read a hit only after the
    /// process that made it has exited: the hit still names it.
    #[cfg(target_os = "windows")]
    #[test]
    fn a_hit_read_after_the_process_exited_still_names_it() {
        let watch = super::memory::MemoryWatch::new().unwrap();
        let job = watch.job(43, 256 << 20).unwrap();
        watch.hold_hits(true);
        let (out, _) = powershell_in_job(ALLOC_512MB, &job);
        assert!(out.contains("ALLOC-REFUSED"), "pty output: {out:?}");
        // PowerShell has exited; let the console host let go of it too.
        std::thread::sleep(std::time::Duration::from_millis(500));
        watch.hold_hits(false);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let hit = loop {
            if let Some(hit) = watch.take_hits().into_iter().next() {
                break hit;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no memory-limit notification"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        };
        assert_eq!(hit.key, 43);
        assert!(hit.image.eq_ignore_ascii_case("powershell.exe"), "{hit:?}");
        assert!(hit.peak_commit > 0, "{hit:?}");
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn the_shared_budget_caps_a_pane_below_its_own_cap() {
        use super::pty::SpawnJobs;
        let watch = super::memory::MemoryWatch::new().unwrap();
        let budget = watch.job(7, 256 << 20).unwrap();
        let pane = watch.job(8, 1 << 30).unwrap();
        let (out, _) = powershell_in_jobs(
            ALLOC_512MB,
            SpawnJobs {
                budget: Some(&budget),
                memory: Some(&pane),
                ..SpawnJobs::default()
            },
        );
        assert!(out.contains("ALLOC-REFUSED"), "pty output: {out:?}");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let hits = loop {
            let hits = watch.take_hits();
            if !hits.is_empty() {
                break hits;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "no memory-limit notification"
            );
            std::thread::sleep(std::time::Duration::from_millis(25));
        };
        assert!(hits.iter().all(|hit| hit.key == 7), "{hits:?}");
        // The pane job that held the process is known with the hit.
        assert_eq!(hits[0].within, vec![8], "{hits:?}");
        assert_eq!(
            super::memory::complete_hit(hits[0].clone(), &budget).limit,
            256 << 20
        );
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn a_job_knows_its_processes_and_those_of_nested_jobs() {
        let watch = super::memory::MemoryWatch::new().unwrap();
        let budget = watch.job(1, 0).unwrap();
        let pane = watch.job(2, 0).unwrap();
        let other = watch.job(3, 0).unwrap();
        let mut child = std::process::Command::new("ping")
            .args(["-n", "30", "127.0.0.1"])
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        budget.adopt(child.id()).unwrap();
        pane.adopt(child.id()).unwrap();
        assert!(budget.contains(child.id()));
        assert!(pane.contains(child.id()));
        assert!(!other.contains(child.id()));
        let _ = child.kill();
        let _ = child.wait();
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn pty_child_in_an_uncapped_job_allocates_freely() {
        let watch = super::memory::MemoryWatch::new().unwrap();
        let job = watch.job(1, 0).unwrap();
        let (out, code) = powershell_in_job(ALLOC_512MB, &job);
        assert!(out.contains("ALLOC-OK"), "pty output: {out:?}");
        assert_eq!(code, 0);
        assert!(job.memory().unwrap().peak_job >= 512 << 20);
        assert!(watch.take_hits().is_empty());
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn empty_cmd_spawns_default_shell() {
        use super::pty::RealPty;
        let pty = RealPty::spawn("", &[], None, 80, 24, &[]);
        assert!(
            pty.is_ok(),
            "empty cmd must not exec a PATH directory: {:?}",
            pty.err()
        );
        if let Ok(mut pty) = pty {
            let _ = pty.kill();
        }
    }

    #[cfg(not(target_os = "windows"))]
    #[test]
    fn real_pty_echo_and_resize() {
        use super::pty::RealPty;
        let mut pty = RealPty::spawn("/bin/echo", &["sambl-pty-probe"], None, 80, 24, &[]).unwrap();
        pty.resize(120, 40).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 256];
            loop {
                match pty.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if tx.send(buf[..n].to_vec()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
            let code = pty.wait().unwrap_or(999);
            let _ = tx.send(format!("__exit__{code}").into_bytes());
        });
        let mut out = Vec::new();
        let start = std::time::Instant::now();
        let mut exit = None;
        while start.elapsed() < std::time::Duration::from_secs(15) {
            match rx.recv_timeout(std::time::Duration::from_millis(500)) {
                Ok(chunk) => {
                    if chunk.starts_with(b"__exit__") {
                        exit = Some(chunk);
                        break;
                    }
                    out.extend_from_slice(&chunk);
                    if out.windows(15).any(|w| w == b"sambl-pty-probe") {
                        break;
                    }
                }
                Err(_) => {
                    if start.elapsed() >= std::time::Duration::from_secs(15) {
                        break;
                    }
                }
            }
        }
        let text = String::from_utf8_lossy(&out);
        assert!(text.contains("sambl-pty-probe"), "pty output: {text:?}");
        assert!(
            exit.is_none() || exit.unwrap().ends_with(b"0"),
            "child must exit 0"
        );
    }
    #[test]
    fn stub_pty_records_writes_and_resize() {
        let mut pty = StubPty::new();
        pty.spawn("omp", &["--help"], ".").unwrap();
        pty.write(b"hi").unwrap();
        pty.resize(120, 40).unwrap();
        assert_eq!(pty.written, b"hi");
        assert_eq!((pty.cols, pty.rows), (120, 40));
    }
    #[cfg(target_os = "windows")]
    #[test]
    fn kill_tree_reaps_hung_child() {
        use super::pty::RealPty;
        let _pty = RealPty::spawn("cmd", &["/k"], None, 80, 24, &[]).unwrap();
        let pid = _pty.pid().expect("child pid");
        // ConPTY children hang on this host (ADR-005) — ideal fixture:
        // there is guaranteed something alive to reap.
        super::kill_tree(pid).expect("kill tree");
        let start = std::time::Instant::now();
        loop {
            let gone = std::process::Command::new("tasklist")
                .args(["/FI", &format!("PID eq {pid}"), "/FO", "CSV"])
                .output()
                .map(|o| !String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
                .unwrap_or(true);
            if gone || start.elapsed() > std::time::Duration::from_secs(10) {
                assert!(gone, "pid {pid} still alive after kill_tree");
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    #[test]
    fn second_lock_claim_fails_until_released() {
        let dir = super::scratch::TempGuard::unique("lock");
        let _first = super::lock::LockFile::acquire(&dir).unwrap();
        assert!(super::lock::LockFile::acquire(&dir).is_err());
        drop(_first);
        assert!(super::lock::LockFile::acquire(&dir).is_ok());
    }
}
