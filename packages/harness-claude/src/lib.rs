//! Sole Claude Code adapter. Grounded in Claude Code 2.1:
//! `claude [flags] [prompt]` with `--session-id <uuid>`, `--resume <uuid>`,
//! `--append-system-prompt <text>` and `--allowedTools <rules...>`.
//! Sessions get a daemon-minted UUID at launch, so restart recovery resumes
//! the exact conversation instead of discovering or guessing one.

use std::path::{Path, PathBuf};

pub mod limit;
pub mod permission;
pub mod usage;

/// `NativeSessionRef::provider` for Claude Code sessions.
pub const PROVIDER: &str = "claude";

/// Appends to (never replaces) Claude Code's own system prompt.
pub const SYSTEM_PROMPT_FLAG: &str = "--append-system-prompt";

/// Variables scoped to an enclosing Claude Code session. Inherited (e.g.
/// the daemon was started from a Claude Code terminal), they make a child
/// act as that session's nested helper, which among other things turns
/// transcript saving off and so breaks `--resume`. Sambl sessions are
/// independent, so these are dropped; user preferences such as
/// `ANTHROPIC_*` or `CLAUDE_CONFIG_DIR` pass through (the default Claude
/// account's folder; a pane on another account gets its own set).
pub const PARENT_SESSION_ENV: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_CODE_CHILD_SESSION",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_SESSION_ATTENDED",
    "CLAUDE_CODE_EXECPATH",
    "CLAUDE_CODE_MESSAGING_SOCKET",
    "CLAUDE_CODE_MESSAGING_TOKEN",
    "CLAUDE_PID",
];

/// Turns off Claude Code's prompt suggestions: the dim next prompt it
/// offers in its empty input box after a turn. Only for panes nobody types
/// in (workers, orchestrators); a person's session keeps them.
pub const NO_PROMPT_SUGGESTIONS_ENV: (&str, &str) =
    ("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION", "false");

/// Leading argv for a launch. `--allowedTools` is variadic, so the session
/// flag must follow it to terminate the list before free-form args/prompts.
/// `allow_sambl` pre-approves only the `sambl` coordination CLI, so
/// Sambl sessions never stall on their own callbacks; every
/// other tool follows the user's own Claude Code permission settings.
pub fn launch_argv(session: Session<'_>, allow_sambl: bool) -> Vec<String> {
    let mut argv = if allow_sambl {
        sambl_permission_argv()
    } else {
        Vec::new()
    };
    match session {
        Session::Fresh(id) => argv.extend(["--session-id".into(), id.into()]),
        Session::Resume(id) => argv.extend(["--resume".into(), id.into()]),
        Session::Fork { id, from } => argv.extend([
            "--session-id".into(),
            id.into(),
            FORK_SESSION_FLAG.into(),
            "--resume".into(),
            from.into(),
        ]),
    }
    argv
}

/// With `--resume`, continues the conversation as a new session (the one
/// `--session-id` names) instead of appending to the resumed one.
pub const FORK_SESSION_FLAG: &str = "--fork-session";

/// Bypasses every permission prompt. Opt-in through Sambl settings only.
pub const SKIP_PERMISSIONS_FLAG: &str = "--dangerously-skip-permissions";

/// Starts the session in the given permission mode, over the user's own
/// default (which can be "auto"). Claude Code 2.1.283 takes `default`
/// although its help lists `manual`: the footer then reads "manual mode on".
pub const PERMISSION_MODE_FLAG: &str = "--permission-mode";

/// Pre-approval for the `sambl` coordination CLI. Variadic: must be
/// followed by another flag (e.g. `--session-id`/`--resume`), never a prompt.
pub fn sambl_permission_argv() -> Vec<String> {
    allowed_tools_argv(true, &[])
}

/// `--allowedTools` with `Bash(sambl:*)` (when `allow_sambl`) and the
/// session's own rules ("Always allow" answers on its permission briefs);
/// empty when there is nothing to allow. Variadic like
/// [`sambl_permission_argv`].
pub fn allowed_tools_argv(allow_sambl: bool, rules: &[String]) -> Vec<String> {
    let rules: Vec<String> = allow_sambl
        .then(|| "Bash(sambl:*)".to_string())
        .into_iter()
        .chain(
            rules
                .iter()
                .filter(|rule| permission::valid_rule(rule))
                .cloned(),
        )
        .collect();
    if rules.is_empty() {
        return Vec::new();
    }
    std::iter::once("--allowedTools".to_string())
        .chain(rules)
        .collect()
}

/// Loads extra settings for one launch only (a file path or a JSON string).
pub const SETTINGS_FLAG: &str = "--settings";

/// What the turn-end hooks run: `sambl agent waiting` reads the hook's JSON
/// from stdin and reports the last assistant message to the daemon. It
/// inherits `SAMBL_*` and the pane PATH from the Claude Code process.
pub const WAITING_COMMAND: &str = "sambl agent waiting";

/// What the PermissionRequest hook runs: `sambl brief permission` reads
/// the hook's JSON from stdin, raises a permission brief, waits for its
/// answer and prints the decision ([`permission`]).
pub const PERMISSION_COMMAND: &str = "sambl brief permission";

/// What the UserPromptSubmit hook runs: `sambl agent digest` takes the
/// agent's pending knowledge digest from the daemon and prints it as the
/// hook's additional context ([`context_hook_output`]), or nothing.
pub const DIGEST_COMMAND: &str = "sambl agent digest";

/// `StopFailure` errors other than `rate_limit` (Claude Code 2.1.283): the
/// turn ended without an answer, reported as a plain turn end.
pub const STOP_FAILURE_ERRORS: [&str; 12] = [
    "overloaded",
    "authentication_failed",
    "oauth_org_not_allowed",
    "account_on_hold",
    "verification_required",
    "billing_error",
    "invalid_request",
    "model_not_found",
    "server_error",
    "max_output_tokens",
    "cloud_credential_error",
    "unknown",
];

/// Seconds Claude Code gives the permission hook beyond the brief's own
/// timeout, so the command always ends (and defers) before it is killed.
const PERMISSION_HOOK_SLACK_SECS: u64 = 60;

/// Per-session settings that register Claude Code's hooks. Passed inline
/// with `--settings` on every launch and resume of a Sambl pane, so they
/// apply to that session only: nothing is ever written to the user's
/// `~/.claude/settings.json` (or any other settings file), and hooks the
/// user has there still run next to these.
///
/// `permission_timeout_secs`: register the PermissionRequest hook, whose
/// brief waits that long for an answer. `None` when the session skips
/// permissions (`--dangerously-skip-permissions`) or permission briefs
/// are off.
///
/// Hook contract, checked against Claude Code 2.1.283 (the hook input
/// schemas and hook output validation bundled in its claude.exe):
/// - Every hook gets JSON on stdin with `session_id`, `transcript_path`,
///   `cwd` and `hook_event_name`. A hook's `timeout` is in seconds.
/// - `Stop` (the main agent finished its turn) adds `stop_hook_active` and
///   an optional `last_assistant_message` ("Text content of the last
///   assistant message before stopping"). Exit 0 with no output lets it
///   stop; exit 2 would block the stop, which the command never does.
/// - `Notification` adds `message`, optional `title` and
///   `notification_type`; the matcher selects the type. `idle_prompt`
///   ("Claude is waiting for your input") fires once the prompt has been
///   idle for a while after a turn. Other types (`permission_prompt`,
///   `elicitation_dialog`, ...) are Claude Code dialogs, which the daemon's
///   dialog watch handles.
/// - `PermissionRequest` runs when Claude Code would ask for a tool's
///   permission (no matcher: every tool). It adds `tool_name`,
///   `tool_input` and optional `permission_suggestions` (the
///   `{"type":"addRules","rules":[{"toolName","ruleContent"}],
///   "behavior":"allow","destination":...}` updates its own "don't ask
///   again" option would apply). Its stdout decides with
///   `{"hookSpecificOutput":{"hookEventName":"PermissionRequest",
///   "decision":{"behavior":"allow","updatedPermissions":[...]}}}` or
///   `{"behavior":"deny","message":"...","interrupt":false}`; exit 0 with
///   no output (or a non-blocking error exit) leaves the prompt to the
///   terminal. The terminal prompt can be answered meanwhile; the hook is
///   then cancelled. Never exit 2. `PreToolUse` with `permissionDecision`
///   is not used: it runs for every tool call, including those Claude Code
///   would allow on its own.
/// - `UserPromptSubmit` runs when a prompt is submitted, before Claude
///   sees it; it adds `prompt`. Its stdout
///   `{"hookSpecificOutput":{"hookEventName":"UserPromptSubmit",
///   "additionalContext":"..."}}` reaches the model as context next to the
///   prompt, not as a turn of the conversation; no output adds nothing.
///   Sambl's knowledge digest arrives this way. `PostToolUse` takes the same
///   output but runs after every tool call: not registered (a process per
///   tool call; the agent's next `sambl` command prints the digest anyway).
/// - `StopFailure` fires instead of `Stop` when an API error ended the
///   turn (fire-and-forget: its output and exit code are ignored). It adds
///   `error` (the matcher field: [`STOP_FAILURE_ERRORS`] or `rate_limit`),
///   optional `error_details` and `last_assistant_message`. `rate_limit` is
///   a usage limit: `--event limit` reports the window and reset
///   ([`limit`]); the other errors end the turn like `Stop` (`--event
///   failure`). Without it a pane at its limit sent no turn end at all.
/// - Transcript lines are JSON objects; assistant turns have
///   `"type":"assistant"` and `message.content` blocks, text in
///   `{"type":"text","text":...}`.
pub fn session_hooks_settings(permission_timeout_secs: Option<u64>) -> String {
    let command = |command: String, timeout: u64| serde_json::json!({ "hooks": [{ "type": "command", "command": command, "timeout": timeout }] });
    let matching = |matcher: &str, event: &str| {
        let mut hook = command(format!("{WAITING_COMMAND} --event {event}"), 15);
        hook["matcher"] = matcher.into();
        hook
    };
    let mut hooks = serde_json::json!({
        "Stop": [command(format!("{WAITING_COMMAND} --event stop"), 15)],
        "StopFailure": [
            matching("rate_limit", "limit"),
            matching(&STOP_FAILURE_ERRORS.join("|"), "failure"),
        ],
        "Notification": [matching("idle_prompt", "idle")],
        "UserPromptSubmit": [command(DIGEST_COMMAND.into(), 15)],
    });
    if let Some(secs) = permission_timeout_secs {
        hooks["PermissionRequest"] = serde_json::json!([command(
            format!("{PERMISSION_COMMAND} --timeout {secs}"),
            secs + PERMISSION_HOOK_SLACK_SECS
        )]);
    }
    serde_json::json!({ "hooks": hooks }).to_string()
}

/// A hook's stdout that hands `context` to the model as additional context
/// (`UserPromptSubmit`, `PostToolUse`): never a turn of its own.
pub fn context_hook_output(event: &str, context: &str) -> String {
    serde_json::json!({
        "hookSpecificOutput": { "hookEventName": event, "additionalContext": context }
    })
    .to_string()
}

/// `--settings <json>` with the session's hooks, for launches and resumes
/// whose pane has `sambl` on PATH.
pub fn session_hooks_argv(permission_timeout_secs: Option<u64>) -> Vec<String> {
    vec![
        SETTINGS_FLAG.into(),
        session_hooks_settings(permission_timeout_secs),
    ]
}

/// `argv` with [`session_hooks_argv`] in front. Claude Code keeps only the
/// last `--settings` it is given (checked against 2.1.283), so a
/// `--settings` already in `argv` (a role pane's settings file, or inline
/// JSON) is taken out and its keys merged into the hooks settings, the
/// session's hooks winning. Settings that cannot be read are dropped: the
/// hooks matter more.
///
/// `status_line`: add Sambl's usage statusLine ([`usage::status_line_setting`],
/// it needs `SAMBL_USAGE_DIR` and `SAMBL_AGENT_ID` in the pane's
/// environment). The caller leaves it out when the user's own settings
/// define a statusLine ([`usage::user_status_line`]): `--settings` would
/// replace theirs.
pub fn with_session_hooks(
    mut argv: Vec<String>,
    permission_timeout_secs: Option<u64>,
    status_line: bool,
) -> Vec<String> {
    let mut settings: serde_json::Value =
        serde_json::from_str(&session_hooks_settings(permission_timeout_secs))
            .unwrap_or_else(|_| serde_json::json!({}));
    while let Some(at) = argv
        .iter()
        .position(|arg| arg == SETTINGS_FLAG)
        .filter(|at| at + 1 < argv.len())
    {
        let value = argv.drain(at..at + 2).nth(1).unwrap_or_default();
        let text = if value.trim_start().starts_with('{') {
            Some(value)
        } else {
            std::fs::read_to_string(&value).ok()
        };
        let extra = text.and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
        if let Some(serde_json::Value::Object(extra)) = extra {
            for (key, value) in extra {
                if key != "hooks" {
                    settings[key] = value;
                }
            }
        }
    }
    if status_line {
        settings["statusLine"] = usage::status_line_setting();
    }
    argv.splice(0..0, [SETTINGS_FLAG.to_string(), settings.to_string()]);
    argv
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Session<'a> {
    /// Start a new conversation under this daemon-minted ID.
    Fresh(&'a str),
    /// Continue an existing conversation through the official flag.
    Resume(&'a str),
    /// Continue the conversation in transcript `from` (an absolute `.jsonl`
    /// path, possibly in another account's config folder) as the new
    /// session `id` in this launch's folder: `--fork-session` leaves
    /// `from` as it was. How Claude Code itself launches its background
    /// sessions (docs/investigations/2026-12-multi-account.md, section 3).
    Fork { id: &'a str, from: &'a str },
}

/// Whether `path` can be handed to `--resume` as a transcript file: Claude
/// Code takes an absolute path ending in `.jsonl` as a file to load rather
/// than a session ID.
pub fn fork_source_ok(path: &str) -> bool {
    let file = Path::new(path);
    file.is_absolute()
        && path.ends_with(".jsonl")
        && file
            .file_stem()
            .and_then(|stem| stem.to_str())
            .is_some_and(valid_session_id)
}

/// Canonical lowercase/uppercase hyphenated UUID; nothing else is ever
/// passed to `--session-id`/`--resume` or used as a file name.
pub fn valid_session_id(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(index, byte)| {
            if [8, 13, 18, 23].contains(&index) {
                byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

/// Random (v4) UUID without an extra dependency. Uniqueness, not secrecy,
/// is required: IDs only name local transcripts.
pub fn new_session_id() -> String {
    use std::hash::{BuildHasher, Hasher};
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let count = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let mut bytes = [0u8; 16];
    for (index, chunk) in bytes.chunks_mut(8).enumerate() {
        let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
        hasher.write_u64(count);
        hasher.write_u128(nanos);
        hasher.write_u32(std::process::id());
        hasher.write_usize(index);
        chunk.copy_from_slice(&hasher.finish().to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..]
    )
}

/// Claude Code's config folder variable: one folder per Claude account,
/// each with its own login. The default account runs without it.
pub const CONFIG_DIR_ENV: &str = "CLAUDE_CONFIG_DIR";

/// Claude Code's config root: `CLAUDE_CONFIG_DIR`, else `~/.claude`. The
/// default account's folder, in what this process sees.
pub fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(CONFIG_DIR_ENV).filter(|dir| !dir.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" })
        .filter(|home| !home.is_empty())
        .map(|home| PathBuf::from(home).join(".claude"))
}

/// Whether a transcript for `session_id` was ever written. Claude Code keys
/// its project folders by an encoding of the cwd; scanning every project
/// avoids depending on that encoding. Claude writes the transcript lazily
/// (on the first exchange), so absence means there is nothing to resume.
pub fn transcript_exists(config_dir: &Path, session_id: &str) -> bool {
    transcript_path(config_dir, session_id).is_some()
}

/// The transcript of `session_id`, once Claude Code wrote one.
pub fn transcript_path(config_dir: &Path, session_id: &str) -> Option<PathBuf> {
    if !valid_session_id(session_id) {
        return None;
    }
    let file = format!("{session_id}.jsonl");
    std::fs::read_dir(config_dir.join("projects"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|project| project.path().join(&file))
        .find(|path| path.is_file())
}

/// The prompts Claude Code took in the last `max_bytes` of a transcript
/// (2.1.283 lines), oldest first: each one submitted while idle (a user
/// line with text), or while a turn ran (`queue-operation` enqueue).
/// Tool results are no prompts.
pub fn recent_prompts(path: &Path, max_bytes: u64) -> Vec<String> {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return Vec::new();
    };
    let len = file.metadata().map_or(0, |meta| meta.len());
    let from = len.saturating_sub(max_bytes);
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(from)).is_err() || file.read_to_end(&mut bytes).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&bytes);
    let mut lines = text.lines();
    if from > 0 {
        // Cut mid-line.
        lines.next();
    }
    let mut prompts = Vec::new();
    // Only the lines that can hold one are parsed: tool output is long.
    for line in lines.filter(|line| line.contains(r#""user""#) || line.contains("enqueue")) {
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        match entry["type"].as_str() {
            Some("queue-operation") if entry["operation"] == "enqueue" => {
                if let Some(content) = entry["content"].as_str() {
                    prompts.push(content.to_string());
                }
            }
            Some("user") => match &entry["message"]["content"] {
                serde_json::Value::String(content) => prompts.push(content.clone()),
                serde_json::Value::Array(blocks) => prompts.extend(
                    blocks
                        .iter()
                        .filter(|block| block["type"] == "text")
                        .filter_map(|block| block["text"].as_str().map(str::to_string)),
                ),
                _ => {}
            },
            _ => {}
        }
    }
    prompts
}

/// Executable to spawn for `claude`. On Windows the npm install exposes a
/// `claude.cmd` shim that forwards `%*` through `cmd.exe`, which would
/// reinterpret quotes, `<`, `>`, `&` and `%` in prompts and stage specs.
/// Only a real `.exe` is ever returned there: an explicit override, one on
/// PATH, or the binary the npm shim itself launches.
pub fn resolve_executable(
    path_var: &std::ffi::OsStr,
    configured: Option<&std::ffi::OsStr>,
) -> Result<PathBuf, String> {
    if let Some(configured) = configured.filter(|value| !value.is_empty()) {
        let path = PathBuf::from(configured);
        if !path.is_file() {
            return Err(format!(
                "SAMBL_CLAUDE_BIN={} is not a file; point it at the Claude Code executable",
                path.display()
            ));
        }
        if cfg!(windows)
            && !path
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("exe"))
        {
            return Err(format!(
                "SAMBL_CLAUDE_BIN={} must be claude.exe; script shims cannot pass prompts safely",
                path.display()
            ));
        }
        return Ok(path);
    }
    if !cfg!(windows) {
        // execve takes argv verbatim; the platform PATH search is exact.
        return Ok(PathBuf::from("claude"));
    }
    let dirs: Vec<PathBuf> = std::env::split_paths(path_var).collect();
    if let Some(exe) = dirs
        .iter()
        .map(|dir| dir.join("claude.exe"))
        .find(|path| path.is_file())
    {
        return Ok(exe);
    }
    if let Some(exe) = dirs
        .iter()
        .filter(|dir| dir.join("claude.cmd").is_file())
        .map(|dir| {
            dir.join("node_modules")
                .join("@anthropic-ai")
                .join("claude-code")
                .join("bin")
                .join("claude.exe")
        })
        .find(|path| path.is_file())
    {
        return Ok(exe);
    }
    Err("Claude Code executable (claude.exe) not found on PATH or behind the npm claude.cmd shim; install Claude Code or set SAMBL_CLAUDE_BIN to claude.exe".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> sambl_natives::scratch::TempGuard {
        sambl_natives::scratch::TempGuard::unique(&format!("harness-claude-{name}"))
    }

    #[test]
    fn session_ids_are_unique_v4_uuids() {
        let a = new_session_id();
        let b = new_session_id();
        assert_ne!(a, b);
        for id in [&a, &b] {
            assert!(valid_session_id(id), "{id}");
            assert_eq!(&id[14..15], "4", "{id}");
            assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"), "{id}");
        }
        assert!(!valid_session_id("../../etc/passwd"));
        assert!(!valid_session_id(&format!("{a} ")));
        assert!(!valid_session_id(&a.replace('-', "_")));
    }

    #[test]
    fn session_flag_terminates_variadic_allowed_tools() {
        assert_eq!(
            launch_argv(Session::Fresh("id"), true),
            vec!["--allowedTools", "Bash(sambl:*)", "--session-id", "id"]
        );
        assert_eq!(
            launch_argv(Session::Resume("id"), false),
            vec!["--resume", "id"]
        );
        let from = if cfg!(windows) {
            r"C:\Users\u\.claude\projects\p\0d0f9ddc-6f0a-4e1c-9b8a-2b3c4d5e6f70.jsonl"
        } else {
            "/home/u/.claude/projects/p/0d0f9ddc-6f0a-4e1c-9b8a-2b3c4d5e6f70.jsonl"
        };
        assert_eq!(
            launch_argv(Session::Fork { id: "new", from }, false),
            ["--session-id", "new", "--fork-session", "--resume", from]
        );
        assert!(fork_source_ok(from));
        assert!(!fork_source_ok(
            "projects/p/0d0f9ddc-6f0a-4e1c-9b8a-2b3c4d5e6f70.jsonl"
        ));
        assert!(!fork_source_ok(&from.replace(".jsonl", ".json")));
        assert!(!fork_source_ok(&from.replace("0d0f9ddc", "not-an-id")));
        // The session's own rules follow sambl's; unsafe ones are dropped.
        assert_eq!(
            allowed_tools_argv(true, &["Bash(npm test:*)".into(), "--evil".into()]),
            vec!["--allowedTools", "Bash(sambl:*)", "Bash(npm test:*)"]
        );
        assert!(allowed_tools_argv(false, &[]).is_empty());
    }

    /// The digest hook's output is the shape Claude Code 2.1.283 validates
    /// for UserPromptSubmit (`hookSpecificOutput` with `hookEventName` and
    /// `additionalContext`, a string), with the text as it was.
    #[test]
    fn context_hook_output_matches_claude_codes_hook_schema() {
        let text = "[Sambl knowledge] 1 entry changed: [kn-1] \"Quoted\" title.";
        let parsed: serde_json::Value =
            serde_json::from_str(&context_hook_output("UserPromptSubmit", text)).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({"hookSpecificOutput":{
                "hookEventName":"UserPromptSubmit",
                "additionalContext":text
            }})
        );
    }

    /// The hooks are one launch's inline settings, never a file: the
    /// user's global Claude settings stay untouched. The permission hook is
    /// there only when asked for, with Claude Code's timeout past the
    /// brief's.
    #[test]
    fn session_hooks_are_inline_per_session_settings() {
        let argv = session_hooks_argv(None);
        assert_eq!(argv.len(), 2);
        assert_eq!(argv[0], "--settings");
        let json = &argv[1];
        let parsed: serde_json::Value = serde_json::from_str(json).unwrap();
        assert_eq!(
            parsed,
            serde_json::json!({"hooks":{
                "Stop":[{"hooks":[{"type":"command","command":"sambl agent waiting --event stop","timeout":15}]}],
                "StopFailure":[
                    {"matcher":"rate_limit","hooks":[{"type":"command","command":"sambl agent waiting --event limit","timeout":15}]},
                    {"matcher":"overloaded|authentication_failed|oauth_org_not_allowed|account_on_hold|verification_required|billing_error|invalid_request|model_not_found|server_error|max_output_tokens|cloud_credential_error|unknown",
                     "hooks":[{"type":"command","command":"sambl agent waiting --event failure","timeout":15}]}
                ],
                "Notification":[{"matcher":"idle_prompt","hooks":[{"type":"command","command":"sambl agent waiting --event idle","timeout":15}]}],
                "UserPromptSubmit":[{"hooks":[{"type":"command","command":"sambl agent digest","timeout":15}]}]
            }})
        );
        // A usage limit is never also a plain failure: the matchers are
        // exact names, the limit's only in the first.
        assert!(!STOP_FAILURE_ERRORS.contains(&"rate_limit"));
        let with: serde_json::Value =
            serde_json::from_str(&session_hooks_settings(Some(600))).unwrap();
        assert_eq!(
            with["hooks"]["PermissionRequest"],
            serde_json::json!([{"hooks":[{"type":"command","command":"sambl brief permission --timeout 600","timeout":660}]}])
        );
        // No path: nothing under the Claude config dir is referenced.
        if let Some(dir) = config_dir() {
            assert!(!json.contains(&*dir.to_string_lossy()), "{json}");
        }
        assert!(!json.contains("settings.json"), "{json}");
    }

    /// A role pane's own `--settings` file (its shared memory folder) is
    /// merged into the one `--settings` with the hooks: Claude Code keeps
    /// only the last flag.
    #[test]
    fn a_settings_file_in_argv_merges_into_the_hooks_settings() {
        let root = temp("merge-settings");
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("claude-settings.json");
        std::fs::write(
            &file,
            r#"{"autoMemoryDirectory":"C:/m/memory","hooks":{"Stop":[]}}"#,
        )
        .unwrap();
        let argv = vec![
            "--model".to_string(),
            "opus".into(),
            "--settings".into(),
            file.to_string_lossy().into_owned(),
            "brief".into(),
        ];
        let merged = with_session_hooks(argv, None, false);
        assert_eq!(merged.iter().filter(|arg| *arg == "--settings").count(), 1);
        assert_eq!(merged[0], "--settings");
        assert_eq!(&merged[2..], ["--model", "opus", "brief"]);
        let mut expected: serde_json::Value =
            serde_json::from_str(&session_hooks_settings(None)).unwrap();
        expected["autoMemoryDirectory"] = "C:/m/memory".into();
        let merged_settings = serde_json::from_str::<serde_json::Value>(&merged[1]).unwrap();
        assert_eq!(merged_settings, expected);
        // The limit hook survives the merge: the file's own hooks never
        // replace the session's.
        assert_eq!(
            merged_settings["hooks"]["StopFailure"][0]["matcher"],
            "rate_limit"
        );
        assert_eq!(
            merged_settings["hooks"]["StopFailure"][0]["hooks"][0]["command"],
            "sambl agent waiting --event limit"
        );
        // Without one it is session_hooks_argv in front; an unreadable file
        // is dropped and the hooks stay.
        assert_eq!(
            with_session_hooks(vec!["x".into()], Some(60), false),
            [session_hooks_argv(Some(60)), vec!["x".to_string()]].concat()
        );
        let missing = root.join("missing.json").to_string_lossy().into_owned();
        assert_eq!(
            with_session_hooks(vec!["--settings".into(), missing], None, false),
            session_hooks_argv(None)
        );
        // The usage statusLine rides in the same settings, over a merged
        // file's own.
        let with_line = with_session_hooks(
            vec![
                "--settings".into(),
                r#"{"statusLine":{"type":"command","command":"x"}}"#.into(),
            ],
            None,
            true,
        );
        assert_eq!(with_line.len(), 2);
        let settings = serde_json::from_str::<serde_json::Value>(&with_line[1]).unwrap();
        assert_eq!(settings["statusLine"], usage::status_line_setting());
        assert_eq!(
            settings["hooks"]["Stop"][0]["hooks"][0]["command"],
            "sambl agent waiting --event stop"
        );
    }

    #[test]
    fn transcript_lookup_scans_every_project_and_rejects_unsafe_ids() {
        let root = temp("transcripts");
        let id = new_session_id();
        assert!(!transcript_exists(&root, &id));
        let project = root.join("projects").join("C--some-workspace");
        std::fs::create_dir_all(&project).unwrap();
        assert!(!transcript_exists(&root, &id));
        std::fs::write(project.join(format!("{id}.jsonl")), "{}\n").unwrap();
        assert!(transcript_exists(&root, &id));
        assert_eq!(
            transcript_path(&root, &id),
            Some(project.join(format!("{id}.jsonl")))
        );
        assert!(!transcript_exists(&root, "../projects"));
    }

    /// Claude Code 2.1.283 transcript lines: a prompt sent while idle, one
    /// queued mid-turn, a tool result, an assistant line.
    #[test]
    fn recent_prompts_are_sent_and_queued_ones_not_tool_results() {
        let root = temp("prompts");
        let path = root.join("t.jsonl");
        let lines = [
            r#"{"type":"user","message":{"role":"user","content":"is this landed?"}}"#,
            r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"Yes."}]}}"#,
            r#"{"type":"queue-operation","operation":"enqueue","content":"[Sambl message m-1] note\nbody"}"#,
            r#"{"type":"queue-operation","operation":"dequeue"}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"tool_use_id":"t","type":"tool_result","content":"ok"}]}}"#,
            r#"{"type":"user","message":{"role":"user","content":[{"type":"text","text":"Answer to your brief"}]}}"#,
        ];
        std::fs::write(&path, lines.join("\n")).unwrap();
        assert_eq!(
            recent_prompts(&path, 1 << 20),
            [
                "is this landed?",
                "[Sambl message m-1] note\nbody",
                "Answer to your brief"
            ]
        );
        // Only the tail is read; its first, cut line is skipped.
        let tail = lines[5].len() as u64 + 3;
        assert_eq!(recent_prompts(&path, tail), ["Answer to your brief"]);
        assert!(recent_prompts(&root.join("missing.jsonl"), 1 << 20).is_empty());
    }

    #[test]
    fn configured_executable_must_exist() {
        let root = temp("configured");
        let missing = root.join("claude.exe");
        let error =
            resolve_executable(std::ffi::OsStr::new(""), Some(missing.as_os_str())).unwrap_err();
        assert!(error.contains("SAMBL_CLAUDE_BIN"), "{error}");
        std::fs::write(&missing, b"bin").unwrap();
        assert_eq!(
            resolve_executable(std::ffi::OsStr::new(""), Some(missing.as_os_str())).unwrap(),
            missing
        );
    }

    #[cfg(windows)]
    #[test]
    fn windows_resolution_never_returns_a_script_shim() {
        let root = temp("windows");
        let npm = root.join("npm");
        let native = root.join("native");
        std::fs::create_dir_all(&npm).unwrap();
        std::fs::create_dir_all(&native).unwrap();
        std::fs::write(npm.join("claude.cmd"), b"@echo off").unwrap();
        let path = std::env::join_paths([&npm, &native]).unwrap();
        let error = resolve_executable(&path, None).unwrap_err();
        assert!(error.contains("claude.exe"), "{error}");

        let shim_target = npm
            .join("node_modules")
            .join("@anthropic-ai")
            .join("claude-code")
            .join("bin");
        std::fs::create_dir_all(&shim_target).unwrap();
        std::fs::write(shim_target.join("claude.exe"), b"bin").unwrap();
        assert_eq!(
            resolve_executable(&path, None).unwrap(),
            shim_target.join("claude.exe")
        );

        // A real claude.exe on PATH wins over the shim's target.
        std::fs::write(native.join("claude.exe"), b"bin").unwrap();
        let native_first = std::env::join_paths([&native, &npm]).unwrap();
        assert_eq!(
            resolve_executable(&native_first, None).unwrap(),
            native.join("claude.exe")
        );

        let error =
            resolve_executable(&path, Some(npm.join("claude.cmd").as_os_str())).unwrap_err();
        assert!(error.contains("must be claude.exe"), "{error}");
    }
}
