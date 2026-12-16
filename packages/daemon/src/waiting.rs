//! Agents waiting for a reply (docs/daemon-ops.md, "Agents waiting for a
//! reply"). Each item is seen as a "Waiting for your reply" brief whose
//! text reply is typed into the session (`sambl_wire::attention_briefs`).
//!
//! An agent that finished its turn and is back at its prompt waits on the
//! user, but nothing showed it, least of all an orchestrator asking in plain
//! chat. So a turn end raises one `waiting` attention item per agent, its
//! label the agent's own summary and its tone a cheap guess whether that
//! asks something (Question) or not (Replied).
//!
//! Agents are told to end a turn with one `TL;DR: ...` line (`TURN_SUMMARY`
//! in the prompts); the label is the last such line outside code blocks,
//! with the lines it wraps onto ([`summary`]). Without one it is an excerpt
//! of the message's end ([`excerpt`]).
//!
//! Turn ends come from two places:
//! - Claude Code panes Sambl launched run `sambl agent waiting` from their
//!   Stop, StopFailure and idle Notification hooks (per-session
//!   `--settings`, see `sambl_harness_claude::session_hooks_settings`):
//!   `AgentWaiting`. A StopFailure for an API error ("failure") ends the
//!   turn without a reply; one for a usage limit ("limit") raises the
//!   pane's `usage-limit` item instead (`usage_limit`).
//! - Other agent CLIs (omp, custom ad-hoc agents; never plain shells): the
//!   pane printed new words and then went quiet for the debounce (20 s).
//!   The message is the TL;DR printed last on screen, else the screen's
//!   last lines.
//!
//! Scope: orchestrators and session or ad-hoc agents always; workers only
//! when the excerpt reads as a question and their attempt is still open
//! (the rest of a worker's turn ends are the stall detection's).
//!
//! The item clears on typed input into the pane (terminal chatter does not
//! count, as for questions), a message typed into it, new words on its
//! screen once the turn end settled (a new turn), its attempt ending, or its
//! agent ending (the pane going to sleep, or exiting). None is raised while
//! the pane shows a Claude Code dialog or trust prompt, its worker has an
//! open question, or the agent asked a brief during the turn that is still
//! open; one that is up then clears.
//!
//! A turn end that owes a notice about briefs the user may have answered in
//! chat (`chat_answers`) sends it instead and holds its item back: the turn
//! the notice starts ends as this one did.
//!
//! Every turn end also hands its reply (the Stop hook's message, or the
//! fallback's TL;DR) to `agent_replies`, which journals it as a chat line.

use crate::activity::Activity;
use crate::stall::{output_words, typed_words, Words};
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{BTreeSet, HashMap, HashSet};

/// Quiet time after new output that counts as a turn end (fallback).
pub(crate) const DEFAULT_DEBOUNCE_MS: u64 = 20_000;
/// New words this soon after a turn end are its own last output (the final
/// redraw, a "worked for" line), not a new turn.
const SETTLE_MS: u64 = 3_000;
/// Most characters of the last message a label keeps.
pub(crate) const EXCERPT_CHARS: usize = 300;
/// Most characters of an agent's TL;DR a label keeps.
const SUMMARY_CHARS: usize = 600;
/// Most lines of other text below a TL;DR on screen (a prompt, a status bar).
const BELOW_SUMMARY: usize = 3;
/// Bare prompts on an agent's screen.
const PROMPTS: [&str; 6] = [">", "\u{276F}", "$", "%", "#", "\u{203A}"];
/// Label of a turn end without text.
const NO_TEXT: &str = "Finished its turn";
/// Raw typed text kept per pane (the echo of what is being typed).
const TYPED_CHARS: usize = 512;
/// Binaries that are shells: their prompt coming back is not a reply.
const SHELLS: [&str; 9] = [
    "cmd",
    "powershell",
    "pwsh",
    "bash",
    "sh",
    "zsh",
    "fish",
    "nu",
    "wsl",
];

/// Whether the end of an agent's message asks the user something: it ends
/// with "?", its last lines ask ("Should I", "Do you want", ...) or hold a
/// "which ... ?", or it lists numbered questions.
pub(crate) fn looks_like_question(text: &str) -> bool {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    // Markdown emphasis, quotes and brackets may close a question.
    let bare = |line: &str| {
        line.trim_end_matches(|ch: char| {
            ch.is_whitespace()
                || matches!(ch, '*' | '_' | '`' | '"' | '\'' | ')' | ']' | '\u{201D}')
        })
        .to_string()
    };
    let tail = &lines[lines.len().saturating_sub(2)..];
    if tail.iter().any(|line| bare(line).ends_with('?')) {
        return true;
    }
    const ASKS: [&str; 6] = [
        "should i ",
        "do you want",
        "would you like",
        "shall i ",
        "want me to ",
        "which would you",
    ];
    let asks = |line: &str| {
        let lower = format!(" {}", line.to_lowercase());
        ASKS.iter().any(|ask| lower.contains(&format!(" {ask}")))
            || ((lower.contains(" which ") || lower.starts_with(" which")) && lower.contains('?'))
    };
    if lines[lines.len().saturating_sub(3)..]
        .iter()
        .any(|line| asks(line))
    {
        return true;
    }
    let numbered_questions = lines
        .iter()
        .filter(|line| {
            let digits = line.chars().take_while(char::is_ascii_digit).count();
            (1..=2).contains(&digits)
                && line[digits..].starts_with(['.', ')'])
                && bare(line).ends_with('?')
        })
        .count();
    numbered_questions >= 2
}

/// The text after a TL;DR marker that starts `line`: `TL;DR:` in any case,
/// or `TLDR`, then `:`, `-` or a dash, with emphasis, a bullet or a quote
/// before or around it.
fn marker_text(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches(|ch: char| !ch.is_alphanumeric());
    let head: String = rest.chars().take(5).collect::<String>().to_lowercase();
    let rest = if head == "tl;dr" {
        &rest[5..]
    } else if head.starts_with("tldr") {
        &rest[4..]
    } else {
        return None;
    };
    let emphasis = |ch: char| ch.is_whitespace() || matches!(ch, '*' | '_');
    let rest = rest.trim_start_matches(emphasis);
    let rest = rest
        .strip_prefix([':', '-', '\u{2013}', '\u{2014}'])?
        .trim_start_matches(emphasis);
    Some(rest)
}

/// A summary's text without markdown emphasis.
fn plain(text: &str) -> String {
    text.replace("**", "")
        .replace("__", "")
        .trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '*' | '_'))
        .to_string()
}

/// At most [`SUMMARY_CHARS`] characters of `text`, cut at a word with "…".
fn cap(text: String) -> String {
    if text.chars().count() <= SUMMARY_CHARS {
        return text;
    }
    let head: String = text.chars().take(SUMMARY_CHARS - 1).collect();
    let head = match head.rfind(char::is_whitespace) {
        Some(at) if at > head.len() / 2 => &head[..at],
        _ => head.as_str(),
    };
    format!("{}\u{2026}", head.trim_end())
}

/// The agent's own summary of its turn: the last `TL;DR:` line of the
/// message (see [`marker_text`]) outside code fences, with the lines that
/// wrap on from it up to a blank line, joined, without emphasis, at most
/// [`SUMMARY_CHARS`]. `None` without one, or when it is empty.
pub(crate) fn summary(text: &str) -> Option<String> {
    let lines: Vec<&str> = text.lines().collect();
    let mut fenced = false;
    let mut at = None;
    for (index, line) in lines.iter().enumerate() {
        if line.trim_start().starts_with("```") {
            fenced = !fenced;
        } else if !fenced && marker_text(line).is_some() {
            at = Some(index);
        }
    }
    let at = at?;
    let mut parts = vec![marker_text(lines[at])?.trim()];
    for line in &lines[at + 1..] {
        let line = line.trim().trim_start_matches('>').trim();
        if line.is_empty() || line.starts_with("```") {
            break;
        }
        parts.push(line);
    }
    let text = plain(&parts.join(" "));
    (!text.is_empty()).then(|| cap(text))
}

/// Lines starting with "```": an odd count leaves a code block open.
fn fences(text: &str) -> usize {
    text.lines()
        .filter(|line| line.trim_start().starts_with("```"))
        .count()
}

/// Where the end of a too long paragraph starts: after the first sentence
/// end in its first half, else at its start when that is a word's, else
/// after the first space in its first third.
fn tail_start(end: &str, at_word: bool) -> usize {
    let mut chars = end.char_indices().peekable();
    while let Some((at, ch)) = chars.next() {
        if at > end.len() / 2 {
            break;
        }
        if matches!(ch, '.' | '?' | '!')
            && chars.peek().is_some_and(|(_, next)| next.is_whitespace())
        {
            return at + 1;
        }
    }
    match end.find(char::is_whitespace) {
        _ if at_word => 0,
        Some(at) if at < end.len() / 3 => at,
        _ => 0,
    }
}

/// The end of a message, about [`EXCERPT_CHARS`] characters: whole when it
/// fits, else its last paragraphs that fit (the question is usually last),
/// else the end of its last paragraph from a sentence (or word) start.
/// Paragraphs stay apart by one blank line, so markdown renders; a cut is
/// marked with "…". A code block the cut opened is opened again, and one
/// left open is closed.
pub(crate) fn excerpt(text: &str) -> String {
    let mut paragraphs: Vec<Vec<String>> = vec![Vec::new()];
    for line in text.replace("\r\n", "\n").lines() {
        let line = line.trim_end();
        if line.trim().is_empty() {
            if !paragraphs.last().is_some_and(Vec::is_empty) {
                paragraphs.push(Vec::new());
            }
        } else {
            paragraphs
                .last_mut()
                .expect("never empty")
                .push(line.to_string());
        }
    }
    let paragraphs: Vec<String> = paragraphs
        .into_iter()
        .filter(|lines| !lines.is_empty())
        .map(|lines| lines.join("\n"))
        .collect();
    let chars = |text: &str| text.chars().count();
    let mut kept = 0;
    let mut used = 0;
    for paragraph in paragraphs.iter().rev() {
        let add = chars(paragraph) + if kept > 0 { 2 } else { 0 };
        if used + add > EXCERPT_CHARS - 1 {
            break;
        }
        used += add;
        kept += 1;
    }
    let split = paragraphs.len() - kept;
    let (dropped, end) = match paragraphs.last() {
        Some(last) if kept == 0 => {
            // One long last paragraph: its end.
            let skip = chars(last) - (EXCERPT_CHARS - 1);
            let from = last.char_indices().nth(skip).map_or(0, |(at, _)| at);
            let at_word = from == 0 || last[..from].ends_with(char::is_whitespace);
            let cut = from + tail_start(&last[from..], at_word);
            let mut dropped = paragraphs[..split - 1].join("\n\n");
            dropped.push_str("\n\n");
            dropped.push_str(&last[..cut]);
            (dropped, last[cut..].trim_start().to_string())
        }
        _ => (
            paragraphs[..split].join("\n\n"),
            paragraphs[split..].join("\n\n"),
        ),
    };
    let reopen = fences(&dropped) % 2 == 1;
    let mut out = String::new();
    if split > 0 {
        out.push('\u{2026}');
    }
    if reopen {
        out.push_str("\n```\n");
    }
    out.push_str(&end);
    if (fences(&end) + usize::from(reopen)) % 2 == 1 {
        out.push_str("\n```");
    }
    out
}

/// A screen line that ends a wrapped TL;DR: blank, a rule or box edge, or
/// a prompt.
fn ends_summary(line: &str) -> bool {
    let line = line.trim();
    line.is_empty()
        || crate::dialog::is_rule(line)
        || line.starts_with(|ch| ('\u{2500}'..='\u{257F}').contains(&ch))
        || PROMPTS.contains(&line)
        || PROMPTS
            .iter()
            .any(|prompt| line.starts_with(&format!("{prompt} ")))
}

/// The TL;DR an agent printed last, from its whole screen: the marker line
/// and the lines it wraps onto (up to [`ends_summary`]), when at most
/// [`BELOW_SUMMARY`] lines of other text (a prompt box, a status bar)
/// follow, so an older turn's TL;DR still on screen is not taken.
fn screen_summary(screen: &str) -> Option<String> {
    let lines: Vec<&str> = screen.lines().map(str::trim).collect();
    let at = lines.iter().rposition(|line| marker_text(line).is_some())?;
    let end = lines[at + 1..]
        .iter()
        .position(|line| ends_summary(line))
        .map_or(lines.len(), |rest| at + 1 + rest);
    let below = lines[end..]
        .iter()
        .filter(|line| {
            let line = line.trim();
            !line.is_empty()
                && !crate::dialog::is_rule(line)
                && !line.starts_with(|ch| ('\u{2500}'..='\u{257F}').contains(&ch))
        })
        .count();
    (below <= BELOW_SUMMARY).then(|| lines[at..end].join("\n"))
}

/// The last message of a fallback turn end: the TL;DR printed last
/// ([`screen_summary`]), else the screen's last lines without rules, box
/// edges and a bare prompt.
fn screen_message(screen: &str, lines: &[String]) -> String {
    if let Some(summary) = screen_summary(screen) {
        return summary;
    }
    let kept: Vec<&str> = lines
        .iter()
        .map(|line| line.trim())
        .filter(|line| !crate::dialog::is_rule(line))
        .map(|line| {
            line.trim_matches(|ch| matches!(ch, '\u{2502}' | '\u{2503}' | '\u{2551}' | '|'))
                .trim()
        })
        .filter(|line| !line.is_empty() && !PROMPTS.contains(line))
        .collect();
    kept[kept.len().saturating_sub(6)..].join("\n")
}

/// Whether an agent binary is a shell (a terminal pane), by file stem.
fn is_shell(binary: &str) -> bool {
    let stem = std::path::Path::new(binary.trim())
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    stem.is_empty() || SHELLS.contains(&stem.as_str())
}

#[derive(Default)]
pub(crate) struct WaitingState {
    /// By agent id: every live agent looked at.
    watches: HashMap<String, Watch>,
    /// Items left from before a restart were cleared.
    swept: bool,
    /// Agents a message was just typed into: a new turn.
    turned: HashSet<String>,
    /// By agent id: its open briefs while the user typed a reply into its
    /// pane, checked at its next turn end (`chat_answers`).
    pub(crate) chat_answers: HashMap<String, BTreeSet<String>>,
    /// By pane id: when a prompt was first submitted in it (Claude Code's
    /// UserPromptSubmit hook, `AgentDigest`) since its last turn end: the
    /// turn its next reply ends began then, and that reply is a new turn's
    /// even when its text repeats (`agent_replies`).
    pub(crate) prompted: HashMap<String, u64>,
    /// Replaces [`DEFAULT_DEBOUNCE_MS`] (tests).
    pub(crate) debounce_ms: Option<u64>,
}

struct Watch {
    pane_id: PaneId,
    /// Turn ends are judged from the screen (no hooks).
    fallback: bool,
    /// Ring end up to which output was read.
    seen_end: u64,
    words: Words,
    /// Raw input since the last submit, so its echo is not output.
    typed: String,
    /// New output since the last turn end (fallback).
    active: bool,
    /// When its item was raised, while it is up.
    raised_at: Option<u64>,
    /// When its last (or current) turn began, in epoch ms as brief
    /// timestamps: the turn end before it, else when the watch began (0
    /// when a turn end was the first seen).
    turn_began: u64,
    /// When its last turn ended (epoch ms), the start of the next.
    turn_ended: Option<u64>,
    /// The turn end (message, screen lines) a chat-answers notice followed:
    /// the turn the notice starts ends as that one.
    noticed: Option<(String, Vec<String>)>,
}

/// Who a waiting agent is, for the scope rules.
pub(crate) enum Role {
    Worker(Box<StageAttempt>),
    /// A worker pane whose attempt ended.
    FinishedWorker,
    Other,
}

impl Daemon {
    /// Replace the fallback's quiet time (tests).
    pub fn set_waiting_debounce_ms(&mut self, ms: u64) {
        self.waiting.debounce_ms = Some(ms);
    }

    /// `AgentWaiting`: a Claude Code hook reported a turn end, with the
    /// conversation's size when it could read it.
    pub(crate) fn agent_waiting(
        &mut self,
        run_id: &RunId,
        agent_id: &AgentId,
        event: &str,
        message: &str,
        context_tokens: Option<u64>,
        limit: Option<UsageLimit>,
    ) -> Result<Vec<u64>, DaemonError> {
        let agent = self
            .journal
            .agents()?
            .into_iter()
            .find(|agent| agent.id == *agent_id && agent.run_id == *run_id)
            .ok_or_else(|| {
                DaemonError::Rejected(format!("unknown agent {} in {}", agent_id.0, run_id.0))
            })?;
        if self.live_pty(agent_id).is_none() {
            return Ok(Vec::new());
        }
        self.set_activity(agent_id, &agent.pane_id, Activity::Waiting);
        if ["stop", "failure", "limit"].contains(&event) {
            // Its transcript grew: the usage scanner may read it now.
            self.usage_wake();
            // The Stop hook runs inside the turn: what follows (the
            // chat-answers notice too) is typed once it has ended.
            // StopFailure (an API error ended the turn) ends it too.
            self.turn_ended(agent_id);
        }
        // A usage limit: its own item, no reply and no waiting item
        // (`usage_limit`).
        if event == "limit" {
            tracing::info!(agent = %agent_id.0, "agent's turn ended on a usage limit");
            return self.note_usage_limit(agent_id, &agent.pane_id, limit.unwrap_or_default());
        }
        let mut seqs = Vec::new();
        if event == "stop" {
            seqs.extend(self.clear_usage_limit(&agent.pane_id, "a turn that ended")?);
        }
        // The turn a notice about open briefs started is the daemon's.
        let notice_turn = self
            .waiting
            .watches
            .get(&agent_id.0)
            .is_some_and(|watch| watch.noticed.is_some());
        if event == "stop" && !notice_turn {
            seqs.extend(self.journal_agent_reply(agent_id, &agent.pane_id, message)?);
        } else if event == "stop" {
            // The notice's own prompt starts no turn of the user's.
            self.waiting.prompted.remove(&agent.pane_id.0);
        }
        let raised = self
            .waiting
            .watches
            .get(&agent_id.0)
            .is_some_and(|watch| watch.raised_at.is_some());
        // The idle notice repeats a turn end already shown.
        if event == "idle" && raised {
            return Ok(seqs);
        }
        tracing::info!(agent = %agent_id.0, event, "agent finished its turn");
        seqs.extend(self.turn_end(
            agent_id,
            &agent.pane_id,
            message,
            Vec::new(),
            event == "idle",
            context_tokens,
        )?);
        Ok(seqs)
    }

    /// A turn of `agent` ended with `message` (and a conversation of
    /// `context_tokens`, when known). When the user wrote to it
    /// while it had briefs open that are still open, it gets one notice
    /// about them (`check_chat_answers`) and its waiting item waits: the
    /// turn the notice starts ends as this one did, so the notice raises
    /// no item of its own.
    fn turn_end(
        &mut self,
        agent: &AgentId,
        pane_id: &PaneId,
        message: &str,
        screen_lines: Vec<String>,
        repeat: bool,
        context_tokens: Option<u64>,
    ) -> Result<Vec<u64>, DaemonError> {
        // A role's turn ended: its state file is read back; it raises no
        // waiting item (nobody chats with it).
        if pane_id.0.starts_with(ROLE_PANE_PREFIX) && self.role_of_pane(pane_id).is_some() {
            let _ = (message, screen_lines);
            if !repeat {
                self.count_role_turn(pane_id, agent, context_tokens);
            }
            return self.save_role_turn(pane_id);
        }
        let noticed = self
            .waiting
            .watches
            .get_mut(&agent.0)
            .and_then(|watch| watch.noticed.take());
        if let Some((message, lines)) = noticed {
            return self.raise_waiting(agent, pane_id, &message, lines, false);
        }
        if let Some(seqs) = self.check_chat_answers(agent)? {
            self.ensure_watch(agent, pane_id);
            if let Some(watch) = self.waiting.watches.get_mut(&agent.0) {
                watch.noticed = Some((message.to_string(), screen_lines));
                watch.active = false;
            }
            return Ok(seqs);
        }
        self.raise_waiting(agent, pane_id, message, screen_lines, repeat)
    }

    /// When `agent`'s turn before the current one ended, if this daemon saw
    /// it (epoch ms).
    pub(crate) fn previous_turn_end(&self, agent: &AgentId) -> Option<u64> {
        self.waiting
            .watches
            .get(&agent.0)
            .and_then(|watch| watch.turn_ended)
    }

    pub(crate) fn waiting_role(&self, agent: &AgentId, pane: &Pane) -> Result<Role, DaemonError> {
        if let Some(id) = self.active_worker_pane(pane)? {
            if let Some(attempt) = self.journal.attempt(&id)? {
                return Ok(Role::Worker(Box::new(attempt)));
            }
        }
        let worker = self.journal.attempts()?.into_iter().any(|attempt| {
            pane.id.0 == format!("pane-{}", attempt.id) || attempt.agent_id.as_ref() == Some(agent)
        });
        Ok(if worker {
            Role::FinishedWorker
        } else {
            Role::Other
        })
    }

    /// Raise (or refresh) `agent`'s waiting item for a turn that ended with
    /// `message`, when its scope allows and nothing more specific is open.
    /// Its label is the agent's TL;DR ([`summary`]), else an [`excerpt`].
    /// `repeat`: the turn end was reported already (the idle notice).
    fn raise_waiting(
        &mut self,
        agent: &AgentId,
        pane_id: &PaneId,
        message: &str,
        screen_lines: Vec<String>,
        repeat: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        let Ok(pane) = self.pane(pane_id) else {
            return Ok(Vec::new());
        };
        // The turn that ended began at the turn end before it; a repeated
        // turn end (the idle notice) is still the same turn.
        let watched = self.waiting.watches.contains_key(&agent.0);
        self.ensure_watch(agent, pane_id);
        let turn_began = match self.waiting.watches.get_mut(&agent.0) {
            Some(watch) => {
                if !watched {
                    // It began before this daemon looked.
                    watch.turn_began = 0;
                }
                if !repeat || watch.turn_ended.is_none() {
                    if let Some(ended) = watch.turn_ended.replace(Self::now_millis()) {
                        watch.turn_began = ended;
                    }
                }
                watch.turn_began
            }
            None => 0,
        };
        let summary = summary(message);
        let question =
            looks_like_question(message) || summary.as_deref().is_some_and(looks_like_question);
        let text = summary.unwrap_or_else(|| excerpt(message));
        let attempt = match self.waiting_role(agent, &pane)? {
            Role::Worker(attempt) if question => Some(*attempt),
            Role::Worker(_) | Role::FinishedWorker => return Ok(Vec::new()),
            Role::Other => None,
        };
        if self.more_specific_open(agent, pane_id, turn_began)? {
            return Ok(Vec::new());
        }
        let now = self.now();
        self.catch_up(agent, pane_id);
        if let Some(watch) = self.waiting.watches.get_mut(&agent.0) {
            watch.raised_at = Some(now);
            watch.active = false;
        }
        let worker = attempt.is_some();
        let mut item = AttentionItem {
            id: waiting_attention_id(agent),
            label: if text.is_empty() {
                NO_TEXT.into()
            } else {
                text
            },
            run_id: Some(pane.run_id.clone()),
            kind: Some(ATTENTION_WAITING.into()),
            stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
            attempt_id: attempt.map(|attempt| attempt.id),
            agent_id: Some(agent.clone()),
            screen_lines,
            waiting: Some(if question {
                WaitingTone::Question
            } else {
                WaitingTone::Replied
            }),
            pane_id: Some(pane_id.clone()),
            ..Default::default()
        };
        // A waiting worker is its orchestrator's to answer first; an
        // orchestrator's or session agent's question goes to the user.
        let mut seqs = Vec::new();
        if worker {
            seqs.extend(self.route_attention(
                &mut item,
                |brief, minutes| {
                    format!(
                        "A worker finished its turn with a question and waits for a reply.
{}",
                        crate::briefs::orchestrator_brief_text(brief, minutes)
                    )
                },
                true,
            )?);
        }
        let current = self
            .journal
            .attention()?
            .into_iter()
            .find(|existing| existing.id == item.id);
        if current.as_ref().is_some_and(|current| {
            serde_json::to_value(current).ok() == serde_json::to_value(&item).ok()
        }) {
            return Ok(seqs);
        }
        // Dismissed until this turn end: it shows again, whatever it says.
        if current.is_some_and(|current| current.dismissed.is_some()) {
            seqs.extend(self.clear_attention(&item.id)?);
        }
        tracing::info!(agent = %agent.0, pane = %pane_id.0, question, "agent waits for a reply");
        seqs.push(self.journal.append(&Event::AttentionUpserted { item })?);
        Ok(seqs)
    }

    /// A Claude Code dialog or trust prompt is up in the pane, the agent's
    /// worker has an open question, or the agent asked a brief (`sambl
    /// brief ask`) during this turn, after `turn_began` (its previous turn
    /// end), that is still open: that item says it already. A brief from an
    /// earlier turn does not count: the user went on without answering it.
    fn more_specific_open(
        &self,
        agent: &AgentId,
        pane_id: &PaneId,
        turn_began: u64,
    ) -> Result<bool, DaemonError> {
        let dialog = claude_dialog_attention_id(pane_id);
        let trust = claude_trust_attention_id(pane_id);
        let item = self.journal.attention()?.into_iter().any(|item| {
            item.id == dialog
                || item.id == trust
                || (item.kind.as_deref() == Some(ATTENTION_QUESTION)
                    && item.agent_id.as_ref() == Some(agent))
        });
        Ok(item
            || self.journal.open_briefs()?.into_iter().any(|brief| {
                brief.from == agent.0
                    && brief
                        .created_at
                        .parse::<u64>()
                        .is_ok_and(|at| at > turn_began)
            }))
    }

    /// Clear `agent`'s waiting item, if one is up. `why` is for the log.
    pub(crate) fn clear_waiting(
        &mut self,
        agent: &AgentId,
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        let watched = match self.waiting.watches.get_mut(&agent.0) {
            Some(watch) => watch.raised_at.take().is_some(),
            None => false,
        };
        let id = waiting_attention_id(agent);
        // Also one this daemon does not track (raised before a restart).
        if !watched && !self.journal.attention()?.iter().any(|item| item.id == id) {
            return Ok(Vec::new());
        }
        tracing::info!(agent = %agent.0, why, "agent no longer waits for a reply");
        Ok(vec![self
            .journal
            .append(&Event::AttentionCleared { id })?])
    }

    /// Input into `agent`'s session: what is typed is known output (its
    /// echo), and typed text (not terminal chatter) answers the agent.
    pub(crate) fn note_waiting_input(
        &mut self,
        agent: &AgentId,
        text: &str,
        typed_reply: bool,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(watch) = self.waiting.watches.get_mut(&agent.0) {
            watch.typed.push_str(text);
            let len = watch.typed.chars().count();
            if len > TYPED_CHARS {
                watch.typed = watch.typed.chars().skip(len - TYPED_CHARS).collect();
            }
            watch.words.learn(typed_words(&watch.typed));
            if text.contains(['\r', '\n']) {
                watch.typed.clear();
            }
            if typed_reply {
                // The user went on: the next turn end is theirs.
                watch.noticed = None;
            }
        }
        if typed_reply {
            self.note_activity(agent, Activity::Working);
            return self.clear_waiting(agent, "typed input");
        }
        Ok(Vec::new())
    }

    /// New words on `agent`'s screen: once its turn end settled
    /// ([`SETTLE_MS`]), a new turn (its own last redraw comes sooner).
    fn output_after_turn_end(&mut self, agent: &AgentId) {
        let ended = self
            .waiting
            .watches
            .get(&agent.0)
            .and_then(|watch| watch.turn_ended)
            .unwrap_or(0);
        let settled = Self::now_millis().saturating_sub(ended) >= SETTLE_MS;
        if self.activity_of(agent) == Some(Activity::Waiting) && settled {
            self.note_activity(agent, Activity::Working);
        }
    }

    /// A message (or notice) was typed into `agent`'s pane: a new turn.
    pub(crate) fn note_waiting_turn(&mut self, agent: &AgentId) {
        self.note_activity(agent, Activity::Working);
        self.waiting.turned.insert(agent.0.clone());
    }

    /// Read `agent`'s output up to now into its watch, without judging it.
    fn catch_up(&mut self, agent: &AgentId, pane_id: &PaneId) {
        self.ensure_watch(agent, pane_id);
        let _ = self.new_output_word(agent);
    }

    fn ensure_watch(&mut self, agent: &AgentId, pane_id: &PaneId) {
        if self.waiting.watches.contains_key(&agent.0) {
            return;
        }
        let binary = self
            .pane(pane_id)
            .ok()
            .and_then(|pane| pane.restart)
            .map(|restart| restart.profile.binary)
            .unwrap_or_default();
        let fallback =
            AgentCli::from_binary(&binary) != Some(AgentCli::Claude) && !is_shell(&binary);
        if !is_shell(&binary) && self.activity_of(agent).is_none() {
            self.set_activity(agent, pane_id, Activity::Working);
        }
        let mut watch = Watch {
            pane_id: pane_id.clone(),
            fallback,
            seen_end: 0,
            words: Words::default(),
            typed: String::new(),
            active: false,
            raised_at: None,
            turn_began: Self::now_millis(),
            turn_ended: None,
            noticed: None,
        };
        // What is on screen already is no turn.
        if let Some(ring) = self.rings.get(&agent.0).and_then(|ring| ring.lock().ok()) {
            let bytes: Vec<u8> = ring.bytes.iter().copied().collect();
            watch.words.learn(output_words(&bytes));
            watch.seen_end = ring.end;
        }
        self.waiting.watches.insert(agent.0.clone(), watch);
    }

    /// The first new word `agent` printed since the last look, if any.
    fn new_output_word(&mut self, agent: &AgentId) -> Option<String> {
        let watch = self.waiting.watches.get_mut(&agent.0)?;
        let ring = self.rings.get(&agent.0)?.lock().ok()?;
        if ring.end == watch.seen_end {
            return None;
        }
        let from = watch.seen_end.clamp(ring.start, ring.end);
        let bytes: Vec<u8> = ring
            .bytes
            .iter()
            .skip((from - ring.start) as usize)
            .copied()
            .collect();
        watch.seen_end = ring.end;
        watch.words.learn_first_new(output_words(&bytes))
    }

    /// Keep waiting items in step with the panes: clear them on a new turn,
    /// an ended attempt or agent, or a more specific item, and raise the
    /// fallback's turn ends. Called on every wake pump.
    pub(crate) fn pump_waiting(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        if !self.waiting.swept {
            // Nothing is watched yet: every item is from before a restart.
            self.waiting.swept = true;
            let stale: Vec<String> = self
                .journal
                .attention()?
                .into_iter()
                .filter(|item| item.kind.as_deref() == Some(ATTENTION_WAITING))
                .map(|item| item.id)
                .collect();
            for id in stale {
                seqs.push(self.journal.append(&Event::AttentionCleared { id })?);
            }
        }
        let now = self.now();
        let debounce = self.waiting.debounce_ms.unwrap_or(DEFAULT_DEBOUNCE_MS);
        // Agents that ended (slept, exited, killed).
        let gone: Vec<String> = self
            .waiting
            .watches
            .keys()
            .filter(|agent| self.live_pty(&AgentId((*agent).clone())).is_none())
            .cloned()
            .collect();
        for agent in gone {
            let agent = AgentId(agent);
            seqs.extend(self.clear_waiting(&agent, "its agent ended")?);
            self.waiting.watches.remove(&agent.0);
            self.forget_activity(&agent);
        }
        for agent in std::mem::take(&mut self.waiting.turned) {
            seqs.extend(self.clear_waiting(&AgentId(agent), "a message started a new turn")?);
        }
        let items = self.journal.attention()?;
        let agents: Vec<String> = self.ptys.keys().cloned().collect();
        for agent in agents {
            let agent = AgentId(agent);
            if self.live_pty(&agent).is_none() {
                continue;
            }
            if !self.waiting.watches.contains_key(&agent.0) {
                let Ok(Some(pane_id)) = self.live_agent_pane(&agent) else {
                    continue;
                };
                self.ensure_watch(&agent, &pane_id);
                continue;
            }
            let new_word = self.new_output_word(&agent);
            if new_word.is_some() {
                self.output_after_turn_end(&agent);
            }
            let watch = &self.waiting.watches[&agent.0];
            let (pane_id, fallback, raised_at, turn_began) = (
                watch.pane_id.clone(),
                watch.fallback,
                watch.raised_at,
                watch.turn_began,
            );
            if let Some(raised_at) = raised_at {
                let item = items
                    .iter()
                    .find(|item| item.id == waiting_attention_id(&agent));
                let attempt_over = match item.and_then(|item| item.attempt_id.as_deref()) {
                    Some(id) => !self.journal.attempt(id)?.is_some_and(|attempt| {
                        matches!(
                            attempt.status,
                            AttemptStatus::Created | AttemptStatus::Running
                        )
                    }),
                    None => false,
                };
                let why = if item.is_none() {
                    Some("its item is gone")
                } else if attempt_over {
                    Some("its attempt ended")
                } else if new_word.is_some() && now.saturating_sub(raised_at) >= SETTLE_MS {
                    Some("new output (a new turn)")
                } else if self.more_specific_open(&agent, &pane_id, turn_began)? {
                    Some("a dialog, question or brief is open")
                } else {
                    None
                };
                if let Some(why) = why {
                    seqs.extend(self.clear_waiting(&agent, why)?);
                    if new_word.is_some() {
                        if let Some(watch) = self.waiting.watches.get_mut(&agent.0) {
                            watch.active = true;
                        }
                    }
                }
                continue;
            }
            if !fallback {
                continue;
            }
            if new_word.is_some() {
                if let Some(watch) = self.waiting.watches.get_mut(&agent.0) {
                    watch.active = true;
                }
                continue;
            }
            let quiet = self
                .last_output(&agent)
                .is_some_and(|last| now.saturating_sub(last) >= debounce);
            if self.waiting.watches[&agent.0].active && quiet {
                if let Some(watch) = self.waiting.watches.get_mut(&agent.0) {
                    watch.active = false;
                }
                let lines = self.stall_screen(&agent);
                let screen = self.visible_screen(&agent);
                let message = screen_message(&screen, &lines);
                tracing::info!(agent = %agent.0, "agent went quiet after output");
                self.set_activity(&agent, &pane_id, Activity::Waiting);
                // No hook text: its TL;DR on screen is its reply, if any.
                let notice_turn = self.waiting.watches[&agent.0].noticed.is_some();
                if let Some(reply) = screen_summary(&screen).and_then(|text| summary(&text)) {
                    if !notice_turn {
                        seqs.extend(self.journal_agent_reply(&agent, &pane_id, &reply)?);
                    }
                }
                seqs.extend(self.turn_end(&agent, &pane_id, &message, lines, false, None)?);
            }
        }
        Ok(seqs)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn questions_are_told_from_plain_replies() {
        for question in [
            "I looked at the logs.\n\nShould I restart the daemon?",
            "Done with the draft. Want me to open a PR?**",
            "Two options:\n1. Keep the cache?\n2. Drop it?\n\nTell me.",
            "Which branch should I base it on? main has the fix.\nI can wait.",
            "The plan is ready. Do you want me to start the first step.",
            "Should I continue with step 3 or stop here",
        ] {
            assert!(looks_like_question(question), "{question:?}");
        }
        for reply in [
            "Done. All 12 tests pass.",
            "I fixed the typo in README.md.\n\nLet me know if you need anything else.",
            "Is it slow? It was: the index was missing.\nAdded it; queries take 4 ms now.\nNothing else to do.",
            "",
        ] {
            assert!(!looks_like_question(reply), "{reply:?}");
        }
    }

    #[test]
    fn excerpts_keep_the_end_of_long_messages() {
        assert_eq!(excerpt("Short.\n\n\nReply?"), "Short.\n\nReply?");
        assert_eq!(excerpt(""), "");
        let long = format!("{}\n\nWhich option do you want?", "word ".repeat(100));
        assert_eq!(excerpt(&long), "\u{2026}Which option do you want?");
        let one = format!("{} end?", "word ".repeat(100));
        let cut = excerpt(&one);
        assert!(
            cut.starts_with('\u{2026}') && cut.ends_with("end?"),
            "{cut}"
        );
        assert!(
            cut.chars().count() <= EXCERPT_CHARS,
            "{}",
            cut.chars().count()
        );
        // A long last paragraph starts at a sentence, not mid-sentence.
        let sentences = format!(
            "{}Old news. {}Last?",
            "filler ".repeat(40),
            "word ".repeat(50)
        );
        assert_eq!(
            excerpt(&sentences),
            format!("\u{2026}{}Last?", "word ".repeat(50))
        );
    }

    #[test]
    fn excerpts_never_leave_a_code_block_open() {
        // The cut dropped the opening fence: it is opened again.
        let message = format!(
            "Look:\n\n```\n{}\n\n{}```\n\nDone?",
            "let x = 1;\n".repeat(30),
            "let y = 2;\n".repeat(5)
        );
        assert_eq!(
            excerpt(&message),
            format!("\u{2026}\n```\n{}```\n\nDone?", "let y = 2;\n".repeat(5))
        );
        // A whole code block that was dropped needs nothing.
        let dropped = format!("```\n{}```\n\nDone?", "let x = 1;\n".repeat(40));
        assert_eq!(excerpt(&dropped), "\u{2026}Done?");
        // The end of one long open block: opened again and closed.
        let open = format!("```\n{}", "x = 1\n".repeat(80));
        let cut = excerpt(&open);
        assert!(
            cut.starts_with("\u{2026}\n```\nx = 1") && cut.ends_with("x = 1\n```"),
            "{cut}"
        );
        assert_eq!(fences(&cut), 2, "{cut}");
    }

    #[test]
    fn summaries_are_the_last_tldr_line() {
        for (message, want) in [
            ("I did it.\n\nTL;DR: Fixed the bug.", "Fixed the bug."),
            ("tl;dr: lower case", "lower case"),
            ("TLDR: no semicolon", "no semicolon"),
            ("**TL;DR:** bold marker", "bold marker"),
            ("**TL;DR: bold line**", "bold line"),
            ("_TL;DR:_ italic marker", "italic marker"),
            ("> TL;DR: quoted", "quoted"),
            ("- TL;DR: bullet", "bullet"),
            ("* **TL;DR** \u{2014} dash", "dash"),
            ("TL;DR - hyphen", "hyphen"),
            // Wrapped onto the next lines, up to a blank line.
            (
                "TL;DR: Moved the parser\ninto its own module.\n\nOther text.",
                "Moved the parser into its own module.",
            ),
            ("> TL;DR: quoted\n> and wrapped", "quoted and wrapped"),
            // The last marker wins.
            ("TL;DR: old\n\nMore work.\n\nTL;DR: new", "new"),
            // One in a code block is not the agent's.
            ("TL;DR: real\n\n```\nTL;DR: in code\n```", "real"),
        ] {
            assert_eq!(summary(message).as_deref(), Some(want), "{message:?}");
        }
        for message in [
            "Just a reply.",
            "TL;DR:",
            "TL;DR: **",
            "TLDRs are short.",
            "Say `TL;DR: x` at the end.",
            "```\nTL;DR: only in code\n```",
        ] {
            assert_eq!(summary(message), None, "{message:?}");
        }
        let long = summary(&format!("TL;DR: {}", "word ".repeat(200))).unwrap();
        assert!(
            long.ends_with("word\u{2026}") && long.chars().count() <= SUMMARY_CHARS,
            "{long}"
        );
    }

    #[test]
    fn the_screen_fallback_takes_a_wrapped_tldr_above_the_prompt() {
        let screen = concat!(
            "\u{25CF} Done with the refactor.\n",
            "\n",
            "\u{25CF} TL;DR: Moved the parser into its own\n",
            "  module; all tests pass. Want me to\n",
            "  open a PR?\n",
            "\u{256D}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256E}\n",
            "\u{2502} >      \u{2502}\n",
            "\u{2570}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256F}\n",
            "  ctx 40% \u{00B7} opus\n",
        );
        let message = screen_message(screen, &[]);
        assert_eq!(
            summary(&message).as_deref(),
            Some("Moved the parser into its own module; all tests pass. Want me to open a PR?")
        );
        assert!(looks_like_question(&message));
        // An older turn's TL;DR with new text below is not this turn's.
        let stale = format!("TL;DR: Old turn.\n\n{}", "New output.\n".repeat(5));
        let lines = vec!["New output.".to_string(), ">".to_string()];
        assert_eq!(screen_message(&stale, &lines), "New output.");
    }
}
