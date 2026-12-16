//! Phone access over Tailscale (docs/remote-access.md): find the Tailscale
//! CLI, read whether it is ready (`tailscale status --json`), and put
//! `tailscale serve` in front of the remote listener. Everything here runs
//! the CLI, so the HTTP transport calls it outside the daemon lock; tests
//! pass a fake runner and never touch a real Tailscale.
use crate::remote::url_host;
use sambl_wire::{
    RemoteCheckResult, RemoteSettings, TailscaleIssue, TailscaleReport, TailscaleRun,
    TailscaleStatus,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Overrides where the Tailscale CLI is (e2e checks point it at a fake).
pub(crate) const CLI_ENV: &str = "SAMBL_TAILSCALE_CLI";
/// The admin page with the MagicDNS and HTTPS Certificates switches.
pub(crate) const ADMIN_DNS_URL: &str = "https://login.tailscale.com/admin/dns";
pub(crate) const DOWNLOAD_URL: &str = "https://tailscale.com/download";
/// `status --json` and `serve status --json`.
const READ_TIMEOUT: Duration = Duration::from_secs(10);
/// `serve --bg`: when Serve is off for the tailnet it prints an enable
/// link and waits for it, so it is cut off and its output shown.
const SERVE_TIMEOUT: Duration = Duration::from_secs(20);

/// The Tailscale CLI: `SAMBL_TAILSCALE_CLI`, PATH, the Windows install
/// folder, then the macOS app.
pub(crate) fn find_cli() -> Option<PathBuf> {
    find_cli_in(
        std::env::var_os(CLI_ENV),
        std::env::var_os("PATH"),
        std::env::var_os("ProgramFiles"),
        Path::is_file,
    )
}

fn find_cli_in(
    over: Option<std::ffi::OsString>,
    path: Option<std::ffi::OsString>,
    program_files: Option<std::ffi::OsString>,
    exists: impl Fn(&Path) -> bool,
) -> Option<PathBuf> {
    if let Some(over) = over.filter(|o| !o.is_empty()) {
        return Some(PathBuf::from(over));
    }
    let exe = if cfg!(windows) {
        "tailscale.exe"
    } else {
        "tailscale"
    };
    let mut candidates: Vec<PathBuf> = path
        .map(|p| std::env::split_paths(&p).map(|dir| dir.join(exe)).collect())
        .unwrap_or_default();
    if let Some(dir) = program_files {
        candidates.push(PathBuf::from(dir).join("Tailscale").join("tailscale.exe"));
    }
    candidates.push(PathBuf::from(
        "/Applications/Tailscale.app/Contents/MacOS/Tailscale",
    ));
    candidates.into_iter().find(|c| exists(c))
}

/// Runs one Tailscale CLI command: args and a time limit in, the run out.
pub(crate) type Runner<'a> = dyn FnMut(&[&str], Duration) -> TailscaleRun + 'a;

/// Run the CLI at `cli` without a console window, cut off at `timeout`.
pub(crate) fn run_cli(cli: &Path, args: &[&str], timeout: Duration) -> TailscaleRun {
    use std::io::Read;
    let command = format!("tailscale {}", args.join(" "));
    let failed = |output: String| TailscaleRun {
        command: command.clone(),
        code: None,
        output,
    };
    let mut child = match crate::worktrees::quiet_command(cli)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
    {
        Ok(child) => child,
        Err(e) => return failed(format!("could not start {}: {e}", cli.display())),
    };
    let pipe = |mut reader: Box<dyn Read + Send>| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = reader.read_to_end(&mut bytes);
            String::from_utf8_lossy(&bytes).into_owned()
        })
    };
    let stdout = child.stdout.take().map(|o| pipe(Box::new(o)));
    let stderr = child.stderr.take().map(|e| pipe(Box::new(e)));
    // Cut off as a tree, like every other process the daemon stops.
    let tree = sambl_natives::job::ReapJob::new().ok();
    if let Some(tree) = &tree {
        let _ = tree.adopt(child.id());
    }
    // Awake time: a PC asleep meanwhile does not cut it off on waking.
    let deadline = crate::awake::AwakeClock::system().deadline(timeout);
    let code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code(),
            Ok(None) if !deadline.passed() => {
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => {
                if let Some(tree) = &tree {
                    let _ = tree.terminate();
                }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let mut output = String::new();
    for reader in [stdout, stderr].into_iter().flatten() {
        let text = reader.join().unwrap_or_default();
        if !text.trim().is_empty() {
            output.push_str(text.trim_end());
            output.push('\n');
        }
    }
    if code.is_none() && deadline.passed() {
        output.push_str(&format!(
            "(stopped after {} s without finishing)\n",
            timeout.as_secs()
        ));
    }
    TailscaleRun {
        command,
        code,
        output,
    }
}

fn issue(code: &str, problem: &str, fix: &str) -> TailscaleIssue {
    TailscaleIssue {
        code: code.into(),
        problem: problem.into(),
        fix: fix.into(),
        link: None,
        command: None,
    }
}

pub(crate) fn not_installed() -> TailscaleIssue {
    // A package-manager command where there is one; on Linux only the download
    // page, which lists the distribution packages (no download-and-run line).
    let command = if cfg!(windows) {
        Some("winget install Tailscale.Tailscale")
    } else if cfg!(target_os = "macos") {
        Some("brew install --cask tailscale")
    } else {
        None
    };
    TailscaleIssue {
        link: Some(DOWNLOAD_URL.into()),
        command: command.map(Into::into),
        ..issue(
            "not-installed",
            "Tailscale is not installed on this computer.",
            "Install Tailscale, sign in, and install the Tailscale app on your phone with the same account.",
        )
    }
}

fn not_running(output: &str) -> TailscaleIssue {
    let detail = output.trim();
    TailscaleIssue {
        command: Some("tailscale up".into()),
        ..issue(
            "not-running",
            &if detail.is_empty() {
                "Tailscale is not running or not connected.".to_owned()
            } else {
                format!("Tailscale is not running or not connected: {detail}")
            },
            "Open the Tailscale app and connect, or run the command.",
        )
    }
}

/// Read `tailscale status --json` (ipnstate.Status).
pub(crate) fn parse_status(json: &str) -> Result<TailscaleStatus, String> {
    let v: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("unreadable tailscale status: {e}"))?;
    fn text(v: &serde_json::Value) -> Option<&str> {
        v.as_str().map(str::trim).filter(|s| !s.is_empty())
    }
    let backend_state = text(&v["BackendState"]).map(str::to_owned);
    let state = backend_state.as_deref().unwrap_or("");
    let logged_in = !matches!(state, "NeedsLogin" | "NeedsMachineAuth" | "NoState" | "");
    let running = state == "Running";
    let dns_name =
        text(&v["Self"]["DNSName"]).map(|n| n.trim_end_matches('.').to_ascii_lowercase());
    let tailnet = text(&v["CurrentTailnet"]["MagicDNSSuffix"])
        .or_else(|| text(&v["MagicDNSSuffix"]))
        .map(str::to_owned);
    let magic_dns = match v["CurrentTailnet"]["MagicDNSEnabled"].as_bool() {
        Some(on) => on && dns_name.is_some(),
        None => dns_name.is_some() && tailnet.is_some(),
    };
    let https_certs = dns_name.as_deref().is_some_and(|name| {
        v["CertDomains"].as_array().is_some_and(|domains| {
            domains
                .iter()
                .filter_map(text)
                .any(|d| d.trim_end_matches('.').eq_ignore_ascii_case(name))
        })
    });
    let mut issues = Vec::new();
    if !logged_in {
        let mut needs = TailscaleIssue {
            command: Some("tailscale login".into()),
            ..issue(
                "not-logged-in",
                "Tailscale is not signed in on this computer.",
                "Sign in from the Tailscale app, or run the command, with the account your phone uses.",
            )
        };
        needs.link = text(&v["AuthURL"]).map(str::to_owned);
        issues.push(needs);
    } else if !running {
        issues.push(not_running(&format!("state {state}")));
    } else {
        if !magic_dns {
            issues.push(TailscaleIssue {
                link: Some(ADMIN_DNS_URL.into()),
                ..issue(
                    "magic-dns-off",
                    "MagicDNS is off for your tailnet, so this computer has no name a phone can open.",
                    "Turn on MagicDNS in the Tailscale admin console (DNS page).",
                )
            });
        }
        if !https_certs {
            issues.push(TailscaleIssue {
                link: Some(ADMIN_DNS_URL.into()),
                ..issue(
                    "https-certs-off",
                    "HTTPS certificates are off for your tailnet.",
                    "Turn on HTTPS Certificates in the Tailscale admin console (DNS page).",
                )
            });
        }
    }
    Ok(TailscaleStatus {
        cli: None,
        backend_state,
        logged_in,
        running,
        dns_name,
        tailnet,
        magic_dns,
        https_certs,
        serve: None,
        serve_matches: false,
        issues,
    })
}

/// What `tailscale serve` does on port 443 next to the proxy Sambl needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ServeFit {
    /// Nothing on 443: set it up.
    Free,
    /// 443 already proxies `/` to the remote listener: reuse it.
    Ours,
    /// Something else is there: replace it only when asked.
    Other(String),
}

/// `http://ip:port` the serve proxy points at; a wildcard listen address
/// is reached on loopback.
pub(crate) fn serve_target(listen: &str) -> String {
    let listen = listen.trim();
    let listen = match listen.parse::<std::net::SocketAddr>() {
        Ok(addr) if addr.ip().is_unspecified() => format!("127.0.0.1:{}", addr.port()),
        _ => listen.to_owned(),
    };
    format!("http://{listen}")
}

fn same_target(proxy: &str, target: &str) -> bool {
    let norm = |s: &str| {
        let s = s.trim().trim_end_matches('/').to_ascii_lowercase();
        let s = s.strip_prefix("http://").unwrap_or(&s).to_owned();
        s.replacen("localhost:", "127.0.0.1:", 1)
    };
    norm(proxy) == norm(target)
}

/// Decide from `tailscale serve status --json` (ipn.ServeConfig, including
/// foreground sessions) whether port 443 is free, already ours, or taken.
pub(crate) fn serve_fit(config: &serde_json::Value, target: &str) -> ServeFit {
    let mut configs = vec![config];
    if let Some(sessions) = config["Foreground"].as_object() {
        configs.extend(sessions.values());
    }
    let mut ours = false;
    let mut other = Vec::new();
    for config in configs {
        if let Some(forward) = config["TCP"]["443"]["TCPForward"].as_str() {
            other.push(format!("TCP forward to {forward}"));
        }
        let Some(web) = config["Web"].as_object() else {
            continue;
        };
        for (host_port, site) in web {
            if !host_port.ends_with(":443") {
                continue;
            }
            let Some(handlers) = site["Handlers"].as_object() else {
                continue;
            };
            for (path, handler) in handlers {
                let what = ["Proxy", "Path", "Text"]
                    .iter()
                    .find_map(|key| handler[*key].as_str().map(|v| (*key, v)));
                match what {
                    Some(("Proxy", proxy)) if path == "/" && same_target(proxy, target) => {
                        ours = true
                    }
                    Some(("Proxy", proxy)) => other.push(format!("{path} -> {proxy}")),
                    Some((key, value)) => {
                        other.push(format!("{path} -> {} {value}", key.to_ascii_lowercase()))
                    }
                    None => other.push(format!("{path} -> (handler)")),
                }
            }
        }
    }
    match (ours, other.is_empty()) {
        (_, false) => ServeFit::Other(format!("https:443 serves {}", other.join(", "))),
        (true, true) => ServeFit::Ours,
        (false, true) => ServeFit::Free,
    }
}

/// Why a phone can't open `url`: none, no host, or a host only this
/// computer (or its own link) reaches. `None` when it may be reachable.
pub(crate) fn phone_unreachable(url: &str) -> Option<String> {
    let url = url.trim();
    if url.is_empty() {
        return Some("There is no public address for your phone to open.".into());
    }
    let Some(host) = url_host(url) else {
        return Some(format!("'{url}' is not an address a phone can open."));
    };
    let ip = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<std::net::IpAddr>()
        .ok();
    let local = host == "localhost"
        || host.ends_with(".localhost")
        || ip.is_some_and(|ip| match ip {
            std::net::IpAddr::V4(v4) => {
                v4.is_loopback() || v4.is_unspecified() || v4.is_link_local() || v4.is_broadcast()
            }
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback()
                    || v6.is_unspecified()
                    || (v6.segments()[0] & 0xffc0) == 0xfe80
                    || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
        });
    local.then(|| format!("{url} only works on this computer."))
}

/// What the Settings status line and `sambl remote tailscale` say.
pub(crate) fn summarize(
    settings: &RemoteSettings,
    listening: Option<&str>,
    ts: &TailscaleStatus,
) -> (bool, String) {
    let public = settings.public_url.trim().trim_end_matches('/');
    if !settings.enabled {
        return (false, "Remote access is off.".into());
    }
    if let Some(why) = phone_unreachable(public) {
        return (
            false,
            format!("Your phone can't reach this computer: {why} Set up Tailscale."),
        );
    }
    if listening.is_none() {
        return (false, "The remote listener is not running.".into());
    }
    let host = url_host(public).unwrap_or_default();
    if !host.ends_with(".ts.net") {
        return (
            true,
            format!("Pairing links point at {public}; your phone must be able to reach it."),
        );
    }
    if let Some(first) = ts.issues.first() {
        return (false, first.problem.clone());
    }
    if ts.dns_name.as_deref() != Some(host.as_str()) {
        return (
            false,
            format!(
                "{public} is not this computer's Tailscale name ({}). Set up Tailscale again.",
                ts.dns_name.as_deref().unwrap_or("unknown")
            ),
        );
    }
    if !ts.serve_matches {
        return (
            false,
            format!(
                "tailscale serve does not forward to {} ({}). Set up Tailscale again.",
                settings.listen,
                ts.serve.as_deref().unwrap_or("port 443 serves nothing")
            ),
        );
    }
    (
        true,
        format!("Reachable from your phone on any network via {public}"),
    )
}

/// Read Tailscale's state with `run`: status, then the serve config.
pub(crate) fn detect(cli: Option<&Path>, listen: &str, run: &mut Runner) -> TailscaleStatus {
    let Some(cli) = cli else {
        return TailscaleStatus {
            issues: vec![not_installed()],
            ..Default::default()
        };
    };
    let status_run = run(&["status", "--json"], READ_TIMEOUT);
    // A logged-out or stopped Tailscale still prints its status JSON, but
    // exits non-zero; no JSON means the service is not reachable.
    let mut status = match parse_status(&status_run.output) {
        Ok(status) => status,
        Err(_) => TailscaleStatus {
            issues: vec![not_running(&status_run.output)],
            ..Default::default()
        },
    };
    status.cli = Some(cli.display().to_string());
    if status.running {
        let serve_run = run(&["serve", "status", "--json"], READ_TIMEOUT);
        let config =
            serde_json::from_str(serve_run.output.trim()).unwrap_or_else(|_| serde_json::json!({}));
        match serve_fit(&config, &serve_target(listen)) {
            ServeFit::Free => {}
            ServeFit::Ours => {
                status.serve = Some(format!("https:443 -> {}", serve_target(listen)));
                status.serve_matches = true;
            }
            ServeFit::Other(what) => status.serve = Some(what),
        }
    }
    status
}

/// Turn a failed `serve` into the issue it shows.
fn serve_issue(run: &TailscaleRun) -> TailscaleIssue {
    let lower = run.output.to_ascii_lowercase();
    let link = run
        .output
        .split_whitespace()
        .find(|w| w.starts_with("https://"))
        .map(|w| w.trim_end_matches(['.', ',', ')']).to_owned());
    if lower.contains("not enabled") || lower.contains("/f/serve") {
        TailscaleIssue {
            link,
            ..issue(
                "serve-not-enabled",
                "Tailscale Serve is not enabled for your tailnet.",
                "Open the link to enable it, then set up again.",
            )
        }
    } else if lower.contains("access denied")
        || lower.contains("permission denied")
        || lower.contains("operator")
        || lower.contains("sudo")
    {
        TailscaleIssue {
            command: (!cfg!(windows)).then(|| "sudo tailscale set --operator=$USER".into()),
            ..issue(
                "serve-not-permitted",
                "Tailscale did not let this user change its serve config.",
                if cfg!(windows) {
                    "Set up from the Windows account that is signed in to Tailscale."
                } else {
                    "Make your user a Tailscale operator with the command, then set up again."
                },
            )
        }
    } else {
        TailscaleIssue {
            link,
            ..issue(
                "serve-failed",
                &format!("`{}` failed.", run.command),
                "See its output below.",
            )
        }
    }
}

/// `RemoteSetupTailscale`: put the serve proxy in front of the listener
/// (reusing a matching one; replacing another only with `replace`). On
/// success returns the public URL to save.
pub(crate) fn setup(cli: Option<&Path>, listen: &str, replace: bool, run: &mut Runner) -> Setup {
    let mut ran = Vec::new();
    let mut logged = |args: &[&str], timeout: Duration, ran: &mut Vec<TailscaleRun>| {
        let done = run(args, timeout);
        ran.push(done.clone());
        done
    };
    let mut status = detect(cli, listen, &mut |args, timeout| {
        logged(args, timeout, &mut ran)
    });
    if !status.issues.is_empty() {
        return (status, Err(SetupStop::NotReady), ran);
    }
    let Some(name) = status.dns_name.clone() else {
        return (status, Err(SetupStop::NotReady), ran);
    };
    let url = format!("https://{name}");
    if status.serve_matches {
        return (status, Ok(url), ran);
    }
    if let Some(other) = status.serve.clone() {
        if !replace {
            return (status, Err(SetupStop::Conflict(other)), ran);
        }
        logged(&["serve", "--https=443", "off"], READ_TIMEOUT, &mut ran);
    }
    let target = serve_target(listen);
    let serve = logged(
        &["serve", "--bg", "--https=443", &target],
        SERVE_TIMEOUT,
        &mut ran,
    );
    if serve.code != Some(0) {
        status.issues.push(serve_issue(&serve));
        return (status, Err(SetupStop::Failed), ran);
    }
    status.serve = Some(format!("https:443 -> {target}"));
    status.serve_matches = true;
    (status, Ok(url), ran)
}

/// What setup found, the public URL it serves (or why it stopped), and the
/// commands it ran.
pub(crate) type Setup = (
    TailscaleStatus,
    Result<String, SetupStop>,
    Vec<TailscaleRun>,
);

/// `detect` with the real CLI.
pub(crate) fn status_now(listen: &str) -> TailscaleStatus {
    let cli = find_cli();
    let path = cli.clone().unwrap_or_default();
    detect(cli.as_deref(), listen, &mut |args, timeout| {
        run_cli(&path, args, timeout)
    })
}

/// `setup` with the real CLI.
pub(crate) fn setup_now(listen: &str, replace: bool) -> Setup {
    let cli = find_cli();
    let path = cli.clone().unwrap_or_default();
    setup(cli.as_deref(), listen, replace, &mut |args, timeout| {
        run_cli(&path, args, timeout)
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum SetupStop {
    /// `status.issues` says what is missing.
    NotReady,
    /// Port 443 serves something else.
    Conflict(String),
    /// `serve` failed; its issue is in `status.issues`.
    Failed,
}

/// The report for `RemoteTailscale` and `RemoteSetupTailscale`.
pub(crate) fn report(
    settings: &RemoteSettings,
    listening: Option<&str>,
    tailscale: TailscaleStatus,
) -> TailscaleReport {
    let (reachable, summary) = summarize(settings, listening, &tailscale);
    TailscaleReport {
        url: tailscale.dns_name.as_ref().map(|n| format!("https://{n}")),
        tailscale,
        reachable,
        summary,
        set_up: false,
        conflict: None,
        ran: Vec::new(),
        error: None,
    }
}

/// `RemoteCheck`: fetch `<public url>/remote/whoami` without a token.
pub(crate) fn check(public_url: &str) -> RemoteCheckResult {
    let base = public_url.trim().trim_end_matches('/');
    let url = format!("{base}/remote/whoami");
    if let Some(why) = phone_unreachable(base) {
        return RemoteCheckResult {
            url,
            ok: false,
            status: None,
            message: why,
        };
    }
    let agent = ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .build(),
    );
    match agent.get(&url).call() {
        Ok(response) => {
            let status = response.status().as_u16();
            let (ok, message) = check_message(status, base);
            RemoteCheckResult {
                url,
                ok,
                status: Some(status),
                message,
            }
        }
        Err(e) => RemoteCheckResult {
            url,
            ok: false,
            status: None,
            message: format!(
                "Could not reach {base}: {e}. Is Tailscale connected and tailscale serve running?"
            ),
        },
    }
}

fn check_message(status: u16, base: &str) -> (bool, String) {
    match status {
        401 => (
            true,
            format!("{base} reaches Sambl (it asked for a device token, as it should)."),
        ),
        403 => (
            false,
            format!("Sambl refused the host of {base} (403): the public address must be exactly the one Tailscale serves."),
        ),
        502..=504 => (
            false,
            format!("The proxy at {base} answered {status}: Sambl's remote listener is not answering. Is remote access on?"),
        ),
        200 => (
            false,
            format!("{base} answered without asking for a token: it is not Sambl's remote listener."),
        ),
        other => (false, format!("{base} answered {other}, not Sambl's 401.")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const READY: &str = r#"{
        "Version": "1.88.1",
        "BackendState": "Running",
        "AuthURL": "",
        "Self": {"HostName": "desk", "DNSName": "desk.tail1234.ts.net.", "Online": true},
        "MagicDNSSuffix": "tail1234.ts.net",
        "CurrentTailnet": {"Name": "me@example.com", "MagicDNSSuffix": "tail1234.ts.net", "MagicDNSEnabled": true},
        "CertDomains": ["desk.tail1234.ts.net"]
    }"#;

    #[test]
    fn tailscale_status_ready() {
        let status = parse_status(READY).unwrap();
        assert!(status.logged_in && status.running);
        assert_eq!(status.dns_name.as_deref(), Some("desk.tail1234.ts.net"));
        assert_eq!(status.tailnet.as_deref(), Some("tail1234.ts.net"));
        assert!(status.magic_dns && status.https_certs);
        assert!(status.issues.is_empty(), "{:?}", status.issues);
    }

    #[test]
    fn tailscale_status_logged_out() {
        let json = r#"{"BackendState": "NeedsLogin", "AuthURL": "https://login.tailscale.com/a/abc",
            "Self": {"DNSName": ""}, "CurrentTailnet": null, "CertDomains": null}"#;
        let status = parse_status(json).unwrap();
        assert!(!status.logged_in);
        assert_eq!(status.dns_name, None);
        let codes: Vec<_> = status.issues.iter().map(|i| i.code.as_str()).collect();
        assert_eq!(codes, ["not-logged-in"]);
        assert_eq!(
            status.issues[0].link.as_deref(),
            Some("https://login.tailscale.com/a/abc")
        );

        let stopped = parse_status(
            r#"{"BackendState": "Stopped", "Self": {"DNSName": "desk.tail1234.ts.net."}}"#,
        )
        .unwrap();
        assert_eq!(stopped.issues[0].code, "not-running");
    }

    #[test]
    fn tailscale_status_without_certs_or_magic_dns() {
        let no_certs = READY.replace(r#"["desk.tail1234.ts.net"]"#, "null");
        let status = parse_status(&no_certs).unwrap();
        assert!(status.magic_dns && !status.https_certs);
        let codes: Vec<_> = status.issues.iter().map(|i| i.code.as_str()).collect();
        assert_eq!(codes, ["https-certs-off"]);
        assert_eq!(status.issues[0].link.as_deref(), Some(ADMIN_DNS_URL));

        let no_dns = READY
            .replace(r#""MagicDNSEnabled": true"#, r#""MagicDNSEnabled": false"#)
            .replace(r#"["desk.tail1234.ts.net"]"#, "[]");
        let codes: Vec<_> = parse_status(&no_dns)
            .unwrap()
            .issues
            .into_iter()
            .map(|i| i.code)
            .collect();
        assert_eq!(codes, ["magic-dns-off", "https-certs-off"]);
    }

    #[test]
    fn tailscale_cli_is_found_on_path_then_in_the_install_folder() {
        let sep = if cfg!(windows) { ";" } else { ":" };
        let exe = if cfg!(windows) {
            "tailscale.exe"
        } else {
            "tailscale"
        };
        let path = Some(format!("/a{sep}/b").into());
        let on_b = Path::new("/b").join(exe);
        assert_eq!(
            find_cli_in(None, path.clone(), None, |p| p == on_b),
            Some(on_b)
        );
        let installed = Path::new("C:/PF").join("Tailscale").join("tailscale.exe");
        assert_eq!(
            find_cli_in(None, path.clone(), Some("C:/PF".into()), |p| p == installed),
            Some(installed)
        );
        assert_eq!(find_cli_in(None, path, None, |_| false), None);
        assert_eq!(
            find_cli_in(Some("/fake/ts".into()), None, None, |_| false),
            Some(PathBuf::from("/fake/ts"))
        );
    }

    #[test]
    fn unreachable_urls_are_local_or_missing() {
        for url in [
            "",
            "   ",
            "not a url",
            "http://localhost:4500",
            "http://app.localhost",
            "http://127.0.0.1:4500",
            "http://127.1.2.3",
            "http://[::1]:4500/",
            "http://0.0.0.0:4500",
            "http://[::]:4500",
            "http://169.254.10.1:4500",
            "http://[fe80::1]:4500",
            "HTTP://LOCALHOST",
        ] {
            assert!(
                phone_unreachable(url).is_some(),
                "{url:?} counted reachable"
            );
        }
        for url in [
            "https://desk.tail1234.ts.net",
            "http://100.101.102.103:4500",
            "http://192.168.1.20:4500",
            "https://[fd7a:115c:a1e0::1]",
        ] {
            assert_eq!(phone_unreachable(url), None, "{url}");
        }
    }

    #[test]
    fn serve_config_conflict_decision() {
        let target = serve_target("127.0.0.1:4500");
        assert_eq!(serve_fit(&serde_json::json!({}), &target), ServeFit::Free);
        let ours = serde_json::json!({
            "TCP": {"443": {"HTTPS": true}},
            "Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:4500"}}}}
        });
        assert_eq!(serve_fit(&ours, &target), ServeFit::Ours);
        assert_eq!(
            serve_fit(&ours, &serve_target("0.0.0.0:4500")),
            ServeFit::Ours
        );
        let localhost = serde_json::json!({
            "Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": "http://localhost:4500/"}}}}
        });
        assert_eq!(serve_fit(&localhost, &target), ServeFit::Ours);
        // Another port serving something is no conflict.
        let other_port = serde_json::json!({
            "TCP": {"8443": {"HTTPS": true}},
            "Web": {"desk.tail1234.ts.net:8443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}}
        });
        assert_eq!(serve_fit(&other_port, &target), ServeFit::Free);

        let different = serde_json::json!({
            "Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": {"Proxy": "http://127.0.0.1:3000"}}}}
        });
        assert_eq!(
            serve_fit(&different, &target),
            ServeFit::Other("https:443 serves / -> http://127.0.0.1:3000".into())
        );
        // Ours plus another path is still someone else's config.
        let shared = serde_json::json!({
            "Web": {"desk.tail1234.ts.net:443": {"Handlers": {
                "/": {"Proxy": "http://127.0.0.1:4500"},
                "/files": {"Path": "C:/share"}
            }}}
        });
        assert!(matches!(serve_fit(&shared, &target), ServeFit::Other(_)));
        let tcp = serde_json::json!({"TCP": {"443": {"TCPForward": "127.0.0.1:22"}}});
        assert!(matches!(serve_fit(&tcp, &target), ServeFit::Other(_)));
        let foreground = serde_json::json!({"Foreground": {"abc": {
            "Web": {"desk.tail1234.ts.net:443": {"Handlers": {"/": {"Text": "hi"}}}}
        }}});
        assert!(matches!(
            serve_fit(&foreground, &target),
            ServeFit::Other(_)
        ));
    }

    /// A fake CLI: answers by the first args, records every call.
    fn fake<'a>(
        serve_status: &'a str,
        serve_code: i32,
        calls: &'a std::cell::RefCell<Vec<String>>,
    ) -> impl FnMut(&[&str], Duration) -> TailscaleRun + 'a {
        move |args, _| {
            let command = format!("tailscale {}", args.join(" "));
            calls.borrow_mut().push(command.clone());
            let (code, output) = match args {
                ["status", ..] => (0, READY.to_owned()),
                ["serve", "status", ..] => (0, serve_status.to_owned()),
                ["serve", "--bg", ..] => (serve_code, "Serve is not enabled on your tailnet.\nTo enable, visit:\n\n  https://login.tailscale.com/f/serve?node=n1\n".to_owned()),
                _ => (0, String::new()),
            };
            TailscaleRun {
                command,
                code: Some(code),
                output,
            }
        }
    }

    #[test]
    fn setup_serves_reuses_and_never_overwrites_without_asking() {
        let cli = Path::new("tailscale");
        let calls = std::cell::RefCell::new(Vec::new());
        let (_, result, _) = setup(
            Some(cli),
            "127.0.0.1:4500",
            false,
            &mut fake("{}", 0, &calls),
        );
        assert_eq!(result, Ok("https://desk.tail1234.ts.net".into()));
        assert_eq!(
            calls.take().last().map(String::as_str),
            Some("tailscale serve --bg --https=443 http://127.0.0.1:4500")
        );

        let ours = r#"{"Web":{"desk.tail1234.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:4500"}}}}}"#;
        let (status, result, _) = setup(
            Some(cli),
            "127.0.0.1:4500",
            false,
            &mut fake(ours, 0, &calls),
        );
        assert!(result.is_ok() && status.serve_matches);
        assert!(!calls.take().iter().any(|c| c.contains("--bg")), "reused");

        let theirs = r#"{"Web":{"desk.tail1234.ts.net:443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:3000"}}}}}"#;
        let (_, result, _) = setup(
            Some(cli),
            "127.0.0.1:4500",
            false,
            &mut fake(theirs, 0, &calls),
        );
        assert!(matches!(result, Err(SetupStop::Conflict(_))));
        assert!(!calls
            .take()
            .iter()
            .any(|c| c.contains("--bg") || c.contains("off")));

        let (_, result, _) = setup(
            Some(cli),
            "127.0.0.1:4500",
            true,
            &mut fake(theirs, 0, &calls),
        );
        assert!(result.is_ok());
        let calls_made = calls.take();
        assert!(calls_made.contains(&"tailscale serve --https=443 off".to_owned()));

        let (status, result, ran) = setup(
            Some(cli),
            "127.0.0.1:4500",
            false,
            &mut fake("{}", 1, &calls),
        );
        assert_eq!(result, Err(SetupStop::Failed));
        let failed = status.issues.last().unwrap();
        assert_eq!(failed.code, "serve-not-enabled");
        assert_eq!(
            failed.link.as_deref(),
            Some("https://login.tailscale.com/f/serve?node=n1")
        );
        assert!(ran.last().unwrap().output.contains("not enabled"));

        let (status, result, ran) =
            setup(None, "127.0.0.1:4500", false, &mut fake("{}", 0, &calls));
        assert_eq!(result, Err(SetupStop::NotReady));
        assert_eq!(status.issues[0].code, "not-installed");
        assert!(ran.is_empty());
    }

    #[test]
    fn summary_says_reachable_only_through_a_matching_serve() {
        let settings = RemoteSettings {
            enabled: true,
            listen: "127.0.0.1:4500".into(),
            public_url: "https://desk.tail1234.ts.net".into(),
        };
        let mut ts = parse_status(READY).unwrap();
        ts.serve_matches = true;
        let (ok, line) = summarize(&settings, Some("127.0.0.1:4500"), &ts);
        assert!(ok);
        assert_eq!(
            line,
            "Reachable from your phone on any network via https://desk.tail1234.ts.net"
        );
        ts.serve_matches = false;
        assert!(!summarize(&settings, Some("127.0.0.1:4500"), &ts).0);
        let local = RemoteSettings {
            public_url: String::new(),
            ..settings.clone()
        };
        let (ok, line) = summarize(&local, Some("127.0.0.1:4500"), &ts);
        assert!(!ok && line.contains("Set up Tailscale"), "{line}");
        assert!(check_message(401, "https://x.ts.net").0);
        assert!(!check_message(502, "https://x.ts.net").0);
    }
}
