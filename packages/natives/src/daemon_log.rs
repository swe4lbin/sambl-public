//! The background daemon's log file: where it lives, how it stays small,
//! and how a detached `sambld` gets its stdout and stderr appended to it.
//!
//! `<data_dir>/logs/sambld-<project key>.log`, plus one previous file
//! (`.log.1`). Rotation is copy-then-truncate, because the running daemon
//! holds the file as its stderr and cannot reopen it: lines written between
//! the copy and the truncate are lost, which is the price of never growing
//! past about [`LOG_CAP`] per file.

use crate::{data_dir, project_key};
use std::fs::{File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

/// Size above which the log is rotated.
pub const LOG_CAP: u64 = 10 * 1024 * 1024;

/// Set on a detached daemon: the log its stderr goes to, so it can rotate it.
pub const LOG_ENV: &str = "SAMBL_DAEMON_LOG";

/// Line prefixes the daemon writes, so a start without a shutdown is visible.
pub const START_MARKER: &str = "sambld: start ";
pub const SHUTDOWN_MARKER: &str = "sambld: shutdown ";
pub const PANIC_MARKER: &str = "sambld: panic ";
/// Prefix of `sambld supervise` lines: daemon exits, restarts, giving up.
pub const SUPERVISOR_MARKER: &str = "sambld: supervisor ";

/// `<data_dir>/logs/sambld-<key>.log` for the daemon of `project`.
pub fn log_path(project: &str) -> PathBuf {
    data_dir()
        .join("logs")
        .join(format!("sambld-{}.log", project_key(project)))
}

/// The one previous log kept next to `path`.
pub fn previous_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".1");
    PathBuf::from(name)
}

/// Move the log to its previous file once it is larger than `cap`.
/// Returns whether it rotated. Copies and truncates in place, so a writer
/// holding the file in append mode carries on at the start of the new one.
pub fn rotate_if_over(path: &Path, cap: u64) -> io::Result<bool> {
    let len = match std::fs::metadata(path) {
        Ok(meta) => meta.len(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    if len <= cap {
        return Ok(false);
    }
    // Not `fs::copy`: CopyFile opens the source without write sharing and
    // fails while the daemon has the file open as its stderr.
    let mut source = File::open(path)?;
    let mut previous = File::create(previous_path(path))?;
    io::copy(&mut source, &mut previous)?;
    OpenOptions::new().write(true).open(path)?.set_len(0)?;
    Ok(true)
}

/// Open the log for appending, creating its folder and rotating it first.
pub fn open_append(path: &Path) -> io::Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    rotate_if_over(path, LOG_CAP)?;
    OpenOptions::new().create(true).append(true).open(path)
}

/// Check the log's size every `every` on a background thread.
pub fn spawn_rotation(path: PathBuf, cap: u64, every: std::time::Duration) {
    let _ = std::thread::Builder::new()
        .name("sambld-log-rotate".into())
        .spawn(move || loop {
            std::thread::sleep(every);
            let _ = rotate_if_over(&path, cap);
        });
}

/// The last `lines` lines of the log, reaching into the previous file when
/// the current one is shorter.
pub fn tail(path: &Path, lines: usize) -> io::Result<String> {
    let current = read_lossy(path)?;
    let mut picked: Vec<&str> = current.lines().rev().take(lines).collect();
    let previous = if picked.len() < lines {
        read_lossy(&previous_path(path)).unwrap_or_default()
    } else {
        String::new()
    };
    let missing = lines - picked.len();
    picked.extend(previous.lines().rev().take(missing));
    picked.reverse();
    let mut out = picked.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    Ok(out)
}

/// The daemon's last start line and, when present, the shutdown or panic
/// line after it. A start with neither is a daemon that is still running
/// or one that ended abruptly (killed, or an abort such as out of memory).
pub fn last_lifecycle(path: &Path) -> Option<(String, Option<String>)> {
    let text = read_lossy(path).ok()?;
    let mut last: Option<(String, Option<String>)> = None;
    for line in text.lines() {
        if line.contains(START_MARKER) {
            last = Some((line.to_string(), None));
        } else if line.contains(SHUTDOWN_MARKER) || line.contains(PANIC_MARKER) {
            if let Some((_, end)) = last.as_mut() {
                end.get_or_insert_with(|| line.to_string());
            }
        }
    }
    last
}

/// The supervisor's last line in the log, if it wrote one.
pub fn last_supervisor_line(path: &Path) -> Option<String> {
    read_lossy(path)
        .ok()?
        .lines()
        .rev()
        .find(|line| line.contains(SUPERVISOR_MARKER))
        .map(str::to_string)
}

/// The first supervisor line after byte `offset` of the log that reports
/// a daemon crash or hang (`daemon pid=N crashed (...)`, `... hung (...)`,
/// written by `sambld supervise`), so `sambl daemon start` sees the daemon
/// it started die. A log rotated since (now shorter than `offset`) is read
/// from its start.
pub fn crash_since(path: &Path, offset: u64) -> Option<String> {
    let mut bytes = Vec::new();
    File::open(path).ok()?.read_to_end(&mut bytes).ok()?;
    let from = usize::try_from(offset)
        .ok()
        .filter(|from| *from <= bytes.len())
        .unwrap_or(0);
    String::from_utf8_lossy(&bytes[from..])
        .lines()
        .find(|line| {
            line.contains(SUPERVISOR_MARKER)
                && (line.contains(" crashed (") || line.contains(" hung ("))
        })
        .map(str::to_string)
}

fn read_lossy(path: &Path) -> io::Result<String> {
    let mut bytes = Vec::new();
    File::open(path)?.read_to_end(&mut bytes)?;
    Ok(String::from_utf8_lossy(&bytes).into_owned())
}

/// Start `cmd` in the background with stdin closed and stdout and stderr
/// appended to `log`, detached from this console, and tell it where its
/// log is ([`LOG_ENV`]) so it can rotate it.
pub fn spawn_detached(cmd: &mut Command, log: &Path) -> io::Result<Child> {
    let out = open_append(log)?;
    let err = out.try_clone()?;
    cmd.env(LOG_ENV, log)
        .stdin(Stdio::null())
        .stdout(Stdio::from(out))
        .stderr(Stdio::from(err));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x00000008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
        const CREATE_BREAKAWAY_FROM_JOB: u32 = 0x0100_0000;
        let flags = DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP;
        // Break away from a launcher's job (a terminal, the desktop shell's
        // launcher) so closing it cannot kill the daemon. A job that does
        // not allow breakaway refuses the flag: start inside it then.
        cmd.creation_flags(flags | CREATE_BREAKAWAY_FROM_JOB);
        match without_inheritable_std_handles(|| cmd.spawn()) {
            Err(e) if e.raw_os_error() == Some(5) => {
                cmd.creation_flags(flags);
                without_inheritable_std_handles(|| cmd.spawn())
            }
            spawned => spawned,
        }
    }
    #[cfg(not(windows))]
    cmd.spawn()
}

/// Run `f` with this process's own stdin, stdout and stderr not
/// inheritable. Windows children inherit every inheritable handle, not just
/// their std handles, so a daemon that outlives `sambl` would otherwise
/// hold the caller's output pipe open and a script capturing `sambl`'s
/// output would wait until the daemon exits. `Stdio::inherit` duplicates
/// its handle, so it still works while the flag is cleared.
#[cfg(windows)]
fn without_inheritable_std_handles<T>(f: impl FnOnce() -> T) -> T {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{
        GetHandleInformation, SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT,
    };
    let handles: [HANDLE; 3] = [
        io::stdin().as_raw_handle() as HANDLE,
        io::stdout().as_raw_handle() as HANDLE,
        io::stderr().as_raw_handle() as HANDLE,
    ];
    let mut cleared = Vec::new();
    for handle in handles {
        let mut flags = 0u32;
        // SAFETY: plain flag queries and updates on this process's std
        // handles; a null or invalid handle makes the call fail, nothing else.
        unsafe {
            if !handle.is_null()
                && GetHandleInformation(handle, &mut flags) != 0
                && flags & HANDLE_FLAG_INHERIT != 0
                && SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0) != 0
            {
                cleared.push(handle);
            }
        }
    }
    let out = f();
    for handle in cleared {
        // SAFETY: as above; restores the flag cleared before.
        unsafe {
            SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn scratch(name: &str) -> crate::scratch::TempGuard {
        crate::scratch::TempGuard::new(&format!("daemon-log-{name}"))
    }

    #[test]
    fn crash_since_finds_a_supervisor_crash_after_the_offset() {
        let dir = scratch("crash");
        let path = dir.join("sambld-test.log");
        let old = "t0 sambld: supervisor daemon pid=1 crashed (exit code 1) at t0 after 1 s up; restarting in 1 s
";
        std::fs::write(&path, old).unwrap();
        let offset = old.len() as u64;
        assert_eq!(crash_since(&path, offset), None);
        assert!(crash_since(&path, 0).unwrap().contains("pid=1 crashed"));
        let mut log = open_append(&path).unwrap();
        log.write_all(
            b"t1 sambld: supervisor daemon pid=2 started
t2 sambld: start pid=2 port=1
",
        )
        .unwrap();
        assert_eq!(crash_since(&path, offset), None, "a start is no crash");
        log.write_all(
            b"t3 sambld: supervisor daemon pid=2 hung (no answer) at t3 after 4 min up. Giving up
",
        )
        .unwrap();
        assert!(crash_since(&path, offset).unwrap().contains("pid=2 hung"));
        // Rotated since: the shorter file is read whole.
        std::fs::write(
            &path,
            "t4 sambld: supervisor daemon pid=3 crashed (exit code 1)
",
        )
        .unwrap();
        assert!(crash_since(&path, offset).unwrap().contains("pid=3"));
    }

    #[test]
    fn rotation_keeps_one_previous_file_and_the_writer_continues() {
        let dir = scratch("rotate");
        let path = dir.join("sambld-test.log");
        // The daemon's view: one append handle held for its whole life.
        let mut writer = open_append(&path).unwrap();
        writer.write_all(&[b'a'; 64]).unwrap();
        assert!(!rotate_if_over(&path, 100).unwrap(), "under the cap");
        writer.write_all(&[b'b'; 64]).unwrap();
        assert!(rotate_if_over(&path, 100).unwrap());
        let previous = std::fs::read(previous_path(&path)).unwrap();
        assert_eq!(previous.len(), 128);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), 0);

        // Appends land at the start of the truncated file, no gap.
        writer.write_all(b"after rotation\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"after rotation\n");

        // A second rotation replaces the previous file: at most two files.
        writer.write_all(&[b'c'; 120]).unwrap();
        assert!(rotate_if_over(&path, 100).unwrap());
        let previous = std::fs::read(previous_path(&path)).unwrap();
        assert!(previous.starts_with(b"after rotation\n"));
        assert_eq!(previous.len(), 15 + 120);
        let files = std::fs::read_dir(&*dir)
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name() != crate::scratch::MARKER)
            .count();
        assert_eq!(files, 2);
        drop(writer);
    }

    #[test]
    fn open_append_rotates_an_oversized_log_first() {
        let dir = scratch("open");
        let path = dir.join("logs").join("sambld-x.log");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, vec![b'x'; (LOG_CAP + 1) as usize]).unwrap();
        let mut f = open_append(&path).unwrap();
        f.write_all(b"fresh\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"fresh\n");
        assert_eq!(
            std::fs::metadata(previous_path(&path)).unwrap().len(),
            LOG_CAP + 1
        );
        drop(f);
    }

    #[test]
    fn tail_reaches_into_the_previous_file() {
        let dir = scratch("tail");
        let path = dir.join("sambld-t.log");
        std::fs::write(previous_path(&path), "one\ntwo\nthree\n").unwrap();
        std::fs::write(&path, "four\nfive\n").unwrap();
        assert_eq!(tail(&path, 1).unwrap(), "five\n");
        assert_eq!(tail(&path, 3).unwrap(), "three\nfour\nfive\n");
        assert_eq!(tail(&path, 10).unwrap(), "one\ntwo\nthree\nfour\nfive\n");
        assert!(tail(&dir.join("missing.log"), 5).is_err());
    }

    #[test]
    fn last_lifecycle_pairs_the_last_start_with_its_end() {
        let dir = scratch("lifecycle");
        let path = dir.join("sambld-l.log");
        std::fs::write(
            &path,
            "t0 sambld: start pid=1\nt1 sambld: shutdown pid=1\nt2 sambld: start pid=2\nnoise\n",
        )
        .unwrap();
        let (start, end) = last_lifecycle(&path).unwrap();
        assert!(start.contains("pid=2"));
        assert_eq!(end, None, "start without shutdown");
        std::fs::write(
            &path,
            "t0 sambld: start pid=3\nt1 sambld: panic pid=3 boom\n",
        )
        .unwrap();
        let (_, end) = last_lifecycle(&path).unwrap();
        assert!(end.unwrap().contains("boom"));
    }
}
