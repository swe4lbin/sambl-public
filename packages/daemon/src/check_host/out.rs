//! A remote command's `VERIFY_OUT`, copied back (ADR-007 section 4): after
//! the command, the runner's `fetch-out` streams the folder as tar over the
//! same ssh line into the step's local `VERIFY_OUT`, then removes it, so
//! screenshots and reports of remote checks land where local ones do. A
//! failed copy is a line in the check log; the step's result stays.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::ssh::{self, HostKeys, Ssh};
use super::{safe_id, RemoteStep};
use crate::worktrees::quiet_command;

/// The most of a command's `VERIFY_OUT` that is copied back, in KiB.
const MAX_KB: u64 = 1 << 20;

/// The `tar` that extracts here: Windows' own (bsdtar, in Windows 10 and
/// 11), else `tar` on PATH.
fn tar_program() -> PathBuf {
    if cfg!(windows) {
        if let Some(root) = std::env::var_os("SystemRoot") {
            let tar = Path::new(&root).join(r"System32\tar.exe");
            if tar.is_file() {
                return tar;
            }
        }
    }
    PathBuf::from("tar")
}

/// Copy `step`'s remote `VERIFY_OUT` into its local one, or with `keep`
/// false only remove it. Says in `log` what came back, or why nothing did.
pub(crate) fn fetch(step: &RemoteStep, ssh: &Ssh, log: &File, keep: bool) {
    let target = &step.job.target;
    let index = step.index.to_string();
    let max_kb = MAX_KB.to_string();
    let input = ssh::header(&[
        ("ws", &target.ws),
        ("instance", &safe_id(&target.instance)),
        ("check", &safe_id(step.check_id)),
        ("index", &index),
        ("max_kb", &max_kb),
        ("keep", if keep { "1" } else { "0" }),
    ]);
    let command = ssh.command(
        HostKeys::Pinned,
        &ssh.known_hosts,
        &target.runner("fetch-out"),
    );
    let mut log = log;
    match copy(command, &input, &step.out_dir) {
        Ok(0) => {}
        Ok(bytes) => {
            let _ = writeln!(
                log,
                "# VERIFY_OUT copied back from {} ({})",
                target.destination,
                if bytes < 1 << 20 {
                    format!("{} KiB", bytes.div_ceil(1024))
                } else {
                    crate::memory::size(bytes)
                }
            );
        }
        Err(why) => {
            tracing::warn!(host = %target.destination, check = step.check_id, %why, "could not copy a remote VERIFY_OUT back");
            let _ = writeln!(
                log,
                "# could not copy VERIFY_OUT back from {}: {why}",
                target.destination
            );
        }
    }
}

/// Run `command` (the runner's `fetch-out`) with `input`, extracting the
/// tar it prints into `dir`; the bytes it printed (0: nothing to copy).
fn copy(mut command: Command, input: &[u8], dir: &Path) -> Result<u64, String> {
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|error| format!("could not start ssh: {error}"))?;
    let tree = sambl_natives::job::ReapJob::new().ok();
    if let Some(tree) = &tree {
        let _ = tree.adopt(child.id());
    }
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(input);
    }
    let stderr = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        })
    });
    let mut copied = 0;
    let mut extracted = Ok(());
    if let Some(mut stdout) = child.stdout.take() {
        let mut first = vec![0u8; 64 * 1024];
        let read = loop {
            match stdout.read(&mut first) {
                Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                other => break other.unwrap_or(0),
            }
        };
        if read > 0 {
            extracted = extract(&first[..read], &mut stdout, dir, &mut copied);
        }
        // Whatever tar did not take, so ssh can end.
        let _ = std::io::copy(&mut stdout, &mut std::io::sink());
    }
    let status = child.wait();
    drop(tree);
    let stderr = stderr
        .and_then(|thread| thread.join().ok())
        .unwrap_or_default();
    let too_big = stderr
        .lines()
        .find_map(|line| line.trim().strip_prefix("SAMBL-REMOTE too-big "));
    if let Some(mb) = too_big {
        return Err(format!(
            "it holds {mb} MiB, over the {} MiB copied back",
            MAX_KB / 1024
        ));
    }
    let reply = ssh::Reply {
        code: status.ok().and_then(|status| status.code()),
        stdout: Vec::new(),
        stderr,
    };
    if !reply.ok() {
        return Err(reply.ssh_error());
    }
    extracted.map(|()| copied)
}

/// Extract the tar stream (`first`, then the rest of `rest`) into `dir`.
fn extract(first: &[u8], rest: &mut impl Read, dir: &Path, copied: &mut u64) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("create {}: {error}", dir.display()))?;
    let mut tar = quiet_command(tar_program())
        .arg("-x")
        .arg("-f")
        .arg("-")
        .arg("-C")
        .arg(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| format!("could not start tar: {error}"))?;
    if let Some(mut stdin) = tar.stdin.take() {
        if stdin.write_all(first).is_ok() {
            *copied = first.len() as u64 + std::io::copy(rest, &mut stdin).unwrap_or(0);
        }
    }
    let out = tar
        .wait_with_output()
        .map_err(|error| format!("tar: {error}"))?;
    if !out.status.success() {
        return Err(format!(
            "tar could not extract it: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(())
}
