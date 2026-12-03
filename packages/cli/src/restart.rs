//! `sambl daemon restart --yes`: rebuild and restart Sambl the way
//! `scripts/restart-sambl.cmd` does, from anywhere, a Sambl pane included.
//!
//! The script stops the daemon every pane runs on, so it must not run as a
//! pane's child: the pane's job (which allows no breakaway) and process
//! tree die with the daemon, the script with them. It is started from
//! outside them:
//! - elevated (a pane of an elevated daemon): through ShellExecute's
//!   `runas`, which the elevation service starts (no prompt for an already
//!   elevated caller), the way the daemon was started;
//! - otherwise through WMI's `Win32_Process.Create`, which the WMI service
//!   starts with the user's own environment.
//!
//! Either way no `SAMBL_*` variable reaches the script (it refuses to run
//! inside a pane, and the daemon it starts must not inherit a pane's
//! identity). Its output goes to a new log per run: the daemon and window
//! it starts inherit that log as their output and keep it open, so a reused
//! name would make the next run fail before it starts.

use std::path::{Path, PathBuf};

/// What `sambl daemon restart` was asked to do.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    pub yes: bool,
    pub dry_run: bool,
    pub script: Option<PathBuf>,
}

/// Parse `[--yes] [--dry-run] [--script <path>]`.
pub fn parse(rest: &[String]) -> Result<Request, String> {
    let mut request = Request {
        yes: false,
        dry_run: false,
        script: None,
    };
    let mut i = 0;
    while i < rest.len() {
        match rest[i].as_str() {
            "--yes" | "-y" => request.yes = true,
            "--dry-run" => request.dry_run = true,
            "--script" => {
                i += 1;
                let path = rest.get(i).ok_or("--script wants a path")?;
                request.script = Some(PathBuf::from(path));
            }
            other => return Err(format!("unknown argument '{other}'")),
        }
        i += 1;
    }
    Ok(request)
}

/// Why a restart without `--yes` is refused.
pub const NEEDS_YES: &str = "sambl daemon restart rebuilds Sambl and restarts the daemon, the window and every pane (they resume). Pass --yes to go ahead. An agent asks the user first (sambl brief ask --kind approval) and passes --yes only once they approved.";

/// The names among `vars` that are Sambl's own (`SAMBL_*`, any case):
/// the variables a pane gives its processes.
pub fn sambl_vars<'a>(vars: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    vars.into_iter()
        .filter(|name| name.len() >= 6 && name[..6].eq_ignore_ascii_case("SAMBL_"))
        .map(str::to_string)
        .collect()
}

/// `restart-sambl-run-<unix seconds>-<pid>.log` in `logs`: new for every run.
pub fn log_path(logs: &Path, unix_secs: u64, pid: u32) -> PathBuf {
    logs.join(format!("restart-sambl-run-{unix_secs}-{pid}.log"))
}

/// `scripts/restart-sambl.cmd` of the checkout this `sambl` was built in
/// (`<repo>/target/<profile>/sambl.exe`), else of the first folder at or
/// above `cwd` that has one.
pub fn find_script(exe: Option<&Path>, cwd: Option<&Path>) -> Option<PathBuf> {
    let script = |dir: &Path| {
        let path = dir.join("scripts").join("restart-sambl.cmd");
        path.is_file().then_some(path)
    };
    exe.and_then(|exe| exe.ancestors().nth(3))
        .and_then(script)
        .or_else(|| cwd.and_then(|cwd| cwd.ancestors().find_map(script)))
}

/// A PowerShell single-quoted literal.
fn ps_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "''"))
}

/// The `cmd /c` line that runs `script` with its output in `log`.
pub fn cmd_line(script: &Path, log: &Path) -> String {
    format!(
        "/c \"\"{}\" > \"{}\" 2>&1 < nul\"",
        script.display(),
        log.display()
    )
}

/// The PowerShell that starts `cmd.exe <cmd_line>` outside the caller's
/// job and process tree (see the module docs), in `cwd`.
pub fn launcher(cmd_line: &str, cwd: &Path, elevated: bool) -> String {
    if elevated {
        format!(
            "Start-Process -FilePath (Join-Path $env:SystemRoot 'System32\\cmd.exe') -Verb RunAs -WindowStyle Minimized -WorkingDirectory {} -ArgumentList {}",
            ps_quote(&cwd.display().to_string()),
            ps_quote(cmd_line)
        )
    } else {
        format!(
            "$r = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{{ CommandLine = {}; CurrentDirectory = {} }}; if ($r.ReturnValue -ne 0) {{ Write-Error \"Win32_Process.Create failed: $($r.ReturnValue)\"; exit 1 }}",
            ps_quote(&format!("cmd.exe {cmd_line}")),
            ps_quote(&cwd.display().to_string())
        )
    }
}

/// Run `sambl daemon restart` with `rest` (after the verb). Prints the log
/// path the restart writes to; returns an error text to fail with.
pub fn run(rest: &[String]) -> Result<(), String> {
    let request = parse(rest)?;
    if !cfg!(windows) {
        return Err("sambl daemon restart runs scripts/restart-sambl.cmd: Windows only".into());
    }
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    let script = match request.script.clone() {
        Some(script) if script.is_file() => script,
        Some(script) => return Err(format!("no script at {}", script.display())),
        None => find_script(exe.as_deref(), cwd.as_deref()).ok_or(
            "cannot find scripts/restart-sambl.cmd next to this sambl or above the current folder; pass --script <path>",
        )?,
    };
    // It runs from the profile folder: a relative path would point elsewhere.
    let script = std::path::absolute(&script).unwrap_or(script);
    let logs = sambl_natives::data_dir().join("logs");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|at| at.as_secs())
        .unwrap_or_default();
    let log = log_path(&logs, now, std::process::id());
    let elevated = sambl_natives::elevation::elevated();
    // The script starts the daemon from the profile folder; it runs from there too.
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\"));
    let line = cmd_line(&script, &log);
    let launcher = launcher(&line, &home, elevated);
    if request.dry_run {
        println!("script   {}", script.display());
        println!("log      {}", log.display());
        println!("elevated {elevated}");
        println!("launcher {launcher}");
        return Ok(());
    }
    if !request.yes {
        return Err(NEEDS_YES.into());
    }
    std::fs::create_dir_all(&logs).map_err(|e| format!("create {}: {e}", logs.display()))?;
    let powershell = std::env::var_os("SystemRoot")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:\\Windows"))
        .join("System32")
        .join("WindowsPowerShell")
        .join("v1.0")
        .join("powershell.exe");
    let mut command = std::process::Command::new(powershell);
    command.args(["-NoProfile", "-NonInteractive", "-Command", &launcher]);
    let names: Vec<String> = std::env::vars_os()
        .filter_map(|(name, _)| name.into_string().ok())
        .collect();
    for name in sambl_vars(names.iter().map(String::as_str)) {
        command.env_remove(name);
    }
    let output = command
        .output()
        .map_err(|e| format!("could not start PowerShell: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "could not start the restart: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    println!("restarting Sambl with {}", script.display());
    println!("its output: {}", log.display());
    println!("the daemon goes down once the build is done; every pane resumes after the restart");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn arguments_are_parsed_and_unknown_ones_refused() {
        assert_eq!(
            parse(&args(&[])).unwrap(),
            Request {
                yes: false,
                dry_run: false,
                script: None
            }
        );
        assert_eq!(
            parse(&args(&["--yes", "--script", "C:/x/restart.cmd"])).unwrap(),
            Request {
                yes: true,
                dry_run: false,
                script: Some(PathBuf::from("C:/x/restart.cmd"))
            }
        );
        assert!(parse(&args(&["-y", "--dry-run"])).unwrap().dry_run);
        assert!(parse(&args(&["--script"])).is_err());
        assert!(parse(&args(&["--force"])).unwrap_err().contains("--force"));
    }

    #[test]
    fn only_sambl_variables_are_stripped() {
        let stripped = sambl_vars([
            "SAMBL_AGENT_ID",
            "sambl_scratch_dir",
            "Sambl_Session_Id",
            "PATH",
            "SAMBLX",
            "MY_SAMBL_THING",
            "USERPROFILE",
        ]);
        assert_eq!(
            stripped,
            ["SAMBL_AGENT_ID", "sambl_scratch_dir", "Sambl_Session_Id"]
        );
    }

    #[test]
    fn every_run_gets_a_log_of_its_own() {
        let logs = Path::new("C:/data/logs");
        let a = log_path(logs, 1_700_000_000, 10);
        let b = log_path(logs, 1_700_000_000, 11);
        let c = log_path(logs, 1_700_000_001, 10);
        assert_ne!(a, b);
        assert_ne!(a, c);
        assert!(a.starts_with(logs));
        assert!(a.to_string_lossy().ends_with(".log"));
    }

    #[test]
    fn the_script_is_found_next_to_the_build_or_above_the_folder() {
        let root = std::env::temp_dir().join(format!("sambl-restart-find-{}", std::process::id()));
        let repo = root.join("repo");
        std::fs::create_dir_all(repo.join("scripts")).unwrap();
        std::fs::create_dir_all(repo.join("target").join("release")).unwrap();
        std::fs::create_dir_all(repo.join("packages").join("ui")).unwrap();
        let script = repo.join("scripts").join("restart-sambl.cmd");
        std::fs::write(&script, "@echo off\r\n").unwrap();
        let exe = repo.join("target").join("release").join("sambl.exe");
        assert_eq!(find_script(Some(&exe), None), Some(script.clone()));
        let elsewhere = root
            .join("elsewhere")
            .join("bin")
            .join("x")
            .join("sambl.exe");
        assert_eq!(
            find_script(Some(&elsewhere), Some(&repo.join("packages").join("ui"))),
            Some(script)
        );
        assert_eq!(find_script(Some(&elsewhere), Some(&root)), None);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_launcher_quotes_paths_and_picks_the_way_out_of_the_pane() {
        let script = Path::new("C:\\Users\\o'brien\\repo\\scripts\\restart-sambl.cmd");
        let log = Path::new(
            "C:\\Users\\o'brien\\AppData\\Roaming\\sambl\\logs\\restart-sambl-run-1-2.log",
        );
        let line = cmd_line(script, log);
        assert_eq!(
            line,
            "/c \"\"C:\\Users\\o'brien\\repo\\scripts\\restart-sambl.cmd\" > \"C:\\Users\\o'brien\\AppData\\Roaming\\sambl\\logs\\restart-sambl-run-1-2.log\" 2>&1 < nul\""
        );
        let home = Path::new("C:\\Users\\o'brien");
        let elevated = launcher(&line, home, true);
        assert!(elevated.starts_with("Start-Process"), "{elevated}");
        assert!(elevated.contains("-Verb RunAs"), "{elevated}");
        // A single quote in a path is doubled inside PowerShell's literal.
        assert!(elevated.contains("'C:\\Users\\o''brien'"), "{elevated}");
        let plain = launcher(&line, home, false);
        assert!(
            plain.contains("Win32_Process -MethodName Create"),
            "{plain}"
        );
        assert!(plain.contains("'cmd.exe /c"), "{plain}");
        assert!(!plain.contains("RunAs"), "{plain}");
    }
}
