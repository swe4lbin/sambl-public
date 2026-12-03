//! Opt-in start at sign-in (`sambl daemon autostart on|off|status`): a
//! value under the user's `Run` key that runs `sambl daemon start`, which
//! starts the supervisor. Only ever written by that explicit command, never
//! as a side effect. Windows only; elsewhere use a systemd user unit or a
//! launchd agent (docs/daemon-ops.md).

use std::io;
use std::path::Path;

/// `HKEY_CURRENT_USER\<RUN_KEY>`: what Windows starts at sign-in.
pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
/// Test-only: another key under `HKEY_CURRENT_USER` to use instead of
/// [`RUN_KEY`], so tests never touch the real sign-in list.
pub const KEY_OVERRIDE_ENV: &str = "SAMBL_AUTOSTART_KEY";

/// The value's name, one per project argument.
pub fn value_name(project: &str) -> String {
    if project == "." {
        "Sambl daemon".into()
    } else {
        format!("Sambl daemon {}", crate::project_key(project))
    }
}

/// `"C:\…\sambl.exe" daemon start --project "<project>"`.
pub fn command_line(sambl: &Path, project: &str) -> String {
    format!(
        "{} daemon start --project {}",
        quote(&sambl.display().to_string()),
        quote(project)
    )
}

fn quote(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_string();
    }
    // Backslashes before a quote double, the quote is escaped
    // (CommandLineToArgvW rules); a trailing run doubles before the
    // closing quote.
    let mut out = String::from("\"");
    let mut slashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => slashes += 1,
            '"' => {
                out.push_str(&"\\".repeat(slashes * 2 + 1));
                out.push('"');
                slashes = 0;
                continue;
            }
            _ => {}
        }
        if c != '\\' {
            out.push_str(&"\\".repeat(slashes));
            slashes = 0;
            out.push(c);
        }
    }
    out.push_str(&"\\".repeat(slashes * 2));
    out.push('"');
    out
}

/// The key in use: [`KEY_OVERRIDE_ENV`] or [`RUN_KEY`].
pub fn run_key() -> String {
    std::env::var(KEY_OVERRIDE_ENV)
        .ok()
        .filter(|key| !key.trim().is_empty())
        .unwrap_or_else(|| RUN_KEY.to_string())
}

#[cfg(windows)]
fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(windows)]
fn check(code: u32) -> io::Result<()> {
    if code == 0 {
        Ok(())
    } else {
        Err(io::Error::from_raw_os_error(code as i32))
    }
}

/// Write `name = command` under `HKEY_CURRENT_USER\<key>`.
#[cfg(windows)]
pub fn set(key: &str, name: &str, command: &str) -> io::Result<()> {
    use windows_sys::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_SZ};
    let data = wide(command);
    // SAFETY: NUL-terminated wide strings that outlive the call; the size
    // is the data's in bytes, terminator included.
    check(unsafe {
        RegSetKeyValueW(
            HKEY_CURRENT_USER,
            wide(key).as_ptr(),
            wide(name).as_ptr(),
            REG_SZ,
            data.as_ptr().cast(),
            (data.len() * 2) as u32,
        )
    })
}

/// The command under `name`, if there is one.
#[cfg(windows)]
pub fn get(key: &str, name: &str) -> io::Result<Option<String>> {
    use windows_sys::Win32::Foundation::{ERROR_FILE_NOT_FOUND, ERROR_MORE_DATA};
    use windows_sys::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_SZ};
    let (key, name) = (wide(key), wide(name));
    let mut buf = vec![0u16; 1024];
    loop {
        let mut bytes = (buf.len() * 2) as u32;
        // SAFETY: valid strings; `buf` holds `bytes` bytes.
        let code = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                name.as_ptr(),
                RRF_RT_REG_SZ,
                std::ptr::null_mut(),
                buf.as_mut_ptr().cast(),
                &mut bytes,
            )
        };
        match code {
            0 => {
                let len = (bytes as usize / 2).saturating_sub(1);
                return Ok(Some(String::from_utf16_lossy(&buf[..len.min(buf.len())])));
            }
            ERROR_FILE_NOT_FOUND => return Ok(None),
            ERROR_MORE_DATA => buf.resize(bytes as usize / 2 + 1, 0),
            other => return Err(io::Error::from_raw_os_error(other as i32)),
        }
    }
}

/// Remove `name`; `Ok(false)` when it was not there.
#[cfg(windows)]
pub fn remove(key: &str, name: &str) -> io::Result<bool> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{RegDeleteKeyValueW, HKEY_CURRENT_USER};
    // SAFETY: valid NUL-terminated strings.
    match unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, wide(key).as_ptr(), wide(name).as_ptr()) }
    {
        0 => Ok(true),
        ERROR_FILE_NOT_FOUND => Ok(false),
        other => Err(io::Error::from_raw_os_error(other as i32)),
    }
}

/// Delete a whole key under `HKEY_CURRENT_USER` (test cleanup).
#[cfg(windows)]
pub fn remove_key(key: &str) -> io::Result<()> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    // SAFETY: valid NUL-terminated string.
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, wide(key).as_ptr()) } {
        0 | ERROR_FILE_NOT_FOUND => Ok(()),
        other => Err(io::Error::from_raw_os_error(other as i32)),
    }
}

#[cfg(not(windows))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "autostart is Windows-only; use a systemd user unit or a launchd agent (docs/daemon-ops.md)",
    )
}

#[cfg(not(windows))]
pub fn set(_key: &str, _name: &str, _command: &str) -> io::Result<()> {
    Err(unsupported())
}

#[cfg(not(windows))]
pub fn get(_key: &str, _name: &str) -> io::Result<Option<String>> {
    Err(unsupported())
}

#[cfg(not(windows))]
pub fn remove(_key: &str, _name: &str) -> io::Result<bool> {
    Err(unsupported())
}

#[cfg(not(windows))]
pub fn remove_key(_key: &str) -> io::Result<()> {
    Err(unsupported())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lines_quote_what_needs_it() {
        let exe = Path::new(r"C:\Program Files\sambl\sambl.exe");
        assert_eq!(
            command_line(exe, "."),
            r#""C:\Program Files\sambl\sambl.exe" daemon start --project ."#
        );
        assert_eq!(
            command_line(Path::new(r"C:\s\sambl.exe"), r"C:\my repo\"),
            r#"C:\s\sambl.exe daemon start --project "C:\my repo\\""#
        );
        assert_eq!(quote(r#"a"b"#), r#""a\"b""#);
        assert_eq!(quote(""), r#""""#);
        assert_eq!(value_name("."), "Sambl daemon");
        assert!(value_name(r"C:\repo").starts_with("Sambl daemon "));
    }

    #[cfg(windows)]
    #[test]
    fn set_get_remove_round_trip_in_a_scratch_key() {
        let key = format!(r"Software\SamblTest\autostart-{}", std::process::id());
        let command = command_line(Path::new(r"C:\Program Files\sambl\sambl.exe"), ".");
        assert_eq!(get(&key, "Sambl daemon").unwrap(), None);
        set(&key, "Sambl daemon", &command).unwrap();
        assert_eq!(
            get(&key, "Sambl daemon").unwrap().as_deref(),
            Some(command.as_str())
        );
        assert!(remove(&key, "Sambl daemon").unwrap());
        assert!(!remove(&key, "Sambl daemon").unwrap());
        assert_eq!(get(&key, "Sambl daemon").unwrap(), None);
        remove_key(&key).unwrap();
    }
}
