//! Real PTY backend on `portable-pty` (ConPTY on Windows, forkpty on
//! unix). Same `Pty` trait the daemon programs against — the stub and this
//! backend are interchangeable by construction.

use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use std::io::{Read, Write};

use super::job::ReapJob;
use super::memory::MemoryJob;
use super::{NativeError, Pty};

/// Jobs a new PTY child joins (`RealPty::spawn_in`), outermost first: the
/// daemon-wide memory budget, the reap job, the pane's own memory job. A
/// process can join a new job nested inside its current one, not an older
/// job beside it, so every process the daemon starts joins the budget
/// first.
#[derive(Clone, Copy, Default)]
pub struct SpawnJobs<'a> {
    pub budget: Option<&'a MemoryJob>,
    pub reap: Option<&'a ReapJob>,
    pub memory: Option<&'a MemoryJob>,
}

impl SpawnJobs<'_> {
    pub fn is_empty(&self) -> bool {
        self.budget.is_none() && self.reap.is_none() && self.memory.is_none()
    }
}

pub struct RealPty {
    master: Box<dyn MasterPty + Send>,
    reader: Box<dyn Read + Send>,
    writer: Box<dyn Write + Send>,
    child: Box<dyn portable_pty::Child + Send>,
    /// Unconsumed bytes held for DSR split-boundary detection (≤2).
    stage: Vec<u8>,
}

/// Independently locked halves; see `Daemon::ptys`.
pub type PtyParts = (
    Box<dyn MasterPty + Send>,
    Box<dyn std::io::Read + Send>,
    Box<dyn std::io::Write + Send>,
    Box<dyn portable_pty::Child + Send>,
);

impl RealPty {
    /// Spawn `cmd` in a new PTY. `extra_env` overlays the inherited
    /// environment — the daemon passes `SAMBL_TRACE_ID` here so agents can
    /// correlate back to the requesting RPC without touching globals.
    pub fn spawn(
        cmd: &str,
        args: &[&str],
        cwd: Option<&str>,
        cols: u16,
        rows: u16,
        extra_env: &[(&str, &str)],
    ) -> Result<Self, NativeError> {
        Self::spawn_without(cmd, args, cwd, cols, rows, extra_env, &[])
    }

    /// `spawn`, additionally dropping `remove_env` from the inherited
    /// environment (e.g. markers a child CLI treats as nested sessions).
    pub fn spawn_without(
        cmd: &str,
        args: &[&str],
        cwd: Option<&str>,
        cols: u16,
        rows: u16,
        extra_env: &[(&str, &str)],
        remove_env: &[&str],
    ) -> Result<Self, NativeError> {
        Self::spawn_in(
            cmd,
            args,
            cwd,
            cols,
            rows,
            extra_env,
            remove_env,
            SpawnJobs::default(),
        )
    }

    /// `spawn_without`, with the child in `jobs` before it runs (Windows);
    /// on unix the reap job adopts it once started and the memory job is
    /// not enforced (see `memory`).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_in(
        cmd: &str,
        args: &[&str],
        cwd: Option<&str>,
        cols: u16,
        rows: u16,
        extra_env: &[(&str, &str)],
        remove_env: &[&str],
        jobs: SpawnJobs<'_>,
    ) -> Result<Self, NativeError> {
        // Empty argv0 makes portable-pty search_path join "" onto the first
        // PATH directory; that folder exists, so CreateProcessW returns
        // ACCESS_DENIED (os error 5). Resolve a real shell instead.
        let program = if cmd.trim().is_empty() {
            default_shell()
        } else {
            cmd.to_string()
        };
        #[cfg(windows)]
        if !jobs.is_empty() {
            let handles: Vec<_> = jobs
                .budget
                .map(MemoryJob::handles)
                .into_iter()
                .flatten()
                .chain(jobs.reap.map(ReapJob::handle))
                .chain(jobs.memory.map(MemoryJob::handles).into_iter().flatten())
                .collect();
            let (master, reader, writer, child) = super::conpty::spawn(
                &program, args, cwd, cols, rows, extra_env, remove_env, &handles,
            )?;
            return Ok(Self {
                master,
                reader,
                writer,
                child,
                stage: Vec::new(),
            });
        }
        let pty = Self::spawn_portable(&program, args, cwd, cols, rows, extra_env, remove_env)?;
        #[cfg(unix)]
        if let (Some(job), Some(pid)) = (jobs.reap, pty.pid()) {
            // One that already exited has nothing left to reap.
            let _ = job.adopt(pid);
        }
        Ok(pty)
    }

    fn spawn_portable(
        program: &str,
        args: &[&str],
        cwd: Option<&str>,
        cols: u16,
        rows: u16,
        extra_env: &[(&str, &str)],
        remove_env: &[&str],
    ) -> Result<Self, NativeError> {
        let system = native_pty_system();
        let pair = system
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| NativeError::Io(std::io::Error::other(e.to_string())))?;
        let mut builder = CommandBuilder::new(program);
        builder.args(args);
        if let Some(d) = cwd {
            builder.cwd(d);
        }
        for (k, v) in extra_env {
            builder.env(k, v);
        }
        for key in remove_env {
            builder.env_remove(key);
        }
        let child = pair
            .slave
            .spawn_command(builder)
            .map_err(|e| NativeError::Io(std::io::Error::other(e.to_string())))?;
        let reader = pair.master.try_clone_reader().map_err(other)?;
        let writer = pair.master.take_writer().map_err(other)?;
        Ok(Self {
            master: pair.master,
            reader,
            writer,
            child,
            stage: Vec::new(),
        })
    }

    pub fn into_parts(self) -> PtyParts {
        (self.master, self.reader, self.writer, self.child)
    }
    pub fn try_exit(&mut self) -> Result<Option<u32>, NativeError> {
        self.child
            .try_wait()
            .map_err(NativeError::Io)
            .map(|s| s.map(|e| e.exit_code()))
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.process_id()
    }
    /// Kill the direct child only. Agent teardown uses `kill_tree` (Job
    /// Objects / pgid) instead — see `Daemon::execute` `AgentKill`.
    pub fn kill(&mut self) -> Result<(), NativeError> {
        self.child.kill().map_err(NativeError::Io)
    }
}

fn other(e: impl std::fmt::Display) -> NativeError {
    NativeError::Io(std::io::Error::other(e.to_string()))
}

fn default_shell() -> String {
    #[cfg(target_os = "windows")]
    let shell = std::env::var("COMSPEC")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "cmd.exe".into());
    #[cfg(not(target_os = "windows"))]
    let shell = std::env::var("SHELL")
        .ok()
        .filter(|shell| std::path::Path::new(shell).is_file())
        .unwrap_or_else(|| "/bin/sh".into());
    shell
}
impl Pty for RealPty {
    fn spawn(&mut self, _cmd: &str, _args: &[&str], _cwd: &str) -> Result<(), NativeError> {
        Err(NativeError::NotImplemented)
    }

    fn write(&mut self, data: &[u8]) -> Result<(), NativeError> {
        self.writer.write_all(data).map_err(NativeError::Io)
    }

    fn resize(&mut self, cols: u16, rows: u16) -> Result<(), NativeError> {
        self.master
            .resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(other)
    }

    /// Read displayable bytes. Newer Windows conhost gates the session on a
    /// CPR handshake: it emits `ESC[6n` and withholds output until the
    /// terminal answers `ESC[{row};{col}R` (real terminals do this
    /// automatically). We answer `1;1` and strip the request so consumers
    /// never see it. Split-boundary safe via the staging buffer.
    fn read(&mut self, buf: &mut [u8]) -> Result<usize, NativeError> {
        read_displayable(&mut self.reader, &mut self.writer, &mut self.stage, buf)
    }

    fn wait(&mut self) -> Result<u32, NativeError> {
        self.child
            .wait()
            .map_err(NativeError::Io)
            .map(|e| e.exit_code())
    }
}
/// Answer + strip any complete DSR requests currently staged. Callers
/// must synchronize writes with session input so CPR replies cannot
/// interleave with a command or be stranded behind a blocking read.
pub fn answer_staged_dsr(
    stage: &mut Vec<u8>,
    writer: &mut dyn std::io::Write,
) -> Result<(), NativeError> {
    while let Some(i) = find_dsr(stage) {
        stage.drain(i..i + 4);
        writer.write_all(b"\x1b[1;1R").map_err(NativeError::Io)?;
    }
    Ok(())
}
/// only the reader/writer halves can use it without the whole `RealPty`.
pub fn read_displayable(
    reader: &mut dyn std::io::Read,
    writer: &mut dyn std::io::Write,
    stage: &mut Vec<u8>,
    buf: &mut [u8],
) -> Result<usize, NativeError> {
    if buf.is_empty() {
        return Ok(0);
    }
    loop {
        while let Some(i) = find_dsr(stage) {
            stage.drain(i..i + 4);
            writer.write_all(b"\x1b[1;1R").map_err(NativeError::Io)?;
        }
        let hold = trailing_partial(stage);
        if stage.len() > hold {
            let n = (stage.len() - hold).min(buf.len());
            buf[..n].copy_from_slice(&stage[..n]);
            stage.drain(..n);
            return Ok(n);
        }
        let mut tmp = [0u8; 512];
        match reader.read(&mut tmp) {
            Ok(0) => {
                let n = stage.len().min(buf.len());
                buf[..n].copy_from_slice(&stage[..n]);
                stage.drain(..n);
                return Ok(n);
            }
            Ok(n) => stage.extend_from_slice(&tmp[..n]),
            Err(e) => return Err(NativeError::Io(e)),
        }
    }
}

fn find_dsr(hay: &[u8]) -> Option<usize> {
    hay.windows(4).position(|w| w == b"\x1b[6n")
}

/// Longest escape sequence held back while incomplete; a longer run is
/// not one and flows on.
const MAX_HELD: usize = 32;

/// Bytes of a trailing escape sequence still incomplete (split across
/// reads) to hold back, so a request such as `ESC[6n` is only ever seen
/// whole: a lone `ESC`, or a CSI (`ESC [` then parameter and intermediate
/// bytes) still waiting for its final byte.
pub fn trailing_partial(stage: &[u8]) -> usize {
    let from = stage.len().saturating_sub(MAX_HELD);
    let Some(esc) = stage[from..].iter().rposition(|&byte| byte == 0x1b) else {
        return 0;
    };
    let tail = &stage[from + esc..];
    match tail {
        [_] => 1,
        [_, b'[', rest @ ..] if rest.iter().all(|byte| (0x20..=0x3f).contains(byte)) => tail.len(),
        _ => 0,
    }
}

/// Let pane programs get Ctrl+C again. A daemon started detached (`sambl`,
/// a detached supervisor, any launcher using `CREATE_NEW_PROCESS_GROUP`)
/// ignores Ctrl+C, and every process it starts inherits that, so `\x03`
/// typed into a pane never stopped a console program (a fake agent, `ping
/// -t`, a build). Without a console of its own the daemon gets no Ctrl+C
/// itself; with one it keeps the default (Ctrl+C in that console stops it).
pub fn let_panes_take_ctrl_c() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Console::{GetConsoleWindow, SetConsoleCtrlHandler};
        // SAFETY: no arguments; returns null when there is no console window.
        if unsafe { GetConsoleWindow() }.is_null() {
            // SAFETY: a null handler with FALSE only clears the process's
            // ignore-Ctrl+C flag, which children inherit.
            unsafe { SetConsoleCtrlHandler(None, 0) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn any_incomplete_csi_is_held_back() {
        assert_eq!(trailing_partial(b"text"), 0);
        assert_eq!(trailing_partial(b"text\x1b"), 1);
        assert_eq!(trailing_partial(b"text\x1b["), 2);
        assert_eq!(trailing_partial(b"text\x1b[6"), 3);
        assert_eq!(trailing_partial(b"text\x1b[12;4"), 6);
        assert_eq!(trailing_partial(b"text\x1b[?25"), 5);
        // Complete sequences, and other escapes, flow on.
        assert_eq!(trailing_partial(b"\x1b[6n"), 0);
        assert_eq!(trailing_partial(b"\x1b[0mtext"), 0);
        assert_eq!(trailing_partial(b"\x1b]0;title"), 0);
        assert_eq!(trailing_partial(b"\x1b[1;1H\x1b[2"), 3);
        // Not a sequence a terminal would send: not held.
        let long = [b"\x1b[".as_slice(), &[b'1'; 40]].concat();
        assert_eq!(trailing_partial(&long), 0);
    }

    /// Hands out one chunk per read.
    struct Chunks(Vec<&'static [u8]>);

    impl std::io::Read for Chunks {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            if self.0.is_empty() {
                return Ok(0);
            }
            let chunk = self.0.remove(0);
            buf[..chunk.len()].copy_from_slice(chunk);
            Ok(chunk.len())
        }
    }

    #[test]
    fn a_cursor_request_split_inside_its_parameters_is_answered() {
        for chunks in [
            vec![b"abc\x1b[6".as_slice(), b"nxyz"],
            vec![b"abc\x1b", b"[", b"6", b"nxyz"],
            vec![b"abc\x1b[", b"6nxyz"],
        ] {
            let mut reader = Chunks(chunks.clone());
            let mut replies = Vec::new();
            let mut stage = Vec::new();
            let mut out = Vec::new();
            let mut buf = [0u8; 64];
            loop {
                let n = read_displayable(&mut reader, &mut replies, &mut stage, &mut buf).unwrap();
                if n == 0 {
                    break;
                }
                out.extend_from_slice(&buf[..n]);
            }
            assert_eq!(out, b"abcxyz", "{chunks:?}");
            assert_eq!(replies, b"\x1b[1;1R", "{chunks:?}");
        }
    }
}
