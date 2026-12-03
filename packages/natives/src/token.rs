//! The per-install API token of the daemon's HTTP API.
//!
//! One random token per data dir (`<data dir>/daemon-token`), readable by
//! the user only: a protected DACL granting the current user alone on
//! Windows, mode 0600 elsewhere. The daemon creates it before it binds its
//! port and requires it on every route but `GET /health`; the CLI and the
//! desktop window read it from the file, and panes get it in
//! [`TOKEN_ENV`] from the daemon that started them (docs/daemon-ops.md,
//! "Security model").

use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// File name under the data dir.
pub const TOKEN_FILE: &str = "daemon-token";

/// Environment variable that hands panes (and anyone who sets it) the
/// token; wins over the file for clients.
pub const TOKEN_ENV: &str = "SAMBL_DAEMON_TOKEN";

/// `<data_dir>/daemon-token`.
pub fn token_path(data_dir: &Path) -> PathBuf {
    data_dir.join(TOKEN_FILE)
}

/// The token in `data_dir`, created (user-only) if there is none yet.
/// Racing creators agree: the file appears whole or not at all, and the
/// loser reads the winner's.
pub fn load_or_create(data_dir: &Path) -> io::Result<String> {
    if let Some(token) = read(data_dir)? {
        return Ok(token);
    }
    std::fs::create_dir_all(data_dir)?;
    let token = generate()?;
    let path = token_path(data_dir);
    let staging = data_dir.join(format!(
        "{TOKEN_FILE}.{}.{}.tmp",
        std::process::id(),
        &token[..8]
    ));
    write_private(&staging, token.as_bytes())?;
    // A hard link never replaces an existing file, so the first creator
    // wins and every later one reads its token.
    let linked = std::fs::hard_link(&staging, &path);
    let _ = std::fs::remove_file(&staging);
    match linked {
        Ok(()) => Ok(token),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => read(data_dir)?
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty daemon token")),
        Err(error) => Err(error),
    }
}

/// The token in `data_dir`, if the file exists and holds one.
pub fn read(data_dir: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(token_path(data_dir)) {
        Ok(text) => Ok(Some(text.trim().to_string()).filter(|t| !t.is_empty())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// What a client sends: [`TOKEN_ENV`] when set, else the file in
/// [`crate::data_dir`]. `None` when neither exists (no daemon has started
/// with this data dir yet, or one from before tokens runs).
pub fn client_token() -> Option<String> {
    std::env::var(TOKEN_ENV)
        .ok()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .or_else(|| read(&crate::data_dir()).ok().flatten())
}

/// Compare without leaking where the first difference is.
pub fn tokens_match(given: &str, expected: &str) -> bool {
    let (a, b) = (given.as_bytes(), expected.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

/// 32 bytes from the OS generator, hex.
fn generate() -> io::Result<String> {
    let mut bytes = [0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|error| io::Error::other(error.to_string()))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Make the existing file at `path` readable and writable by the current
/// user only (an SSH private key: `ssh` refuses one others may read).
pub fn private_file(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        restrict_to_current_user(path)
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))
    }
}

/// Write a secret (an API token) to `path`, replacing it: the new file is
/// readable by the current user only before the secret goes in, then
/// renamed over the old one.
pub fn write_secret(path: &Path, contents: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut staging = path.as_os_str().to_owned();
    staging.push(format!(".{}.tmp", std::process::id()));
    let staging = PathBuf::from(staging);
    let _ = std::fs::remove_file(&staging);
    write_private(&staging, contents)?;
    std::fs::rename(&staging, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&staging);
    })
}

#[cfg(unix)]
fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(contents)?;
    file.sync_all()
}

/// Create `path` empty, restrict it to the current user, then write: the
/// secret never sits in a file others may read.
#[cfg(windows)]
fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?;
    if let Err(error) = restrict_to_current_user(path) {
        drop(file);
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    file.write_all(contents)?;
    file.sync_all()
}

/// Replace `path`'s DACL with one protected (nothing inherited) entry:
/// full access for the user this process runs as.
#[cfg(windows)]
fn restrict_to_current_user(path: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        AddAccessAllowedAce, GetLengthSid, GetTokenInformation, InitializeAcl,
        InitializeSecurityDescriptor, SetFileSecurityW, SetSecurityDescriptorControl,
        SetSecurityDescriptorDacl, TokenUser, ACL, ACL_REVISION, DACL_SECURITY_INFORMATION,
        PROTECTED_DACL_SECURITY_INFORMATION, SECURITY_DESCRIPTOR, SE_DACL_PROTECTED, TOKEN_QUERY,
        TOKEN_USER,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    const SECURITY_DESCRIPTOR_REVISION: u32 = 1;

    let last = io::Error::last_os_error;
    // SAFETY: plain Win32 calls on buffers sized as the API reports; the
    // token handle is closed on every path.
    unsafe {
        let mut token: HANDLE = std::ptr::null_mut();
        if OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) == 0 {
            return Err(last());
        }
        let mut needed = 0u32;
        GetTokenInformation(token, TokenUser, std::ptr::null_mut(), 0, &mut needed);
        // u64 words keep the TOKEN_USER aligned.
        let mut user = vec![0u64; (needed as usize).div_ceil(8).max(1)];
        let ok = GetTokenInformation(
            token,
            TokenUser,
            user.as_mut_ptr().cast(),
            (user.len() * 8) as u32,
            &mut needed,
        );
        CloseHandle(token);
        if ok == 0 {
            return Err(last());
        }
        let sid = (*(user.as_ptr() as *const TOKEN_USER)).User.Sid;
        // ACL header + one ACCESS_ALLOWED_ACE (header + mask) + the SID.
        let acl_len = std::mem::size_of::<ACL>() + 8 + GetLengthSid(sid) as usize;
        let mut acl = vec![0u64; acl_len.div_ceil(8)];
        let acl_ptr = acl.as_mut_ptr() as *mut ACL;
        if InitializeAcl(acl_ptr, (acl.len() * 8) as u32, ACL_REVISION) == 0
            || AddAccessAllowedAce(acl_ptr, ACL_REVISION, FILE_ALL_ACCESS, sid) == 0
        {
            return Err(last());
        }
        let mut sd: SECURITY_DESCRIPTOR = std::mem::zeroed();
        let sd_ptr = &mut sd as *mut SECURITY_DESCRIPTOR as *mut core::ffi::c_void;
        if InitializeSecurityDescriptor(sd_ptr, SECURITY_DESCRIPTOR_REVISION) == 0
            || SetSecurityDescriptorDacl(sd_ptr, 1, acl_ptr, 0) == 0
            || SetSecurityDescriptorControl(sd_ptr, SE_DACL_PROTECTED, SE_DACL_PROTECTED) == 0
        {
            return Err(last());
        }
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        if SetFileSecurityW(
            wide.as_ptr(),
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            sd_ptr,
        ) == 0
        {
            return Err(last());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh data dir (not created yet) inside a marked test folder; the
    /// guard removes both on drop.
    fn scratch(name: &str) -> (crate::scratch::TempGuard, PathBuf) {
        let guard = crate::scratch::TempGuard::unique(&format!("token-{name}"));
        let dir = guard.join("data");
        (guard, dir)
    }

    #[test]
    fn load_or_create_makes_one_token_and_keeps_it() {
        let (_dir_guard, dir) = scratch("keep");
        assert_eq!(read(&dir).unwrap(), None);
        let first = load_or_create(&dir).unwrap();
        assert_eq!(first.len(), 64);
        assert!(first.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_eq!(load_or_create(&dir).unwrap(), first);
        assert_eq!(read(&dir).unwrap().as_deref(), Some(first.as_str()));
        let (_other_guard, other) = scratch("other");
        assert_ne!(load_or_create(&other).unwrap(), first, "per install");
        // No staging files are left behind.
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, vec![std::ffi::OsString::from(TOKEN_FILE)]);
    }

    #[test]
    fn racing_creators_agree_on_one_token() {
        let (_dir_guard, dir) = scratch("race");
        let tokens: Vec<String> = (0..8)
            .map(|_| {
                let dir = dir.clone();
                std::thread::spawn(move || load_or_create(&dir).unwrap())
            })
            .collect::<Vec<_>>()
            .into_iter()
            .map(|t| t.join().unwrap())
            .collect();
        assert!(tokens.iter().all(|t| t == &tokens[0]), "{tokens:?}");
    }

    #[test]
    fn write_secret_replaces_the_file_and_leaves_no_staging() {
        let (_dir_guard, dir) = scratch("secret");
        let path = dir.join("hosts").join("api-token");
        write_secret(&path, b"first").unwrap();
        write_secret(&path, b"second").unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "second");
        let names: Vec<_> = std::fs::read_dir(dir.join("hosts"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .collect();
        assert_eq!(names, ["api-token"]);
    }

    #[test]
    fn tokens_match_needs_the_exact_token() {
        assert!(tokens_match("abc", "abc"));
        assert!(!tokens_match("abd", "abc"));
        assert!(!tokens_match("ab", "abc"));
        assert!(!tokens_match("", "abc"));
    }

    /// The token file grants the current user and nobody else, and
    /// inherits nothing from the data dir.
    #[cfg(windows)]
    #[test]
    fn token_file_is_readable_by_the_user_only() {
        let (_dir_guard, dir) = scratch("acl");
        load_or_create(&dir).unwrap();
        let out = std::process::Command::new("icacls")
            .arg(token_path(&dir))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        let user = std::env::var("USERNAME").unwrap();
        let entries: Vec<&str> = text.lines().filter(|l| l.contains(":(")).collect();
        assert_eq!(entries.len(), 1, "one ACE only: {text}");
        assert!(
            entries[0].to_lowercase().contains(&user.to_lowercase()),
            "the ACE is the user's: {text}"
        );
        assert!(!entries[0].contains("(I)"), "nothing inherited: {text}");
    }

    #[cfg(unix)]
    #[test]
    fn token_file_is_readable_by_the_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let (_dir_guard, dir) = scratch("mode");
        load_or_create(&dir).unwrap();
        let mode = std::fs::metadata(token_path(&dir))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
