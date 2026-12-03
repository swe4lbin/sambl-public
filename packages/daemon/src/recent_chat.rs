//! The recent conversation with the user, carried over a keep-awake role
//! pane's refresh (design: docs/coordinator-like-orchestrator.md part 1).
//!
//! When a keep-awake pane is replaced (daily, by size, the turn backstop, a
//! restart after its agent exited or the daemon restarted), the brief of the
//! new conversation gets the last user prompts and the agent's replies of the
//! old one: [`RECENT_CHAT_HEADING`], newest last, at most
//! [`RECENT_CHAT_MAX`] bytes. It is a copy, not memory: the brief says to
//! save what matters to the state file.
//!
//! **Where it comes from.** The old conversation's Claude Code transcript
//! (`<config>/projects/*/<session>.jsonl`, found by its session ID in the
//! pane's restart profile) or omp session file (the newest `.jsonl` in the
//! pane's session folder, before the new conversation moves it aside).
//! Only its last [`TAIL_BYTES`] are read.
//!
//! **Off the daemon lock.** Finding a transcript scans every Claude project
//! folder and the tail can be a megabyte, so the keep-awake pump only asks
//! for a read ([`ChatRead`]); the wake pump thread takes the reads under the
//! lock, runs them without it and hands the results back
//! (`Daemon::take_chat_reads`, `Daemon::apply_chat_reads`), and the pane is
//! replaced at the next look. A read older than [`READ_FRESH_MS`] is asked
//! again, so an exchange that came after it is not lost.
//!
//! **What counts as the user's.** A prompt the user typed (or a brief
//! answer typed in), and a Sambl message from `user` (the phone Chat, the
//! role page); not the wake brief, nor messages from plans and the daemon.
//! Each such prompt is followed by the agent's last text of that turn: its
//! answer, without the narration between tool calls.

use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// The block's heading in the wake brief.
pub(crate) const RECENT_CHAT_HEADING: &str =
    "## Recent conversation with the user (a copy, not memory: save what matters to your state file)";

/// The cap on the block's exchanges, in bytes.
pub(crate) const RECENT_CHAT_MAX: usize = 4 * 1024;

/// One prompt or reply is cut to this many characters.
const ENTRY_MAX: usize = 1_200;

/// Bytes read from the end of a transcript: tool output makes lines long.
const TAIL_BYTES: u64 = 1024 * 1024;

/// A read is used within this long of being done (clock ms); older, it is
/// read again.
pub(crate) const READ_FRESH_MS: u64 = 10_000;

/// A read that never came back (no pump thread runs them) is given up after
/// this long, and the pane is replaced without the conversation.
pub(crate) const READ_WAIT_MS: u64 = 60_000;

/// Who said a line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Speaker {
    User,
    Agent,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ChatLine {
    pub speaker: Speaker,
    pub text: String,
}

/// Where the old conversation is written.
#[derive(Clone, Debug)]
pub(crate) enum ChatSource {
    /// A Claude Code session: its transcript, found under `config`
    /// unless the daemon already knew its `path`.
    Claude {
        config: PathBuf,
        session: String,
        path: Option<PathBuf>,
    },
    /// An omp pane's session folder.
    Omp { dir: PathBuf },
}

impl ChatSource {
    /// Which conversation it is: a read is used only for the same one.
    pub(crate) fn key(&self) -> String {
        match self {
            ChatSource::Claude { session, .. } => format!("claude:{session}"),
            ChatSource::Omp { dir } => format!("omp:{}", dir.display()),
        }
    }
}

/// A read the keep-awake pump asked for, run without the daemon lock.
#[derive(Clone, Debug)]
pub(crate) struct ChatRead {
    pub pane: String,
    pub key: String,
    pub source: ChatSource,
}

/// A finished [`ChatRead`]: the block's lines, `None` when there was no
/// conversation with the user.
#[derive(Debug)]
pub(crate) struct ChatReadDone {
    pub pane: String,
    pub key: String,
    pub text: Option<String>,
}

impl ChatRead {
    pub(crate) fn run(self) -> ChatReadDone {
        let lines = match &self.source {
            ChatSource::Claude {
                config,
                session,
                path,
            } => path
                .clone()
                .filter(|path| path.is_file())
                .or_else(|| sambl_harness_claude::transcript_path(config, session))
                .map(|path| claude_lines(&tail(&path)))
                .unwrap_or_default(),
            ChatSource::Omp { dir } => newest_jsonl(dir)
                .map(|path| omp_lines(&tail(&path)))
                .unwrap_or_default(),
        };
        ChatReadDone {
            pane: self.pane,
            key: self.key,
            text: recent_block(&lines, RECENT_CHAT_MAX),
        }
    }
}

/// The last [`TAIL_BYTES`] of `path`, from its first whole line.
fn tail(path: &Path) -> String {
    let Ok(mut file) = std::fs::File::open(path) else {
        return String::new();
    };
    let len = file.metadata().map_or(0, |meta| meta.len());
    let from = len.saturating_sub(TAIL_BYTES);
    let mut bytes = Vec::new();
    if file.seek(SeekFrom::Start(from)).is_err() || file.read_to_end(&mut bytes).is_err() {
        return String::new();
    }
    let text = String::from_utf8_lossy(&bytes).into_owned();
    if from == 0 {
        return text;
    }
    // Cut mid-line.
    text.split_once('\n')
        .map_or_else(String::new, |(_, rest)| rest.to_string())
}

/// The newest `.jsonl` file in `dir` (an omp pane's session folder).
fn newest_jsonl(dir: &Path) -> Option<PathBuf> {
    std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|ext| ext == "jsonl"))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            meta.is_file().then(|| (meta.modified().ok(), entry.path()))
        })
        .max_by(|a, b| a.0.cmp(&b.0))
        .map(|(_, path)| path)
}

/// What one transcript line is, for [`exchanges`].
enum Item {
    Prompt(String),
    Reply(String),
}

/// The text blocks of a message's content (a string, or blocks of which
/// only `text` ones count: tool calls and results are no conversation).
fn texts(content: &serde_json::Value) -> Vec<String> {
    match content {
        serde_json::Value::String(text) => vec![text.clone()],
        serde_json::Value::Array(blocks) => blocks
            .iter()
            .filter(|block| block["type"] == "text")
            .filter_map(|block| block["text"].as_str().map(str::to_string))
            .collect(),
        _ => Vec::new(),
    }
}

/// The user's and the agent's lines of a Claude Code transcript (2.1.283):
/// prompts are main-chain `user` lines with text (not `isMeta`, not
/// Claude's own command echoes) and prompts taken while a turn ran (a
/// `queued_command` attachment); replies are main-chain `assistant` text.
pub(crate) fn claude_lines(text: &str) -> Vec<ChatLine> {
    let mut items = Vec::new();
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if entry["isSidechain"] == true {
            continue;
        }
        match entry["type"].as_str() {
            Some("user") if entry["isMeta"] != true => {
                for text in texts(&entry["message"]["content"]) {
                    if !claude_noise(&text) {
                        items.push(Item::Prompt(text));
                    }
                }
            }
            Some("attachment") if entry["attachment"]["type"] == "queued_command" => {
                if let Some(prompt) = entry["attachment"]["prompt"].as_str() {
                    items.push(Item::Prompt(prompt.to_string()));
                }
            }
            Some("assistant") => {
                if let Some(text) = texts(&entry["message"]["content"])
                    .into_iter()
                    .rfind(|text| !text.trim().is_empty())
                {
                    items.push(Item::Reply(text));
                }
            }
            _ => {}
        }
    }
    exchanges(items)
}

/// Claude Code's own lines in the user's place: slash command echoes and
/// their output, interruptions.
fn claude_noise(text: &str) -> bool {
    let text = text.trim_start();
    text.starts_with("<command-")
        || text.starts_with("<local-command-")
        || text.starts_with("[Request interrupted")
}

/// The user's and the agent's lines of an omp session file (version 3):
/// `message` lines with role `user` or `assistant`.
pub(crate) fn omp_lines(text: &str) -> Vec<ChatLine> {
    let mut items = Vec::new();
    for line in text.lines() {
        let Ok(entry) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        if entry["type"] != "message" {
            continue;
        }
        let message = &entry["message"];
        let texts = texts(&message["content"]);
        match message["role"].as_str() {
            Some("user") => items.extend(texts.into_iter().map(Item::Prompt)),
            Some("assistant") => {
                if let Some(text) = texts.into_iter().rfind(|text| !text.trim().is_empty()) {
                    items.push(Item::Reply(text));
                }
            }
            _ => {}
        }
    }
    exchanges(items)
}

/// The user's prompts, each followed by the agent's last reply before the
/// next prompt; prompts that are not the user's (the wake brief, messages
/// from plans and the daemon) and their replies are left out.
fn exchanges(items: Vec<Item>) -> Vec<ChatLine> {
    let mut lines = Vec::new();
    let mut users = false;
    let mut reply: Option<String> = None;
    for item in items {
        match item {
            Item::Prompt(prompt) => {
                if let Some(reply) = reply.take() {
                    lines.push(ChatLine {
                        speaker: Speaker::Agent,
                        text: reply,
                    });
                }
                users = match user_prompt(&prompt) {
                    Some(text) => {
                        lines.push(ChatLine {
                            speaker: Speaker::User,
                            text,
                        });
                        true
                    }
                    None => false,
                };
            }
            Item::Reply(text) if users => reply = Some(text),
            Item::Reply(_) => {}
        }
    }
    if let Some(reply) = reply {
        lines.push(ChatLine {
            speaker: Speaker::Agent,
            text: reply,
        });
    }
    lines
}

/// The user's words in a prompt, or `None` when it is not the user's: what
/// Sambl types starts with `[Sambl`, and of that only a message from `user`
/// (`[Sambl message <id>] <type> from user: <subject>`, its body below) is.
fn user_prompt(prompt: &str) -> Option<String> {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return None;
    }
    if !prompt.starts_with("[Sambl") {
        return Some(prompt.to_string());
    }
    let (header, body) = prompt.split_once('\n').unwrap_or((prompt, ""));
    let rest = header.strip_prefix("[Sambl message ")?;
    let (_, rest) = rest.split_once("] ")?;
    let (who, subject) = rest.split_once(": ").unwrap_or((rest, ""));
    if !who.ends_with(" from user") {
        return None;
    }
    // The reply hint Sambl adds is no part of the user's words.
    let body = body
        .lines()
        .filter(|line| !line.starts_with("Reply: sambl message send"))
        .collect::<Vec<_>>()
        .join("\n");
    let body = body.trim();
    Some(
        if body.is_empty() {
            subject.trim()
        } else {
            body
        }
        .to_string(),
    )
}

/// `text` on one line (whitespace runs as one space), cut to `max`
/// characters.
fn one_line(text: &str, max: usize) -> String {
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max {
        return flat;
    }
    let mut cut: String = flat.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
}

const LEFT_OUT: &str = "(older lines left out)";

/// The block's lines, newest last, the newest that fit in `max` bytes;
/// `None` without any.
pub(crate) fn recent_block(lines: &[ChatLine], max: usize) -> Option<String> {
    // Room for the note on left-out lines, so the block stays within `max`.
    let max = max.saturating_sub(LEFT_OUT.len() + 1);
    let mut kept: Vec<String> = Vec::new();
    let mut size = 0;
    for line in lines.iter().rev() {
        let who = match line.speaker {
            Speaker::User => "User",
            Speaker::Agent => "You",
        };
        let mut entry = format!("- {who}: {}", one_line(&line.text, ENTRY_MAX));
        if size + entry.len() + 1 > max {
            if !kept.is_empty() {
                break;
            }
            // The newest line alone is over the cap: its start.
            let room = max.saturating_sub(1 + '…'.len_utf8());
            let mut end = room.min(entry.len());
            while !entry.is_char_boundary(end) {
                end -= 1;
            }
            entry.truncate(end);
            entry.push('…');
        }
        size += entry.len() + 1;
        kept.push(entry);
    }
    if kept.is_empty() {
        return None;
    }
    let left_out = lines.len() > kept.len();
    kept.reverse();
    let mut out = kept.join("\n");
    if left_out {
        out.insert_str(0, &format!("{LEFT_OUT}\n"));
    }
    Some(out)
}
