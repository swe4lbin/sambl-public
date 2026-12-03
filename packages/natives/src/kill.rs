//! Kill-tree: terminate a process AND its descendants.
//!
//! Windows: the root, then every process it started (found by parent id in
//! a process snapshot, and started no earlier than its parent, so a reused
//! id never matches), until a snapshot finds no new one. Every member's
//! handle stays open until the end, so no member's id can be reused while
//! the walk runs. A pane's processes are better killed by terminating the
//! job they all run in (`memory::MemoryJob::terminate`): that also finds
//! descendants whose parent exited before the snapshot. A root that already
//! exited is not an error; its descendants still die.
//! Unix: process-group kill — lands with a mac/linux runner; the stub
//! below documents the contract, not the behavior.

use super::NativeError;

#[cfg(windows)]
pub fn kill_tree(pid: u32) -> Result<(), NativeError> {
    use windows_sys::Win32::Foundation::{ERROR_INVALID_PARAMETER, FALSE};
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };

    // SAFETY: the handle is owned right away.
    let root = unsafe {
        OpenProcess(
            PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
            FALSE,
            pid,
        )
    };
    if root.is_null() {
        let error = std::io::Error::last_os_error();
        // No such process: it exited and nothing holds it any more.
        if error.raw_os_error() == Some(ERROR_INVALID_PARAMETER as i32) {
            return Ok(());
        }
        return Err(NativeError::Io(std::io::Error::other(format!(
            "OpenProcess: {error}"
        ))));
    }
    // SAFETY: just opened, owned from here on.
    let root = unsafe { owned(root) };
    // First, so it starts nothing more while its children are found.
    // SAFETY: terminating the process this handle owns.
    let killed = unsafe { TerminateProcess(raw(&root), 1) } != FALSE;
    if !killed && exit_code(&root) == Some(STILL_ACTIVE) {
        return Err(io_err("TerminateProcess"));
    }
    let mut tree = vec![Member {
        pid,
        created: created(&root).unwrap_or(0),
        _handle: root,
    }];
    for _ in 0..4 {
        if !kill_descendants(&mut tree)? {
            break;
        }
    }
    Ok(())
}

#[cfg(windows)]
const STILL_ACTIVE: u32 = 259;

/// A process of the tree, held open so its id stays its own.
#[cfg(windows)]
struct Member {
    pid: u32,
    /// Creation time (FILETIME ticks).
    created: u64,
    _handle: std::os::windows::io::OwnedHandle,
}

/// Kill every process in a new snapshot whose parent is in `tree` and that
/// started no earlier than it, adding it to `tree`. Whether it found any.
#[cfg(windows)]
fn kill_descendants(tree: &mut Vec<Member>) -> Result<bool, NativeError> {
    use windows_sys::Win32::Foundation::FALSE;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, TerminateProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE,
    };
    let processes = snapshot()?;
    let mut found = false;
    loop {
        let mut grew = false;
        for &(pid, parent) in &processes {
            if tree.iter().any(|member| member.pid == pid) {
                continue;
            }
            let Some(parent_created) = tree
                .iter()
                .find(|member| member.pid == parent)
                .map(|member| member.created)
            else {
                continue;
            };
            // SAFETY: the handle is owned right away.
            let handle = unsafe {
                OpenProcess(
                    PROCESS_TERMINATE | PROCESS_QUERY_LIMITED_INFORMATION,
                    FALSE,
                    pid,
                )
            };
            if handle.is_null() {
                continue; // gone already, or not ours to kill
            }
            // SAFETY: just opened, owned from here on.
            let handle = unsafe { owned(handle) };
            let Some(created) = created(&handle) else {
                continue;
            };
            // Started before its "parent": an unrelated process that
            // inherited a reused parent id.
            if created < parent_created {
                continue;
            }
            // SAFETY: terminating the process this handle owns.
            unsafe { TerminateProcess(raw(&handle), 1) };
            tree.push(Member {
                pid,
                created,
                _handle: handle,
            });
            grew = true;
            found = true;
        }
        if !grew {
            return Ok(found);
        }
    }
}

/// `(pid, parent pid)` of every process.
#[cfg(windows)]
fn snapshot() -> Result<Vec<(u32, u32)>, NativeError> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    // SAFETY: the snapshot handle is owned; the entry is plain data with
    // its size set.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return Err(io_err("CreateToolhelp32Snapshot"));
        }
        let snap = owned(snap);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut processes = Vec::new();
        let mut more = Process32FirstW(raw(&snap), &mut entry) != 0;
        while more {
            processes.push((entry.th32ProcessID, entry.th32ParentProcessID));
            more = Process32NextW(raw(&snap), &mut entry) != 0;
        }
        Ok(processes)
    }
}

#[cfg(windows)]
fn created(process: &std::os::windows::io::OwnedHandle) -> Option<u64> {
    use windows_sys::Win32::Foundation::FILETIME;
    use windows_sys::Win32::System::Threading::GetProcessTimes;
    let zero = FILETIME {
        dwLowDateTime: 0,
        dwHighDateTime: 0,
    };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    // SAFETY: out-parameters on a live handle.
    let ok = unsafe {
        GetProcessTimes(
            raw(process),
            &mut created,
            &mut exited,
            &mut kernel,
            &mut user,
        )
    };
    (ok != 0).then_some((created.dwHighDateTime as u64) << 32 | created.dwLowDateTime as u64)
}

#[cfg(windows)]
fn exit_code(process: &std::os::windows::io::OwnedHandle) -> Option<u32> {
    use windows_sys::Win32::System::Threading::GetExitCodeProcess;
    let mut code = 0u32;
    // SAFETY: querying a live handle.
    (unsafe { GetExitCodeProcess(raw(process), &mut code) } != 0).then_some(code)
}

/// Whether process `pid` is still running.
#[cfg(windows)]
pub fn is_running(pid: u32) -> bool {
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    // SAFETY: the handle is owned right away.
    let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if handle.is_null() {
        return false;
    }
    // SAFETY: just opened, owned from here on.
    exit_code(&unsafe { owned(handle) }) == Some(STILL_ACTIVE)
}

#[cfg(unix)]
pub fn is_running(pid: u32) -> bool {
    unsafe { libc::kill(pid as libc::pid_t, 0) == 0 }
}

/// # Safety
/// `handle` must be a live handle nothing else owns.
#[cfg(windows)]
unsafe fn owned(
    handle: windows_sys::Win32::Foundation::HANDLE,
) -> std::os::windows::io::OwnedHandle {
    use std::os::windows::io::FromRawHandle;
    std::os::windows::io::OwnedHandle::from_raw_handle(handle as _)
}

#[cfg(windows)]
fn raw(handle: &std::os::windows::io::OwnedHandle) -> windows_sys::Win32::Foundation::HANDLE {
    use std::os::windows::io::AsRawHandle;
    handle.as_raw_handle() as _
}

#[cfg(unix)]
pub fn kill_tree(pid: u32) -> Result<(), NativeError> {
    use std::time::Duration;

    let group = -(pid as libc::pid_t);
    if unsafe { libc::kill(group, libc::SIGTERM) } != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() == Some(libc::ESRCH) {
            return Ok(());
        }
        return Err(NativeError::Io(err));
    }

    for _ in 0..20 {
        std::thread::sleep(Duration::from_millis(25));
        if unsafe { libc::kill(group, 0) } != 0 {
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(libc::ESRCH) {
                return Ok(());
            }
            if err.raw_os_error() != Some(libc::EPERM) {
                return Err(NativeError::Io(err));
            }
        }
    }

    if unsafe { libc::kill(group, libc::SIGKILL) } != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::ESRCH) {
            return Err(NativeError::Io(err));
        }
    }
    Ok(())
}

#[cfg(windows)]
fn io_err(op: &str) -> NativeError {
    NativeError::Io(std::io::Error::other(format!(
        "{op}: {}",
        std::io::Error::last_os_error()
    )))
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// `cmd` running a `ping` of its own; both pids.
    fn cmd_with_child() -> (std::process::Child, u32) {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x8;
        // Detached, cmd has no console host of its own: ping is its only
        // child.
        let mut cmd = std::process::Command::new("cmd")
            .args(["/c", "ping -n 60 127.0.0.1 >nul"])
            .creation_flags(DETACHED_PROCESS)
            .spawn()
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let child = snapshot()
                .unwrap()
                .into_iter()
                .find(|&(_, parent)| parent == cmd.id())
                .map(|(pid, _)| pid);
            if let Some(child) = child {
                return (cmd, child);
            }
            assert!(Instant::now() < deadline, "cmd never started ping");
            assert!(cmd.try_wait().unwrap().is_none(), "cmd exited early");
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    fn gone_within(pid: u32, within: Duration) -> bool {
        let deadline = Instant::now() + within;
        while is_running(pid) {
            if Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        true
    }

    #[test]
    fn kill_tree_kills_children_that_already_run() {
        let (mut cmd, ping) = cmd_with_child();
        kill_tree(cmd.id()).unwrap();
        cmd.wait().unwrap();
        assert!(
            gone_within(ping, Duration::from_secs(5)),
            "ping {ping} outlived kill_tree"
        );
    }

    #[test]
    fn kill_tree_of_an_exited_root_still_kills_its_children() {
        let (mut cmd, ping) = cmd_with_child();
        // The root is gone (its handle still held, as the daemon holds a
        // pane's), the child runs on.
        // SAFETY: terminating the child this test owns.
        unsafe {
            use std::os::windows::io::AsRawHandle;
            windows_sys::Win32::System::Threading::TerminateProcess(cmd.as_raw_handle() as _, 0);
        }
        cmd.wait().unwrap();
        assert!(is_running(ping));
        kill_tree(cmd.id()).expect("an exited root is not an error");
        assert!(
            gone_within(ping, Duration::from_secs(5)),
            "ping {ping} outlived kill_tree"
        );
    }
}
