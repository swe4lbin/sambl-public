//! ConPTY spawn that puts the child in Job Objects before it runs.
//!
//! `portable-pty` starts the child running, so a process tree could
//! allocate, or start children of its own, before it joins a job. This
//! creates the pseudo console and the process the same way (same console
//! flags, program lookup, quoting, environment and working folder), but
//! suspended: the child joins every job in `jobs`, outermost first, and
//! only then runs. The halves implement `portable-pty`'s traits, so callers
//! cannot tell the two apart.

use super::pty::PtyParts;
use super::NativeError;
use portable_pty::{Child, ChildKiller, ExitStatus, MasterPty, PtySize};
use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Console::{
    ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON,
};

/// `portable-pty`'s console flags: inherit cursor (the CPR handshake the
/// readers answer), resize quirk, win32 input mode.
const CONSOLE_FLAGS: u32 = 0x1 | 0x2 | 0x4;

struct Console(HPCON);

// SAFETY: an HPCON may be used and closed from any thread.
unsafe impl Send for Console {}

impl Drop for Console {
    fn drop(&mut self) {
        // SAFETY: closing the console this owns, once.
        unsafe { ClosePseudoConsole(self.0) };
    }
}

struct Inner {
    console: Console,
    reader: File,
    writer: Option<File>,
    size: PtySize,
}

struct Master(Arc<Mutex<Inner>>);

impl MasterPty for Master {
    fn resize(&self, size: PtySize) -> anyhow::Result<()> {
        let mut inner = self.0.lock().map_err(|_| anyhow::anyhow!("pty poisoned"))?;
        // SAFETY: resizing the live console this owns.
        let rc = unsafe { ResizePseudoConsole(inner.console.0, coord(&size)) };
        anyhow::ensure!(rc == 0, "ResizePseudoConsole failed: HRESULT {rc}");
        inner.size = size;
        Ok(())
    }

    fn get_size(&self) -> anyhow::Result<PtySize> {
        let inner = self.0.lock().map_err(|_| anyhow::anyhow!("pty poisoned"))?;
        Ok(inner.size)
    }

    fn try_clone_reader(&self) -> anyhow::Result<Box<dyn std::io::Read + Send>> {
        let inner = self.0.lock().map_err(|_| anyhow::anyhow!("pty poisoned"))?;
        Ok(Box::new(inner.reader.try_clone()?))
    }

    fn take_writer(&self) -> anyhow::Result<Box<dyn std::io::Write + Send>> {
        let mut inner = self.0.lock().map_err(|_| anyhow::anyhow!("pty poisoned"))?;
        let writer = inner
            .writer
            .take()
            .ok_or_else(|| anyhow::anyhow!("writer already taken"))?;
        Ok(Box::new(writer))
    }
}

#[derive(Debug)]
struct Process(OwnedHandle);

impl Process {
    fn exit_code(&self) -> std::io::Result<Option<u32>> {
        use windows_sys::Win32::System::Threading::GetExitCodeProcess;
        const STILL_ACTIVE: u32 = 259;
        let mut code = 0u32;
        // SAFETY: querying the process handle this owns.
        if unsafe { GetExitCodeProcess(raw(&self.0), &mut code) } == 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok((code != STILL_ACTIVE).then_some(code))
    }
}

impl ChildKiller for Process {
    fn kill(&mut self) -> std::io::Result<()> {
        use windows_sys::Win32::System::Threading::TerminateProcess;
        // SAFETY: terminating the process this handle owns. Like
        // `portable-pty`, one that already exited is not an error.
        unsafe { TerminateProcess(raw(&self.0), 1) };
        Ok(())
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        match self.0.try_clone() {
            Ok(handle) => Box::new(Process(handle)),
            Err(_) => Box::new(NoKiller),
        }
    }
}

#[derive(Debug)]
struct NoKiller;

impl ChildKiller for NoKiller {
    fn kill(&mut self) -> std::io::Result<()> {
        Err(std::io::Error::other("process handle could not be cloned"))
    }

    fn clone_killer(&self) -> Box<dyn ChildKiller + Send + Sync> {
        Box::new(NoKiller)
    }
}

impl Child for Process {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        // `portable-pty` reports a failed query as still running.
        Ok(self
            .exit_code()
            .ok()
            .flatten()
            .map(ExitStatus::with_exit_code))
    }

    fn wait(&mut self) -> std::io::Result<ExitStatus> {
        use windows_sys::Win32::System::Threading::{WaitForSingleObject, INFINITE};
        // SAFETY: waiting on the process handle this owns.
        unsafe { WaitForSingleObject(raw(&self.0), INFINITE) };
        let code = self
            .exit_code()?
            .ok_or_else(|| std::io::Error::other("process still running after wait"))?;
        Ok(ExitStatus::with_exit_code(code))
    }

    fn process_id(&self) -> Option<u32> {
        use windows_sys::Win32::System::Threading::GetProcessId;
        // SAFETY: querying the process handle this owns.
        let pid = unsafe { GetProcessId(raw(&self.0)) };
        (pid != 0).then_some(pid)
    }

    fn as_raw_handle(&self) -> Option<std::os::windows::io::RawHandle> {
        Some(self.0.as_raw_handle())
    }
}

/// Owns an initialized attribute list.
struct Attributes(Vec<u8>);

impl Attributes {
    fn with_console(console: HPCON) -> Result<Self, NativeError> {
        use windows_sys::Win32::System::Threading::{
            InitializeProcThreadAttributeList, UpdateProcThreadAttribute,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE,
        };
        let mut size = 0usize;
        // SAFETY: the first call only reports the size; the buffer then
        // has it and outlives every use (Drop deletes the list).
        unsafe {
            InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
            let mut list = Self(vec![0u8; size]);
            if InitializeProcThreadAttributeList(list.ptr(), 1, 0, &mut size) == 0 {
                // Never initialized: nothing for Drop to delete.
                std::mem::forget(list);
                return Err(io_err("InitializeProcThreadAttributeList"));
            }
            if UpdateProcThreadAttribute(
                list.ptr(),
                0,
                PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
                console as *const _,
                std::mem::size_of::<HPCON>(),
                std::ptr::null_mut(),
                std::ptr::null(),
            ) == 0
            {
                return Err(io_err("UpdateProcThreadAttribute"));
            }
            Ok(list)
        }
    }

    fn ptr(&mut self) -> *mut core::ffi::c_void {
        self.0.as_mut_ptr() as *mut _
    }
}

impl Drop for Attributes {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Threading::DeleteProcThreadAttributeList;
        // SAFETY: deleting the list initialized in `with_console`.
        unsafe { DeleteProcThreadAttributeList(self.ptr()) };
    }
}

/// Spawn `program` in a new pseudo console, joined to `jobs` before it
/// runs its first instruction.
#[allow(clippy::too_many_arguments)]
pub(crate) fn spawn(
    program: &str,
    args: &[&str],
    cwd: Option<&str>,
    cols: u16,
    rows: u16,
    extra_env: &[(&str, &str)],
    remove_env: &[&str],
    jobs: &[HANDLE],
) -> Result<PtyParts, NativeError> {
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Threading::{
        CreateProcessW, ResumeThread, TerminateProcess, CREATE_SUSPENDED,
        CREATE_UNICODE_ENVIRONMENT, EXTENDED_STARTUPINFO_PRESENT, PROCESS_INFORMATION,
        STARTF_USESTDHANDLES, STARTUPINFOEXW,
    };

    let size = PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    };
    let (input_read, input_write) = pipe()?;
    let (output_read, output_write) = pipe()?;
    let mut console: HPCON = 0;
    // SAFETY: the pipe ends are valid; the console duplicates what it
    // keeps, so ours close right after (the reader then sees EOF when the
    // console goes away).
    let rc = unsafe {
        CreatePseudoConsole(
            coord(&size),
            raw(&input_read),
            raw(&output_write),
            CONSOLE_FLAGS,
            &mut console,
        )
    };
    drop(input_read);
    drop(output_write);
    if rc != 0 {
        return Err(NativeError::Io(std::io::Error::other(format!(
            "CreatePseudoConsole failed: HRESULT {rc}"
        ))));
    }
    let console = Console(console);

    let env = environment(extra_env, remove_env);
    let exe = search_path(OsStr::new(program), &env);
    let mut cmdline = Vec::new();
    append_quoted(&exe, &mut cmdline);
    for arg in args {
        if arg.contains('\0') {
            return Err(NativeError::Io(std::io::Error::other(format!(
                "invalid command line argument {arg:?}"
            ))));
        }
        cmdline.push(' ' as u16);
        append_quoted(OsStr::new(arg), &mut cmdline);
    }
    cmdline.push(0);
    let exe_wide = wide(&exe);
    let mut block = environment_block(&env);
    let dir = current_directory(cwd, &env);

    let mut attributes = Attributes::with_console(console.0)?;
    // SAFETY: every pointer handed to CreateProcessW outlives the call; the
    // handles it returns are owned right away.
    let (process, thread) = unsafe {
        let mut si: STARTUPINFOEXW = std::mem::zeroed();
        si.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        // Invalid stdio, as in `portable-pty`, so the child cannot inherit
        // the daemon's redirected handles instead of the console.
        si.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        si.StartupInfo.hStdInput = invalid();
        si.StartupInfo.hStdOutput = invalid();
        si.StartupInfo.hStdError = invalid();
        si.lpAttributeList = attributes.ptr();
        let mut pi: PROCESS_INFORMATION = std::mem::zeroed();
        if CreateProcessW(
            exe_wide.as_ptr(),
            cmdline.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            0,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            block.as_mut_ptr() as *const _,
            dir.as_ref()
                .map(|dir| dir.as_ptr())
                .unwrap_or(std::ptr::null()),
            &si.StartupInfo,
            &mut pi,
        ) == 0
        {
            let error = std::io::Error::last_os_error();
            return Err(NativeError::Io(std::io::Error::other(format!(
                "CreateProcessW `{}` in cwd `{}` failed: {error}",
                String::from_utf16_lossy(&cmdline[..cmdline.len() - 1]),
                cwd.unwrap_or_default()
            ))));
        }
        (
            OwnedHandle::from_raw_handle(pi.hProcess as _),
            OwnedHandle::from_raw_handle(pi.hThread as _),
        )
    };
    for &job in jobs {
        // SAFETY: the job handles are the caller's live jobs; the process
        // is suspended and is killed if it cannot join.
        if unsafe { AssignProcessToJobObject(job, raw(&process)) } == 0 {
            let error = io_err("AssignProcessToJobObject");
            unsafe { TerminateProcess(raw(&process), 1) };
            return Err(error);
        }
    }
    // Last, so it nests inside the jobs above: if this process dies before
    // the child runs, the child dies with the guard instead of staying
    // suspended. Without one (it could not be made), launching goes on.
    let guard = crate::job::LaunchGuard::new().ok().filter(|guard| {
        // SAFETY: the guard's job and the suspended process are live.
        unsafe { AssignProcessToJobObject(guard.handle(), raw(&process)) != 0 }
    });
    // SAFETY: resuming the main thread of the process just created.
    if unsafe { ResumeThread(raw(&thread)) } == u32::MAX {
        let error = io_err("ResumeThread");
        unsafe { TerminateProcess(raw(&process), 1) };
        return Err(error);
    }
    drop(thread);
    if let Some(guard) = guard {
        // A guard left armed would kill the pane with the daemon's handle.
        if let Err(error) = guard.disarm() {
            unsafe { TerminateProcess(raw(&process), 1) };
            return Err(error);
        }
    }

    let inner = Arc::new(Mutex::new(Inner {
        console,
        reader: File::from(output_read),
        writer: Some(File::from(input_write)),
        size,
    }));
    let master = Master(inner);
    let reader = master.try_clone_reader().map_err(other)?;
    let writer = master.take_writer().map_err(other)?;
    Ok((Box::new(master), reader, writer, Box::new(Process(process))))
}

fn pipe() -> Result<(OwnedHandle, OwnedHandle), NativeError> {
    use windows_sys::Win32::System::Pipes::CreatePipe;
    let mut read: HANDLE = std::ptr::null_mut();
    let mut write: HANDLE = std::ptr::null_mut();
    // SAFETY: out-parameters; both handles are owned right away.
    unsafe {
        if CreatePipe(&mut read, &mut write, std::ptr::null(), 0) == 0 {
            return Err(io_err("CreatePipe"));
        }
        Ok((
            OwnedHandle::from_raw_handle(read as _),
            OwnedHandle::from_raw_handle(write as _),
        ))
    }
}

/// The daemon's environment with `extra` set and `remove` dropped; keys
/// compare case-insensitively, as Windows does.
fn environment(extra: &[(&str, &str)], remove: &[&str]) -> BTreeMap<String, (OsString, OsString)> {
    let mut env: BTreeMap<String, (OsString, OsString)> = std::env::vars_os()
        .map(|(key, value)| (env_key(&key), (key, value)))
        .collect();
    for (key, value) in extra {
        env.insert(env_key(OsStr::new(key)), ((*key).into(), (*value).into()));
    }
    for key in remove {
        env.remove(&env_key(OsStr::new(key)));
    }
    env
}

fn env_key(key: &OsStr) -> String {
    key.to_string_lossy().to_ascii_uppercase()
}

fn env_value<'a>(env: &'a BTreeMap<String, (OsString, OsString)>, key: &str) -> Option<&'a OsStr> {
    env.get(key).map(|(_, value)| value.as_os_str())
}

/// `KEY=value\0` entries, sorted by key, ending in an extra `\0`.
fn environment_block(env: &BTreeMap<String, (OsString, OsString)>) -> Vec<u16> {
    let mut block = Vec::new();
    for (key, value) in env.values() {
        block.extend(key.encode_wide());
        block.push('=' as u16);
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

/// `portable-pty`'s lookup: the name in each PATH folder as given, then
/// with each PATHEXT extension in place of its own; else unchanged.
fn search_path(exe: &OsStr, env: &BTreeMap<String, (OsString, OsString)>) -> OsString {
    if let Some(path) = env_value(env, "PATH") {
        let extensions = env_value(env, "PATHEXT").unwrap_or(OsStr::new(".EXE"));
        for dir in std::env::split_paths(path) {
            let candidate = dir.join(exe);
            if candidate.exists() {
                return candidate.into_os_string();
            }
            for ext in std::env::split_paths(extensions) {
                let Some(ext) = ext.to_str().and_then(|ext| ext.strip_prefix('.')) else {
                    continue;
                };
                let candidate = dir.join(exe).with_extension(ext);
                if candidate.exists() {
                    return candidate.into_os_string();
                }
            }
        }
    }
    exe.to_owned()
}

/// `cwd` when it is a folder, else the user's profile folder, as absolute
/// wide strings; `None` = the daemon's own.
fn current_directory(
    cwd: Option<&str>,
    env: &BTreeMap<String, (OsString, OsString)>,
) -> Option<Vec<u16>> {
    let home = env_value(env, "USERPROFILE").filter(|path| Path::new(path).is_dir());
    let cwd = cwd.map(OsStr::new).filter(|path| Path::new(path).is_dir());
    let dir = cwd.or(home)?;
    let dir = if Path::new(dir).is_relative() {
        std::env::current_dir()
            .map(|here| here.join(dir).into_os_string())
            .unwrap_or_else(|_| dir.to_owned())
    } else {
        dir.to_owned()
    };
    Some(wide(&dir))
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain(std::iter::once(0)).collect()
}

/// Quote one argument the way `CommandLineToArgvW` splits it back.
fn append_quoted(arg: &OsStr, cmdline: &mut Vec<u16>) {
    let arg: Vec<u16> = arg.encode_wide().collect();
    let plain = !arg.is_empty()
        && !arg.iter().any(|&c| {
            [' ', '\t', '\n', '\x0b', '"']
                .iter()
                .any(|&q| c == q as u16)
        });
    if plain {
        cmdline.extend(arg);
        return;
    }
    cmdline.push('"' as u16);
    let mut i = 0;
    while i < arg.len() {
        let mut backslashes = 0;
        while i < arg.len() && arg[i] == '\\' as u16 {
            i += 1;
            backslashes += 1;
        }
        if i == arg.len() {
            cmdline.extend(std::iter::repeat_n('\\' as u16, backslashes * 2));
            break;
        } else if arg[i] == '"' as u16 {
            cmdline.extend(std::iter::repeat_n('\\' as u16, backslashes * 2 + 1));
        } else {
            cmdline.extend(std::iter::repeat_n('\\' as u16, backslashes));
        }
        cmdline.push(arg[i]);
        i += 1;
    }
    cmdline.push('"' as u16);
}

fn coord(size: &PtySize) -> COORD {
    COORD {
        X: size.cols as i16,
        Y: size.rows as i16,
    }
}

fn invalid() -> HANDLE {
    windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE
}

fn raw(handle: &OwnedHandle) -> HANDLE {
    handle.as_raw_handle() as _
}

fn other(error: impl std::fmt::Display) -> NativeError {
    NativeError::Io(std::io::Error::other(error.to_string()))
}

fn io_err(op: &str) -> NativeError {
    NativeError::Io(std::io::Error::other(format!(
        "{op}: {}",
        std::io::Error::last_os_error()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn quoted(arg: &str) -> String {
        let mut out = Vec::new();
        append_quoted(OsStr::new(arg), &mut out);
        String::from_utf16(&out).unwrap()
    }

    #[test]
    fn arguments_are_quoted_like_portable_pty() {
        assert_eq!(quoted("plain"), "plain");
        assert_eq!(quoted(""), "\"\"");
        assert_eq!(quoted("two words"), "\"two words\"");
        assert_eq!(quoted("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(quoted("C:\\dir with space\\"), "\"C:\\dir with space\\\\\"");
    }

    #[test]
    fn environment_overlays_and_removes_case_insensitively() {
        let env = environment(&[("Sambl_Probe", "1")], &["path"]);
        assert!(env_value(&env, "PATH").is_none());
        assert_eq!(env_value(&env, "SAMBL_PROBE"), Some(OsStr::new("1")));
        let block = String::from_utf16(&environment_block(&env)).unwrap();
        assert!(block.contains("Sambl_Probe=1\0"), "{block:?}");
        assert!(block.ends_with("\0\0"));
    }
}
