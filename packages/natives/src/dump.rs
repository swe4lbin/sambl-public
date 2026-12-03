//! A minidump of a process that stopped answering: its threads and their
//! stacks, so whoever kills it (the daemon supervisor) leaves behind what it
//! was doing. Read it with `cdb -z <file> -y <symbols> -c "~*kc; q"`.

use super::NativeError;
use std::path::{Path, PathBuf};

/// Write `pid`'s threads and stacks to `path` (a few MB).
#[cfg(windows)]
pub fn write_minidump(pid: u32, path: &Path) -> Result<(), NativeError> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{CloseHandle, FALSE};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        MiniDumpWithThreadInfo, MiniDumpWriteDump,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };

    // SAFETY: plain call; the handle is closed below.
    let process = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, FALSE, pid) };
    if process.is_null() {
        let error = std::io::Error::last_os_error();
        return Err(NativeError::Io(std::io::Error::other(format!(
            "OpenProcess: {error}"
        ))));
    }
    // A process whose memory changes while it is read (one still starting,
    // or busy) can fail with ERROR_PARTIAL_COPY: a later try reads it whole.
    let mut last = None;
    for attempt in 0..DUMP_TRIES {
        if attempt > 0 {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        let file = match std::fs::File::create(path) {
            Ok(file) => file,
            Err(error) => {
                last = Some(error);
                break;
            }
        };
        // SAFETY: a live process handle and an open file handle; no
        // optional streams or callbacks.
        let written = unsafe {
            MiniDumpWriteDump(
                process,
                pid,
                file.as_raw_handle() as _,
                MiniDumpWithThreadInfo,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if written != 0 {
            last = None;
            break;
        }
        last = Some(std::io::Error::other(format!(
            "MiniDumpWriteDump: {}",
            std::io::Error::last_os_error()
        )));
    }
    // SAFETY: opened above, closed once.
    unsafe { CloseHandle(process) };
    match last {
        None => Ok(()),
        Some(error) => {
            let _ = std::fs::remove_file(path);
            Err(NativeError::Io(error))
        }
    }
}

/// How often a dump is tried before giving up.
#[cfg(windows)]
const DUMP_TRIES: u32 = 3;

#[cfg(not(windows))]
pub fn write_minidump(_pid: u32, _path: &Path) -> Result<(), NativeError> {
    Err(NativeError::Io(std::io::Error::other(
        "minidumps are Windows only",
    )))
}

/// Remove all but the newest `keep` files in `dir` whose name starts with
/// `prefix` and ends with `.dmp`.
pub fn prune_dumps(dir: &Path, prefix: &str, keep: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut dumps: Vec<(std::time::SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            name.starts_with(prefix) && name.ends_with(".dmp")
        })
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    dumps.sort_by_key(|dump| std::cmp::Reverse(dump.0));
    for (_, path) in dumps.into_iter().skip(keep) {
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn a_running_process_is_dumped() {
        let dir = crate::scratch::TempGuard::new("minidump");
        let mut child = std::process::Command::new("cmd")
            .args(["/c", "ping -n 30 127.0.0.1 >nul"])
            .spawn()
            .unwrap();
        let path = dir.join("child.dmp");
        // Dumped once it runs, as a hung daemon does.
        std::thread::sleep(std::time::Duration::from_millis(500));
        let written = write_minidump(child.id(), &path);
        let _ = child.kill();
        let _ = child.wait();
        written.unwrap();
        assert!(std::fs::metadata(&path).unwrap().len() > 1024);
    }

    #[test]
    fn only_the_newest_dumps_are_kept() {
        let dir = crate::scratch::TempGuard::new("minidump-prune");
        for n in 0..5 {
            std::fs::write(dir.join(format!("sambld-hang-{n}.dmp")), b"x").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::fs::write(dir.join("other.dmp"), b"x").unwrap();
        prune_dumps(&dir, "sambld-hang-", 3);
        let mut left: Vec<String> = std::fs::read_dir(&*dir)
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".dmp"))
            .collect();
        left.sort();
        assert_eq!(
            left,
            [
                "other.dmp",
                "sambld-hang-2.dmp",
                "sambld-hang-3.dmp",
                "sambld-hang-4.dmp"
            ]
        );
    }
}
