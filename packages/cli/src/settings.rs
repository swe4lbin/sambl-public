//! Settings on the CLI: `sambl plan settings`, `sambl settings` and
//! `sambl workspace settings`. Each is driven by one table of its wire
//! struct's fields (`PlanSettings`, `GlobalSettings`, `WorkspaceSettings`):
//! the flag, how its value is parsed and shown, the word that clears an
//! `Option` field and the global field a plan or workspace override falls
//! back to. A field added to a wire struct needs one table entry; the
//! `every_wire_field_has_a_table_entry` test fails until it has one.

use super::{fail, has_flag, rpc_result, take_flag, testing, workspace_target, Common};
use serde_json::Value;

/// How a flag's value is parsed and shown.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Kind {
    /// `on` or `off`.
    Switch,
    /// One of the wire enum's kebab-case names.
    Choice(&'static [&'static str]),
    /// A whole number in `min..=max`.
    Number { min: u64, max: u64 },
    /// A number of MiB; also takes a size such as `8GiB`.
    Mib,
    /// A number of bytes; also takes a size such as `5GiB`.
    Bytes,
    /// A folder, made absolute against the current directory.
    Path,
    /// `HH:MM-HH:MM` in local time.
    QuietHours,
    /// Set with another verb or flag set (named), not with a flag here.
    Elsewhere(&'static str),
    /// The record's key, not a setting.
    Id,
}

/// One field of a settings struct.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Field {
    /// Wire field name; `a.b` for a field of a nested struct.
    pub key: &'static str,
    /// The flag that sets it ("" for `Elsewhere` and `Id`).
    pub flag: &'static str,
    pub kind: Kind,
    /// The word that clears it, for an `Option` field: `inherit` for an
    /// override of a global value, else `auto`, `none`, `default`, `off`.
    pub clear: Option<&'static str>,
    /// The `GlobalSettings` field an unset override falls back to.
    pub global: Option<&'static str>,
    /// Shown for a value that is unset with nothing to fall back to.
    pub unset: &'static str,
}

const fn field(key: &'static str, flag: &'static str, kind: Kind) -> Field {
    Field {
        key,
        flag,
        kind,
        clear: None,
        global: None,
        unset: "none",
    }
}

const fn elsewhere(key: &'static str, verb: &'static str) -> Field {
    field(key, "", Kind::Elsewhere(verb))
}

impl Field {
    /// An `Option` field cleared with `word`, then shown as `shown`.
    const fn clear(self, word: &'static str, shown: &'static str) -> Self {
        Field {
            clear: Some(word),
            unset: shown,
            ..self
        }
    }

    /// An override of the global field `key`; `inherit` clears it.
    const fn inherits(self, key: &'static str) -> Self {
        Field {
            clear: Some("inherit"),
            global: Some(key),
            ..self
        }
    }
}

const CLIS: Kind = Kind::Choice(&["omp", "claude"]);
/// Which agent panes wake on their own after a daemon restart.
const AFTER_RESTART: Kind = Kind::Choice(&["workers", "previous", "none"]);
/// Claude Code `--permission-mode` values Sambl pins (`ClaudePermissionMode`).
const PERMISSION_MODES: Kind = Kind::Choice(&["default"]);
/// An unset `claude_permission_mode`: no flag, Claude Code's own default.
const NO_PERMISSION_MODE: &str = "inherit";
const MINUTES: Kind = Kind::Number {
    min: 0,
    max: u32::MAX as u64,
};

/// `PlanSettings`, set with `run-set-settings`.
pub(crate) const PLAN_FIELDS: &[Field] = &[
    field(
        "granularity",
        "--granularity",
        Kind::Choice(&["broad", "balanced", "focused"]),
    ),
    field(
        "worker_assignment",
        "--worker-assignment",
        Kind::Choice(&["fresh", "reuse"]),
    ),
    field(
        "start_policy",
        "--start-policy",
        Kind::Choice(&["auto", "manual"]),
    ),
    field(
        "worktree_policy",
        "--worktree-policy",
        Kind::Choice(&["main", "isolated", "auto-when-busy"]),
    ),
    field(
        "keep_completed_workers",
        "--keep-completed-workers",
        Kind::Switch,
    ),
    field("agent_cli", "--agent-cli", CLIS).inherits("default_cli"),
    field(
        "archived_idle_sleep_minutes",
        "--archived-idle-sleep-minutes",
        MINUTES,
    )
    .inherits("archived_idle_sleep_minutes"),
    field(
        "orchestrator_idle_sleep_minutes",
        "--orchestrator-idle-sleep-minutes",
        MINUTES,
    )
    .inherits("orchestrator_idle_sleep_minutes"),
    field("after_restart", "--after-restart", AFTER_RESTART).inherits("after_restart"),
    field("memory_limit_mb", "--memory-limit-mb", Kind::Mib)
        .clear("auto", "auto")
        .inherits("memory_limit_mb"),
    field(
        "dispatch_memory_reserve_mb",
        "--dispatch-memory-reserve-mb",
        Kind::Mib,
    )
    .clear("auto", "2048")
    .inherits("dispatch_memory_reserve_mb"),
    field("worker_stall_minutes", "--worker-stall-minutes", MINUTES)
        .inherits("worker_stall_minutes"),
    field(
        "claude_skip_permissions",
        "--claude-skip-permissions",
        Kind::Switch,
    )
    .inherits("claude_skip_permissions"),
    field(
        "claude_permission_mode",
        "--claude-permission-mode",
        PERMISSION_MODES,
    )
    .clear("inherit", NO_PERMISSION_MODE)
    .inherits("claude_permission_mode"),
    field("auto_accept_stages", "--auto-accept-stages", Kind::Switch)
        .inherits("auto_accept_stages"),
    field(
        "auto_accept_knowledge",
        "--auto-accept-knowledge",
        Kind::Switch,
    )
    .inherits("auto_accept_knowledge"),
    elsewhere("testing", "sambl plan testing"),
    field(
        "max_workers",
        "--max-workers",
        Kind::Number {
            min: 1,
            max: sambl_wire::MAX_WORKERS_MAX as u64,
        },
    )
    .clear("none", "none"),
];

/// `GlobalSettings`, set with `settings-set`.
pub(crate) const GLOBAL_FIELDS: &[Field] = &[
    field("default_cli", "--default-cli", CLIS),
    field(
        "archived_idle_sleep_minutes",
        "--archived-idle-sleep-minutes",
        MINUTES,
    ),
    field(
        "orchestrator_idle_sleep_minutes",
        "--orchestrator-idle-sleep-minutes",
        MINUTES,
    ),
    field("after_restart", "--after-restart", AFTER_RESTART),
    field(
        "auto_accept_claude_trust",
        "--auto-accept-claude-trust",
        Kind::Switch,
    ),
    field("memory_limit_mb", "--memory-limit-mb", Kind::Mib).clear("auto", "auto"),
    field(
        "worker_memory_limit_mb",
        "--worker-memory-limit-mb",
        Kind::Mib,
    )
    .clear("auto", "auto"),
    field("memory_budget_mb", "--memory-budget-mb", Kind::Mib).clear("auto", "auto"),
    field(
        "dispatch_memory_reserve_mb",
        "--dispatch-memory-reserve-mb",
        Kind::Mib,
    )
    .clear("auto", "2048"),
    field(
        "worker_memory_estimate_mb",
        "--worker-memory-estimate-mb",
        Kind::Mib,
    )
    .clear("auto", "4096, at most a worker's memory cap"),
    field(
        "max_heavy_jobs",
        "--max-heavy-jobs",
        Kind::Number { min: 0, max: 64 },
    ),
    field("cache_trim_mb", "--cache-trim-mb", Kind::Mib).clear("auto", "2048"),
    field("cache_trim_idle_hours", "--cache-trim-idle-hours", MINUTES).clear("auto", "24"),
    field("worker_stall_minutes", "--worker-stall-minutes", MINUTES),
    field(
        "claude_skip_permissions",
        "--claude-skip-permissions",
        Kind::Switch,
    ),
    field(
        "claude_permission_minutes",
        "--claude-permission-minutes",
        MINUTES,
    ),
    field(
        "claude_permission_mode",
        "--claude-permission-mode",
        PERMISSION_MODES,
    )
    .clear("inherit", NO_PERMISSION_MODE),
    field("auto_accept_stages", "--auto-accept-stages", Kind::Switch),
    field(
        "auto_accept_knowledge",
        "--auto-accept-knowledge",
        Kind::Switch,
    ),
    elsewhere("testing", "the testing flags, shown below"),
    field(
        "brief_escalation_minutes",
        "--brief-escalation-minutes",
        MINUTES,
    ),
    field(
        "notifications.questions",
        "--notify-questions",
        Kind::Switch,
    ),
    field("notifications.replies", "--notify-replies", Kind::Switch),
    field("notifications.briefs", "--notify-briefs", Kind::Switch),
    field(
        "notifications.quiet_hours",
        "--quiet-hours",
        Kind::QuietHours,
    )
    .clear("off", "off"),
    field(
        "notifications.quiet_hours_blocking",
        "--quiet-hours-blocking",
        Kind::Switch,
    ),
    field(
        "notifications.fyi_digest",
        "--fyi-digest",
        Kind::Choice(&["off", "hourly", "plan-done"]),
    ),
    field("attachment_max_mb", "--attachment-max-mb", Kind::Mib).clear("auto", "25"),
    elsewhere("check_host", "sambl check-host"),
    field("cloud_workers.enabled", "--cloud-workers", Kind::Switch),
    field(
        "cloud_workers.max_parallel",
        "--cloud-max-parallel",
        CLOUD_MAX_PARALLEL,
    ),
    field(
        "cloud_workers.poll_seconds",
        "--cloud-poll-seconds",
        CLOUD_POLL_SECONDS,
    ),
];

/// Most cloud sessions at once (`CloudWorkers::max_parallel`).
const CLOUD_MAX_PARALLEL: Kind = Kind::Number { min: 1, max: 16 };
/// Seconds between looks at cloud status (`CloudWorkers::poll_seconds`).
const CLOUD_POLL_SECONDS: Kind = Kind::Number { min: 10, max: 3600 };

/// `WorkspaceSettings`; each flag's command is `workspace_command`.
pub(crate) const WORKSPACE_FIELDS: &[Field] = &[
    field("workspace_id", "", Kind::Id),
    elsewhere("base_branches", "sambl workspace base"),
    field("min_free_bytes", "--min-free-bytes", Kind::Bytes).clear("default", "5 GiB"),
    field("worktree_root", "--worktree-root", Kind::Path)
        .clear("default", "the daemon's default root"),
    field(
        "auto_accept_claude_trust",
        "--auto-accept-claude-trust",
        Kind::Switch,
    )
    .inherits("auto_accept_claude_trust"),
    elsewhere("display_name", "sambl workspace rename"),
    elsewhere("setup_commands", "sambl workspace setup"),
    elsewhere("testing", "sambl workspace testing"),
    elsewhere("plan_slider_defaults", "sambl workspace sliders"),
    elsewhere("check_host", "sambl workspace check-host"),
    field("cloud_workers.enabled", "--cloud-workers", Kind::Switch)
        .inherits("cloud_workers.enabled"),
    elsewhere(
        "cloud_workers.push_approved",
        "the push approval brief of cloud workers",
    ),
    elsewhere(
        "cloud_workers.deny_paths",
        "sambl workspace cloud --deny-paths",
    ),
    elsewhere(
        "cloud_workers.push_asked_again_at",
        "sambl workspace cloud --ask-again",
    ),
    elsewhere("production", "sambl workspace prod"),
];

/// The daemon command that stores a workspace field.
fn workspace_command(key: &str) -> Option<&'static str> {
    match key {
        "min_free_bytes" | "worktree_root" => Some("workspace-set-disk-settings"),
        "auto_accept_claude_trust" => Some("workspace-set-claude-trust"),
        "cloud_workers.enabled" => Some("workspace-set-cloud-workers"),
        _ => None,
    }
}

/// Usage text of a table's flags, e.g. `[--start-policy auto|manual]`.
pub(crate) fn usage(table: &[Field]) -> String {
    let mut parts = Vec::new();
    for field in table {
        let value = match field.kind {
            Kind::Switch => "on|off".to_string(),
            Kind::Choice(names) => names.join("|"),
            Kind::Number { min, max } if max <= u64::from(u8::MAX) => format!("<{min}-{max}>"),
            Kind::Number { .. } => "<n>".to_string(),
            Kind::Mib => "<MiB|size>".to_string(),
            Kind::Bytes => "<size>".to_string(),
            Kind::Path => "<dir>".to_string(),
            Kind::QuietHours => "<HH:MM-HH:MM>".to_string(),
            Kind::Elsewhere(_) | Kind::Id => continue,
        };
        let clear = field
            .clear
            .map(|word| format!("|{word}"))
            .unwrap_or_default();
        parts.push(format!("[{} {value}{clear}]", field.flag));
    }
    parts.join(" ")
}

/// Value at a dotted key; `None` when absent or null.
fn get<'a>(values: &'a Value, key: &str) -> Option<&'a Value> {
    let mut value = values;
    for part in key.split('.') {
        value = value.get(part)?;
    }
    (!value.is_null()).then_some(value)
}

/// Store `value` at a dotted key; null removes it (the default applies).
fn set(values: &mut Value, key: &str, value: Value) {
    if !values.is_object() {
        *values = serde_json::json!({});
    }
    let (parent, last) = match key.rsplit_once('.') {
        Some((parent, last)) => {
            let mut object = &mut *values;
            for part in parent.split('.') {
                if !object[part].is_object() {
                    object[part] = serde_json::json!({});
                }
                object = &mut object[part];
            }
            (object, last)
        }
        None => (values, key),
    };
    let object = parent.as_object_mut().expect("an object");
    if value.is_null() {
        object.remove(last);
    } else {
        object.insert(last.to_string(), value);
    }
}

/// `5GiB`, `512MiB`, `1.5G`, `4096`: bytes. Units are binary (K, M, G and T
/// with or without `iB` or `B`), no unit = `plain_unit` bytes.
pub(crate) fn parse_size(text: &str, plain_unit: u64) -> Option<u64> {
    let text = text.trim();
    let split = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.'))
        .unwrap_or(text.len());
    let (number, unit) = text.split_at(split);
    let unit = match unit.trim().to_ascii_lowercase().as_str() {
        "" => plain_unit,
        "b" => 1,
        "k" | "kb" | "kib" => 1 << 10,
        "m" | "mb" | "mib" => 1 << 20,
        "g" | "gb" | "gib" => 1 << 30,
        "t" | "tb" | "tib" => 1 << 40,
        _ => return None,
    };
    if let Ok(whole) = number.parse::<u64>() {
        return whole.checked_mul(unit);
    }
    let value = number.parse::<f64>().ok()? * unit as f64;
    (value.is_finite() && value >= 0.0 && value < u64::MAX as f64).then(|| value.round() as u64)
}

pub(crate) fn show_size(bytes: u64) -> String {
    const GIB: u64 = 1 << 30;
    const MIB: u64 = 1 << 20;
    if bytes >= GIB && bytes.is_multiple_of(GIB) {
        format!("{} GiB", bytes / GIB)
    } else if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB && bytes.is_multiple_of(MIB) {
        format!("{} MiB", bytes / MIB)
    } else {
        format!("{bytes} B")
    }
}

fn parse_clock(text: &str) -> Option<u64> {
    let (hours, minutes) = text.trim().split_once(':')?;
    let (hours, minutes) = (hours.parse::<u64>().ok()?, minutes.parse::<u64>().ok()?);
    (hours < 24 && minutes < 60).then_some(hours * 60 + minutes)
}

fn show_clock(minute: u64) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// The list in an error: `a, b or c`.
fn one_of(names: &[&str]) -> String {
    match names {
        [] => String::new(),
        [only] => only.to_string(),
        [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
    }
}

/// The stored value of one flag's text; `Null` = cleared.
fn parse_value(field: &Field, text: &str) -> Result<Value, String> {
    let text = text.trim();
    if field
        .clear
        .is_some_and(|word| text.eq_ignore_ascii_case(word))
    {
        return Ok(Value::Null);
    }
    let flag = field.flag;
    let allowed = |what: &[&str]| {
        let mut what: Vec<&str> = what.to_vec();
        what.extend(field.clear);
        format!("bad {flag} '{text}'; use {}", one_of(&what))
    };
    match field.kind {
        Kind::Switch => match text.to_ascii_lowercase().as_str() {
            "on" | "true" => Ok(true.into()),
            "off" | "false" => Ok(false.into()),
            _ => Err(allowed(&["on", "off"])),
        },
        Kind::Choice(names) => {
            let lower = text.to_ascii_lowercase();
            names
                .iter()
                .find(|name| **name == lower)
                .map(|name| Value::from(*name))
                .ok_or_else(|| allowed(names))
        }
        Kind::Number { min, max } => match text.parse::<u64>() {
            Ok(number) if (min..=max).contains(&number) => Ok(number.into()),
            _ if max <= u64::from(u8::MAX) => Err(allowed(&[&format!("{min} to {max}")])),
            _ => Err(allowed(&["a whole number"])),
        },
        Kind::Mib => match parse_size(text, 1 << 20) {
            Some(bytes) if bytes % (1 << 20) == 0 => Ok((bytes >> 20).into()),
            Some(_) => Err(format!("bad {flag} '{text}'; not a whole number of MiB")),
            None => Err(allowed(&["a number of MiB", "a size like 8GiB"])),
        },
        Kind::Bytes => parse_size(text, 1)
            .map(Value::from)
            .ok_or_else(|| allowed(&["a size like 5GiB or 512MiB"])),
        Kind::Path if text.is_empty() => Err(allowed(&["a folder"])),
        Kind::Path => std::path::absolute(text)
            .map(|path| path.to_string_lossy().into_owned().into())
            .map_err(|error| format!("bad {flag} '{text}': {error}")),
        Kind::QuietHours => text
            .split_once('-')
            .and_then(|(start, end)| Some((parse_clock(start)?, parse_clock(end)?)))
            .map(|(start, end)| serde_json::json!({"start_minute": start, "end_minute": end}))
            .ok_or_else(|| allowed(&["HH:MM-HH:MM (local time)"])),
        Kind::Elsewhere(_) | Kind::Id => Err(format!("{flag} is not a settings flag")),
    }
}

/// The changes the flags in `rest` ask for; `Null` clears a field.
pub(crate) fn parse_flags(
    table: &'static [Field],
    rest: &[String],
) -> Result<Vec<(&'static Field, Value)>, String> {
    let mut changes = Vec::new();
    for field in table.iter().filter(|field| !field.flag.is_empty()) {
        match take_flag(rest, field.flag, false) {
            Some(text) => changes.push((field, parse_value(field, &text)?)),
            None if has_flag(rest, field.flag) => {
                return Err(format!("needs '{} <value>'", field.flag))
            }
            None => {}
        }
    }
    Ok(changes)
}

/// Apply parsed changes to a stored settings object.
fn apply(settings: &mut Value, changes: &[(&'static Field, Value)]) {
    for (field, value) in changes {
        set(settings, field.key, value.clone());
    }
}

/// Which struct a table describes: its layer's name and its defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Scope {
    Plan,
    Global,
    Workspace,
}

impl Scope {
    pub(crate) fn table(self) -> &'static [Field] {
        match self {
            Scope::Plan => PLAN_FIELDS,
            Scope::Global => GLOBAL_FIELDS,
            Scope::Workspace => WORKSPACE_FIELDS,
        }
    }

    fn layer(self) -> &'static str {
        match self {
            Scope::Plan => "plan",
            Scope::Global => "global",
            Scope::Workspace => "workspace",
        }
    }

    fn defaults(self) -> Value {
        match self {
            Scope::Plan => serde_json::to_value(sambl_wire::PlanSettings::default()),
            Scope::Global => serde_json::to_value(sambl_wire::GlobalSettings::default()),
            Scope::Workspace => serde_json::to_value(sambl_wire::WorkspaceSettings::default()),
        }
        .expect("settings serialize")
    }
}

/// A field's effective value and where it comes from: the scope's own
/// layer, else (for an override) the global settings, else the default.
/// `Null` = unset with no default (shown as `Field::unset`).
fn resolve(scope: Scope, field: &Field, own: &Value, global: &Value) -> (Value, &'static str) {
    if let Some(value) = get(own, field.key) {
        return (value.clone(), scope.layer());
    }
    if let Some(key) = field.global {
        if let Some(value) = get(global, key) {
            return (value.clone(), "global");
        }
        let defaults = Scope::Global.defaults();
        return (
            get(&defaults, key).cloned().unwrap_or(Value::Null),
            "default",
        );
    }
    let defaults = scope.defaults();
    (
        get(&defaults, field.key).cloned().unwrap_or(Value::Null),
        "default",
    )
}

fn show(field: &Field, value: &Value) -> String {
    if value.is_null() {
        // A false switch may be left out of the record.
        let unset = if field.kind == Kind::Switch {
            "off"
        } else {
            field.unset
        };
        return unset.to_string();
    }
    match (field.kind, value) {
        (Kind::Switch, Value::Bool(on)) => if *on { "on" } else { "off" }.to_string(),
        (Kind::Bytes, Value::Number(bytes)) => show_size(bytes.as_u64().unwrap_or(0)),
        (Kind::QuietHours, hours) => {
            match (hours["start_minute"].as_u64(), hours["end_minute"].as_u64()) {
                (Some(start), Some(end)) if start != end => {
                    format!("{}-{}", show_clock(start), show_clock(end))
                }
                _ => "off".to_string(),
            }
        }
        (_, Value::String(text)) => text.clone(),
        (_, other) => other.to_string(),
    }
}

/// `--json` of a settings verb: the stored record, every flag field's
/// effective value and its source (`plan`, `workspace`, `global` or
/// `default`), keyed by wire name (`notifications.briefs` for nested ones).
pub(crate) fn info(scope: Scope, own: &Value, global: &Value) -> (Value, Value) {
    let mut effective = serde_json::Map::new();
    let mut sources = serde_json::Map::new();
    for field in scope.table() {
        if matches!(field.kind, Kind::Elsewhere(_) | Kind::Id) {
            continue;
        }
        let (value, source) = resolve(scope, field, own, global);
        effective.insert(field.key.into(), value);
        sources.insert(field.key.into(), source.into());
    }
    (Value::Object(effective), Value::Object(sources))
}

/// Every field, one per line: `key: value (source)`; fields set elsewhere
/// name their verb.
pub(crate) fn format_fields(scope: Scope, own: &Value, global: &Value) -> String {
    let mut out = String::new();
    for field in scope.table() {
        match field.kind {
            Kind::Id => {}
            Kind::Elsewhere(verb) => out.push_str(&format!("{}: see {verb}\n", field.key)),
            _ => {
                let (value, source) = resolve(scope, field, own, global);
                out.push_str(&format!(
                    "{}: {} ({source}){}\n",
                    field.key,
                    show(field, &value),
                    note(scope, field, own, global)
                ));
            }
        }
    }
    out
}

/// What a field's line adds after its source: a permission mode is not
/// passed while Claude Code skips permissions.
fn note(scope: Scope, field: &Field, own: &Value, global: &Value) -> &'static str {
    if field.key != "claude_permission_mode" {
        return "";
    }
    let skip = scope
        .table()
        .iter()
        .find(|field| field.key == "claude_skip_permissions");
    match skip.map(|skip| resolve(scope, skip, own, global).0) {
        Some(Value::Bool(true)) => "; skip permissions wins",
        _ => "",
    }
}

/// Fails when the daemon dropped a value it was sent (an older daemon
/// ignores fields it doesn't know).
fn check_stored(scope: Scope, stored: &Value, changes: &[(&'static Field, Value)]) {
    let defaults = scope.defaults();
    for (field, value) in changes {
        if value.is_null() || field.kind == Kind::Path {
            continue;
        }
        let kept = get(stored, field.key).or_else(|| get(&defaults, field.key));
        // A false switch may be left out (`skip_serializing_if`).
        if kept != Some(value) && !(kept.is_none() && *value == Value::Bool(false)) {
            fail(&format!(
                "the daemon did not store {}; restart it to update it",
                field.flag
            ));
        }
    }
}

fn snapshot(common: &Common) -> Value {
    super::lean_snapshot(common, false)
}

/// `sambl settings`: every `GlobalSettings` field with its value and
/// source, or change some (`settings-set` with every other value kept).
pub(crate) fn cmd_settings(args: &[String]) -> ! {
    let (common, rest) = super::parse_common(args);
    let changes = parse_flags(GLOBAL_FIELDS, &rest).unwrap_or_else(|error| fail(&error));
    let mut snap = snapshot(&common);
    let mut settings = snap["settings"].clone();
    if !settings.is_object() {
        settings = serde_json::json!({});
    }
    let testing_changed = testing::apply_global_testing(&rest, &mut settings);
    if !changes.is_empty() || testing_changed {
        apply(&mut settings, &changes);
        rpc_result(
            &common,
            serde_json::json!({"kind": "settings-set", "settings": settings}),
        );
        snap = snapshot(&common);
        check_stored(Scope::Global, &snap["settings"], &changes);
    }
    let settings = &snap["settings"];
    if common.json {
        let (effective, sources) = info(Scope::Global, settings, &Value::Null);
        let mut out = settings.clone();
        if !out.is_object() {
            out = serde_json::json!({});
        }
        out["effective"] = effective;
        out["sources"] = sources;
        println!("{out}");
    } else {
        print!(
            "{}{}{}",
            format_fields(Scope::Global, settings, &Value::Null),
            format_memory_applied(&snap["memory"]),
            testing::format_effective_testing(&testing::global_effective(settings))
        );
    }
    std::process::exit(0);
}

/// The memory caps the daemon applies now (`auto` resolved for this
/// machine), from the snapshot's `memory`.
pub(crate) fn format_memory_applied(memory: &Value) -> String {
    if !memory.is_object() {
        return String::new();
    }
    let size = |key: &str| match memory[key].as_u64().unwrap_or(0) {
        0 => "none".to_string(),
        bytes => show_size(bytes),
    };
    format!(
        "  memory caps applied: pane {}, worker {}, budget {} (RAM {}, commit limit {}; a plan's memory_limit_mb overrides both pane caps)\n",
        size("pane_limit"),
        size("worker_limit"),
        size("budget"),
        size("total_ram"),
        size("commit_limit"),
    )
}

/// `sambl plan settings`: every `PlanSettings` field with its effective
/// value and source, or change some (`run-set-settings` with every other
/// value kept).
pub(crate) fn cmd_plan_settings(common: &Common, rest: &[String], run_id: &str) -> ! {
    let changes = parse_flags(PLAN_FIELDS, rest).unwrap_or_else(|error| fail(&error));
    let find_run = |snap: &Value| -> Value {
        snap["runs"]
            .as_array()
            .and_then(|runs| runs.iter().find(|run| run["id"] == run_id))
            .cloned()
            .unwrap_or_else(|| fail(&format!("unknown run {run_id}")))
    };
    let mut snap = snapshot(common);
    if !changes.is_empty() {
        let mut settings = find_run(&snap)["settings"].clone();
        if !settings.is_object() {
            fail(&format!("run {run_id} has no settings"));
        }
        apply(&mut settings, &changes);
        rpc_result(
            common,
            serde_json::json!({"kind": "run-set-settings", "run_id": run_id, "settings": settings}),
        );
        snap = snapshot(common);
        check_stored(Scope::Plan, &find_run(&snap)["settings"], &changes);
    }
    let run = find_run(&snap);
    if common.json {
        println!("{}", plan_info(&snap, &run));
    } else {
        print!(
            "{run_id}\n{}",
            format_fields(Scope::Plan, &run["settings"], &snap["settings"])
        );
    }
    std::process::exit(0);
}

/// `plan settings --json`: the plan's stored settings, effective values and
/// their sources.
pub(crate) fn plan_info(snap: &Value, run: &Value) -> Value {
    let (effective, sources) = info(Scope::Plan, &run["settings"], &snap["settings"]);
    serde_json::json!({
        "run_id": run["id"],
        "settings": run["settings"],
        "effective": effective,
        "sources": sources,
    })
}

/// A workspace's stored settings (`{"workspace_id": ..}` when it has none).
fn workspace_record(snap: &Value, workspace_id: &str) -> Value {
    snap["workspace_settings"]
        .as_array()
        .and_then(|all| all.iter().find(|ws| ws["workspace_id"] == workspace_id))
        .cloned()
        .unwrap_or_else(|| serde_json::json!({"workspace_id": workspace_id}))
}

/// The commands that store `changes` over the record `updated` (already
/// changed): one per daemon command, with its other values kept.
fn workspace_commands(
    workspace_id: &str,
    updated: &Value,
    changes: &[(&'static Field, Value)],
) -> Vec<Value> {
    let mut kinds: Vec<&str> = Vec::new();
    for (field, _) in changes {
        let kind = workspace_command(field.key)
            .unwrap_or_else(|| fail(&format!("no command stores {}", field.flag)));
        if !kinds.contains(&kind) {
            kinds.push(kind);
        }
    }
    kinds
        .into_iter()
        .map(|kind| match kind {
            "workspace-set-disk-settings" => serde_json::json!({
                "kind": kind,
                "workspace_id": workspace_id,
                "min_free_bytes": get(updated, "min_free_bytes"),
                "worktree_root": get(updated, "worktree_root"),
            }),
            "workspace-set-cloud-workers" => serde_json::json!({
                "kind": kind,
                "workspace_id": workspace_id,
                "enabled": get(updated, "cloud_workers.enabled"),
            }),
            _ => serde_json::json!({
                "kind": kind,
                "workspace_id": workspace_id,
                "auto_accept": get(updated, "auto_accept_claude_trust"),
            }),
        })
        .collect()
}

/// `sambl workspace cloud [--root <dir> | --workspace <id>] [--deny-paths
/// <p>,<p> | --deny-paths none] [--ask-again]`: the workspace's cloud
/// worker record (on/off, push approval, deny paths), or change its deny
/// paths, or ask the push approval again after a "Not now".
pub(crate) fn cmd_workspace_cloud(common: &Common, rest: &[String]) -> ! {
    let snap = snapshot(common);
    let workspace_id = workspace_target(rest, &snap);
    let deny = take_flag(rest, "--deny-paths", false);
    let ask_again = has_flag(rest, "--ask-again");
    if let Some(deny) = deny {
        let paths: Vec<String> = if deny.trim() == "none" {
            Vec::new()
        } else {
            deny.split(',')
                .map(|path| path.trim().to_string())
                .filter(|path| !path.is_empty())
                .collect()
        };
        rpc_result(
            common,
            serde_json::json!({
                "kind": "workspace-set-cloud-deny-paths",
                "workspace_id": workspace_id,
                "deny_paths": paths,
            }),
        );
    }
    if ask_again {
        rpc_result(
            common,
            serde_json::json!({"kind": "cloud-push-ask-again", "workspace_id": workspace_id}),
        );
    }
    let snap = snapshot(common);
    let record = workspace_record(&snap, &workspace_id);
    let own = &record["cloud_workers"];
    if common.json {
        println!(
            "{}",
            serde_json::json!({"workspace_id": workspace_id, "cloud_workers": own})
        );
        std::process::exit(0);
    }
    let enabled = match own["enabled"].as_bool() {
        Some(true) => "on (workspace)".to_string(),
        Some(false) => "off (workspace)".to_string(),
        None => {
            let global = snap["settings"]["cloud_workers"]["enabled"]
                .as_bool()
                .unwrap_or(false);
            format!("{} (global)", if global { "on" } else { "off" })
        }
    };
    let approved = match own["push_approved"]["origin"].as_str() {
        Some(origin) => format!("approved for {origin}"),
        None => "not approved: a cloud step asks (approval brief)".into(),
    };
    let deny: Vec<&str> = own["deny_paths"]
        .as_array()
        .map(|paths| paths.iter().filter_map(|path| path.as_str()).collect())
        .unwrap_or_default();
    print!(
        "{workspace_id}\ncloud workers: {enabled}\npushes: {approved}\ndeny paths: {}\n",
        if deny.is_empty() {
            "none (the built-in list only)".to_string()
        } else {
            deny.join(", ")
        }
    );
    if let Some(at) = own["push_asked_again_at"].as_str() {
        println!("asked again at: {at} (epoch ms)");
    }
    std::process::exit(0);
}

/// `sambl workspace settings`: every `WorkspaceSettings` field with its
/// effective value and source, or change the ones without their own verb.
pub(crate) fn cmd_workspace_settings(common: &Common, rest: &[String]) -> ! {
    let changes = parse_flags(WORKSPACE_FIELDS, rest).unwrap_or_else(|error| fail(&error));
    let mut snap = snapshot(common);
    let workspace_id = workspace_target(rest, &snap);
    if !changes.is_empty() {
        let mut updated = workspace_record(&snap, &workspace_id);
        apply(&mut updated, &changes);
        for command in workspace_commands(&workspace_id, &updated, &changes) {
            rpc_result(common, command);
        }
        snap = snapshot(common);
        check_stored(
            Scope::Workspace,
            &workspace_record(&snap, &workspace_id),
            &changes,
        );
    }
    let record = workspace_record(&snap, &workspace_id);
    if common.json {
        let (effective, sources) = info(Scope::Workspace, &record, &snap["settings"]);
        println!(
            "{}",
            serde_json::json!({
                "workspace_id": workspace_id,
                "settings": record,
                "effective": effective,
                "sources": sources,
            })
        );
    } else {
        print!(
            "{workspace_id}\n{}",
            format_fields(Scope::Workspace, &record, &snap["settings"])
        );
    }
    std::process::exit(0);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|arg| arg.to_string()).collect()
    }

    fn find(table: &'static [Field], key: &str) -> &'static Field {
        table.iter().find(|field| field.key == key).unwrap()
    }

    /// The wire schema of a settings struct as JSON.
    fn schema<T: schemars::JsonSchema>() -> Value {
        serde_json::to_value(schemars::schema_for!(T)).unwrap()
    }

    /// Every `enum` string reachable from `node`, following `$ref`s.
    fn enum_names(root: &Value, node: &Value, out: &mut Vec<String>) {
        match node {
            Value::Object(object) => {
                if let Some(Value::String(path)) = object.get("$ref") {
                    let name = path.rsplit('/').next().unwrap();
                    enum_names(root, &root["definitions"][name], out);
                }
                if let Some(Value::Array(names)) = object.get("enum") {
                    out.extend(names.iter().filter_map(|n| n.as_str().map(String::from)));
                }
                for (key, value) in object {
                    if key != "enum" && key != "$ref" {
                        enum_names(root, value, out);
                    }
                }
            }
            Value::Array(items) => items.iter().for_each(|item| enum_names(root, item, out)),
            _ => {}
        }
    }

    /// The fields of a struct's schema, each with its own schema, named
    /// `prefix` + field name.
    fn wire_fields(node: &Value, prefix: &str) -> Vec<(String, Value)> {
        node["properties"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, schema)| (format!("{prefix}{name}"), schema.clone()))
            .collect()
    }

    fn check_table(
        table: &'static [Field],
        root: &Value,
        fields: Vec<(String, Value)>,
    ) -> Vec<String> {
        let mut missing = Vec::new();
        for (key, schema) in &fields {
            let Some(entry) = table.iter().find(|field| field.key == key) else {
                missing.push(format!("{key}: no table entry"));
                continue;
            };
            if let Kind::Choice(names) = entry.kind {
                let mut wire = Vec::new();
                enum_names(root, schema, &mut wire);
                let mut ours: Vec<String> = names.iter().map(|n| n.to_string()).collect();
                wire.sort();
                ours.sort();
                if wire != ours {
                    missing.push(format!("{key}: choices {ours:?} but the wire has {wire:?}"));
                }
            }
            let optional = schema["anyOf"]
                .as_array()
                .is_some_and(|any| any.iter().any(|s| s["type"] == "null"))
                || schema["type"]
                    .as_array()
                    .is_some_and(|types| types.iter().any(|t| t == "null"));
            if optional && entry.clear.is_none() && !matches!(entry.kind, Kind::Elsewhere(_)) {
                missing.push(format!("{key}: an Option with no word to clear it"));
            }
            if !optional && entry.clear.is_some() {
                missing.push(format!("{key}: cleared but not an Option"));
            }
        }
        for field in table {
            if !fields.iter().any(|(key, _)| key == field.key) {
                missing.push(format!("{}: not a wire field", field.key));
            }
        }
        missing
    }

    /// Point 4 of the stage: a wire field without a CLI entry (or a choice
    /// list out of step with its enum) fails here. Fields set by another
    /// verb have an `Elsewhere` entry naming it.
    #[test]
    fn every_wire_field_has_a_table_entry() {
        let plan = schema::<sambl_wire::PlanSettings>();
        let global = schema::<sambl_wire::GlobalSettings>();
        let workspace = schema::<sambl_wire::WorkspaceSettings>();
        let mut problems = check_table(PLAN_FIELDS, &plan, wire_fields(&plan, ""));
        let mut global_fields: Vec<(String, Value)> = wire_fields(&global, "")
            .into_iter()
            .filter(|(key, _)| key != "notifications" && key != "cloud_workers")
            .collect();
        global_fields.extend(wire_fields(
            &global["definitions"]["NotificationSettings"],
            "notifications.",
        ));
        global_fields.extend(wire_fields(
            &global["definitions"]["CloudWorkers"],
            "cloud_workers.",
        ));
        problems.extend(check_table(GLOBAL_FIELDS, &global, global_fields));
        let mut workspace_fields: Vec<(String, Value)> = wire_fields(&workspace, "")
            .into_iter()
            .filter(|(key, _)| key != "cloud_workers")
            .collect();
        workspace_fields.extend(wire_fields(
            &workspace["definitions"]["WorkspaceCloudWorkers"],
            "cloud_workers.",
        ));
        problems.extend(check_table(WORKSPACE_FIELDS, &workspace, workspace_fields));
        assert!(
            problems.is_empty(),
            "settings tables out of step with the wire:\n{}",
            problems.join("\n")
        );
        for field in WORKSPACE_FIELDS
            .iter()
            .filter(|field| !field.flag.is_empty())
        {
            assert!(workspace_command(field.key).is_some(), "{}", field.key);
        }
        // Unset texts that name a wire default.
        let unset = |key: &str| find(GLOBAL_FIELDS, key).unset.to_string();
        assert_eq!(
            unset("cache_trim_mb"),
            sambl_wire::DEFAULT_CACHE_TRIM_MB.to_string()
        );
        assert_eq!(
            unset("cache_trim_idle_hours"),
            sambl_wire::DEFAULT_CACHE_TRIM_IDLE_HOURS.to_string()
        );
        assert_eq!(
            unset("attachment_max_mb"),
            sambl_wire::DEFAULT_ATTACHMENT_MAX_MB.to_string()
        );
        assert_eq!(
            find(WORKSPACE_FIELDS, "min_free_bytes").unset,
            show_size(sambl_wire::DEFAULT_MIN_FREE_BYTES)
        );
    }

    #[test]
    fn plan_flags_parse_validate_and_inherit() {
        let changes = parse_flags(
            PLAN_FIELDS,
            &args(&[
                "--granularity",
                "Focused",
                "--worktree-policy",
                "auto-when-busy",
                "--keep-completed-workers",
                "on",
                "--agent-cli",
                "claude",
                "--claude-skip-permissions",
                "inherit",
                "--memory-limit-mb",
                "8GiB",
                "--max-workers",
                "none",
                "--start-policy",
                "manual",
                "--worker-assignment",
                "reuse",
                "--worker-stall-minutes",
                "0",
            ]),
        )
        .unwrap();
        let got: Vec<(&str, Value)> = changes.iter().map(|(f, v)| (f.key, v.clone())).collect();
        assert_eq!(
            got,
            [
                ("granularity", "focused".into()),
                ("worker_assignment", "reuse".into()),
                ("start_policy", "manual".into()),
                ("worktree_policy", "auto-when-busy".into()),
                ("keep_completed_workers", true.into()),
                ("agent_cli", "claude".into()),
                ("memory_limit_mb", 8192.into()),
                ("worker_stall_minutes", 0.into()),
                ("claude_skip_permissions", Value::Null),
                ("max_workers", Value::Null),
            ]
        );
        let error = |list: &[&str]| parse_flags(PLAN_FIELDS, &args(list)).unwrap_err();
        assert_eq!(
            error(&["--granularity", "tiny"]),
            "bad --granularity 'tiny'; use broad, balanced or focused"
        );
        assert_eq!(
            error(&["--agent-cli", "vim"]),
            "bad --agent-cli 'vim'; use omp, claude or inherit"
        );
        // Non-Option fields have no inherit.
        assert_eq!(
            error(&["--start-policy", "inherit"]),
            "bad --start-policy 'inherit'; use auto or manual"
        );
        assert_eq!(
            error(&["--auto-accept-stages", "maybe"]),
            "bad --auto-accept-stages 'maybe'; use on, off or inherit"
        );
        assert_eq!(
            error(&["--max-workers", "9"]),
            "bad --max-workers '9'; use 1 to 8 or none"
        );
        assert_eq!(
            error(&["--max-workers", "0"]),
            "bad --max-workers '0'; use 1 to 8 or none"
        );
        assert_eq!(
            error(&["--memory-limit-mb", "1.5MiB"]),
            "bad --memory-limit-mb '1.5MiB'; not a whole number of MiB"
        );
        assert_eq!(error(&["--granularity"]), "needs '--granularity <value>'");
        assert!(parse_flags(PLAN_FIELDS, &[]).unwrap().is_empty());

        // Applying keeps the rest and removes cleared overrides.
        let mut stored = serde_json::json!({"granularity": "balanced", "claude_skip_permissions": true, "max_workers": 3});
        apply(&mut stored, &changes);
        assert_eq!(stored["granularity"], "focused");
        assert!(stored.get("claude_skip_permissions").is_none());
        assert!(stored.get("max_workers").is_none());
        assert!(serde_json::from_value::<sambl_wire::PlanSettings>(stored).is_ok());
    }

    #[test]
    fn plan_output_shows_effective_values_and_sources() {
        let plan = serde_json::json!({
            "granularity": "focused", "worker_assignment": "fresh", "start_policy": "auto",
            "worktree_policy": "isolated", "keep_completed_workers": false,
            "auto_accept_stages": false, "max_workers": 3, "memory_limit_mb": 4096,
        });
        let global = serde_json::json!({
            "default_cli": "claude", "claude_skip_permissions": true, "auto_accept_stages": true,
            "archived_idle_sleep_minutes": 30,
        });
        assert_eq!(
            format_fields(Scope::Plan, &plan, &global),
            "granularity: focused (plan)\n\
             worker_assignment: fresh (plan)\n\
             start_policy: auto (plan)\n\
             worktree_policy: isolated (plan)\n\
             keep_completed_workers: off (plan)\n\
             agent_cli: claude (global)\n\
             archived_idle_sleep_minutes: 30 (global)\n\
             orchestrator_idle_sleep_minutes: 60 (default)\n\
             after_restart: workers (default)\n\
             memory_limit_mb: 4096 (plan)\n\
             dispatch_memory_reserve_mb: 2048 (default)\n\
             worker_stall_minutes: 10 (default)\n\
             claude_skip_permissions: on (global)\n\
             claude_permission_mode: inherit (default); skip permissions wins\n\
             auto_accept_stages: off (plan)\n\
             auto_accept_knowledge: off (default)\n\
             testing: see sambl plan testing\n\
             max_workers: 3 (plan)\n"
        );
        // A legacy plan record: defaults; an unset limit shows as none.
        let text = format_fields(Scope::Plan, &serde_json::json!({}), &serde_json::json!({}));
        assert!(
            text.starts_with("granularity: balanced (default)\n"),
            "{text}"
        );
        assert!(
            text.contains("\nmemory_limit_mb: auto (default)\n"),
            "{text}"
        );
        assert!(text.ends_with("\nmax_workers: none (default)\n"), "{text}");
        assert!(
            text.contains("\nclaude_permission_mode: inherit (default)\n"),
            "{text}"
        );

        let run = serde_json::json!({"id": "run-2", "settings": plan});
        let snap = serde_json::json!({"settings": global});
        let json = plan_info(&snap, &run);
        assert_eq!(json["run_id"], "run-2");
        assert_eq!(json["settings"]["max_workers"], 3);
        assert_eq!(json["effective"]["auto_accept_stages"], false);
        assert_eq!(json["effective"]["agent_cli"], "claude");
        assert_eq!(json["sources"]["agent_cli"], "global");
        assert_eq!(json["effective"]["max_workers"], 3);
        assert!(json["effective"].get("testing").is_none());
        assert_eq!(json["effective"]["claude_skip_permissions"], true);
        assert_eq!(json["effective"]["claude_permission_mode"], Value::Null);
        assert_eq!(
            json["effective"].as_object().unwrap().len(),
            PLAN_FIELDS.len() - 1
        );
    }

    #[test]
    fn claude_permission_mode_parses_inherits_and_yields_to_skip() {
        let mode = |table: &'static [Field], text: &str| {
            parse_flags(table, &args(&["--claude-permission-mode", text]))
                .map(|changes| changes[0].1.clone())
        };
        assert_eq!(mode(PLAN_FIELDS, "Default"), Ok("default".into()));
        assert_eq!(mode(PLAN_FIELDS, "inherit"), Ok(Value::Null));
        assert_eq!(mode(GLOBAL_FIELDS, "inherit"), Ok(Value::Null));
        assert_eq!(
            mode(GLOBAL_FIELDS, "auto"),
            Err("bad --claude-permission-mode 'auto'; use default or inherit".into())
        );
        let line = |scope: Scope, own: Value, global: Value| {
            format_fields(scope, &own, &global)
                .lines()
                .find(|line| line.starts_with("claude_permission_mode: "))
                .unwrap()
                .to_string()
        };
        let plan = serde_json::json!({"claude_permission_mode": "default"});
        let global = serde_json::json!({"claude_permission_mode": "default"});
        assert_eq!(
            line(Scope::Plan, plan, Value::Null),
            "claude_permission_mode: default (plan)"
        );
        assert_eq!(
            line(Scope::Plan, serde_json::json!({}), global.clone()),
            "claude_permission_mode: default (global)"
        );
        assert_eq!(
            line(
                Scope::Plan,
                serde_json::json!({"claude_skip_permissions": true}),
                global.clone()
            ),
            "claude_permission_mode: default (global); skip permissions wins"
        );
        assert_eq!(
            line(Scope::Global, global, Value::Null),
            "claude_permission_mode: default (global)"
        );
        // Older daemons have no field: no flag is passed.
        assert_eq!(
            line(Scope::Global, serde_json::json!({}), Value::Null),
            "claude_permission_mode: inherit (default)"
        );
        let mut stored = serde_json::json!({"claude_permission_mode": "default"});
        let changes =
            parse_flags(PLAN_FIELDS, &args(&["--claude-permission-mode", "inherit"])).unwrap();
        apply(&mut stored, &changes);
        assert!(stored.get("claude_permission_mode").is_none());
    }

    #[test]
    fn global_flags_parse_validate_and_output() {
        let changes = parse_flags(
            GLOBAL_FIELDS,
            &args(&[
                "--default-cli",
                "claude",
                "--claude-skip-permissions",
                "on",
                "--cache-trim-mb",
                "auto",
                "--memory-budget-mb",
                "8192",
                "--notify-replies",
                "off",
                "--quiet-hours",
                "22:00-07:30",
                "--fyi-digest",
                "plan-done",
                "--attachment-max-mb",
                "0",
                "--max-heavy-jobs",
                "2",
                "--dispatch-memory-reserve-mb",
                "0",
            ]),
        )
        .unwrap();
        let mut settings = serde_json::json!({"cache_trim_mb": 0, "default_cli": "omp"});
        apply(&mut settings, &changes);
        assert_eq!(
            settings,
            serde_json::json!({
                "default_cli": "claude", "claude_skip_permissions": true,
                "memory_budget_mb": 8192, "attachment_max_mb": 0,
                "max_heavy_jobs": 2, "dispatch_memory_reserve_mb": 0,
                "notifications": {
                    "replies": false, "fyi_digest": "plan-done",
                    "quiet_hours": {"start_minute": 1320, "end_minute": 450},
                },
            })
        );
        let wire: sambl_wire::GlobalSettings = serde_json::from_value(settings.clone()).unwrap();
        assert_eq!(wire.default_cli, sambl_wire::AgentCli::Claude);
        assert!(!wire.notifications.replies && wire.notifications.questions);
        let error = |list: &[&str]| parse_flags(GLOBAL_FIELDS, &args(list)).unwrap_err();
        // Global values have nothing to inherit from.
        assert_eq!(
            error(&["--auto-accept-stages", "inherit"]),
            "bad --auto-accept-stages 'inherit'; use on or off"
        );
        assert_eq!(
            error(&["--default-cli", "inherit"]),
            "bad --default-cli 'inherit'; use omp or claude"
        );
        assert_eq!(
            error(&["--quiet-hours", "25:00-07:00"]),
            "bad --quiet-hours '25:00-07:00'; use HH:MM-HH:MM (local time) or off"
        );
        assert_eq!(
            error(&["--claude-permission-minutes", "-1"]),
            "bad --claude-permission-minutes '-1'; use a whole number"
        );
        assert_eq!(
            error(&["--cache-trim-mb", "lots"]),
            "bad --cache-trim-mb 'lots'; use a number of MiB, a size like 8GiB or auto"
        );

        let text = format_fields(Scope::Global, &settings, &Value::Null);
        for line in [
            "default_cli: claude (global)\n",
            "archived_idle_sleep_minutes: 15 (default)\n",
            "memory_limit_mb: auto (default)\n",
            "memory_budget_mb: 8192 (global)\n",
            "cache_trim_mb: 2048 (default)\n",
            "claude_permission_minutes: 10 (default)\n",
            "testing: see the testing flags, shown below\n",
            "notifications.questions: on (default)\n",
            "notifications.replies: off (global)\n",
            "notifications.quiet_hours: 22:00-07:30 (global)\n",
            "notifications.quiet_hours_blocking: off (default)\n",
            "notifications.fyi_digest: plan-done (global)\n",
            "attachment_max_mb: 0 (global)\n",
            "max_heavy_jobs: 2 (global)\n",
            "dispatch_memory_reserve_mb: 0 (global)\n",
            "worker_memory_estimate_mb: 4096, at most a worker's memory cap (default)\n",
        ] {
            assert!(text.contains(line), "{line}in\n{text}");
        }
        assert_eq!(text.lines().count(), GLOBAL_FIELDS.len());
        let (effective, sources) = info(Scope::Global, &settings, &Value::Null);
        assert_eq!(effective["notifications.replies"], false);
        assert_eq!(effective["memory_limit_mb"], Value::Null);
        assert_eq!(sources["memory_limit_mb"], "default");
        assert_eq!(effective["cache_trim_mb"], Value::Null);
        assert_eq!(effective["worker_stall_minutes"], 10);
    }

    #[test]
    fn workspace_flags_parse_validate_and_output() {
        let changes = parse_flags(
            WORKSPACE_FIELDS,
            &args(&[
                "--min-free-bytes",
                "12GiB",
                "--auto-accept-claude-trust",
                "off",
            ]),
        )
        .unwrap();
        let mut record = serde_json::json!({"workspace_id": "ws", "worktree_root": "D:\\wt", "display_name": "Booking"});
        apply(&mut record, &changes);
        assert_eq!(record["min_free_bytes"], 12u64 << 30);
        assert_eq!(
            workspace_commands("ws", &record, &changes),
            [
                serde_json::json!({"kind": "workspace-set-disk-settings", "workspace_id": "ws", "min_free_bytes": 12u64 << 30, "worktree_root": "D:\\wt"}),
                serde_json::json!({"kind": "workspace-set-claude-trust", "workspace_id": "ws", "auto_accept": false}),
            ]
        );
        // Clearing one disk value keeps the other.
        let cleared =
            parse_flags(WORKSPACE_FIELDS, &args(&["--min-free-bytes", "default"])).unwrap();
        apply(&mut record, &cleared);
        assert_eq!(
            workspace_commands("ws", &record, &cleared),
            [
                serde_json::json!({"kind": "workspace-set-disk-settings", "workspace_id": "ws", "min_free_bytes": null, "worktree_root": "D:\\wt"})
            ]
        );
        let root = parse_flags(WORKSPACE_FIELDS, &args(&["--worktree-root", "wt"])).unwrap();
        assert!(std::path::Path::new(root[0].1.as_str().unwrap()).is_absolute());
        let error = |list: &[&str]| parse_flags(WORKSPACE_FIELDS, &args(list)).unwrap_err();
        assert_eq!(
            error(&["--min-free-bytes", "5 parsecs"]),
            "bad --min-free-bytes '5 parsecs'; use a size like 5GiB or 512MiB or default"
        );

        let global = serde_json::json!({"auto_accept_claude_trust": true});
        let text = format_fields(Scope::Workspace, &record, &global);
        assert_eq!(
            text,
            "base_branches: see sambl workspace base\n\
             min_free_bytes: 5 GiB (default)\n\
             worktree_root: D:\\wt (workspace)\n\
             auto_accept_claude_trust: off (workspace)\n\
             display_name: see sambl workspace rename\n\
             setup_commands: see sambl workspace setup\n\
             testing: see sambl workspace testing\n\
             plan_slider_defaults: see sambl workspace sliders\n\
             check_host: see sambl workspace check-host\n\
             cloud_workers.enabled: off (default)\n\
             cloud_workers.push_approved: see the push approval brief of cloud workers\n\
             cloud_workers.deny_paths: see sambl workspace cloud --deny-paths\n\
             cloud_workers.push_asked_again_at: see sambl workspace cloud --ask-again\n\
             production: see sambl workspace prod\n"
        );
        let fresh = format_fields(
            Scope::Workspace,
            &serde_json::json!({"workspace_id": "ws"}),
            &global,
        );
        assert!(
            fresh.contains("worktree_root: the daemon's default root (default)\n"),
            "{fresh}"
        );
        assert!(
            fresh.contains("auto_accept_claude_trust: on (global)\n"),
            "{fresh}"
        );
        let (effective, sources) = info(Scope::Workspace, &record, &global);
        assert_eq!(
            effective,
            serde_json::json!({"min_free_bytes": null, "worktree_root": "D:\\wt", "auto_accept_claude_trust": false, "cloud_workers.enabled": false})
        );
        assert_eq!(sources["min_free_bytes"], "default");
    }

    /// Cloud workers (docs/adr/009-cloud-workers.md): off by default, the
    /// machine's value with its cap and poll interval, and a workspace
    /// override that inherits it.
    #[test]
    fn cloud_worker_flags_default_override_and_inherit() {
        let empty = serde_json::json!({});
        let text = format_fields(Scope::Global, &empty, &Value::Null);
        for line in [
            "cloud_workers.enabled: off (default)\n",
            "cloud_workers.max_parallel: 2 (default)\n",
            "cloud_workers.poll_seconds: 60 (default)\n",
        ] {
            assert!(text.contains(line), "{line}in\n{text}");
        }
        let changes = parse_flags(
            GLOBAL_FIELDS,
            &args(&["--cloud-workers", "on", "--cloud-max-parallel", "1"]),
        )
        .unwrap();
        let mut global = serde_json::json!({"default_cli": "omp"});
        apply(&mut global, &changes);
        assert_eq!(
            global["cloud_workers"],
            serde_json::json!({"enabled": true, "max_parallel": 1})
        );
        let wire: sambl_wire::GlobalSettings = serde_json::from_value(global.clone()).unwrap();
        assert!(wire.cloud_workers.enabled);
        assert_eq!(wire.cloud_workers.max_parallel, 1);
        assert_eq!(
            wire.cloud_workers.poll_seconds,
            sambl_wire::DEFAULT_CLOUD_POLL_SECONDS
        );
        let error = |table, list: &[&str]| parse_flags(table, &args(list)).unwrap_err();
        assert_eq!(
            error(GLOBAL_FIELDS, &["--cloud-max-parallel", "0"]),
            "bad --cloud-max-parallel '0'; use 1 to 16"
        );
        assert_eq!(
            error(GLOBAL_FIELDS, &["--cloud-workers", "inherit"]),
            "bad --cloud-workers 'inherit'; use on or off"
        );

        // The workspace follows the machine until it says otherwise.
        let record = serde_json::json!({"workspace_id": "ws"});
        let shown = format_fields(Scope::Workspace, &record, &global);
        assert!(
            shown.contains("cloud_workers.enabled: on (global)\n"),
            "{shown}"
        );
        let off = parse_flags(WORKSPACE_FIELDS, &args(&["--cloud-workers", "off"])).unwrap();
        let mut updated = record.clone();
        apply(&mut updated, &off);
        assert_eq!(
            workspace_commands("ws", &updated, &off),
            [
                serde_json::json!({"kind": "workspace-set-cloud-workers", "workspace_id": "ws", "enabled": false})
            ]
        );
        let shown = format_fields(Scope::Workspace, &updated, &global);
        assert!(
            shown.contains("cloud_workers.enabled: off (workspace)\n"),
            "{shown}"
        );
        let inherit =
            parse_flags(WORKSPACE_FIELDS, &args(&["--cloud-workers", "inherit"])).unwrap();
        apply(&mut updated, &inherit);
        assert_eq!(
            workspace_commands("ws", &updated, &inherit),
            [
                serde_json::json!({"kind": "workspace-set-cloud-workers", "workspace_id": "ws", "enabled": null})
            ]
        );
        assert!(serde_json::from_value::<sambl_wire::WorkspaceSettings>(updated).is_ok());
    }

    #[test]
    fn sizes_parse_and_show() {
        assert_eq!(parse_size("5GiB", 1), Some(5 << 30));
        assert_eq!(parse_size("5 gb", 1), Some(5 << 30));
        assert_eq!(parse_size("1.5G", 1), Some(3 << 29));
        assert_eq!(parse_size("512MiB", 1), Some(512 << 20));
        assert_eq!(parse_size("4096", 1), Some(4096));
        assert_eq!(parse_size("4096", 1 << 20), Some(4096 << 20));
        assert_eq!(parse_size("5 parsecs", 1), None);
        assert_eq!(parse_size("", 1), None);
        assert_eq!(show_size(5 << 30), "5 GiB");
        assert_eq!(show_size(3 << 29), "1.5 GiB");
        assert_eq!(show_size(512 << 20), "512 MiB");
        assert_eq!(show_size(1000), "1000 B");
    }

    #[test]
    fn usage_lists_every_flag_from_the_tables() {
        let plan = usage(PLAN_FIELDS);
        assert!(
            plan.starts_with(
                "[--granularity broad|balanced|focused] [--worker-assignment fresh|reuse]"
            ),
            "{plan}"
        );
        assert!(plan.contains("[--agent-cli omp|claude|inherit]"), "{plan}");
        assert!(plan.ends_with("[--max-workers <1-8>|none]"), "{plan}");
        assert!(usage(GLOBAL_FIELDS).contains("[--quiet-hours <HH:MM-HH:MM>|off]"));
        assert_eq!(
            usage(WORKSPACE_FIELDS),
            "[--min-free-bytes <size>|default] [--worktree-root <dir>|default] [--auto-accept-claude-trust on|off|inherit] [--cloud-workers on|off|inherit]"
        );
    }

    #[test]
    fn memory_applied_line() {
        let gib = 1u64 << 30;
        let memory = serde_json::json!({
            "total_ram": 14 * gib, "commit_limit": 40 * gib,
            "pane_limit": 14 * gib, "worker_limit": 10 * gib, "budget": 0,
        });
        assert_eq!(
            format_memory_applied(&memory),
            "  memory caps applied: pane 14 GiB, worker 10 GiB, budget none (RAM 14 GiB, commit limit 40 GiB; a plan's memory_limit_mb overrides both pane caps)\n"
        );
        assert_eq!(format_memory_applied(&Value::Null), "");
    }
}
