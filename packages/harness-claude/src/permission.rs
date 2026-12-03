//! Claude Code permission prompts as briefs (`sambl brief permission`).
//!
//! The PermissionRequest hook's stdin ([`PermissionRequest::parse`]) gives
//! what the brief shows ([`PermissionRequest::title`], `detail`,
//! `preview`) and the session rules "Always allow" would add
//! ([`PermissionRequest::always_rules`]); the brief's answer becomes the
//! hook's decision JSON ([`decision_json`]). The hook contract is recorded
//! at [`crate::session_hooks_settings`].

use serde_json::{json, Value};

/// Tools whose permission prompt is the question itself (Claude Code asks
/// the user something in its own UI): left to the terminal.
const TERMINAL_TOOLS: [&str; 1] = ["AskUserQuestion"];
/// Most preview lines a brief shows.
const PREVIEW_LINES: usize = 40;
/// Longest rule kept for `--allowedTools`.
const MAX_RULE_CHARS: usize = 500;
/// What a denied agent is told without a note.
pub const DENIED: &str = "The user denied this through Sambl.";

/// The PermissionRequest hook's input.
#[derive(Debug, Clone, PartialEq)]
pub struct PermissionRequest {
    pub tool_name: String,
    pub tool_input: Value,
    /// Claude Code's own permission updates for "don't ask again".
    pub suggestions: Vec<Value>,
    pub cwd: String,
}

/// What the user chose on a permission brief.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Choice {
    Allow,
    /// Allow, and add the rules to this session's allowlist.
    Always,
    Deny,
}

/// A brief's preview of what the tool would do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preview {
    /// Unified-style diff lines (`-`/`+`) for the file at `path`.
    Diff { text: String, path: String },
    /// Plain text shown fenced.
    Text(String),
}

/// Whether `rule` is safe to pass as one `--allowedTools` value: a tool
/// name, optionally with `(content)`, on one line, never a flag.
pub fn valid_rule(rule: &str) -> bool {
    let name_end = rule.find('(').unwrap_or(rule.len());
    let name = &rule[..name_end];
    !name.is_empty()
        && name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-' | '.'))
        && !name.starts_with('-')
        && (name_end == rule.len() || rule.ends_with(')'))
        && rule.chars().count() <= MAX_RULE_CHARS
        && !rule.contains(['\r', '\n', '\0'])
}

/// "Tool(content)" from a Claude Code rule value.
fn rule_string(rule: &Value) -> Option<String> {
    let tool = rule.get("toolName")?.as_str()?;
    let rule = match rule.get("ruleContent").and_then(Value::as_str) {
        Some(content) if !content.is_empty() => format!("{tool}({content})"),
        _ => tool.to_string(),
    };
    valid_rule(&rule).then_some(rule)
}

/// A rule string back as Claude Code's `{toolName, ruleContent}`.
fn rule_value(rule: &str) -> Value {
    match rule.split_once('(') {
        Some((tool, content)) => {
            json!({ "toolName": tool, "ruleContent": content.strip_suffix(')').unwrap_or(content) })
        }
        None => json!({ "toolName": rule }),
    }
}

fn first_lines(text: &str, prefix: &str) -> String {
    let lines: Vec<&str> = text.lines().collect();
    let mut kept: Vec<String> = lines
        .iter()
        .take(PREVIEW_LINES)
        .map(|line| format!("{prefix}{line}"))
        .collect();
    if lines.len() > PREVIEW_LINES {
        kept.push(format!("… {} more lines", lines.len() - PREVIEW_LINES));
    }
    kept.join("\n")
}

impl PermissionRequest {
    /// The hook's stdin JSON.
    pub fn parse(stdin: &str) -> Result<Self, String> {
        let value: Value =
            serde_json::from_str(stdin).map_err(|error| format!("hook input: {error}"))?;
        if let Some(event) = value.get("hook_event_name").and_then(Value::as_str) {
            if event != "PermissionRequest" {
                return Err(format!("not a PermissionRequest hook ({event})"));
            }
        }
        let tool_name = value
            .get("tool_name")
            .and_then(Value::as_str)
            .filter(|name| !name.trim().is_empty())
            .ok_or("hook input has no tool_name")?
            .to_string();
        Ok(Self {
            tool_name,
            tool_input: value.get("tool_input").cloned().unwrap_or(Value::Null),
            suggestions: value
                .get("permission_suggestions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            cwd: value
                .get("cwd")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string(),
        })
    }

    fn input(&self, key: &str) -> Option<&str> {
        self.tool_input
            .get(key)
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
    }

    /// Prompts left to Claude Code's own UI (it asks the user a question).
    pub fn defers_to_terminal(&self) -> bool {
        TERMINAL_TOOLS.contains(&self.tool_name.as_str())
    }

    /// The command, file path, URL or query the tool acts on.
    pub fn target(&self) -> Option<&str> {
        [
            "command",
            "file_path",
            "notebook_path",
            "url",
            "query",
            "pattern",
            "path",
        ]
        .iter()
        .find_map(|key| self.input(key))
    }

    /// The brief's title: "Allow Bash: npm test?".
    pub fn title(&self) -> String {
        let target = self.target().map(|target| {
            let line = target.lines().next().unwrap_or_default();
            let short: String = line.chars().take(80).collect();
            if short.len() < target.len() {
                format!("{short}…")
            } else {
                short
            }
        });
        match target {
            Some(target) => format!("Allow {}: {target}?", self.tool_name),
            None => format!("Allow {}?", self.tool_name),
        }
    }

    /// Markdown with the tool, what it acts on, its description and cwd.
    pub fn detail(&self) -> String {
        let mut lines = vec![format!("Claude Code asks to use **{}**.", self.tool_name)];
        if let Some(command) = self.input("command") {
            lines.push(format!("```sh\n{command}\n```"));
        } else if let Some(path) = ["file_path", "notebook_path"]
            .iter()
            .find_map(|key| self.input(key))
        {
            lines.push(format!("File: `{path}`"));
        } else if let Some(target) = self.target() {
            lines.push(format!("`{target}`"));
        }
        if let Some(description) = self.input("description") {
            lines.push(description.to_string());
        }
        if !self.cwd.is_empty() {
            lines.push(format!("In `{}`", self.cwd));
        }
        lines.join("\n\n")
    }

    /// A short diff or preview of what the tool would do, if it has one.
    pub fn preview(&self) -> Option<Preview> {
        let path = self.input("file_path").unwrap_or_default().to_string();
        let edit = |old: &str, new: &str| {
            [first_lines(old, "-"), first_lines(new, "+")]
                .into_iter()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join("\n")
        };
        match self.tool_name.as_str() {
            "Bash" | "PowerShell" => None,
            "Edit" => Some(Preview::Diff {
                text: edit(
                    self.input("old_string").unwrap_or_default(),
                    self.input("new_string").unwrap_or_default(),
                ),
                path,
            }),
            "MultiEdit" => {
                let edits = self.tool_input.get("edits")?.as_array()?;
                let text = edits
                    .iter()
                    .map(|one| {
                        let get = |key| one.get(key).and_then(Value::as_str).unwrap_or_default();
                        edit(get("old_string"), get("new_string"))
                    })
                    .collect::<Vec<_>>()
                    .join("\n@@\n");
                Some(Preview::Diff { text, path })
            }
            "Write" => Some(Preview::Diff {
                text: first_lines(self.input("content").unwrap_or_default(), "+"),
                path,
            }),
            _ => {
                if self.target().is_some() || self.tool_input.is_null() {
                    return None;
                }
                let text = serde_json::to_string_pretty(&self.tool_input).ok()?;
                Some(Preview::Text(first_lines(&text, "")))
            }
        }
    }

    /// The rules "Always allow" adds to this session: Claude Code's own
    /// suggestions when it made some, else the exact command for a shell
    /// tool or the tool's name.
    pub fn always_rules(&self) -> Vec<String> {
        let suggested: Vec<String> = self
            .suggestions
            .iter()
            .filter(|update| {
                update.get("type").and_then(Value::as_str) == Some("addRules")
                    && update.get("behavior").and_then(Value::as_str) == Some("allow")
            })
            .flat_map(|update| {
                update
                    .get("rules")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(rule_string)
            })
            .collect();
        if !suggested.is_empty() {
            return suggested;
        }
        let fallback = match (self.tool_name.as_str(), self.input("command")) {
            ("Bash" | "PowerShell", Some(command)) => {
                format!("{}({})", self.tool_name, command.trim())
            }
            _ => self.tool_name.clone(),
        };
        [fallback]
            .into_iter()
            .filter(|rule| valid_rule(rule))
            .collect()
    }
}

/// The hook's stdout for a choice. `rules` are added for this session only
/// (destination "session", never a settings file) on [`Choice::Always`];
/// `note` is the agent's message on [`Choice::Deny`].
pub fn decision_json(choice: Choice, rules: &[String], note: Option<&str>) -> String {
    let decision = match choice {
        Choice::Allow => json!({ "behavior": "allow" }),
        Choice::Always if rules.is_empty() => json!({ "behavior": "allow" }),
        Choice::Always => json!({
            "behavior": "allow",
            "updatedPermissions": [{
                "type": "addRules",
                "rules": rules.iter().map(|rule| rule_value(rule)).collect::<Vec<_>>(),
                "behavior": "allow",
                "destination": "session",
            }],
        }),
        Choice::Deny => json!({
            "behavior": "deny",
            "message": note
                .map(str::trim)
                .filter(|note| !note.is_empty())
                .map_or_else(|| DENIED.to_string(), |note| format!("The user denied this: {note}")),
            "interrupt": false,
        }),
    };
    json!({
        "hookSpecificOutput": {
            "hookEventName": "PermissionRequest",
            "decision": decision,
        }
    })
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bash_request() -> PermissionRequest {
        PermissionRequest::parse(
            r#"{"session_id":"s","transcript_path":"t","cwd":"C:\\w","permission_mode":"default",
            "hook_event_name":"PermissionRequest","tool_name":"Bash",
            "tool_input":{"command":"npm test -- --watch=false","description":"Run the tests"},
            "permission_suggestions":[
              {"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"npm test:*"}],"behavior":"allow","destination":"localSettings"},
              {"type":"setMode","mode":"acceptEdits","destination":"session"}]}"#,
        )
        .unwrap()
    }

    /// Hook JSON in, brief content out: the command, its description and
    /// Claude Code's own suggested rule for "Always allow".
    #[test]
    fn hook_input_parses_into_brief_content() {
        let request = bash_request();
        assert_eq!(request.title(), "Allow Bash: npm test -- --watch=false?");
        let detail = request.detail();
        assert!(
            detail.contains("```sh\nnpm test -- --watch=false\n```"),
            "{detail}"
        );
        assert!(detail.contains("Run the tests"), "{detail}");
        assert_eq!(request.preview(), None);
        assert_eq!(request.always_rules(), vec!["Bash(npm test:*)"]);
        assert!(!request.defers_to_terminal());

        let edit = PermissionRequest::parse(
            r#"{"hook_event_name":"PermissionRequest","tool_name":"Edit",
            "tool_input":{"file_path":"src/a.rs","old_string":"let a = 1;","new_string":"let a = 2;"}}"#,
        )
        .unwrap();
        assert_eq!(
            edit.preview(),
            Some(Preview::Diff {
                text: "-let a = 1;\n+let a = 2;".into(),
                path: "src/a.rs".into()
            })
        );
        // No suggestion: the tool itself.
        assert_eq!(edit.always_rules(), vec!["Edit"]);

        assert!(PermissionRequest::parse(r#"{"hook_event_name":"Stop"}"#).is_err());
        assert!(PermissionRequest::parse("not json").is_err());
    }

    /// Each answer becomes the decision Claude Code expects; "Always"
    /// only ever adds session rules.
    #[test]
    fn answers_become_hook_decisions() {
        let parse = |json: String| serde_json::from_str::<Value>(&json).unwrap();
        let allow = parse(decision_json(Choice::Allow, &[], None));
        assert_eq!(
            allow,
            json!({"hookSpecificOutput":{"hookEventName":"PermissionRequest","decision":{"behavior":"allow"}}})
        );
        let always = parse(decision_json(
            Choice::Always,
            &bash_request().always_rules(),
            None,
        ));
        assert_eq!(
            always["hookSpecificOutput"]["decision"]["updatedPermissions"],
            json!([{"type":"addRules","rules":[{"toolName":"Bash","ruleContent":"npm test:*"}],
                    "behavior":"allow","destination":"session"}])
        );
        let deny = parse(decision_json(Choice::Deny, &[], Some(" use pnpm ")));
        assert_eq!(
            deny["hookSpecificOutput"]["decision"],
            json!({"behavior":"deny","message":"The user denied this: use pnpm","interrupt":false})
        );
        let deny = parse(decision_json(Choice::Deny, &[], None));
        assert_eq!(deny["hookSpecificOutput"]["decision"]["message"], DENIED);
    }

    #[test]
    fn rules_are_single_argv_values() {
        assert!(valid_rule("Bash(git push:*)"));
        assert!(valid_rule("mcp__github__create_issue"));
        assert!(!valid_rule("--dangerously-skip-permissions"));
        assert!(!valid_rule("Bash(rm -rf /)\nEdit"));
        assert!(!valid_rule("Bash(unclosed"));
        assert!(!valid_rule(""));
    }
}
