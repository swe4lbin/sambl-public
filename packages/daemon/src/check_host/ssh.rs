//! The ssh line every connection to a check host uses (ADR-007 section 4):
//! no ssh config, no agent, no forwarding, the pinned host key only, the
//! host's own key file, and a short connect timeout. Git pushes through the
//! same line (`GIT_SSH_COMMAND`).

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use crate::awake::AwakeClock;
use crate::worktrees::quiet_command;

/// Bytes the test fake `ssh` holds (`sambl-test-fakes`): in test mode the
/// daemon runs no ssh without them, as it runs no real agent CLI.
pub(crate) const FAKE_SSH_MARKER: &[u8] = b"sambl-test-fake-ssh-marker:1";

/// ssh's exit code for its own errors (connection, host key, login).
pub(crate) const SSH_ERROR: i32 = 255;

/// The ssh program: `overridden` (tests), else `SAMBL_SSH`, else Windows'
/// own OpenSSH, else `ssh` on PATH. In test mode only the fake.
pub(crate) fn program(overridden: Option<&Path>) -> Result<PathBuf, String> {
    let chosen = overridden
        .map(Path::to_path_buf)
        .or_else(|| {
            std::env::var_os("SAMBL_SSH")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
        })
        .or_else(windows_ssh)
        .unwrap_or_else(|| PathBuf::from("ssh"));
    if crate::test_mode::active() && !is_fake(&chosen) {
        return Err(format!(
            "test mode runs no real ssh ({}); point SAMBL_SSH at the fake",
            chosen.display()
        ));
    }
    Ok(chosen)
}

fn windows_ssh() -> Option<PathBuf> {
    if !cfg!(windows) {
        return None;
    }
    let root = std::env::var_os("SystemRoot")?;
    let path = Path::new(&root).join(r"System32\OpenSSH\ssh.exe");
    path.is_file().then_some(path)
}

/// `ssh-keygen` beside `ssh`, else on PATH.
pub(crate) fn keygen_program(ssh: &Path) -> PathBuf {
    let name = format!("ssh-keygen{}", std::env::consts::EXE_SUFFIX);
    ssh.parent()
        .map(|dir| dir.join(&name))
        .filter(|path| path.is_file())
        .or_else(|| windows_ssh().and_then(|ssh| Some(ssh.parent()?.join(&name))))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from("ssh-keygen"))
}

fn is_fake(path: &Path) -> bool {
    let Ok(bytes) = std::fs::read(path) else {
        return false;
    };
    bytes
        .windows(FAKE_SSH_MARKER.len())
        .any(|window| window == FAKE_SSH_MARKER)
}

/// How a connection checks the host key.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostKeys {
    /// Only the pinned key (`StrictHostKeyChecking=yes`).
    Pinned,
    /// Record whatever the host offers into a file of its own, to show its
    /// fingerprint (`accept-new`). Never used to run anything.
    Learn,
}

/// One check host as ssh reaches it.
#[derive(Clone, Debug)]
pub(crate) struct Ssh {
    pub program: PathBuf,
    pub destination: String,
    pub port: u16,
    /// `HostKeyAlias`: the known_hosts files name the host by this.
    pub alias: String,
    pub known_hosts: PathBuf,
    pub identity: PathBuf,
}

/// A path for an ssh option, with forward slashes.
fn slashed(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

impl Ssh {
    /// The options before the destination.
    pub fn options(&self, keys: HostKeys, known_hosts: &Path) -> Vec<String> {
        let strict = match keys {
            HostKeys::Pinned => "yes",
            HostKeys::Learn => "accept-new",
        };
        let mut args = vec!["-F".to_string(), "none".to_string(), "-T".to_string()];
        for option in [
            "BatchMode=yes".to_string(),
            format!("StrictHostKeyChecking={strict}"),
            format!("UserKnownHostsFile={}", slashed(known_hosts)),
            "GlobalKnownHostsFile=none".to_string(),
            format!("HostKeyAlias={}", self.alias),
            "IdentitiesOnly=yes".to_string(),
            format!("IdentityFile={}", slashed(&self.identity)),
            "ForwardAgent=no".to_string(),
            "ClearAllForwardings=yes".to_string(),
            "ConnectTimeout=10".to_string(),
            "ServerAliveInterval=15".to_string(),
            "ServerAliveCountMax=4".to_string(),
        ] {
            args.push("-o".into());
            args.push(option);
        }
        args
    }

    /// `ssh <options> -p <port> <destination> <remote>`, without a console.
    pub fn command(&self, keys: HostKeys, known_hosts: &Path, remote: &str) -> Command {
        let mut command = quiet_command(&self.program);
        command
            .args(self.options(keys, known_hosts))
            .arg("-p")
            .arg(self.port.to_string())
            .arg(&self.destination)
            .arg(remote);
        command
    }

    /// The same line for Git (`GIT_SSH_COMMAND`): Git adds the port, the
    /// destination and its own command.
    pub fn git_ssh_command(&self) -> String {
        let quote = |text: &str| format!("'{}'", text.replace('\'', r"'\''"));
        let mut parts = vec![quote(&slashed(&self.program))];
        parts.extend(
            self.options(HostKeys::Pinned, &self.known_hosts)
                .iter()
                .map(|arg| quote(arg)),
        );
        parts.join(" ")
    }
}

/// What a remote call printed, and how it ended.
#[derive(Debug, Default)]
pub(crate) struct Reply {
    /// `None`: killed for its time limit.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: String,
}

impl Reply {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }

    pub fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }

    /// ssh's own last line, for people.
    pub fn ssh_error(&self) -> String {
        let line = self
            .stderr
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty() && !line.starts_with("SAMBL-REMOTE "))
            .unwrap_or("");
        match (self.code, line) {
            (None, _) => "no answer in time".into(),
            (_, "") => format!("exit {}", self.code.unwrap_or(-1)),
            (_, line) => line.to_string(),
        }
    }
}

/// Run `command` with `input` on stdin (then closed), within `limit`.
/// Its whole tree dies with it.
pub(crate) fn call(mut command: Command, input: &[u8], limit: Duration) -> Result<Reply, String> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let (mut child, tree) = spawn_in_tree(command)?;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let out = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stdout.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        bytes
    });
    let err = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        if let Some(pipe) = stderr.as_mut() {
            let _ = pipe.read_to_end(&mut bytes);
        }
        String::from_utf8_lossy(&bytes).into_owned()
    });
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
    }
    // Awake time: a call under way when the PC went to sleep gets its
    // whole limit after the wake, not none.
    let deadline = AwakeClock::system().deadline(limit);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status.code().unwrap_or(-1)),
            Ok(None) if deadline.passed() => break None,
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(error) => return Err(format!("wait for ssh: {error}")),
        }
    };
    if code.is_none() {
        if let Some(tree) = &tree {
            let _ = tree.terminate();
        }
        let _ = child.kill();
        let _ = child.wait();
    }
    let closed = pipes_closed(|| out.is_finished() && err.is_finished(), tree.as_ref());
    drop(tree);
    if !closed {
        return Err("ssh ended, but a process it started kept its output open".into());
    }
    Ok(Reply {
        code,
        stdout: out.join().unwrap_or_default(),
        stderr: err.join().unwrap_or_default(),
    })
}

/// Start `command` (ssh) in a reap job of its own: suspended until it is
/// in the job, so nothing it starts runs outside it.
pub(crate) fn spawn_in_tree(
    mut command: Command,
) -> Result<(std::process::Child, Option<sambl_natives::job::ReapJob>), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(
            crate::worktrees::CREATE_NO_WINDOW | sambl_natives::job::CREATE_SUSPENDED,
        );
    }
    #[cfg_attr(not(windows), allow(unused_mut))]
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start ssh: {error}"))?;
    let tree = sambl_natives::job::ReapJob::new().ok();
    if let Some(tree) = &tree {
        let _ = tree.adopt(child.id());
    }
    #[cfg(windows)]
    if let Err(error) = sambl_natives::job::resume(child.id()) {
        let _ = child.kill();
        let _ = child.wait();
        return Err(format!("could not start ssh: {error}"));
    }
    Ok((child, tree))
}

/// Wait for the readers of an ended ssh's pipes (`done`). They close with
/// ssh unless a process it started outlived it and holds them: after a
/// few seconds `tree` dies, which closes them. False when they still did
/// not close; the readers are then left to finish whenever they can.
pub(crate) fn pipes_closed(
    done: impl Fn() -> bool,
    tree: Option<&sambl_natives::job::ReapJob>,
) -> bool {
    let wait = |within: Duration| {
        let deadline = AwakeClock::system().deadline(within);
        while !done() {
            if deadline.passed() {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        true
    };
    if wait(Duration::from_secs(5)) {
        return true;
    }
    tracing::warn!("ssh ended but a process it started still holds its output: killing its tree");
    if let Some(tree) = tree {
        let _ = tree.terminate();
    }
    wait(Duration::from_secs(10))
}

/// `key=value` lines and the empty line that ends them (the runner's
/// stdin header). Values are one line each.
pub(crate) fn header(fields: &[(&str, &str)]) -> Vec<u8> {
    let mut out = String::new();
    for (key, value) in fields {
        let value: String = value.chars().filter(|c| *c != '\n' && *c != '\r').collect();
        out.push_str(&format!("{key}={value}\n"));
    }
    out.push('\n');
    out.into_bytes()
}
