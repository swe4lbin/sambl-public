//! Platform parts of `sambld supervise`: how it starts the daemon child and
//! how it tells a clean exit from a crash.
//!
//! Clean: exit code 0 (`sambl daemon stop`), Ctrl-C or Ctrl-Break
//! (Windows `STATUS_CONTROL_C_EXIT`), SIGINT or SIGTERM (unix). Anything
//! else is a crash: another exit code, an abort (`0xC0000409` for a Rust
//! abort such as an allocation failure), `TerminateProcess`/`taskkill /F`
//! (exit code 1), or any other signal.

use std::io;
use std::process::{Child, Command, ExitStatus};

/// Windows `STATUS_CONTROL_C_EXIT`: the process ended on Ctrl-C/Ctrl-Break.
#[cfg(windows)]
const STATUS_CONTROL_C_EXIT: u32 = 0xC000_013A;

/// Start the daemon child of a supervisor. It shares the supervisor's
/// stdout and stderr (the daemon log when started in the background). A
/// supervisor in a console shares it with the child, so Ctrl-C reaches
/// both; a detached one starts the child detached too, as `sambl` did
/// before there was a supervisor.
pub fn spawn_child(cmd: &mut Command) -> io::Result<Child> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Console::GetConsoleWindow;
        // SAFETY: no arguments; returns null when there is no console window.
        if unsafe { GetConsoleWindow() }.is_null() {
            const DETACHED_PROCESS: u32 = 0x00000008;
            const CREATE_NEW_PROCESS_GROUP: u32 = 0x00000200;
            cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
        }
    }
    cmd.spawn()
}

/// Whether the child ended the way a stop request ends it.
pub fn exit_is_clean(status: &ExitStatus) -> bool {
    if status.success() {
        return true;
    }
    #[cfg(windows)]
    {
        status.code().map(|code| code as u32) == Some(STATUS_CONTROL_C_EXIT)
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        matches!(status.signal(), Some(libc::SIGINT) | Some(libc::SIGTERM))
    }
}

/// The exit code, as an unsigned 32-bit value on Windows (NTSTATUS codes
/// such as `0xC0000409` are negative as `i32`). `None` for a unix signal.
pub fn exit_code(status: &ExitStatus) -> Option<i64> {
    #[cfg(windows)]
    {
        status.code().map(|code| i64::from(code as u32))
    }
    #[cfg(unix)]
    {
        status.code().map(i64::from)
    }
}

/// `exit code 1`, `exit code 0xC0000409 (abort, e.g. out of memory)`,
/// `signal 9`.
pub fn describe_exit(status: &ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(signal) = status.signal() {
            return format!("signal {signal}");
        }
    }
    match exit_code(status) {
        Some(code) => describe_code(code),
        None => "no exit code".into(),
    }
}

/// [`describe_exit`] for a code on its own.
pub fn describe_code(code: i64) -> String {
    if code > 0xFFFF {
        let known = match code as u32 {
            0xC000_0409 => " (abort: stack buffer overrun or Rust abort, e.g. out of memory)",
            0xC000_0005 => " (access violation)",
            0xC000_00FD => " (stack overflow)",
            0xC000_013A => " (Ctrl-C)",
            _ => "",
        };
        format!("exit code 0x{code:08X}{known}")
    } else {
        format!("exit code {code}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn describes_ntstatus_codes_in_hex() {
        assert_eq!(describe_code(1), "exit code 1");
        assert_eq!(describe_code(101), "exit code 101");
        assert!(
            describe_code(0xC000_0409).starts_with("exit code 0xC0000409 (abort"),
            "{}",
            describe_code(0xC000_0409)
        );
    }

    #[cfg(windows)]
    #[test]
    fn classifies_windows_exits() {
        use std::os::windows::process::ExitStatusExt;
        assert!(exit_is_clean(&ExitStatus::from_raw(0)));
        assert!(exit_is_clean(&ExitStatus::from_raw(STATUS_CONTROL_C_EXIT)));
        assert!(!exit_is_clean(&ExitStatus::from_raw(1)), "taskkill /F");
        let abort = ExitStatus::from_raw(0xC000_0409);
        assert!(!exit_is_clean(&abort));
        assert_eq!(exit_code(&abort), Some(0xC000_0409));
    }

    #[cfg(unix)]
    #[test]
    fn classifies_unix_exits() {
        use std::os::unix::process::ExitStatusExt;
        assert!(exit_is_clean(&ExitStatus::from_raw(0)));
        assert!(exit_is_clean(&ExitStatus::from_raw(libc::SIGTERM)));
        assert!(!exit_is_clean(&ExitStatus::from_raw(libc::SIGKILL)));
        assert!(!exit_is_clean(&ExitStatus::from_raw(libc::SIGABRT)));
        assert!(!exit_is_clean(&ExitStatus::from_raw(1 << 8)));
        assert_eq!(
            describe_exit(&ExitStatus::from_raw(libc::SIGKILL)),
            "signal 9"
        );
    }
}
