//! `sambl check-host`: the machine's check host, a Linux box that runs the
//! check commands of every workspace over SSH
//! (docs/adr/007-remote-check-host.md); with `--root` or `--workspace`, and
//! as `sambl workspace check-host`, a workspace's override of it: off,
//! commands that stay on this PC, setup commands for the box.

use super::{
    check, fail, has_flag, parse_common, rpc_result, settings, take_flag, workspace_target, Common,
};

/// The first argument when it is not a flag: the verb.
fn verb_of(args: &[String]) -> &str {
    args.first()
        .filter(|arg| !arg.starts_with("--"))
        .map(String::as_str)
        .unwrap_or("show")
}

/// `sambl check-host [set|key|test|pin|power|clear] [--root <dir> |
/// --workspace <id>]`.
pub(crate) fn cmd_check_host(args: &[String]) -> ! {
    let (common, rest) = parse_common(args);
    let for_workspace = take_flag(&rest, "--workspace", false).is_some()
        || take_flag(&rest, "--root", false).is_some();
    match verb_of(&rest) {
        // The host's own verbs: one host, whichever workspace is named.
        "key" | "test" | "pin" | "power" => cmd_machine(&common, &rest),
        _ if for_workspace => cmd_workspace(&common, &rest),
        _ => cmd_machine(&common, &rest),
    }
}

/// `sambl workspace check-host ...` (`rest` starts with `check-host`): the
/// workspace's override; the host's own verbs act on the machine's host.
pub(crate) fn cmd_workspace_check_host(common: &Common, rest: &[String]) -> ! {
    let args = rest.get(1..).unwrap_or_default();
    match verb_of(args) {
        "key" | "test" | "pin" | "power" => cmd_machine(common, args),
        _ => cmd_workspace(common, args),
    }
}

/// The machine's check host in a snapshot.
fn machine_host(snapshot: &serde_json::Value) -> Option<sambl_wire::CheckHost> {
    serde_json::from_value(snapshot["settings"]["check_host"].clone()).ok()
}

/// A workspace's override in a snapshot; `None` = none.
fn workspace_own(
    snapshot: &serde_json::Value,
    workspace_id: &str,
) -> Option<sambl_wire::WorkspaceCheckHost> {
    let settings = snapshot["workspace_settings"]
        .as_array()?
        .iter()
        .find(|settings| settings["workspace_id"] == workspace_id)?;
    serde_json::from_value(settings["check_host"].clone()).ok()
}

/// The workspaces with an override, one line each.
fn override_lines(snapshot: &serde_json::Value) -> Vec<String> {
    let Some(all) = snapshot["workspace_settings"].as_array() else {
        return Vec::new();
    };
    all.iter()
        .filter_map(|settings| {
            let own: sambl_wire::WorkspaceCheckHost =
                serde_json::from_value(settings["check_host"].clone()).ok()?;
            let id = settings["workspace_id"].as_str().unwrap_or_default();
            Some(format!("{id}: {}", own_summary(Some(&own))))
        })
        .collect()
}

/// "on", "off" or "override (...)" for a workspace's override.
fn own_summary(own: Option<&sambl_wire::WorkspaceCheckHost>) -> String {
    match own {
        None => "on".into(),
        Some(own) if !own.enabled => "off (every check runs on this PC)".into(),
        Some(own) => format!(
            "override ({} local command{}, {} setup command{})",
            own.local_commands.len(),
            if own.local_commands.len() == 1 {
                ""
            } else {
                "s"
            },
            own.setup_commands.len(),
            if own.setup_commands.len() == 1 {
                ""
            } else {
                "s"
            },
        ),
    }
}

/// The machine's check host: show, set, key, test, pin, power, clear.
fn cmd_machine(common: &Common, rest: &[String]) -> ! {
    let verb = verb_of(rest);
    let snapshot = super::lean_snapshot(common, false);
    let existing = machine_host(&snapshot);
    let needs_host = || {
        if existing.is_none() {
            fail("no check host is set; set one first: sambl check-host set --destination <user@host> --base-dir <dir>");
        }
    };
    let key_request = |generate: bool| {
        serde_json::json!({
            "kind": "check-host-key",
            "generate": generate,
        })
    };
    let power_request = |action: &str| {
        serde_json::json!({
            "kind": "check-host-power",
            "action": action,
        })
    };
    match verb {
        "show" | "status" => {
            let key = existing
                .as_ref()
                .map(|_| check::try_rpc(common, key_request(false)));
            // Asked with or without power control: it carries the disk.
            let power = existing
                .as_ref()
                .map(|_| check::try_rpc(common, power_request("status")));
            if common.json {
                let key =
                    key.map(|key| key.unwrap_or_else(|error| serde_json::json!({"error": error})));
                let power = power
                    .map(|power| power.unwrap_or_else(|error| serde_json::json!({"error": error})));
                let workspaces: Vec<serde_json::Value> = snapshot["workspace_settings"]
                    .as_array()
                    .map(|all| {
                        all.iter()
                            .filter(|settings| !settings["check_host"].is_null())
                            .map(|settings| {
                                serde_json::json!({
                                    "workspace_id": settings["workspace_id"],
                                    "check_host": settings["check_host"],
                                })
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                println!(
                    "{}",
                    serde_json::json!({"check_host": existing, "key": key, "power": power, "workspaces": workspaces})
                );
                std::process::exit(0);
            }
            let Some(host) = &existing else {
                println!("no check host: every check runs on this PC");
                println!(
                    "Set one with: sambl check-host set --destination <user@host> --base-dir <dir>"
                );
                std::process::exit(0);
            };
            println!("check host (every workspace uses it unless it turns it off)");
            for line in describe_check_host(host) {
                println!("  {line}");
            }
            match key {
                Some(Ok(key)) => {
                    let key: sambl_wire::CheckHostKey = serde_json::from_value(key)
                        .unwrap_or_else(|error| fail(&format!("bad key reply: {error}")));
                    for line in key_lines(&key) {
                        println!("  {line}");
                    }
                }
                Some(Err(error)) => println!("  key: {error}"),
                None => {}
            }
            match power {
                Some(Ok(power)) => {
                    let power: sambl_wire::CheckHostPower = serde_json::from_value(power)
                        .unwrap_or_else(|error| fail(&format!("bad power reply: {error}")));
                    for line in power_lines(&power) {
                        println!("  {line}");
                    }
                    println!("  {}", disk_line(power.disk.as_ref()));
                }
                Some(Err(error)) => println!("  power: {error}"),
                None => {}
            }
            let overrides = override_lines(&snapshot);
            if overrides.is_empty() {
                println!("  workspaces: all use it (none has an override)");
            } else {
                println!("  workspaces with an override (the others use it as it is):");
                for line in overrides {
                    println!("    {line}");
                }
            }
            if host.host_key.is_none() {
                println!("Next:");
                for line in check_host_next_steps(host) {
                    println!("  {line}");
                }
            }
        }
        "set" => {
            let set = parse_check_host_set(rest.get(1..).unwrap_or_default())
                .unwrap_or_else(|e| fail(&e));
            if set.local_commands.is_some() || set.setup.is_some() {
                fail("--local, --clear-local and --setup belong to a workspace: add --workspace <id> or --root <dir>, or use sambl workspace check-host set");
            }
            let (host, dropped) =
                merge_check_host(existing.as_ref(), set).unwrap_or_else(|e| fail(&e));
            let result = rpc_result(
                common,
                serde_json::json!({
                    "kind": "set-check-host",
                    "host": host,
                }),
            );
            if common.json {
                println!("{result}");
                std::process::exit(0);
            }
            println!("check host set (for every workspace)");
            for line in describe_check_host(&host) {
                println!("  {line}");
            }
            if dropped {
                println!(
                    "The pinned host key was dropped: it belongs to the old host (the destination, port or base folder changed). Nothing runs there until you pin the new one."
                );
            }
            println!("Next:");
            for line in check_host_next_steps(&host) {
                println!("  {line}");
            }
        }
        "key" => {
            needs_host();
            let result = rpc_result(common, key_request(has_flag(rest, "--generate")));
            if common.json {
                println!("{result}");
                std::process::exit(0);
            }
            let key: sambl_wire::CheckHostKey = serde_json::from_value(result)
                .unwrap_or_else(|error| fail(&format!("bad key reply: {error}")));
            for line in key_lines(&key) {
                println!("{line}");
            }
        }
        "test" | "pin" => {
            needs_host();
            let mut params = serde_json::json!({"kind": "check-host-test"});
            let fingerprint = (verb == "pin").then(|| {
                let fingerprint = take_flag(rest, "--fingerprint", true).unwrap_or_default();
                if !fingerprint.starts_with("SHA256:") {
                    fail(&format!(
                        "bad --fingerprint '{fingerprint}'; use the SHA256:... fingerprint `check-host test` prints"
                    ));
                }
                fingerprint
            });
            if let Some(fingerprint) = &fingerprint {
                params["pin_fingerprint"] = fingerprint.as_str().into();
            }
            let result = rpc_result(common, params);
            let probe: sambl_wire::CheckHostProbe = serde_json::from_value(result.clone())
                .unwrap_or_else(|error| fail(&format!("bad probe reply: {error}")));
            if common.json {
                println!("{result}");
            } else {
                if let Some(fingerprint) = &fingerprint {
                    if probe.pinned {
                        println!(
                            "pinned {fingerprint} as the host key of {}",
                            probe.destination
                        );
                    } else {
                        println!(
                            "not pinned: the host did not offer {fingerprint}{}",
                            probe
                                .offered_fingerprint
                                .as_deref()
                                .map(|offered| format!(" (it offered {offered})"))
                                .unwrap_or_default()
                        );
                    }
                }
                for line in probe_lines(&probe) {
                    println!("{line}");
                }
            }
            if fingerprint.is_some() && !probe.pinned {
                std::process::exit(1);
            }
        }
        "clear" => {
            let result = rpc_result(
                common,
                serde_json::json!({
                    "kind": "set-check-host",
                    "host": null,
                }),
            );
            if common.json {
                println!("{result}");
            } else {
                println!("check host removed; every check of every workspace runs on this PC");
            }
        }
        "power" => {
            needs_host();
            let args = rest.get(1..).unwrap_or_default();
            let action = args
                .first()
                .filter(|arg| !arg.starts_with("--"))
                .map(String::as_str);
            let flags = match action {
                Some("on" | "off" | "status") => PowerFlags::default(),
                Some(other) => fail(&format!(
                    "unknown check-host power verb '{other}'; use on, off or status, or flags to change it"
                )),
                None => parse_power_flags(args).unwrap_or_else(|e| fail(&e)),
            };
            let host = existing.clone().expect("checked by needs_host");
            if flags.changes_settings() {
                let power = merge_power(host.power.as_ref(), &flags).unwrap_or_else(|e| fail(&e));
                if power != host.power {
                    rpc_result(
                        common,
                        serde_json::json!({
                            "kind": "set-check-host",
                            "host": sambl_wire::CheckHost { power, ..host },
                        }),
                    );
                }
            }
            if let Some(source) = &flags.token {
                let text = match source {
                    TokenSource::File(path) => std::fs::read_to_string(path)
                        .unwrap_or_else(|error| fail(&format!("read {path}: {error}"))),
                    TokenSource::Stdin => {
                        let mut text = String::new();
                        std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)
                            .unwrap_or_else(|error| fail(&format!("read the token from stdin: {error}")));
                        text
                    }
                };
                let token = power_token_in(&text).unwrap_or_else(|| {
                    fail("no API token there: give a file holding the token alone, or a SCW_SECRET_KEY=... line")
                });
                // Where this daemon reads it.
                let view: sambl_wire::CheckHostPower =
                    serde_json::from_value(rpc_result(common, power_request("status")))
                        .unwrap_or_else(|error| fail(&format!("bad power reply: {error}")));
                let file = view.token_file.map(std::path::PathBuf::from).unwrap_or_else(|| {
                    sambl_natives::data_dir()
                        .join("check-hosts")
                        .join(sambl_wire::SCALEWAY_TOKEN_FILE)
                });
                sambl_natives::token::write_secret(&file, token.as_bytes()).unwrap_or_else(
                    |error| fail(&format!("could not write {}: {error}", file.display())),
                );
                if !common.json {
                    println!(
                        "API token saved to {} (readable by you only)",
                        file.display()
                    );
                }
            }
            let result = rpc_result(common, power_request(action.unwrap_or("status")));
            if common.json {
                println!("{result}");
                std::process::exit(0);
            }
            let power: sambl_wire::CheckHostPower = serde_json::from_value(result)
                .unwrap_or_else(|error| fail(&format!("bad power reply: {error}")));
            for line in power_lines(&power) {
                println!("{line}");
            }
        }
        other => fail(&format!(
            "unknown check-host verb '{other}'; use status, set, key, test, pin, power or clear (none shows it)"
        )),
    }
    std::process::exit(0);
}

/// A workspace's override: show, set, on, off, clear.
fn cmd_workspace(common: &Common, rest: &[String]) -> ! {
    let verb = verb_of(rest);
    let snapshot = super::lean_snapshot(common, false);
    let workspace_id = workspace_target(rest, &snapshot);
    let machine = machine_host(&snapshot);
    let existing = workspace_own(&snapshot, &workspace_id);
    let send = |own: Option<sambl_wire::WorkspaceCheckHost>| {
        rpc_result(
            common,
            serde_json::json!({
                "kind": "workspace-set-check-host",
                "workspace_id": workspace_id,
                "host": own,
            }),
        )
    };
    let changed = |own: Option<sambl_wire::WorkspaceCheckHost>, result: serde_json::Value| {
        if common.json {
            println!("{result}");
            std::process::exit(0);
        }
        println!("{workspace_id}: check host {}", own_summary(own.as_ref()));
        for line in own_lines(own.as_ref(), machine.as_ref()) {
            println!("  {line}");
        }
    };
    match verb {
        "show" | "status" => {
            if common.json {
                println!(
                    "{}",
                    serde_json::json!({"workspace_id": workspace_id, "check_host": existing, "machine": machine})
                );
                std::process::exit(0);
            }
            println!(
                "{workspace_id}: check host {}",
                own_summary(existing.as_ref())
            );
            for line in own_lines(existing.as_ref(), machine.as_ref()) {
                println!("  {line}");
            }
        }
        "set" | "on" | "off" => {
            let mut set = parse_check_host_set(rest.get(1..).unwrap_or_default())
                .unwrap_or_else(|e| fail(&e));
            if verb != "set" {
                if set.enabled.is_some_and(|on| on != (verb == "on")) {
                    fail("--on and --off together");
                }
                set.enabled = Some(verb == "on");
            }
            let own = merge_own(existing.as_ref(), set).unwrap_or_else(|e| fail(&e));
            let result = send(own.clone());
            changed(own, result);
        }
        "clear" => {
            let result = send(None);
            changed(None, result);
        }
        other => fail(&format!(
            "unknown workspace check-host verb '{other}'; use show, set, on, off or clear for the workspace (key, test, pin and power act on the machine's host)"
        )),
    }
    std::process::exit(0);
}

/// What a workspace's checks do with the check host, one per line.
fn own_lines(
    own: Option<&sambl_wire::WorkspaceCheckHost>,
    machine: Option<&sambl_wire::CheckHost>,
) -> Vec<String> {
    let mut out = vec![match machine {
        None => "the machine has no check host: every check runs on this PC (sambl check-host set)".to_string(),
        Some(host) if !host.enabled => format!(
            "the machine's check host {} is off: every check runs on this PC",
            host.destination
        ),
        Some(_) if own.is_some_and(|own| !own.enabled) => {
            "every check of this workspace runs on this PC; turn it on with: sambl workspace check-host on".to_string()
        }
        Some(host) => format!(
            "checks run on {}; turn it off for this workspace with: sambl workspace check-host off",
            host.destination
        ),
    }];
    let own = own.cloned().unwrap_or_default();
    if own.local_commands.is_empty() {
        out.push("local_commands: none (every command may run there)".into());
    } else {
        out.push("local_commands (always run on this PC):".into());
        out.extend(
            own.local_commands
                .iter()
                .map(|command| format!("  {command}")),
        );
    }
    if own.setup_commands.is_empty() {
        out.push("setup_commands: none (the workspace's own setup commands run there)".into());
    } else {
        out.push("setup_commands (on the host):".into());
        out.extend(own.setup_commands.iter().map(|setup| {
            let repo = if setup.repo.is_empty() {
                "(root)"
            } else {
                setup.repo.as_str()
            };
            format!("  {repo}: {}", setup.command)
        }));
    }
    out
}

/// Where `check-host power` reads the API token from.
#[derive(Debug, PartialEq)]
enum TokenSource {
    File(String),
    Stdin,
}

/// The flags of `workspace check-host power`; `None` = not given.
#[derive(Debug, Default, PartialEq)]
struct PowerFlags {
    /// `Some(None)`: `--none`, no power control.
    scaleway: Option<Option<(String, String)>>,
    power_on: Option<sambl_wire::PowerOn>,
    /// `Some(None)`: `--idle default` (30 minutes).
    idle_minutes: Option<Option<u32>>,
    token: Option<TokenSource>,
}

impl PowerFlags {
    fn changes_settings(&self) -> bool {
        self.scaleway.is_some() || self.power_on.is_some() || self.idle_minutes.is_some()
    }
}

/// Parse `workspace check-host power`'s flags.
fn parse_power_flags(args: &[String]) -> Result<PowerFlags, String> {
    let mut flags = PowerFlags::default();
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        let mut once = |what: sambl_wire::PowerOn| {
            if flags.power_on.is_some_and(|before| before != what) {
                return Err("--auto and --ask together".to_string());
            }
            flags.power_on = Some(what);
            Ok(())
        };
        match flag {
            "--auto" => once(sambl_wire::PowerOn::Auto)?,
            "--ask" => once(sambl_wire::PowerOn::Ask)?,
            "--none" => flags.scaleway = Some(None),
            "--token-stdin" => flags.token = Some(TokenSource::Stdin),
            "--workspace" | "--root" | "--scaleway" | "--idle" | "--token-file" => {
                let value = args
                    .get(i + 1)
                    .map(|value| value.trim().to_string())
                    .ok_or_else(|| format!("needs '{flag} <value>'"))?;
                match flag {
                    "--scaleway" => {
                        let (zone, server) = value
                            .split_once('/')
                            .filter(|(zone, server)| !zone.is_empty() && !server.is_empty())
                            .ok_or_else(|| {
                                format!("bad --scaleway '{value}'; use <zone>/<server id>, e.g. nl-ams-1/00000000-1111-...")
                            })?;
                        flags.scaleway = Some(Some((zone.to_string(), server.to_string())));
                    }
                    "--idle" => flags.idle_minutes = Some(parse_idle(&value)?),
                    "--token-file" => flags.token = Some(TokenSource::File(value)),
                    _ => {}
                }
                i += 1;
            }
            other => return Err(format!("unknown check-host power flag '{other}'")),
        }
        i += 1;
    }
    if flags.scaleway == Some(None)
        && (flags.power_on.is_some() || flags.idle_minutes.is_some() || flags.token.is_some())
    {
        return Err("--none removes power control: no other flag goes with it".into());
    }
    Ok(flags)
}

/// `--idle`: minutes (`30`, `30m`), hours (`2h`), `0` = never power off,
/// `default` = 30 minutes.
fn parse_idle(text: &str) -> Result<Option<u32>, String> {
    if text.eq_ignore_ascii_case("default") {
        return Ok(None);
    }
    let bad =
        || format!("bad --idle '{text}'; use minutes (30, 30m), hours (2h), 0 (never) or default");
    let (number, unit) = match text.strip_suffix(['m', 'h']) {
        Some(number) => (number, if text.ends_with('h') { 60 } else { 1 }),
        None => (text, 1),
    };
    number
        .trim()
        .parse::<u32>()
        .ok()
        .and_then(|number| number.checked_mul(unit))
        .map(Some)
        .ok_or_else(bad)
}

/// The power settings `flags` leave over `existing`; a new provider needs
/// `--scaleway`.
fn merge_power(
    existing: Option<&sambl_wire::PowerSettings>,
    flags: &PowerFlags,
) -> Result<Option<sambl_wire::PowerSettings>, String> {
    let mut power = match (&flags.scaleway, existing) {
        (Some(None), _) => return Ok(None),
        (Some(Some((zone, server_id))), existing) => sambl_wire::PowerSettings {
            provider: sambl_wire::PowerProvider::Scaleway {
                zone: zone.clone(),
                server_id: server_id.clone(),
            },
            ..existing.cloned().unwrap_or(sambl_wire::PowerSettings {
                provider: sambl_wire::PowerProvider::Scaleway {
                    zone: String::new(),
                    server_id: String::new(),
                },
                power_on: sambl_wire::PowerOn::Auto,
                idle_minutes: None,
            })
        },
        (None, Some(existing)) => existing.clone(),
        (None, None) => {
            return Err(
                "the check host has no power control yet: give --scaleway <zone>/<server id>"
                    .into(),
            )
        }
    };
    if let Some(power_on) = flags.power_on {
        power.power_on = power_on;
    }
    if let Some(idle) = flags.idle_minutes {
        power.idle_minutes = idle;
    }
    Ok(Some(power))
}

/// The token in a token file's text: the value of a `SCW_SECRET_KEY=` line
/// (a `scaleway.env` file), else the first line that is not an assignment.
/// The daemon reads its file the same way.
fn power_token_in(text: &str) -> Option<String> {
    let lines = || text.lines().map(str::trim).filter(|line| !line.is_empty());
    let unquote = |value: &str| {
        value
            .trim()
            .trim_matches(|c| c == '"' || c == '\'')
            .to_string()
    };
    lines()
        .find_map(|line| {
            let line = line.strip_prefix("export ").unwrap_or(line);
            line.strip_prefix("SCW_SECRET_KEY=").map(unquote)
        })
        .or_else(|| {
            lines()
                .find(|line| !line.starts_with('#') && !line.contains('='))
                .map(unquote)
        })
        .filter(|token| !token.is_empty())
}

/// "512 MiB", "41.3 GiB".
fn mib(mb: u64) -> String {
    if mb < 1024 {
        format!("{mb} MiB")
    } else {
        format!("{:.1} GiB", mb as f64 / 1024.0)
    }
}

/// "3 min ago" of an epoch-ms text.
fn ago(ms: &str) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0);
    match ms.parse::<u64>() {
        Ok(ms) => format!("{} ago", check::human_ms(now.saturating_sub(ms))),
        Err(_) => ms.to_string(),
    }
}

/// The check host's disk, one line.
fn disk_line(disk: Option<&sambl_wire::CheckHostDisk>) -> String {
    let Some(disk) = disk else {
        return "remote disk: not seen yet (read when a check probes the host; Sambl trims it hourly while it is up)".to_string();
    };
    let mut parts = Vec::new();
    if let Some(used) = disk.used_mb {
        parts.push(format!("{} used by Sambl", mib(used)));
    }
    if let Some(free) = disk.free_mb {
        parts.push(format!("{} free", mib(free)));
    }
    let trim = match &disk.trimmed_at {
        Some(at) => format!(
            "last trim {}: removed {} remote checkout(s) and {} cache file(s)",
            ago(at),
            disk.removed_checkouts,
            disk.removed_cache_files
        ),
        None => "not trimmed yet (hourly while it is up)".to_string(),
    };
    format!(
        "remote disk: {} ({}); {trim}",
        if parts.is_empty() {
            "unknown".to_string()
        } else {
            parts.join(", ")
        },
        ago(&disk.at)
    )
}

/// A check host's power, one per line.
fn power_lines(power: &sambl_wire::CheckHostPower) -> Vec<String> {
    let Some(provider) = &power.provider else {
        return vec![
            "power: no power control (it is on, or you start it); set it with: sambl check-host power --scaleway <zone>/<server id>".to_string(),
        ];
    };
    let state = match power.state {
        None => "unknown (not asked yet)",
        Some(sambl_wire::PowerStatus::Off) => "off",
        Some(sambl_wire::PowerStatus::Starting) => "starting",
        Some(sambl_wire::PowerStatus::Up) => "up",
        Some(sambl_wire::PowerStatus::Stopping) => "stopping",
        Some(sambl_wire::PowerStatus::Error) => "error",
    };
    // "3 min ago", "in 12 min".
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|since| since.as_millis() as u64)
        .unwrap_or(0);
    let at = |ms: &str| match ms.parse::<u64>() {
        Ok(ms) if ms > now => format!("in {}", check::human_ms(ms - now)),
        Ok(ms) => format!("{} ago", check::human_ms(now - ms)),
        Err(_) => ms.to_string(),
    };
    let mut out = vec![format!(
        "power: {state}{}{}",
        power
            .since
            .as_deref()
            .map(|since| format!(" for {}", at(since).trim_end_matches(" ago")))
            .unwrap_or_default(),
        power
            .detail
            .as_deref()
            .map(|detail| format!(" ({detail})"))
            .unwrap_or_default()
    )];
    out.push(format!("  provider: {provider}"));
    out.push(format!(
        "  power on: {}",
        match power.power_on {
            Some(sambl_wire::PowerOn::Ask) =>
                "ask (each power-on waits for your approval in a brief)",
            _ => "auto (when a stage of a plan starts or a check needs it)",
        }
    ));
    out.push(match power.idle_minutes {
        Some(0) => "  power off: never by itself".to_string(),
        Some(minutes) => format!(
            "  power off: after {minutes} min without a remote check and without a running plan{}",
            match (&power.kept_on_by, &power.idle_off_at) {
                (Some(kept), _) => format!("; kept on: {kept}"),
                (None, Some(at_ms)) => format!("; {} if unused", at(at_ms)),
                _ => String::new(),
            }
        ),
        None => "  power off: unknown".to_string(),
    });
    out.push(if power.token_set {
        format!(
            "  API token: set ({})",
            power.token_file.as_deref().unwrap_or("SCW_SECRET_KEY")
        )
    } else {
        "  API token: not set; save it with: sambl check-host power --token-file <file>".to_string()
    });
    out
}

/// The flags of `check-host set`, the host's and a workspace's; `None` =
/// not given.
#[derive(Debug, Default, PartialEq)]
struct CheckHostSet {
    destination: Option<String>,
    port: Option<u16>,
    base_dir: Option<String>,
    slots: Option<u32>,
    /// `Some(None)`: `--memory-limit auto`.
    memory_limit_mb: Option<Option<u64>>,
    /// `--local` (all of them) or `--clear-local`.
    local_commands: Option<Vec<String>>,
    /// `--setup` with its `--repo`; an empty command removes the repo's.
    setup: Option<sambl_wire::RepoSetup>,
    boot_wait_secs: Option<u32>,
    /// `Some(None)`: `--identity-file ""`, Sambl's own key.
    identity_file: Option<Option<String>>,
    enabled: Option<bool>,
    fallback: Option<sambl_wire::CheckHostFallback>,
    local_up_to: Option<sambl_wire::TestLevel>,
}

/// Parse `check-host set`'s flags (`args` after `set`).
fn parse_check_host_set(args: &[String]) -> Result<CheckHostSet, String> {
    let mut set = CheckHostSet::default();
    let mut setup: Option<String> = None;
    let mut repo: Option<String> = None;
    let (mut local, mut cleared) = (false, false);
    let mut i = 0;
    while i < args.len() {
        let flag = args[i].as_str();
        if matches!(flag, "--on" | "--off" | "--clear-local") {
            match flag {
                "--clear-local" => {
                    cleared = true;
                    set.local_commands = Some(Vec::new());
                }
                _ => {
                    let on = flag == "--on";
                    if set.enabled.is_some_and(|enabled| enabled != on) {
                        return Err("--on and --off together".into());
                    }
                    set.enabled = Some(on);
                }
            }
            i += 1;
            continue;
        }
        let value = args
            .get(i + 1)
            .cloned()
            .ok_or_else(|| format!("needs '{flag} <value>'"))?;
        let number = |what: &str| -> Result<u64, String> {
            value
                .parse::<u64>()
                .map_err(|_| format!("bad {flag} '{value}'; use {what}"))
        };
        match flag {
            "--workspace" | "--root" => {}
            "--destination" => {
                set.destination = Some(value.trim().to_string());
            }
            "--port" => {
                let port = number("a port number")?;
                set.port = Some(
                    u16::try_from(port)
                        .ok()
                        .filter(|port| *port > 0)
                        .ok_or_else(|| format!("bad --port '{value}'; use 1 to 65535"))?,
                );
            }
            "--base-dir" => set.base_dir = Some(value.trim().to_string()),
            "--slots" => {
                set.slots = Some(
                    u32::try_from(number("a number of slots")?)
                        .ok()
                        .filter(|slots| *slots > 0)
                        .ok_or_else(|| format!("bad --slots '{value}'; use 1 or more"))?,
                );
            }
            "--memory-limit" => set.memory_limit_mb = Some(parse_memory_limit(&value)?),
            "--local" => {
                local = true;
                let command = value.trim();
                if command.is_empty() {
                    return Err("--local needs a command; --clear-local empties the list".into());
                }
                set.local_commands
                    .get_or_insert_with(Vec::new)
                    .push(command.to_string());
            }
            "--setup" => setup = Some(value.trim().to_string()),
            "--repo" => repo = Some(value.trim().to_string()),
            "--boot-wait" => set.boot_wait_secs = Some(parse_boot_wait(&value)?),
            "--fallback" => {
                set.fallback = Some(match value.trim() {
                    "local" => sambl_wire::CheckHostFallback::Local,
                    "wait" => sambl_wire::CheckHostFallback::Wait,
                    _ => return Err(format!("bad --fallback '{value}'; use local or wait")),
                });
            }
            "--local-up-to" => {
                set.local_up_to = Some(sambl_wire::TestLevel::parse(&value).ok_or_else(|| {
                    format!(
                        "bad --local-up-to '{value}'; use hotfix, change-only, affected or full"
                    )
                })?);
            }
            "--identity-file" => {
                set.identity_file = Some(if value.trim().is_empty() {
                    None
                } else {
                    Some(
                        std::path::absolute(value.trim())
                            .map(|path| path.to_string_lossy().into_owned())
                            .map_err(|error| format!("bad --identity-file '{value}': {error}"))?,
                    )
                });
            }
            other => return Err(format!("unknown check-host set flag '{other}'")),
        }
        i += 2;
    }
    if local && cleared {
        return Err("--local and --clear-local together".into());
    }
    match (setup, repo) {
        (Some(command), repo) => {
            set.setup = Some(sambl_wire::RepoSetup {
                repo: repo.unwrap_or_default(),
                command,
                timeout_secs: None,
            });
        }
        (None, Some(_)) => return Err("--repo goes with --setup '<cmd>'".into()),
        (None, None) => {}
    }
    Ok(set)
}

/// `--memory-limit`: MiB (`12288`), a size (`12GiB`, `512MiB`), `0` = no
/// cap, `auto` = (box RAM - 1 GiB) / slots.
fn parse_memory_limit(text: &str) -> Result<Option<u64>, String> {
    let text = text.trim();
    if text.eq_ignore_ascii_case("auto") {
        return Ok(None);
    }
    match settings::parse_size(text, 1 << 20) {
        Some(bytes) if bytes % (1 << 20) == 0 => Ok(Some(bytes >> 20)),
        Some(_) => Err(format!(
            "bad --memory-limit '{text}'; not a whole number of MiB"
        )),
        None => Err(format!(
            "bad --memory-limit '{text}'; use a number of MiB, a size like 12GiB, 0 (no cap) or auto"
        )),
    }
}

/// `--boot-wait`: seconds (`300`, `300s`) or minutes (`5m`).
fn parse_boot_wait(text: &str) -> Result<u32, String> {
    let text = text.trim();
    let bad = || format!("bad --boot-wait '{text}'; use seconds (300, 300s) or minutes (5m)");
    let (number, unit) = match text.strip_suffix(['s', 'm']) {
        Some(number) => (number, if text.ends_with('m') { 60 } else { 1 }),
        None => (text, 1),
    };
    number
        .trim()
        .parse::<u32>()
        .ok()
        .and_then(|number| number.checked_mul(unit))
        .ok_or_else(bad)
}

/// The host `set` stores: `set`'s flags over `existing` (a new host needs
/// a destination and a base folder and starts enabled). The bool: a pinned
/// host key was dropped because the destination, port or base folder
/// changed.
fn merge_check_host(
    existing: Option<&sambl_wire::CheckHost>,
    set: CheckHostSet,
) -> Result<(sambl_wire::CheckHost, bool), String> {
    let mut host = match existing {
        Some(host) => host.clone(),
        None => sambl_wire::CheckHost {
            destination: set
                .destination
                .clone()
                .ok_or("a new check host needs --destination <user@host>")?,
            port: None,
            host_key: None,
            base_dir: set
                .base_dir
                .clone()
                .ok_or("a new check host needs --base-dir <absolute folder on the host>")?,
            slots: None,
            memory_limit_mb: None,
            boot_wait_secs: None,
            identity_file: None,
            enabled: true,
            power: None,
            fallback: sambl_wire::CheckHostFallback::Local,
            local_up_to: None,
        },
    };
    let before = (host.destination.clone(), host.port(), host.base_dir.clone());
    if let Some(destination) = set.destination {
        host.destination = destination;
    }
    if let Some(port) = set.port {
        host.port = (port != 22).then_some(port);
    }
    if let Some(base_dir) = set.base_dir {
        host.base_dir = base_dir;
    }
    if let Some(slots) = set.slots {
        host.slots = Some(slots);
    }
    if let Some(memory_limit_mb) = set.memory_limit_mb {
        host.memory_limit_mb = memory_limit_mb;
    }
    if let Some(boot_wait_secs) = set.boot_wait_secs {
        host.boot_wait_secs = Some(boot_wait_secs);
    }
    if let Some(identity_file) = set.identity_file {
        host.identity_file = identity_file;
    }
    if let Some(enabled) = set.enabled {
        host.enabled = enabled;
    }
    if let Some(fallback) = set.fallback {
        host.fallback = fallback;
    }
    if let Some(local_up_to) = set.local_up_to {
        host.local_up_to = Some(local_up_to);
    }
    if host.destination.is_empty() || host.destination.contains(char::is_whitespace) {
        return Err(format!(
            "bad --destination '{}'; use user@address (an IP, a DNS or Tailscale name)",
            host.destination
        ));
    }
    if !host.base_dir.starts_with('/') {
        return Err(format!(
            "bad --base-dir '{}'; use an absolute folder on the host, e.g. /srv/sambl",
            host.base_dir
        ));
    }
    let moved = (host.destination.clone(), host.port(), host.base_dir.clone()) != before;
    let dropped = moved && host.host_key.is_some();
    if moved {
        host.host_key = None;
    }
    Ok((host, dropped))
}

/// The override `set` stores for a workspace: `set`'s flags over
/// `existing`; `None` when it says nothing the machine's host does not.
/// The host's own flags are refused: the host is the machine's.
fn merge_own(
    existing: Option<&sambl_wire::WorkspaceCheckHost>,
    set: CheckHostSet,
) -> Result<Option<sambl_wire::WorkspaceCheckHost>, String> {
    if set.destination.is_some()
        || set.port.is_some()
        || set.base_dir.is_some()
        || set.slots.is_some()
        || set.memory_limit_mb.is_some()
        || set.boot_wait_secs.is_some()
        || set.identity_file.is_some()
        || set.fallback.is_some()
        || set.local_up_to.is_some()
    {
        return Err("the check host is the machine's: set its address, folder, slots, memory, boot wait, fallback and key with sambl check-host set (no --workspace); a workspace sets --on/--off, --local and --setup".into());
    }
    let mut own = existing.cloned().unwrap_or_default();
    if let Some(enabled) = set.enabled {
        own.enabled = enabled;
    }
    if let Some(local_commands) = set.local_commands {
        own.local_commands = local_commands;
    }
    if let Some(setup) = set.setup {
        own.setup_commands.retain(|entry| entry.repo != setup.repo);
        if !setup.command.is_empty() {
            own.setup_commands.push(setup);
        }
    }
    Ok((!own.is_default()).then_some(own))
}

/// A check host's settings, one per line.
fn describe_check_host(host: &sambl_wire::CheckHost) -> Vec<String> {
    let default = |unset: bool| if unset { " (default)" } else { "" };
    vec![
        format!("destination: {}", host.destination),
        format!("port: {}{}", host.port(), default(host.port.is_none())),
        format!("base_dir: {}", host.base_dir),
        format!(
            "enabled: {}",
            if host.enabled {
                "on"
            } else {
                "off (every check of every workspace runs on this PC)"
            }
        ),
        format!(
            "host_key: {}",
            host.host_key.as_deref().unwrap_or(
                "not pinned (nothing runs there until it is: check-host test, then pin)"
            )
        ),
        format!("slots: {}{}", host.slots(), default(host.slots.is_none())),
        format!(
            "memory_limit: {}",
            match host.memory_limit_mb {
                None => "(the host's RAM - 1 GiB) / slots (default)".to_string(),
                Some(0) => "none".to_string(),
                Some(mb) => settings::show_size(mb.saturating_mul(1 << 20)),
            }
        ),
        format!(
            "boot_wait: {}{}",
            check::human_ms(host.boot_wait().as_millis() as u64),
            default(host.boot_wait_secs.is_none())
        ),
        format!(
            "identity_file: {}",
            host.identity_file
                .as_deref()
                .unwrap_or("Sambl's own key for this host (check-host key)")
        ),
        fallback_line(host),
    ]
}

/// What a check does while the host cannot be used, one line.
fn fallback_line(host: &sambl_wire::CheckHost) -> String {
    match host.fallback {
        sambl_wire::CheckHostFallback::Local => {
            "fallback: local (default): while the host cannot be used, its commands run on this PC".to_string()
        }
        sambl_wire::CheckHostFallback::Wait => format!(
            "fallback: wait: while the host cannot be used, checks wait for it (probing it every 2 min, time limit stopped); checks up to level {}{}, --where local and Windows-only commands still run on this PC at once; Verify plan and after-landing checks wait",
            host.local_up_to().as_str(),
            if host.local_up_to.is_none() { " (default)" } else { "" }
        ),
    }
}

/// The login key: its file, public half and `authorized_keys` line.
fn key_lines(key: &sambl_wire::CheckHostKey) -> Vec<String> {
    let mut out = Vec::new();
    if key.generated {
        out.push("generated a new key".to_string());
    }
    out.push(format!("identity file: {}", key.identity_file));
    match &key.public_key {
        Some(public_key) => out.push(format!("public key: {public_key}")),
        None => out.push(
            "public key: none yet; make it with: sambl check-host key --generate".to_string(),
        ),
    }
    if let Some(line) = &key.authorized_keys_line {
        out.push("add this line to ~/.ssh/authorized_keys of the host's user:".to_string());
        out.push(format!("  {line}"));
    }
    out
}

/// What to do after `set` until checks run on the host.
fn check_host_next_steps(host: &sambl_wire::CheckHost) -> Vec<String> {
    let cmd = |verb: &str| format!("sambl check-host {verb}");
    if host.host_key.is_some() {
        return vec![format!("{}  (checks the host and its tools)", cmd("test"))];
    }
    let user = host
        .destination
        .split_once('@')
        .map(|(user, _)| user)
        .unwrap_or("the login user");
    let mut out = Vec::new();
    match &host.identity_file {
        None => {
            out.push(format!(
                "1. {}  (Sambl's login key for the host)",
                cmd("key --generate")
            ));
            out.push(format!(
                "2. add the authorized_keys line it prints to ~/.ssh/authorized_keys of {user} on the host"
            ));
        }
        Some(path) => {
            out.push(format!("1. your key {path} logs in; {}", cmd("key")));
            out.push(format!(
                "2. its public half, with `restrict ` in front, goes into ~/.ssh/authorized_keys of {user} on the host"
            ));
        }
    }
    out.push(format!(
        "3. {}  (prints the host key's fingerprint)",
        cmd("test")
    ));
    out.push(format!(
        "4. compare it with the fingerprint the provider's console shows, then: {}",
        cmd("pin --fingerprint SHA256:...")
    ));
    out
}

/// What `check-host test` found, one per line.
fn probe_lines(probe: &sambl_wire::CheckHostProbe) -> Vec<String> {
    let mut out = vec![format!(
        "{} (host {}): {}",
        probe.destination,
        probe.host_id,
        if probe.ok {
            "ok, checks can run there".to_string()
        } else {
            format!(
                "not ready: {}",
                probe.problem.as_deref().unwrap_or("no reason given")
            )
        }
    )];
    out.push(format!(
        "reachable: {}",
        if probe.reachable { "yes" } else { "no" }
    ));
    if let Some(fingerprint) = probe
        .offered_fingerprint
        .as_deref()
        .filter(|_| !probe.pinned)
    {
        out.push(format!("offered host key: {fingerprint}"));
        if let Some(key) = &probe.offered_key {
            out.push(format!("  {key}"));
        }
        out.push(
            "  Compare it with the SHA256 fingerprint the provider's console shows for the host; only if they match, pin it:"
                .to_string(),
        );
        out.push(format!(
            "  sambl check-host pin --fingerprint {fingerprint}"
        ));
    }
    // Nothing ran on the host (its key is not pinned yet, or the login
    // failed): what it has is unknown, not missing.
    let probed = probe.os.is_some() || probe.git.is_some() || probe.memory_mb.is_some();
    if probe.reachable && !probed {
        out.push(
            "git, OS, memory and free disk: not checked yet (they are once the host key is pinned and the login works)"
                .to_string(),
        );
    } else if probe.reachable {
        out.push(format!(
            "git: {}",
            probe.git.as_deref().unwrap_or("not found")
        ));
        let macos = probe.os.as_deref() == Some("darwin");
        match probe.os.as_deref() {
            Some("darwin") => out.push("host OS: macOS".to_string()),
            Some("linux") => out.push("host OS: Linux".to_string()),
            Some(other) => out.push(format!("host OS: {other}")),
            None => {}
        }
        if macos {
            out.push(
                "mode: each command runs in a process group of its own; the runner kills the group at the time limit, and a soft memory cap samples the group's RSS each second and kills it above the cap (swap cannot be disabled per process on macOS)"
                    .to_string(),
            );
            out.push(match probe.case_sensitive {
                Some(true) => "base folder: on a case-sensitive volume".to_string(),
                Some(false) => "base folder: on a case-INSENSITIVE volume: checks there miss file-name case errors that Linux and Netlify catch; put the base folder on a case-sensitive APFS volume (ADR-007 section 10)".to_string(),
                None => "base folder: case sensitivity unknown".to_string(),
            });
            for missing in &probe.missing {
                out.push(format!("missing: {missing}"));
            }
        } else {
            out.push(format!(
                "systemd memory caps: {}",
                if probe.systemd {
                    "yes"
                } else {
                    "no (systemd-run --user --scope does not work)"
                }
            ));
        }
        let size = |mb: Option<u64>| {
            mb.map(|mb| settings::show_size(mb.saturating_mul(1 << 20)))
                .unwrap_or_else(|| "unknown".to_string())
        };
        out.push(format!("memory: {}", size(probe.memory_mb)));
        out.push(format!("free disk: {}", size(probe.disk_free_mb)));
    }
    out.push(format!("identity file: {}", probe.identity_file));
    if let Some(public_key) = &probe.public_key {
        out.push(format!("public key: {public_key}"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    #[test]
    fn check_host_memory_limit_takes_mib_sizes_none_and_auto() {
        assert_eq!(parse_memory_limit("12288"), Ok(Some(12288)));
        assert_eq!(parse_memory_limit("12GiB"), Ok(Some(12288)));
        assert_eq!(parse_memory_limit("512MiB"), Ok(Some(512)));
        assert_eq!(parse_memory_limit("2097152KiB"), Ok(Some(2048)));
        assert_eq!(parse_memory_limit("0"), Ok(Some(0)));
        assert_eq!(parse_memory_limit("auto"), Ok(None));
        assert_eq!(
            parse_memory_limit("100KiB"),
            Err("bad --memory-limit '100KiB'; not a whole number of MiB".to_string())
        );
        assert!(parse_memory_limit("lots").is_err());
    }

    #[test]
    fn check_host_boot_wait_takes_seconds_or_minutes() {
        assert_eq!(parse_boot_wait("300"), Ok(300));
        assert_eq!(parse_boot_wait("45s"), Ok(45));
        assert_eq!(parse_boot_wait("5m"), Ok(300));
        assert_eq!(
            parse_boot_wait("5h"),
            Err("bad --boot-wait '5h'; use seconds (300, 300s) or minutes (5m)".to_string())
        );
        assert!(parse_boot_wait("m").is_err());
        assert!(parse_boot_wait("-1").is_err());
    }

    #[test]
    fn check_host_power_flags_merge_into_the_settings() {
        let flags = parse_power_flags(&strings(&[
            "--scaleway",
            "nl-ams-1/srv-1",
            "--idle",
            "2h",
            "--token-file",
            "scaleway.env",
        ]))
        .unwrap();
        assert_eq!(flags.idle_minutes, Some(Some(120)));
        assert_eq!(flags.token, Some(TokenSource::File("scaleway.env".into())));
        // A new provider powers on by itself unless told to ask.
        let power = merge_power(None, &flags).unwrap().unwrap();
        assert_eq!(
            power,
            sambl_wire::PowerSettings {
                provider: sambl_wire::PowerProvider::Scaleway {
                    zone: "nl-ams-1".into(),
                    server_id: "srv-1".into(),
                },
                power_on: sambl_wire::PowerOn::Auto,
                idle_minutes: Some(120),
            }
        );
        let ask = parse_power_flags(&strings(&["--ask", "--idle", "0"])).unwrap();
        let asked = merge_power(Some(&power), &ask).unwrap().unwrap();
        assert_eq!(asked.power_on, sambl_wire::PowerOn::Ask);
        assert_eq!(asked.idle_minutes, Some(0));
        assert_eq!(asked.provider, power.provider);
        let default = parse_power_flags(&strings(&["--idle", "default"])).unwrap();
        assert_eq!(
            merge_power(Some(&asked), &default)
                .unwrap()
                .unwrap()
                .idle_minutes,
            None
        );
        let none = parse_power_flags(&strings(&["--none"])).unwrap();
        assert_eq!(merge_power(Some(&power), &none).unwrap(), None);
        assert!(merge_power(None, &ask).is_err());
        let error = |list: &[&str]| parse_power_flags(&strings(list)).unwrap_err();
        assert!(error(&["--scaleway", "nl-ams-1"]).starts_with("bad --scaleway"));
        assert!(error(&["--auto", "--ask"]).contains("together"));
        assert!(error(&["--none", "--auto"]).contains("--none"));
        assert!(error(&["--idle", "soon"]).starts_with("bad --idle"));
        assert!(error(&["--token", "x"]).contains("unknown"));
        assert!(
            parse_power_flags(&strings(&["--token-stdin"]))
                .unwrap()
                .token
                == Some(TokenSource::Stdin)
        );
    }

    #[test]
    fn check_host_power_token_and_status_lines() {
        assert_eq!(power_token_in("tok-1\n").as_deref(), Some("tok-1"));
        assert_eq!(
            power_token_in("SCW_DEFAULT_PROJECT_ID=p\nSCW_SECRET_KEY='tok-2'\n").as_deref(),
            Some("tok-2")
        );
        assert_eq!(power_token_in("SCW_DEFAULT_PROJECT_ID=p\n"), None);
        let power = sambl_wire::CheckHostPower {
            host_id: "h".into(),
            destination: "sambl@1.2.3.4".into(),
            provider: Some("Scaleway server srv-1 in nl-ams-1".into()),
            state: Some(sambl_wire::PowerStatus::Error),
            detail: Some("the Scaleway API answered 403".into()),
            token_set: false,
            power_on: Some(sambl_wire::PowerOn::Auto),
            idle_minutes: Some(30),
            kept_on_by: Some("check-12 runs there".into()),
            ..Default::default()
        };
        let lines = power_lines(&power);
        assert_eq!(lines[0], "power: error (the Scaleway API answered 403)");
        assert!(lines
            .iter()
            .any(|line| line.contains("kept on: check-12 runs there")));
        assert!(lines.iter().any(|line| line
            .contains("API token: not set; save it with: sambl check-host power --token-file")));
        let none = sambl_wire::CheckHostPower::default();
        assert!(power_lines(&none)[0].starts_with("power: no power control"));
    }

    #[test]
    fn check_host_set_flags_parse_in_order() {
        let set = parse_check_host_set(&strings(&[
            "--workspace",
            "ws-1",
            "--destination",
            "sambl@1.2.3.4",
            "--base-dir",
            "/srv/sambl",
            "--port",
            "2222",
            "--slots",
            "2",
            "--memory-limit",
            "12GiB",
            "--local",
            "node scripts/verify-*-e2e.mjs",
            "--local",
            "cmd /C build.cmd",
            "--setup",
            "npm ci",
            "--repo",
            "web",
            "--boot-wait",
            "2m",
            "--fallback",
            "wait",
            "--local-up-to",
            "change_only",
            "--off",
        ]))
        .unwrap();
        assert_eq!(
            set,
            CheckHostSet {
                destination: Some("sambl@1.2.3.4".into()),
                port: Some(2222),
                base_dir: Some("/srv/sambl".into()),
                slots: Some(2),
                memory_limit_mb: Some(Some(12288)),
                local_commands: Some(strings(&[
                    "node scripts/verify-*-e2e.mjs",
                    "cmd /C build.cmd"
                ])),
                setup: Some(sambl_wire::RepoSetup {
                    repo: "web".into(),
                    command: "npm ci".into(),
                    timeout_secs: None,
                }),
                boot_wait_secs: Some(120),
                identity_file: None,
                enabled: Some(false),
                fallback: Some(sambl_wire::CheckHostFallback::Wait),
                local_up_to: Some(sambl_wire::TestLevel::ChangeOnly),
            }
        );
        let error = |list: &[&str]| parse_check_host_set(&strings(list)).unwrap_err();
        assert_eq!(
            error(&["--local", "a", "--clear-local"]),
            "--local and --clear-local together"
        );
        assert_eq!(error(&["--on", "--off"]), "--on and --off together");
        assert_eq!(
            error(&["--fallback", "never"]),
            "bad --fallback 'never'; use local or wait"
        );
        assert!(error(&["--local-up-to", "final"]).starts_with("bad --local-up-to 'final'"));
        assert_eq!(
            error(&["--repo", "web"]),
            "--repo goes with --setup '<cmd>'"
        );
        assert_eq!(error(&["--slots", "0"]), "bad --slots '0'; use 1 or more");
        assert_eq!(
            error(&["--port", "70000"]),
            "bad --port '70000'; use 1 to 65535"
        );
        assert_eq!(error(&["--destination"]), "needs '--destination <value>'");
        assert_eq!(
            error(&["--colour", "red"]),
            "unknown check-host set flag '--colour'"
        );
        let cleared = parse_check_host_set(&strings(&["--clear-local", "--identity-file", ""]));
        assert_eq!(cleared.as_ref().unwrap().local_commands, Some(Vec::new()));
        assert_eq!(cleared.unwrap().identity_file, Some(None));
    }

    #[test]
    fn check_host_set_merges_into_the_existing_host() {
        // A new host needs a destination and a base folder and starts on.
        let set = |list: &[&str]| parse_check_host_set(&strings(list)).unwrap();
        assert_eq!(
            merge_check_host(None, set(&["--destination", "sambl@1.2.3.4"])).unwrap_err(),
            "a new check host needs --base-dir <absolute folder on the host>"
        );
        assert_eq!(
            merge_check_host(None, set(&["--base-dir", "/srv/sambl"])).unwrap_err(),
            "a new check host needs --destination <user@host>"
        );
        let (fresh, dropped) = merge_check_host(
            None,
            set(&[
                "--destination",
                "sambl@1.2.3.4",
                "--base-dir",
                "/srv/sambl",
                "--port",
                "22",
            ]),
        )
        .unwrap();
        assert!(!dropped);
        assert!(fresh.enabled);
        assert_eq!(fresh.port, None, "22 is stored as the default");
        assert_eq!(
            merge_check_host(
                None,
                set(&["--destination", "sambl@1.2.3.4", "--base-dir", "srv"])
            )
            .unwrap_err(),
            "bad --base-dir 'srv'; use an absolute folder on the host, e.g. /srv/sambl"
        );

        let pinned = sambl_wire::CheckHost {
            host_key: Some("ssh-ed25519 AAAA".into()),
            slots: Some(2),
            ..fresh.clone()
        };
        // Flags not given keep their values, and the pinned key stays.
        let (kept, dropped) = merge_check_host(
            Some(&pinned),
            set(&["--slots", "3", "--memory-limit", "0", "--off"]),
        )
        .unwrap();
        assert!(!dropped);
        assert_eq!(kept.host_key.as_deref(), Some("ssh-ed25519 AAAA"));
        assert_eq!(kept.slots, Some(3));
        assert_eq!(kept.memory_limit_mb, Some(0));
        assert!(!kept.enabled);
        assert_eq!(kept.destination, "sambl@1.2.3.4");
        // A new destination, port or base folder drops the pinned key.
        for flags in [
            &["--destination", "sambl@5.6.7.8"][..],
            &["--port", "2222"][..],
            &["--base-dir", "/data/sambl"][..],
        ] {
            let (moved, dropped) = merge_check_host(Some(&pinned), set(flags)).unwrap();
            assert!(dropped, "{flags:?}");
            assert_eq!(moved.host_key, None, "{flags:?}");
        }
        // The same values again keep it.
        let (same, dropped) = merge_check_host(
            Some(&pinned),
            set(&["--destination", "sambl@1.2.3.4", "--port", "22"]),
        )
        .unwrap();
        assert!(!dropped);
        assert!(same.host_key.is_some());

        // The fallback policy: local by default; wait keeps the level
        // until it is given, and the other settings stay.
        assert_eq!(pinned.fallback, sambl_wire::CheckHostFallback::Local);
        assert!(fallback_line(&pinned).starts_with("fallback: local (default)"));
        let (waits, _) = merge_check_host(Some(&pinned), set(&["--fallback", "wait"])).unwrap();
        assert_eq!(waits.fallback, sambl_wire::CheckHostFallback::Wait);
        assert_eq!(waits.local_up_to, None);
        assert_eq!(waits.slots, Some(2));
        assert!(
            fallback_line(&waits).contains("checks up to level hotfix (default)"),
            "{}",
            fallback_line(&waits)
        );
        let (affected, _) =
            merge_check_host(Some(&waits), set(&["--local-up-to", "affected"])).unwrap();
        assert_eq!(affected.fallback, sambl_wire::CheckHostFallback::Wait);
        assert_eq!(affected.local_up_to, Some(sambl_wire::TestLevel::Affected));
        assert!(describe_check_host(&affected)
            .iter()
            .any(|line| line.contains("checks up to level affected,")));
        let (back, _) = merge_check_host(Some(&affected), set(&["--fallback", "local"])).unwrap();
        assert_eq!(back.fallback, sambl_wire::CheckHostFallback::Local);
        // A workspace cannot set the machine's policy.
        assert!(merge_own(None, set(&["--fallback", "wait"]))
            .unwrap_err()
            .contains("fallback"));
    }

    #[test]
    fn a_workspace_override_takes_on_off_local_and_setup_only() {
        let set = |list: &[&str]| parse_check_host_set(&strings(list)).unwrap();
        // Off, then on again with nothing of its own: no override.
        let off = merge_own(None, set(&["--off"])).unwrap().unwrap();
        assert!(!off.enabled);
        assert_eq!(merge_own(Some(&off), set(&["--on"])).unwrap(), None);
        let own = sambl_wire::WorkspaceCheckHost {
            local_commands: strings(&["a", "b"]),
            setup_commands: vec![
                sambl_wire::RepoSetup {
                    repo: "web".into(),
                    command: "npm ci".into(),
                    timeout_secs: None,
                },
                sambl_wire::RepoSetup {
                    repo: "api".into(),
                    command: "cargo fetch".into(),
                    timeout_secs: None,
                },
            ],
            ..Default::default()
        };
        // Flags not given keep their values.
        let kept = merge_own(Some(&own), set(&["--off"])).unwrap().unwrap();
        assert!(!kept.enabled);
        assert_eq!(kept.local_commands, strings(&["a", "b"]));
        assert_eq!(kept.setup_commands.len(), 2);
        // --local replaces the list; --setup replaces its repo's, '' removes it.
        let changed = merge_own(
            Some(&own),
            set(&["--local", "c", "--setup", "pnpm i", "--repo", "web"]),
        )
        .unwrap()
        .unwrap();
        assert_eq!(changed.local_commands, strings(&["c"]));
        let setups: Vec<(&str, &str)> = changed
            .setup_commands
            .iter()
            .map(|setup| (setup.repo.as_str(), setup.command.as_str()))
            .collect();
        assert_eq!(setups, [("api", "cargo fetch"), ("web", "pnpm i")]);
        let removed = merge_own(Some(&own), set(&["--setup", "", "--repo", "api"]))
            .unwrap()
            .unwrap();
        assert_eq!(removed.setup_commands.len(), 1);
        assert_eq!(
            merge_own(Some(&own), set(&["--clear-local"]))
                .unwrap()
                .unwrap()
                .local_commands,
            Vec::<String>::new()
        );
        // The host's own flags belong to the machine's host.
        for flags in [
            &["--destination", "sambl@5.6.7.8"][..],
            &["--slots", "2"][..],
            &["--identity-file", ""][..],
        ] {
            let error = merge_own(Some(&own), set(flags)).unwrap_err();
            assert!(error.contains("sambl check-host set"), "{error}");
        }
    }

    #[test]
    fn check_host_probe_shows_the_fingerprint_to_pin_and_the_tools() {
        let probe = sambl_wire::CheckHostProbe {
            host_id: "1a2b3c4d5e6f".into(),
            destination: "sambl@1.2.3.4".into(),
            reachable: true,
            ok: false,
            problem: Some("the host key is not pinned".into()),
            offered_key: Some("ssh-ed25519 AAAA".into()),
            offered_fingerprint: Some("SHA256:abc".into()),
            git: Some("git version 2.43.0".into()),
            systemd: true,
            memory_mb: Some(16384),
            disk_free_mb: Some(102400),
            identity_file: "C:/data/check-hosts/1a2b3c4d5e6f/id_ed25519".into(),
            ..Default::default()
        };
        let text = probe_lines(&probe).join("\n");
        for line in [
            "sambl@1.2.3.4 (host 1a2b3c4d5e6f): not ready: the host key is not pinned",
            "reachable: yes",
            "offered host key: SHA256:abc",
            "provider's console",
            "  sambl check-host pin --fingerprint SHA256:abc",
            "git: git version 2.43.0",
            "systemd memory caps: yes",
            "memory: 16 GiB",
            "free disk: 100 GiB",
        ] {
            assert!(text.contains(line), "missing {line:?} in {text}");
        }
        let pinned = sambl_wire::CheckHostProbe {
            ok: true,
            problem: None,
            pinned: true,
            ..probe
        };
        let text = probe_lines(&pinned).join("\n");
        assert!(text.contains("): ok, checks can run there"), "{text}");
        assert!(!text.contains("check-host pin"), "{text}");
        // Before the key is pinned nothing runs there: no "not found".
        let unprobed = sambl_wire::CheckHostProbe {
            host_id: "1a2b3c4d5e6f".into(),
            destination: "albin@mac".into(),
            reachable: true,
            problem: Some("no host key is pinned".into()),
            offered_fingerprint: Some("SHA256:abc".into()),
            ..Default::default()
        };
        let text = probe_lines(&unprobed).join("\n");
        assert!(
            text.contains("git, OS, memory and free disk: not checked yet"),
            "{text}"
        );
        for wrong in ["git: not found", "systemd", "memory: unknown"] {
            assert!(!text.contains(wrong), "{wrong:?} in {text}");
        }
    }

    #[test]
    fn check_host_probe_of_a_mac_shows_the_soft_cap_case_sensitivity_and_what_is_missing() {
        let mac = sambl_wire::CheckHostProbe {
            host_id: "1a2b3c4d5e6f".into(),
            destination: "albin@mac".into(),
            reachable: true,
            ok: false,
            problem: Some("albin@mac (macOS) lacks git (brew install git)".into()),
            os: Some("darwin".into()),
            case_sensitive: Some(false),
            missing: vec!["git (brew install git, or xcode-select --install)".into()],
            memory_mb: Some(16384),
            ..Default::default()
        };
        let text = probe_lines(&mac).join("\n");
        for line in [
            "host OS: macOS",
            "mode: each command runs in a process group of its own",
            "soft memory cap samples the group's RSS each second",
            "swap cannot be disabled per process",
            "base folder: on a case-INSENSITIVE volume: checks there miss file-name case errors",
            "missing: git (brew install git, or xcode-select --install)",
            "git: not found",
        ] {
            assert!(text.contains(line), "missing {line:?} in {text}");
        }
        assert!(!text.contains("systemd"), "{text}");
        let sensitive = sambl_wire::CheckHostProbe {
            case_sensitive: Some(true),
            missing: Vec::new(),
            ..mac
        };
        let text = probe_lines(&sensitive).join("\n");
        assert!(
            text.contains("base folder: on a case-sensitive volume"),
            "{text}"
        );
        assert!(!text.contains("missing:"), "{text}");
        let linux = sambl_wire::CheckHostProbe {
            reachable: true,
            os: Some("linux".into()),
            systemd: true,
            ..Default::default()
        };
        let text = probe_lines(&linux).join("\n");
        assert!(text.contains("host OS: Linux"), "{text}");
        assert!(text.contains("systemd memory caps: yes"), "{text}");
        assert!(!text.contains("base folder"), "{text}");
    }

    #[test]
    fn check_host_key_prints_the_authorized_keys_line() {
        let key = sambl_wire::CheckHostKey {
            identity_file: "C:/data/id_ed25519".into(),
            public_key: Some("ssh-ed25519 AAAA sambl-checks@pc".into()),
            authorized_keys_line: Some("restrict ssh-ed25519 AAAA sambl-checks@pc".into()),
            generated: true,
        };
        assert_eq!(
            key_lines(&key),
            [
                "generated a new key",
                "identity file: C:/data/id_ed25519",
                "public key: ssh-ed25519 AAAA sambl-checks@pc",
                "add this line to ~/.ssh/authorized_keys of the host's user:",
                "  restrict ssh-ed25519 AAAA sambl-checks@pc",
            ]
        );
    }

    #[test]
    fn check_host_disk_line_shows_use_free_and_the_last_trim() {
        assert!(disk_line(None).starts_with("remote disk: not seen yet"));
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            .to_string();
        let probed = sambl_wire::CheckHostDisk {
            free_mb: Some(40 * 1024),
            at: now.clone(),
            ..Default::default()
        };
        let line = disk_line(Some(&probed));
        assert!(
            line.starts_with("remote disk: 40.0 GiB free (")
                && line.ends_with("; not trimmed yet (hourly while it is up)"),
            "{line}"
        );
        let trimmed = sambl_wire::CheckHostDisk {
            used_mb: Some(900),
            trimmed_at: Some(now),
            removed_checkouts: 2,
            removed_cache_files: 7,
            ..probed
        };
        let line = disk_line(Some(&trimmed));
        assert!(
            line.starts_with("remote disk: 900 MiB used by Sambl, 40.0 GiB free (")
                && line.ends_with("removed 2 remote checkout(s) and 7 cache file(s)"),
            "{line}"
        );
    }
}
