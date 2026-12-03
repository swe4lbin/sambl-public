//! A fake `ssh` for tests of remote check hosts (ADR-007 section 9). Built by
//! `build.rs` as `fakebin/ssh` next to the fake agents; the daemon runs it
//! through `SAMBL_SSH` (or `CheckRunner::ssh` in-process) and refuses any
//! ssh without [`FAKE_SSH_MARKER`] in test mode.
//!
//! It takes the daemon's options and refuses a connection without the safe
//! ones (`-F none`, `BatchMode=yes`, strict host keys, a known_hosts file
//! and an identity file), records every call in `<host>/ssh-calls.log`, and
//! runs the remote command locally with Git for Windows' `sh` (or `sh`), in
//! the host's folder: `<SAMBL_FAKE_REMOTE_ROOT or fakebin/../fake-remote>/<host
//! part of the destination>`, or the folder a `<host>.dir` file there names. Tests give the check host a base folder below
//! that folder, as `sh` sees it (`/c/...` on Windows), so the real runner
//! script runs, and `git push` through `GIT_SSH_COMMAND` reaches a local
//! `git-receive-pack`. Fake `systemd-run` and `systemctl` scripts first on
//! the remote PATH record the units and run each command in a process group
//! of its own; `systemctl kill` kills that group. Fake `uname`, `ps` and
//! `sysctl` let a host pretend to be macOS (the `darwin` marker): only these
//! tools of the fake host say so, the runner trusts no override.
//!
//! Marker files in the host's folder:
//! - `unreachable`: the connection times out (exit 255);
//! - `host-key`: the key the host offers (else a fixed fake key);
//! - `refuse-login`: the login is refused (exit 255);
//! - `no-systemd-user`: systemd-run fails as without a user manager;
//! - `darwin`: `uname -s` says Darwin, `ps -A -o pgid=,rss=` and friends
//!   answer as BSD ps does, `sysctl` as a 16 GiB Mac;
//! - `rss-kb`: the RSS (KiB) the fake ps gives every process (else 1000).

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// Read by `sambl-daemon` in test mode: only an ssh holding it runs.
static FAKE_SSH_MARKER: [u8; 28] = *b"sambl-test-fake-ssh-marker:1";

/// The key the fake host offers without a `host-key` file.
const DEFAULT_HOST_KEY: &str =
    "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAILxLS/X4u0aU8ihNvY/VvfhtE/oyYpJ90fn92dXrXM93";

const SYSTEMD_RUN: &str = include_str!("fake_remote/systemd-run");
const SYSTEMCTL: &str = include_str!("fake_remote/systemctl");
const UNAME: &str = include_str!("fake_remote/uname");
const PS: &str = include_str!("fake_remote/ps");
const SYSCTL: &str = include_str!("fake_remote/sysctl");

fn fail(message: &str) -> ! {
    eprintln!("{message}");
    std::process::exit(255);
}

/// `C:\a\b` as `sh` sees it: `/c/a/b`.
fn posix(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    let bytes = text.as_bytes();
    if cfg!(windows) && bytes.len() >= 2 && bytes[1] == b':' {
        format!("/{}{}", text[..1].to_lowercase(), &text[2..])
    } else {
        text
    }
}

/// Git for Windows' `sh.exe` (it sets up its own PATH), else `sh`.
fn find_sh() -> PathBuf {
    if let Some(sh) = std::env::var_os("SAMBL_FAKE_SH") {
        return PathBuf::from(sh);
    }
    if cfg!(windows) {
        if let Ok(out) = Command::new("git").arg("--exec-path").output() {
            // <Git>/mingw64/libexec/git-core
            let exec = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
            if let Some(git) = exec.ancestors().nth(3) {
                let sh = git.join("bin").join("sh.exe");
                if sh.is_file() {
                    return sh;
                }
            }
        }
        for candidate in [
            r"C:\Program Files\Git\bin\sh.exe",
            r"C:\Program Files (x86)\Git\bin\sh.exe",
        ] {
            if Path::new(candidate).is_file() {
                return PathBuf::from(candidate);
            }
        }
    }
    PathBuf::from("sh")
}

/// The key lines of a known_hosts file for `alias`.
fn known_keys(path: &Path, alias: &str) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let mut words = line.split_whitespace();
            let host = words.next()?;
            let kind = words.next()?;
            let data = words.next()?;
            (host.split(',').any(|name| name == alias)).then(|| format!("{kind} {data}"))
        })
        .collect()
}

fn main() {
    std::hint::black_box(&FAKE_SSH_MARKER);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut options: Vec<(String, String)> = Vec::new();
    let mut config = None;
    let mut port = "22".to_string();
    let mut rest = args.iter();
    let mut destination = None;
    while let Some(arg) = rest.next() {
        match arg.as_str() {
            "-o" => {
                let value = rest.next().unwrap_or_else(|| fail("-o needs a value"));
                let (key, value) = value.split_once('=').unwrap_or((value, ""));
                options.push((key.to_ascii_lowercase(), value.to_string()));
            }
            "-F" => config = rest.next().cloned(),
            "-p" => port = rest.next().cloned().unwrap_or_default(),
            "-i" | "-l" => {
                rest.next();
            }
            "-T" | "-4" | "-6" | "-q" | "-n" => {}
            other if other.starts_with('-') => fail(&format!("fake ssh: unknown option {other}")),
            other => {
                destination = Some(other.to_string());
                break;
            }
        }
    }
    let remote: Vec<String> = rest.cloned().collect();
    let remote = remote.join(" ");
    let option = |name: &str| {
        options
            .iter()
            .rev()
            .find(|(key, _)| key == &name.to_ascii_lowercase())
            .map(|(_, value)| value.clone())
    };
    let destination = destination.unwrap_or_else(|| fail("fake ssh: no destination"));
    let host = destination
        .rsplit_once('@')
        .map(|(_, host)| host)
        .unwrap_or(&destination)
        .to_string();
    // The daemon's line, as ADR-007 section 4 has it.
    if config.as_deref() != Some("none") {
        fail("fake ssh: the daemon must pass -F none");
    }
    if option("BatchMode").as_deref() != Some("yes") {
        fail("fake ssh: the daemon must pass -o BatchMode=yes");
    }
    let strict = option("StrictHostKeyChecking").unwrap_or_default();
    if strict != "yes" && strict != "accept-new" {
        fail("fake ssh: StrictHostKeyChecking must be yes (or accept-new to learn a key)");
    }
    let known_hosts = option("UserKnownHostsFile")
        .map(PathBuf::from)
        .unwrap_or_else(|| fail("fake ssh: no UserKnownHostsFile"));
    if option("IdentityFile").is_none() || option("IdentitiesOnly").as_deref() != Some("yes") {
        fail("fake ssh: no IdentityFile / IdentitiesOnly=yes");
    }
    if option("ForwardAgent").as_deref() != Some("no") {
        fail("fake ssh: ForwardAgent must be no");
    }
    let alias = option("HostKeyAlias").unwrap_or_else(|| host.clone());

    let root = std::env::var_os("SAMBL_FAKE_REMOTE_ROOT")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| Some(exe.parent()?.parent()?.join("fake-remote")))
                .unwrap_or_else(|| PathBuf::from("fake-remote"))
        });
    // `<host>.dir` names a folder of a test's own for the host.
    let host_dir = std::fs::read_to_string(root.join(format!("{host}.dir")))
        .ok()
        .map(|dir| PathBuf::from(dir.trim()))
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| root.join(&host));
    let _ = std::fs::create_dir_all(&host_dir);
    if let Ok(mut calls) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(host_dir.join("ssh-calls.log"))
    {
        let listed: Vec<String> = options.iter().map(|(k, v)| format!("{k}={v}")).collect();
        let _ = writeln!(
            calls,
            "port={port} dest={destination} options=[{}] remote={remote}",
            listed.join(" ")
        );
    }
    if host_dir.join("unreachable").exists() {
        fail(&format!(
            "ssh: connect to host {host} port {port}: Connection timed out"
        ));
    }
    // The host key: learnt (accept-new) or checked against the file.
    let offered = std::fs::read_to_string(host_dir.join("host-key"))
        .ok()
        .map(|key| key.trim().to_string())
        .filter(|key| !key.is_empty())
        .unwrap_or_else(|| DEFAULT_HOST_KEY.to_string());
    let known = known_keys(&known_hosts, &alias);
    if known.is_empty() {
        if strict == "accept-new" {
            if let Some(dir) = known_hosts.parent() {
                let _ = std::fs::create_dir_all(dir);
            }
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&known_hosts)
            {
                let _ = writeln!(file, "{alias} {offered}");
            }
        } else {
            fail(&format!(
                "No ED25519 host key is known for {alias} and you have requested strict checking.\nHost key verification failed."
            ));
        }
    } else if !known.contains(&offered) {
        fail(&format!(
            "@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\n@    WARNING: REMOTE HOST IDENTIFICATION HAS CHANGED!     @\n@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@@\nHost key for {alias} has changed and you have requested strict checking.\nHost key verification failed."
        ));
    }
    if host_dir.join("refuse-login").exists() {
        fail(&format!("{destination}: Permission denied (publickey)."));
    }
    if remote.trim().is_empty() {
        fail("fake ssh: no remote command (the daemon never opens a shell)");
    }
    // The remote side: fake systemd and macOS tools first on PATH, no daemon
    // environment (a real login gets none of it either).
    let bin = host_dir.join(".fakebin");
    let _ = std::fs::create_dir_all(&bin);
    for (name, text) in [
        ("systemd-run", SYSTEMD_RUN),
        ("systemctl", SYSTEMCTL),
        ("uname", UNAME),
        ("ps", PS),
        ("sysctl", SYSCTL),
    ] {
        // LF only, whatever the checkout did to the file.
        let text = &text.replace("\r\n", "\n");
        let path = bin.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(text.as_str()) {
            let _ = std::fs::write(&path, text);
            // Executable on unix; Git Bash on Windows runs them regardless.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
            }
        }
    }
    let home = host_dir.join("home");
    let _ = std::fs::create_dir_all(&home);
    let script = format!(
        "PATH='{}':\"$PATH\"; export FAKE_HOST_DIR='{}'; cd '{}' || exit 1; {remote}",
        posix(&bin),
        posix(&host_dir),
        posix(&home),
    );
    let mut command = Command::new(find_sh());
    command
        .arg("-c")
        .arg(&script)
        .env_clear()
        .stdin(Stdio::inherit())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit());
    for name in [
        "SystemRoot",
        "SYSTEMROOT",
        "windir",
        "PATH",
        "TEMP",
        "TMP",
        "COMSPEC",
        "PATHEXT",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command.env("HOME", &home);
    // A Linux host's Git: no Git for Windows system config (autocrlf).
    command.env("GIT_CONFIG_NOSYSTEM", "1");
    let status = match command.status() {
        Ok(status) => status,
        Err(error) => fail(&format!("fake ssh: could not start sh: {error}")),
    };
    std::process::exit(status.code().unwrap_or(255));
}
