//! Single-instance locks: one daemon per journal folder (`daemon.lock`), one
//! supervisor per project and port.
//!
//! The lock is held by the OS on an open file handle (`LockFileEx` on
//! Windows, `flock` elsewhere), not by the pid written into the file. The OS
//! drops it when the owner exits in any way (crash, `taskkill /F`, power
//! loss), so there is nothing to reclaim and no window in which two starters
//! can both win. Until 2026-10-01 the file's pid was the lock: after a
//! reboot that pid could belong to an unrelated process, which made a dead
//! lock look live and kept the daemon from starting.
//!
//! The file still holds the owner's pid, for people and tests to read; the
//! Windows lock covers a byte far past it so reading is never blocked. The
//! file is never deleted: dropping the lock empties it and closes the
//! handle. Deleting it while an owner runs would let a second starter lock a
//! new file of the same name on unix.
//!
//! A file written by a build from before the OS lock carries no OS lock.
//! While its pid is a process that already ran when the file was last
//! written, that old-build owner is treated as live; a pid reused by a
//! process started later (after a reboot) is not.

use super::NativeError;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

pub struct LockFile {
    file: File,
    path: PathBuf,
}

impl LockFile {
    /// Claim `<dir>/daemon.lock`. Fails while another handle holds it, in
    /// this process or another.
    pub fn acquire(dir: &Path) -> Result<Self, NativeError> {
        Self::acquire_named(dir, DAEMON_LOCK)
    }

    /// [`acquire`](Self::acquire) for another single-instance role in the
    /// same folder, such as one daemon supervisor per project and port.
    pub fn acquire_named(dir: &Path, file_name: &str) -> Result<Self, NativeError> {
        std::fs::create_dir_all(dir)?;
        let path = dir.join(file_name);
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)?;
        if !try_lock(&file)? {
            return Err(held(&path, owner_pid(&path)));
        }
        // Ours now: whatever the file says was written by an owner that is
        // gone, unless an old build that knew no OS lock still runs.
        if let Some(pid) = legacy_owner(&mut file, &path) {
            return Err(held(&path, Some(pid)));
        }
        file.set_len(0)?;
        file.seek(SeekFrom::Start(0))?;
        writeln!(file, "{}", std::process::id())?;
        file.flush()?;
        Ok(Self { file, path })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for LockFile {
    /// Empty the file (it no longer names a live owner) and close the
    /// handle, which releases the lock. The file stays: see the module docs.
    fn drop(&mut self) {
        let _ = self.file.set_len(0);
    }
}

/// The pid written into a lock file, if it holds one.
pub fn owner_pid(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path).ok()?.trim().parse().ok()
}

/// File name of the daemon's lock ([`LockFile::acquire`]).
pub const DAEMON_LOCK: &str = "daemon.lock";

/// The pid in the lock file at `path` while that process still runs and
/// already ran when the file was last written: the owner, unless it ended
/// without emptying the file and its pid went to a later process. Reads
/// only, so it never takes the lock from a starting owner.
pub fn live_owner(path: &Path) -> Option<u32> {
    let pid = owner_pid(path)?;
    let written = std::fs::metadata(path).ok()?.modified().ok()?;
    let started = process_started(pid)?;
    (started <= written).then_some(pid)
}

fn held(path: &Path, pid: Option<u32>) -> NativeError {
    let owner = pid.map_or_else(|| "another process".to_string(), |pid| format!("pid {pid}"));
    std::io::Error::new(
        std::io::ErrorKind::WouldBlock,
        format!("{} is held by {owner}", path.display()),
    )
    .into()
}

/// An old-build owner still running: the file names a live process other
/// than this one that was already running when the file was last written.
fn legacy_owner(file: &mut File, path: &Path) -> Option<u32> {
    let mut text = String::new();
    file.read_to_string(&mut text).ok()?;
    let pid: u32 = text.trim().parse().ok()?;
    if pid == std::process::id() {
        return None;
    }
    let written = std::fs::metadata(path).ok()?.modified().ok()?;
    let started = process_started(pid)?;
    (started <= written).then_some(pid)
}

/// Lock a byte far past any content, so others can still read the pid
/// (Windows byte-range locks are mandatory). `Ok(false)` while held.
#[cfg(windows)]
fn try_lock(file: &File) -> std::io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_IO_PENDING, ERROR_LOCK_VIOLATION};
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;
    // SAFETY: a zeroed OVERLAPPED is valid; only the offset is set.
    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
    overlapped.Anonymous.Anonymous.OffsetHigh = 0x4000_0000;
    // SAFETY: the handle is open for this call; `overlapped` outlives it
    // (a synchronous handle completes the call before it returns).
    let ok = unsafe {
        LockFileEx(
            file.as_raw_handle() as _,
            LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY,
            0,
            1,
            0,
            &mut overlapped,
        )
    };
    if ok != 0 {
        return Ok(true);
    }
    let error = std::io::Error::last_os_error();
    match error.raw_os_error() {
        Some(code) if code == ERROR_LOCK_VIOLATION as i32 || code == ERROR_IO_PENDING as i32 => {
            Ok(false)
        }
        _ => Err(error),
    }
}

#[cfg(not(windows))]
fn try_lock(file: &File) -> std::io::Result<bool> {
    match file.try_lock() {
        Ok(()) => Ok(true),
        Err(std::fs::TryLockError::WouldBlock) => Ok(false),
        Err(std::fs::TryLockError::Error(error)) => Err(error),
    }
}

/// When a live process started; `None` when it is gone or unreadable.
#[cfg(windows)]
pub fn process_started(pid: u32) -> Option<SystemTime> {
    use std::os::windows::io::{FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{FILETIME, STILL_ACTIVE};
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    if pid == 0 {
        return None;
    }
    // SAFETY: plain query; a null handle means no access or no process.
    let proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if proc.is_null() {
        return None;
    }
    // SAFETY: `proc` is a handle we own from here on.
    let _owned = unsafe { OwnedHandle::from_raw_handle(proc as _) };
    let mut exit_code = 0;
    // SAFETY: valid handle and out pointer. A handle can outlive the
    // process, so check that it still runs.
    if unsafe { GetExitCodeProcess(proc, &mut exit_code) } == 0 || exit_code != STILL_ACTIVE as u32
    {
        return None;
    }
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: valid handle and four out pointers.
    if unsafe { GetProcessTimes(proc, &mut created, &mut exited, &mut kernel, &mut user) } == 0 {
        return None;
    }
    // 100 ns ticks since 1601-01-01.
    let ticks = (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime);
    const UNIX_EPOCH_TICKS: u64 = 116_444_736_000_000_000;
    let since_epoch = ticks.checked_sub(UNIX_EPOCH_TICKS)?;
    Some(SystemTime::UNIX_EPOCH + std::time::Duration::from_nanos(since_epoch * 100))
}

/// Linux: `/proc/<pid>` is created with the process. Elsewhere unknown,
/// so an old-build lock file never blocks.
#[cfg(not(windows))]
pub fn process_started(pid: u32) -> Option<SystemTime> {
    if pid == 0 {
        return None;
    }
    std::fs::metadata(format!("/proc/{pid}"))
        .ok()?
        .modified()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn tmpdir(tag: &str) -> crate::scratch::TempGuard {
        crate::scratch::TempGuard::unique(&format!("lock-{tag}"))
    }

    #[test]
    fn second_acquire_conflicts_while_first_lives() {
        let dir = tmpdir("conflict");
        let first = LockFile::acquire(&dir).unwrap();
        let error = LockFile::acquire(&dir)
            .err()
            .expect("live owner must conflict");
        let text = error.to_string();
        assert!(
            text.contains(&format!("pid {}", std::process::id())),
            "{text}"
        );
        // The holder's pid stays readable while the lock is held.
        assert_eq!(owner_pid(first.path()), Some(std::process::id()));
        drop(first);
    }

    #[test]
    fn live_owner_names_a_running_holder_only() {
        let dir = tmpdir("live-owner");
        let path = dir.join(DAEMON_LOCK);
        let lock = LockFile::acquire(&dir).unwrap();
        assert_eq!(live_owner(&path), Some(std::process::id()));
        drop(lock);
        assert_eq!(live_owner(&path), None, "an emptied file names nobody");
        // Left behind by an owner that died: its pid went to a process
        // started after the file was written (this one, here).
        std::fs::write(
            &path,
            format!(
                "{}
",
                std::process::id()
            ),
        )
        .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(86_400))
            .unwrap();
        assert_eq!(live_owner(&path), None);
    }

    #[test]
    fn released_lock_reacquires_and_the_file_no_longer_names_an_owner() {
        let dir = tmpdir("release");
        drop(LockFile::acquire(&dir).unwrap());
        let path = dir.join("daemon.lock");
        assert!(path.exists(), "dropping keeps the file");
        assert_eq!(owner_pid(&path), None, "dropping empties it");
        assert!(LockFile::acquire(&dir).is_ok());
    }

    #[test]
    fn dead_owner_lock_is_reclaimed() {
        let dir = tmpdir("stale");
        // No such pid (u32::MAX is never a live process id).
        std::fs::write(dir.join("daemon.lock"), u32::MAX.to_string()).unwrap();
        assert!(
            LockFile::acquire(&dir).is_ok(),
            "dead owner must not brick the journal"
        );
    }

    #[test]
    fn garbage_and_empty_locks_are_reclaimed() {
        for (tag, text) in [("garbage", "not-a-pid"), ("empty", "")] {
            let dir = tmpdir(tag);
            std::fs::write(dir.join("daemon.lock"), text).unwrap();
            let lock = LockFile::acquire(&dir).unwrap();
            assert_eq!(owner_pid(lock.path()), Some(std::process::id()), "{tag}");
            drop(lock);
        }
    }

    /// The reboot case: the file names a pid that now belongs to a process
    /// started after the file was written. It is not the owner.
    #[test]
    fn a_reused_pid_does_not_hold_the_lock() {
        let dir = tmpdir("reused");
        let path = dir.join("supervisor-x-4499.lock");
        let mut child = sleeper();
        std::fs::write(&path, child.id().to_string()).unwrap();
        // Written an hour before the process started.
        let file = OpenOptions::new().write(true).open(&path).unwrap();
        file.set_modified(SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        drop(file);
        let lock = LockFile::acquire_named(&dir, "supervisor-x-4499.lock");
        let _ = child.kill();
        let _ = child.wait();
        assert!(lock.is_ok(), "{:?}", lock.err());
        drop(lock);
    }

    /// An owner from a build without the OS lock: a live process that ran
    /// when it wrote its pid still counts.
    #[test]
    fn an_old_build_owner_that_still_runs_holds_the_lock() {
        let dir = tmpdir("legacy");
        let mut child = sleeper();
        std::thread::sleep(std::time::Duration::from_millis(50));
        std::fs::write(dir.join("daemon.lock"), child.id().to_string()).unwrap();
        let lock = LockFile::acquire(&dir);
        let refused = lock.is_err();
        drop(lock);
        let _ = child.kill();
        let _ = child.wait();
        assert!(refused, "a live old-build owner must conflict");
        // Once it is gone the file is stale.
        assert!(LockFile::acquire(&dir).is_ok());
    }

    /// Many starters at once: exactly one wins, every time.
    #[test]
    fn racing_starters_never_both_win() {
        let dir = tmpdir("race");
        for round in 0..20 {
            let name = format!("race-{round}.lock");
            let barrier = Arc::new(Barrier::new(8));
            let threads: Vec<_> = (0..8)
                .map(|_| {
                    let (dir, name, barrier) = (dir.clone(), name.clone(), Arc::clone(&barrier));
                    std::thread::spawn(move || {
                        barrier.wait();
                        LockFile::acquire_named(&dir, &name).ok()
                    })
                })
                .collect();
            let won: Vec<_> = threads
                .into_iter()
                .filter_map(|t| t.join().unwrap())
                .collect();
            assert_eq!(won.len(), 1, "round {round}");
        }
    }

    fn sleeper() -> std::process::Child {
        #[cfg(windows)]
        let mut cmd = {
            let system = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
            let mut cmd = std::process::Command::new(format!(r"{system}\System32\ping.exe"));
            cmd.args(["-n", "30", "127.0.0.1"]);
            cmd
        };
        #[cfg(not(windows))]
        let mut cmd = {
            let mut cmd = std::process::Command::new("sleep");
            cmd.arg("30");
            cmd
        };
        cmd.stdout(std::process::Stdio::null())
            .spawn()
            .expect("start a sleeper")
    }

    #[cfg(windows)]
    #[test]
    fn a_terminated_process_has_no_start_time() {
        let mut child = std::process::Command::new("cmd")
            .args(["/C", "exit", "0"])
            .spawn()
            .unwrap();
        let pid = child.id();
        child.wait().unwrap();
        assert!(
            process_started(pid).is_none(),
            "a retained handle must not make a terminated process look alive"
        );
    }
}
