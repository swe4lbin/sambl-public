//! Typing into agent panes (docs/c4.md, "Typing into agent panes").
//!
//! Everything the daemon types into an agent's TUI and submits goes
//! through [`Daemon::submit`]: messages, restart notices, the daemon's own
//! notices (changed plan settings, a promoted session's brief, a reused
//! worker's next stage) and typed `session-send` lines. Nothing else
//! submits text. A knowledge change is never typed as a turn of its own:
//! it waits in the agent's knowledge digest (`knowledge_digest`), which an
//! omp pane gets in front of the next text typed into it for another
//! reason. The other PTY writes are keys, not
//! text: the user's raw keys (`session-send --raw`, held while a submit is
//! confirmed, below), the trust prompt's answer (`trust`, after parsing
//! the prompt) and the terminal's cursor-position replies.
//!
//! [`Daemon::submit`] types only when the pane's screen, looked at again
//! just before, positively shows the agent's input box, empty, at the
//! bottom (`dialog::input_box`): never into Claude Code's trust prompt or
//! one of its dialogs, a login, rate-limit or update screen, or text the
//! user has started typing. Otherwise the text waits, in order: messages
//! in the journal's queue (`MessageQueued`), restart notices among the
//! owed ones, everything else in the pane's outbox (in memory: lost with
//! the agent or the daemon, never typed twice). The wake pump tries again;
//! a pane held for `WakeTuning::hold_attention_ms` (a minute) for another
//! reason than a dialog or the trust prompt (which have their own) raises
//! an attention item.
//!
//! A Claude Code pane is owed one confirming submit key after each submit
//! (under load Claude reads the first one as part of the typed text). It
//! is sent only while the input box still shows the typed text, never
//! into a dialog or the user's own text, and again (at most
//! [`MAX_RESUBMITS`] times) while the text still stays there; keys the user
//! types in the pane meanwhile are held until it is settled, so they cannot
//! land between.
//!
//! An empty box afterwards is no proof the text was sent: Claude Code
//! drops the keys typed while it ends a turn (its Stop hook runs), and the
//! answered-in-chat notice typed from that hook was lost so, marked
//! delivered (stage "Daemon messages marked delivered but lost"). So a
//! message to a Claude Code pane stays queued until its submit shows
//! ([`Daemon::submit_seen`]: its transcript has the prompt, sent or
//! queued, or its screen shows the text outside the box); only then is it
//! journaled delivered. Text that left the box is looked for a while
//! (`WakeTuning::submit_seen_grace_ms`): Claude Code takes text typed
//! while it ends a turn but writes the prompt only once it has. One that
//! does not show by then is typed again (unless it showed meanwhile), at most
//! [`MAX_RETYPES`] times, then held ([`Hold::Unconfirmed`]) with the
//! input-held item; outbox text is typed again the same way. Text of
//! which only the end shows as a prompt reached the agent cut off: typing
//! it again only repeats that end, so it is not, and a message counts as
//! delivered with a one-line notice naming it instead. A crash
//! before the submit shows types it again after the restart rather than
//! losing it. And nothing is typed into a Claude Code pane while it ends
//! its turn: for `WakeTuning::turn_end_settle_ms` after its Stop hook
//! reported the turn end, and longer (at most [`TURN_END_MAX_MS`]) while
//! its status line still says a turn runs.

use crate::dialog::Screen;
use crate::{Daemon, DaemonError, SupervisedPty};
use sambl_wire::*;
use std::collections::VecDeque;

/// Pause before Claude Code's submit key. Checked against Claude Code 2.1.283
/// on Windows (docs/verification/sessions): 20, 50 and 150 ms all submit.
const CLAUDE_SUBMIT_GAP: std::time::Duration = std::time::Duration::from_millis(150);

/// A confirming submit key still waiting for the input box this long
/// (a dialog opened over it) is given up.
pub(crate) const CONFIRM_GIVE_UP_MS: u64 = 10 * 60_000;

/// Most submit keys sent after the confirming one while the typed text
/// still shows in Claude Code's input box: under heavy load Claude dropped
/// the confirming key too.
const MAX_RESUBMITS: u32 = 3;

/// Most times text whose submit did not show is typed again before the
/// pane is held for the user ([`Hold::Unconfirmed`]).
const MAX_RETYPES: u32 = 2;

/// Longest a Claude Code pane is held after its Stop hook while its status
/// line still says a turn runs (a status line Sambl misreads must not
/// hold it for good).
const TURN_END_MAX_MS: u64 = 15_000;

/// Characters (letters and digits only) of typed text looked for in a
/// transcript or on screen as the sign of its submit.
const SIGN_CHARS: usize = 48;

/// Bytes at the end of a Claude Code transcript searched for a submit.
const TRANSCRIPT_TAIL: u64 = 512 * 1024;

/// Bracketed-paste marks around text typed into Claude Code.
const PASTE_START: &str = "\x1b[200~";
const PASTE_END: &str = "\x1b[201~";

/// PTY writes that type `text` into `cli`'s TUI and submit it, each with the
/// pause before it. Claude Code reads a burst ending in CR (text + CRLF in
/// one write) as a paste: the CR becomes a newline in its input box and
/// nothing is sent. The submit key must arrive as a keypress of its own.
///
/// Claude Code gets the text as one bracketed paste. Typed as plain keys,
/// it arrives as several key events (each console read, each line) and a
/// busy or freshly resumed Claude Code 2.1.283 on Windows kept only the
/// last of them: its box, and the prompt it submitted or queued, held the
/// end of the reply hint (`y '...'`, `un run-107723 --from ...`), typed
/// again and again (stage "repeated reply-hint fragments", 2026-10-29).
/// Its input parser gathers a paste across reads and inserts it in one
/// step; a submit key that comes while it does so waits for it. A long
/// paste may show as a "[Pasted text #1 +N lines]" chip
/// ([`shows_typed`]); the prompt still holds all of it, in the transcript
/// inside `<pasted_content id="…">` tags (a 1464-character one; 743
/// characters stayed plain), which [`signs`] see through. ESC is dropped
/// from the text so it cannot end the paste early.
/// omp and plain shells submit a line on CRLF.
fn submit_writes(text: &str, cli: Option<AgentCli>) -> Vec<(std::time::Duration, Vec<u8>)> {
    if cli == Some(AgentCli::Claude) {
        let text: String = text.chars().filter(|ch| *ch != '\x1b').collect();
        vec![
            (
                std::time::Duration::ZERO,
                format!("{PASTE_START}{text}{PASTE_END}").into_bytes(),
            ),
            (CLAUDE_SUBMIT_GAP, b"\r".to_vec()),
        ]
    } else {
        vec![(
            std::time::Duration::ZERO,
            format!("{text}\r\n").into_bytes(),
        )]
    }
}

/// Type `text` and submit it under one hold of the PTY writer, so nothing
/// else written to the pane lands between the text and its submit key. On
/// the pane's writer thread: never under the daemon lock.
fn write_submit(pty: &SupervisedPty, text: &str, cli: Option<AgentCli>) -> std::io::Result<()> {
    pty.queue_writes(submit_writes(text, cli))
}

fn write_raw(pty: &SupervisedPty, bytes: &[u8]) -> std::io::Result<()> {
    pty.queue_writes(vec![(std::time::Duration::ZERO, bytes.to_vec())])
}

/// Text without whitespace: an input box wraps it anywhere.
fn squashed(text: &str) -> String {
    text.chars().filter(|ch| !ch.is_whitespace()).collect()
}

/// `text`'s letters and digits: what a transcript, a screen and Claude
/// Code's input cleanup all keep.
fn plain(text: &str) -> String {
    text.chars().filter(|ch| ch.is_alphanumeric()).collect()
}

/// The start and the end of `typed` ([`SIGN_CHARS`] each), as [`plain`]
/// text: a long text scrolls its start off the screen.
fn signs(typed: &str) -> (String, String) {
    let plain: Vec<char> = plain(typed).chars().collect();
    let head = plain.iter().take(SIGN_CHARS).collect();
    let tail = plain[plain.len().saturating_sub(SIGN_CHARS)..]
        .iter()
        .collect();
    (head, tail)
}

/// Whether an input box showing `shown` holds `typed`, not yet submitted:
/// all of it or a part (the box scrolls), or the chip Claude Code folds a
/// long paste into ("[Pasted text #1 +12 lines]").
/// Also typed behind text already there (a restart notice whose submit was
/// lost while a resumed Claude Code loaded): it sits unsent all the same.
fn shows_typed(shown: &str, typed: &str) -> bool {
    let squashed_shown = squashed(shown);
    if squashed_shown.is_empty() {
        return false;
    }
    if squashed_shown.starts_with("[Pastedtext#") || squashed(typed).contains(&squashed_shown) {
        return true;
    }
    let (head, tail) = signs(typed);
    let shown = plain(shown);
    !head.is_empty() && (shown.contains(&head) || shown.contains(&tail))
}

/// How often typed text's start and end showed ([`signs`]): prompts in
/// the agent's transcript that have its start, and its start and end on
/// its screen above the input box. Taken when it is typed, so a submit
/// shows only by more of them: a restart notice is the same text each
/// time, and the last one's prompt and screen lines passed for the new
/// one's submit (2026-11-05: the next message was typed behind a notice
/// that never went, and both sat in the box).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Sightings {
    transcript: usize,
    screen: usize,
}

/// Fewest characters (whitespace left out) of a prompt taken as the cut-off
/// end of typed text (`y '...'` is 6).
const CUT_MIN_CHARS: usize = 6;

/// Prompts at the end of a transcript looked at for a cut-off end.
const CUT_PROMPTS: usize = 5;

/// Whether `prompt` is only the end of `typed`: what Claude Code submitted
/// when it lost the start of the text ([`submit_writes`]).
fn cut_end_of(prompt: &str, typed: &str) -> bool {
    let prompt = squashed(prompt);
    let typed = squashed(typed);
    prompt.chars().count() >= CUT_MIN_CHARS
        && prompt.len() < typed.len()
        && typed.ends_with(&prompt)
}

/// The one-line notice typed instead of text that reached the agent cut
/// off (`ids`: the messages it held): typing it again repeats the cut.
fn cut_notice(ids: &[String]) -> String {
    match ids {
        [id] => format!(
            "[Sambl] Only the end of message {id} reached you; its start was lost while it was typed. Read it in full: sambl message show {id}"
        ),
        ids => format!(
            "[Sambl] Only the end of messages {} reached you; their start was lost while they were typed. Read each in full: sambl message show <id>",
            ids.join(", ")
        ),
    }
}

/// What became of typed text that left the input box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Taken {
    /// Its submit showed (or cannot be looked for).
    Seen,
    /// Only its end showed as a prompt ([`cut_end_of`]).
    Cut,
    /// It showed nowhere.
    Lost,
}

/// Why nothing is typed into a pane now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Hold {
    /// Claude Code's folder trust prompt is up or being answered.
    Trust,
    /// Claude Code shows one of its dialogs.
    Dialog,
    /// The screen does not show the input box.
    NoInputBox,
    /// The input box holds text (the user's, or an earlier submit's).
    Typed,
    /// The confirming submit key of the last submit is still owed.
    Submitting,
    /// Claude Code still ends its turn: keys typed now can be lost.
    TurnEnding,
    /// Text typed into it again and again never showed as submitted.
    Unconfirmed,
}

impl Hold {
    fn reason(self) -> &'static str {
        match self {
            Hold::Trust => "Claude Code's folder trust prompt is up",
            Hold::Dialog => "the agent shows a dialog",
            Hold::NoInputBox => "its screen does not show the agent's input box",
            Hold::Typed => "its input box holds text that was not sent",
            Hold::Submitting => "the last text typed into it is not confirmed yet",
            Hold::TurnEnding => "the agent is still ending its turn",
            Hold::Unconfirmed => {
                "Sambl typed its next message several times but never saw the agent take it"
            }
        }
    }

    /// Holds whose screens have an attention item of their own (or none
    /// worth one).
    fn raises(self) -> bool {
        matches!(self, Hold::NoInputBox | Hold::Typed | Hold::Unconfirmed)
    }
}

/// What [`Daemon::submit`] did.
#[derive(Debug)]
pub(crate) enum Submit {
    Typed,
    Held(Hold),
    /// The agent is gone or its PTY refused the write.
    Failed(std::io::Error),
}

/// What a submit typed, kept until it shows as sent.
#[derive(Debug, Clone)]
pub(crate) enum Typed {
    /// A queued message (its ID): journaled delivered once its submit
    /// shows, typed again from the queue if it does not.
    Message(String),
    /// An outbox entry: back to the front of the outbox if it does not show.
    Outgoing(Outgoing),
    /// One digest of several queued messages (their IDs, oldest first): all
    /// journaled delivered once its submit shows, typed again if it does not.
    Digest(Vec<String>),
    /// A restart notice: owed again if it does not show (a resumed Claude
    /// Code still loading can lose its submit key), and nothing queued for
    /// the pane is typed behind it meanwhile.
    Notice(crate::restart_notice::OwedNotice),
}

/// Text waiting in a pane's outbox for its input box.
#[derive(Debug, Clone)]
pub(crate) struct Outgoing {
    pub agent: AgentId,
    pub text: String,
    /// Names it in logs.
    pub what: &'static str,
}

/// A Claude Code pane owed a confirming submit key.
#[derive(Debug, Clone)]
pub(crate) struct Confirm {
    pub agent: AgentId,
    /// When the text was typed, then when the last submit key went (clock
    /// ms).
    pub at: u64,
    /// When the text was typed (clock ms).
    pub typed_at: u64,
    pub typed: String,
    /// Typed with `InputTypeAnyway`: the key goes even though the screen
    /// shows no input box Sambl recognises.
    pub forced: bool,
    /// Lone submit keys sent so far: the confirming one, then resubmits.
    pub keys: u32,
    /// The typed text's [`Sightings`] before it was typed.
    pub before: Sightings,
    /// What it was, to deliver or type again ([`Daemon::settle_submit`]).
    pub what: Option<Typed>,
}

impl Confirm {
    pub(crate) fn new(agent: &AgentId, at: u64, typed: &str, forced: bool) -> Self {
        Self {
            agent: agent.clone(),
            at,
            typed_at: at,
            typed: typed.to_string(),
            forced,
            keys: 0,
            before: Sightings::default(),
            what: None,
        }
    }
}

/// A pane something waits for: since when, why, and the attention item
/// raised for it, if one is.
#[derive(Debug, Clone)]
pub(crate) struct Held {
    pub agent: AgentId,
    pub since: u64,
    pub hold: Hold,
    /// The hold the attention item was raised for, and whether it offers
    /// to type anyway.
    pub raised: Option<(Hold, bool)>,
}

impl Daemon {
    /// Why nothing may be typed into `agent`'s pane now, from a fresh look
    /// at its screen; `None` when its input box is up and empty (or it is
    /// no agent CLI the daemon can read, such as a shell).
    pub(crate) fn input_hold(&mut self, agent: &AgentId) -> Option<Hold> {
        if let Ok(Some(pane)) = self.live_agent_pane(agent) {
            if self.sleep.confirm.contains_key(&pane.0) {
                return Some(Hold::Submitting);
            }
        }
        let hold = match self.input_screen(agent) {
            Screen::Unknown => None,
            Screen::Input(input) if input.text.is_empty() => None,
            Screen::Input(_) => Some(Hold::Typed),
            Screen::Trust => return Some(Hold::Trust),
            Screen::Dialog => return Some(Hold::Dialog),
            Screen::NoInputBox if self.forced(agent) => None,
            Screen::NoInputBox => Some(Hold::NoInputBox),
        };
        if self.turn_ending(agent) {
            return Some(Hold::TurnEnding);
        }
        if hold.is_none() && self.sleep.unconfirmed.contains(&agent.0) {
            return Some(Hold::Unconfirmed);
        }
        hold
    }

    /// Whether `agent`'s Claude Code may still be ending the turn its Stop
    /// hook reported ([`Daemon::turn_ended`]): for the settle time, and
    /// while its screen says a turn runs (at most [`TURN_END_MAX_MS`]).
    /// Looks at the screen as last drawn.
    fn turn_ending(&mut self, agent: &AgentId) -> bool {
        let Some(since) = self.sleep.turn_ends.get(&agent.0).copied() else {
            return false;
        };
        // Counted from a resume: the settle starts over when the PC slept
        // through it, so text is not typed into a turn still ending.
        let now = self.now();
        let age = self.elapsed_since(now, since);
        if age < self.wake_tuning.turn_end_settle_ms
            || (age < TURN_END_MAX_MS && self.screen_busy(agent))
        {
            return true;
        }
        self.sleep.turn_ends.remove(&agent.0);
        false
    }

    /// Claude Code's Stop hook reported that `agent`'s turn ends: nothing
    /// is typed into its pane until it has ([`Hold::TurnEnding`]).
    pub(crate) fn turn_ended(&mut self, agent: &AgentId) {
        let now = self.now();
        self.sleep.turn_ends.insert(agent.0.clone(), now);
        // A turn that ended shows the agent takes input: text it never
        // seemed to take ([`Hold::Unconfirmed`]) goes again, instead of
        // holding every later message until the user says to type anyway.
        if self.sleep.unconfirmed.remove(&agent.0) {
            tracing::info!(agent = %agent.0, "agent finished a turn; held text goes on");
        }
        self.sleep.auto_resumed.remove(&agent.0);
    }

    /// The user said to type into `agent`'s pane anyway, and its screen
    /// shows no dialog or prompt.
    fn forced(&self, agent: &AgentId) -> bool {
        self.live_agent_pane(agent)
            .ok()
            .flatten()
            .is_some_and(|pane| self.sleep.forced.contains(&pane.0))
            && !self.screen_covered(agent)
    }

    /// `InputTypeAnyway`: type what is held for `agent`'s pane although
    /// its screen shows no input box Sambl recognises: a detection miss
    /// must never stall a plan. Refused while the screen shows a dialog,
    /// the trust prompt or typed text, or when nothing is held.
    pub(crate) fn type_anyway(&mut self, agent: &AgentId) -> Result<Vec<u64>, DaemonError> {
        let pane = self
            .live_agent_pane(agent)?
            .filter(|_| self.live_pty(agent).is_some())
            .ok_or_else(|| DaemonError::Rejected(format!("{} is not running", agent.0)))?;
        if self.waiting_for(&pane)? == 0 {
            return Err(DaemonError::Rejected(format!(
                "nothing is held for {}",
                agent.0
            )));
        }
        match self.input_hold(agent) {
            Some(Hold::NoInputBox) if !self.screen_covered(agent) => {}
            // Typed once more, and taken as sent.
            Some(Hold::Unconfirmed) => {
                self.sleep.unconfirmed.remove(&agent.0);
            }
            None | Some(Hold::Submitting | Hold::TurnEnding) => return Ok(Vec::new()),
            Some(hold) => {
                return Err(DaemonError::Rejected(format!(
                    "not typed into {}: {}",
                    agent.0,
                    hold.reason()
                )))
            }
        }
        tracing::warn!(pane = %pane.0, agent = %agent.0, "typing held text although the screen shows no recognised input box (type anyway)");
        self.sleep.forced.insert(pane.0);
        self.pump_wakes()
    }

    /// The one way text is typed into an agent's pane and submitted.
    /// Looks at the screen first and types only into the idle, empty input
    /// box; `before` runs between that look and the write (to journal the
    /// delivery, or for a Claude Code pane the message's place in the
    /// queue, first). A Claude Code pane is then owed its confirming
    /// submit key, and `what` waits for its submit to show.
    pub(crate) fn submit(
        &mut self,
        agent: &AgentId,
        text: &str,
        what: Option<Typed>,
        before: impl FnOnce(&mut Self) -> Result<Vec<u64>, DaemonError>,
    ) -> Result<(Submit, Vec<u64>), DaemonError> {
        let Some(pty) = self.live_pty(agent) else {
            return Ok((
                Submit::Failed(std::io::Error::other("the agent is not live")),
                Vec::new(),
            ));
        };
        let pane = self.live_agent_pane(agent)?;
        if let Some(hold) = self.input_hold(agent) {
            if let Some(pane) = &pane {
                self.note_hold(pane, agent, hold);
            }
            return Ok((Submit::Held(hold), Vec::new()));
        }
        let cli = self.agent_cli(agent)?;
        // An omp agent's pending knowledge digest rides along, on the same
        // line (Claude Code's comes from its prompt hook).
        let digest = if cli == Some(AgentCli::Omp) {
            self.knowledge_digests.line(agent)
        } else {
            None
        };
        let sighted = if cli == Some(AgentCli::Claude) {
            self.sightings(agent, text)
        } else {
            Sightings::default()
        };
        let seqs = before(self)?;
        let written = match &digest {
            Some(digest) => write_submit(&pty, &format!("{digest} {text}"), cli),
            None => write_submit(&pty, text, cli),
        };
        if let Err(error) = written {
            return Ok((Submit::Failed(error), seqs));
        }
        if digest.is_some() {
            self.knowledge_digests.take(agent);
        }
        if let Some(pane) = pane {
            if cli == Some(AgentCli::Claude) {
                let at = self.now();
                let forced = self.sleep.forced.contains(&pane.0);
                let mut confirm = Confirm::new(agent, at, text, forced);
                confirm.before = sighted;
                confirm.what = what;
                self.sleep.confirm.insert(pane.0.clone(), confirm);
            }
            self.touch_pane(&pane);
        }
        Ok((Submit::Typed, seqs))
    }

    /// Type `text` into `agent`'s pane as soon as its input box is idle:
    /// at once when it is and nothing else waits for the pane, else from
    /// the outbox, in order. `what` names it in logs. Dropped only when the
    /// agent ends.
    pub(crate) fn send_to_agent(
        &mut self,
        agent: &AgentId,
        text: String,
        what: &'static str,
    ) -> Result<(), DaemonError> {
        let Some(pane) = self.live_agent_pane(agent)? else {
            tracing::warn!(agent = %agent.0, what, "agent has no pane; nothing typed");
            return Ok(());
        };
        let entry = Outgoing {
            agent: agent.clone(),
            text,
            what,
        };
        if self.pane_busy(&pane)? {
            tracing::info!(pane = %pane.0, agent = %agent.0, what, "queued behind what already waits for the pane");
            self.sleep
                .outbox
                .entry(pane.0)
                .or_default()
                .push_back(entry);
            return Ok(());
        }
        let (submit, _) = self.submit(
            agent,
            &entry.text,
            Some(Typed::Outgoing(entry.clone())),
            |_| Ok(Vec::new()),
        )?;
        match submit {
            Submit::Typed => {
                tracing::debug!(pane = %pane.0, agent = %agent.0, what, "typed");
                self.sleep.last_delivery.insert(pane.0, self.now());
            }
            Submit::Held(hold) => {
                tracing::info!(pane = %pane.0, agent = %agent.0, what, why = hold.reason(), "held until the input box is idle");
                self.sleep
                    .outbox
                    .entry(pane.0)
                    .or_default()
                    .push_back(entry);
            }
            Submit::Failed(error) => {
                tracing::warn!(%error, pane = %pane.0, agent = %agent.0, what, "could not type; kept for another try");
                self.sleep.last_delivery.insert(pane.0.clone(), self.now());
                self.sleep
                    .outbox
                    .entry(pane.0)
                    .or_default()
                    .push_back(entry);
            }
        }
        Ok(())
    }

    /// Something already waits to be typed into `pane`: it wakes, a
    /// restart notice or a message is owed, or its outbox holds text.
    pub(crate) fn pane_busy(&mut self, pane: &PaneId) -> Result<bool, DaemonError> {
        Ok(self.sleep.waking.contains_key(&pane.0)
            || self.sleep.notices.contains_key(&pane.0)
            || self
                .sleep
                .outbox
                .get(&pane.0)
                .is_some_and(|queue| !queue.is_empty())
            || self.has_pending_for(pane)?
            || self.account_move_holds_messages(pane)?)
    }

    /// Type the oldest outbox entry of each pane whose input box is idle.
    pub(crate) fn flush_outbox(&mut self, now: u64) -> Result<(), DaemonError> {
        let panes: Vec<String> = self
            .sleep
            .outbox
            .iter()
            .filter(|(_, queue)| !queue.is_empty())
            .map(|(pane, _)| pane.clone())
            .collect();
        for pane in panes {
            if self.sleep.waking.contains_key(&pane)
                || self.sleep.notices.contains_key(&pane)
                || self
                    .sleep
                    .last_delivery
                    .get(&pane)
                    .is_some_and(|at| now.saturating_sub(*at) < self.wake_tuning.delivery_gap_ms)
            {
                continue;
            }
            let Some(entry) = self
                .sleep
                .outbox
                .get(&pane)
                .and_then(|queue| queue.front())
                .cloned()
            else {
                continue;
            };
            if self.live_pty(&entry.agent).is_none() {
                let dropped = self
                    .sleep
                    .outbox
                    .remove(&pane)
                    .map_or(0, |queue| queue.len());
                tracing::warn!(%pane, agent = %entry.agent.0, dropped, "agent ended; text waiting for its pane dropped");
                continue;
            }
            let (submit, _) = self.submit(
                &entry.agent,
                &entry.text,
                Some(Typed::Outgoing(entry.clone())),
                |_| Ok(Vec::new()),
            )?;
            match submit {
                Submit::Typed => {
                    tracing::info!(%pane, agent = %entry.agent.0, what = entry.what, "held text typed");
                    if let Some(queue) = self.sleep.outbox.get_mut(&pane) {
                        queue.pop_front();
                    }
                    self.sleep.last_delivery.insert(pane, now);
                }
                Submit::Held(_) => {}
                Submit::Failed(error) => {
                    tracing::warn!(%error, %pane, what = entry.what, "could not type held text; trying again later");
                    self.sleep.last_delivery.insert(pane, now);
                }
            }
        }
        self.sleep.outbox.retain(|_, queue| !queue.is_empty());
        Ok(())
    }

    /// `pane` waits for its input box (`hold`): remembered for the
    /// attention item.
    fn note_hold(&mut self, pane: &PaneId, agent: &AgentId, hold: Hold) {
        let now = self.now();
        let held = self.sleep.holds.entry(pane.0.clone()).or_insert(Held {
            agent: agent.clone(),
            since: now,
            hold,
            raised: None,
        });
        held.agent = agent.clone();
        held.hold = hold;
    }

    /// Items waiting for `pane`: queued messages, an owed restart notice,
    /// outbox entries.
    fn waiting_for(&mut self, pane: &PaneId) -> Result<usize, DaemonError> {
        let messages = self
            .pending()?
            .iter()
            .filter(|(_, queued)| queued == pane)
            .count();
        Ok(messages
            + usize::from(self.sleep.notices.contains_key(&pane.0))
            + self.sleep.outbox.get(&pane.0).map_or(0, VecDeque::len))
    }

    /// Keep the "held" attention items in step: raised for a pane that has
    /// waited `WakeTuning::hold_attention_ms` for its input box, cleared
    /// once nothing waits for it or its agent ended.
    pub(crate) fn pump_holds(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        if !self.sleep.holds_swept {
            // Holds live in memory: every item is from before a restart,
            // whose agents are gone. A pane still held raises it again.
            self.sleep.holds_swept = true;
            let stale: Vec<String> = self
                .journal
                .attention()?
                .into_iter()
                .filter(|item| item.kind.as_deref() == Some(ATTENTION_INPUT_HELD))
                .map(|item| item.id)
                .collect();
            for id in stale {
                seqs.extend(self.clear_attention(&id)?);
            }
        }
        // Typing anyway ends once nothing waits for the pane.
        let forced: Vec<String> = self.sleep.forced.iter().cloned().collect();
        for pane in forced {
            let pane_id = PaneId(pane.clone());
            let live = self
                .pane_agent(&pane_id)
                .ok()
                .flatten()
                .is_some_and(|agent| self.live_pty(&agent).is_some());
            if !live || self.waiting_for(&pane_id)? == 0 {
                self.sleep.forced.remove(&pane);
            }
        }
        let ended: Vec<String> = self
            .sleep
            .unconfirmed
            .iter()
            .filter(|agent| self.live_pty(&AgentId((*agent).clone())).is_none())
            .cloned()
            .collect();
        for agent in ended {
            self.sleep.unconfirmed.remove(&agent);
            self.sleep.auto_resumed.remove(&agent);
        }
        let panes: Vec<String> = self.sleep.holds.keys().cloned().collect();
        for pane_key in panes {
            let pane = PaneId(pane_key.clone());
            let Some(held) = self.sleep.holds.get(&pane_key).cloned() else {
                continue;
            };
            let live = self.live_pty(&held.agent).is_some();
            let waiting = if live { self.waiting_for(&pane)? } else { 0 };
            // Waiting only on the confirming key: settled by itself.
            let hold = if waiting == 0 {
                None
            } else {
                match self.input_hold(&held.agent) {
                    None | Some(Hold::Submitting) => None,
                    Some(hold) => Some(hold),
                }
            };
            let Some(hold) = hold else {
                self.sleep.holds.remove(&pane_key);
                if held.raised.is_some() {
                    tracing::info!(pane = %pane_key, "input box idle again; held text goes on");
                    seqs.extend(self.clear_attention(&input_held_attention_id(&pane))?);
                }
                continue;
            };
            let held_for = self.elapsed_since(now, held.since);
            // Text whose submit never showed (keys lost while a restarted
            // or loaded agent was busy) goes once more by itself once the
            // input box stayed empty and idle: after a daemon restart every
            // resumed pane waited for the user's Type anyway (2026-11-01).
            // Typed again and still not seen, it counts as sent
            // (`held_before`), so this cannot loop.
            if hold == Hold::Unconfirmed
                && held_for >= self.wake_tuning.auto_resume_ms
                && !self.screen_busy(&held.agent)
                && self.sleep.auto_resumed.insert(held.agent.0.clone())
            {
                tracing::info!(pane = %pane_key, agent = %held.agent.0, held_ms = held_for, "input box idle; held text goes on by itself");
                self.sleep.unconfirmed.remove(&held.agent.0);
                self.sleep.holds.remove(&pane_key);
                if held.raised.is_some() {
                    seqs.extend(self.clear_attention(&input_held_attention_id(&pane))?);
                }
                continue;
            }
            let due = held_for >= self.wake_tuning.hold_attention_ms;
            // Nothing on screen explains the hold: maybe an input box the
            // detection does not know.
            let unexplained = hold == Hold::NoInputBox && !self.screen_covered(&held.agent);
            let anyway = unexplained || hold == Hold::Unconfirmed;
            let wanted = (due && hold.raises()).then_some((hold, anyway));
            if wanted == held.raised {
                if let Some(entry) = self.sleep.holds.get_mut(&pane_key) {
                    entry.hold = hold;
                }
                continue;
            }
            match wanted {
                Some((hold, anyway)) => {
                    seqs.extend(self.raise_hold(&pane, &held.agent, hold, anyway, waiting)?)
                }
                None => seqs.extend(self.clear_attention(&input_held_attention_id(&pane))?),
            }
            if let Some(entry) = self.sleep.holds.get_mut(&pane_key) {
                entry.hold = hold;
                entry.raised = wanted;
            }
        }
        Ok(seqs)
    }

    /// "Sambl is holding N messages for <pane>: <why>", with its screen.
    /// `anyway`: it offers to type anyway.
    fn raise_hold(
        &mut self,
        pane_id: &PaneId,
        agent: &AgentId,
        hold: Hold,
        anyway: bool,
        waiting: usize,
    ) -> Result<Vec<u64>, DaemonError> {
        let Ok(pane) = self.pane(pane_id) else {
            return Ok(Vec::new());
        };
        let name = if pane.title.trim().is_empty() {
            pane.id.0.clone()
        } else {
            pane.title.trim().to_string()
        };
        let plural = if waiting == 1 { "" } else { "s" };
        let label = if hold == Hold::Unconfirmed {
            format!(
                "Sambl is holding {waiting} message{plural} for {name}: {}. Its keys may have been lost. If its input box is empty and idle, Type anyway sends the next one once more and goes on.",
                hold.reason()
            )
        } else if anyway {
            format!(
                "Sambl is holding {waiting} message{plural} for {name}: its screen shows no dialog, prompt or typed text, but no input box Sambl recognises either. Sambl's screen detection may not recognise this agent's screen: if the pane's input box is empty and idle, Type anyway sends the held text."
            )
        } else {
            format!(
                "Sambl is holding {waiting} message{plural} for {name}: {}. Type in the pane or close what covers its input box.",
                hold.reason()
            )
        };
        tracing::info!(pane = %pane.id.0, agent = %agent.0, waiting, why = hold.reason(), anyway, "text held for a pane; attention raised");
        let attempt = self.active_worker_pane(&pane)?.and_then(|id| {
            self.journal
                .attempts()
                .ok()?
                .into_iter()
                .find(|a| a.id == id)
        });
        let item = AttentionItem {
            id: input_held_attention_id(&pane.id),
            label,
            run_id: Some(pane.run_id.clone()),
            kind: Some(ATTENTION_INPUT_HELD.into()),
            stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
            attempt_id: attempt.map(|attempt| attempt.id),
            agent_id: Some(agent.clone()),
            screen_lines: self.stall_screen(agent),
            type_anyway: anyway,
            ..Default::default()
        };
        Ok(vec![self
            .journal
            .append(&Event::AttentionUpserted { item })?])
    }

    /// Keys the user types into `agent`'s pane (`session-send --raw`):
    /// held while a submit's confirming key is owed, so they never land
    /// between the typed text and the key, then written in order.
    pub(crate) fn user_keys(
        &mut self,
        agent: &AgentId,
        pty: &SupervisedPty,
        bytes: &[u8],
    ) -> Result<(), DaemonError> {
        let now = self.now();
        let owed = self.live_agent_pane(agent)?.is_some_and(|pane| {
            self.sleep.confirm.get(&pane.0).is_some_and(|confirm| {
                now.saturating_sub(confirm.at) < self.wake_tuning.confirm_submit_ms
            })
        });
        if owed || self.sleep.held_keys.contains_key(&agent.0) {
            self.sleep
                .held_keys
                .entry(agent.0.clone())
                .or_default()
                .extend_from_slice(bytes);
            return Ok(());
        }
        write_raw(pty, bytes)
            .map_err(sambl_natives::NativeError::Io)
            .map_err(DaemonError::Native)
    }

    /// Send each due confirming submit key, if the input box still shows
    /// the typed text (else it was submitted, or the box holds someone
    /// else's text, or a dialog covers it: then it waits), and release the
    /// user's keys held meanwhile. After each key the screen is looked at
    /// again a pause later: while the text still shows, another key goes,
    /// at most [`MAX_RESUBMITS`] times. Once the text left the box, what
    /// was typed is settled ([`Daemon::settle_submit`]).
    pub(crate) fn confirm_submits(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        let due: Vec<(String, Confirm)> = self
            .sleep
            .confirm
            .iter()
            .filter(|(_, confirm)| {
                now.saturating_sub(confirm.at) >= self.wake_tuning.confirm_submit_ms
            })
            .map(|(pane, confirm)| (pane.clone(), confirm.clone()))
            .collect();
        for (pane, confirm) in due {
            let Some(pty) = self.live_pty(&confirm.agent) else {
                // A message stays queued for the pane's next agent.
                self.sleep.confirm.remove(&pane);
                continue;
            };
            // Not `input_hold`: the owed key itself would hold it.
            let screen = if self.trust_prompt_open(&confirm.agent) {
                Screen::Trust
            } else {
                self.input_screen(&confirm.agent)
            };
            match screen {
                Screen::Trust => {
                    self.sleep.confirm.remove(&pane);
                    let seen = self.submit_seen(&confirm.agent, &confirm.typed, confirm.before);
                    seqs.extend(self.settle_submit(&pane, confirm, seen, now)?);
                }
                Screen::NoInputBox if confirm.forced && !self.screen_covered(&confirm.agent) => {
                    self.sleep.confirm.remove(&pane);
                    if let Err(error) = write_raw(&pty, b"\r") {
                        tracing::debug!(%error, %pane, "could not send the confirming submit key");
                    }
                    seqs.extend(self.settle_submit(&pane, confirm, true, now)?);
                }
                Screen::Dialog | Screen::NoInputBox => {
                    // Awake time (`elapsed_since`): a PC asleep with a
                    // dialog open does not give the confirm up on waking.
                    if self.elapsed_since(now, confirm.at) >= CONFIRM_GIVE_UP_MS {
                        tracing::warn!(%pane, "input box never came back; confirming submit key given up");
                        self.sleep.confirm.remove(&pane);
                        let seen = self.submit_seen(&confirm.agent, &confirm.typed, confirm.before);
                        seqs.extend(self.settle_submit(&pane, confirm, seen, now)?);
                    }
                }
                Screen::Input(input) => {
                    if !shows_typed(&input.text, &confirm.typed) {
                        let seen = confirm.forced
                            || self.submit_seen(&confirm.agent, &confirm.typed, confirm.before);
                        // The grace starts over after a resume: a sleep
                        // inside it is no sign the prompt was not taken.
                        if !seen
                            && self.elapsed_since(now, confirm.typed_at)
                                < self.wake_tuning.submit_seen_grace_ms
                        {
                            // Claude Code may have taken it while ending a
                            // turn and write the prompt only once it has:
                            // looked for again at the next pump, the pane
                            // still held (`Hold::Submitting`).
                            continue;
                        }
                        self.sleep.confirm.remove(&pane);
                        if !input.text.is_empty() {
                            tracing::debug!(%pane, "input box holds other text; no confirming submit key");
                        }
                        seqs.extend(self.settle_submit(&pane, confirm, seen, now)?);
                        continue;
                    }
                    if confirm.keys > MAX_RESUBMITS {
                        // It sits in the box: the pane is held for it
                        // (`Hold::Typed`), and it is typed again once the
                        // box is empty.
                        tracing::warn!(%pane, keys = confirm.keys, "typed text still sits unsent in the input box; given up");
                        self.sleep.confirm.remove(&pane);
                        seqs.extend(self.settle_submit(&pane, confirm, false, now)?);
                        continue;
                    }
                    if let Err(error) = write_raw(&pty, b"\r") {
                        tracing::debug!(%error, %pane, "could not send the confirming submit key");
                        self.sleep.confirm.remove(&pane);
                        continue;
                    }
                    tracing::info!(%pane, keys = confirm.keys, "typed text still in the input box; submit key sent again");
                    // Looked at again after the next pause.
                    if let Some(owed) = self.sleep.confirm.get_mut(&pane) {
                        owed.keys += 1;
                        owed.at = now;
                    }
                }
                Screen::Unknown => {
                    self.sleep.confirm.remove(&pane);
                    let _ = write_raw(&pty, b"\r");
                    seqs.extend(self.settle_submit(&pane, confirm, true, now)?);
                }
            }
        }
        self.release_held_keys(now);
        Ok(seqs)
    }

    /// The text `confirm` typed into `pane` left its input box: `seen` it
    /// sent, else [`Daemon::submit_cut`] tells whether only its end did.
    fn settle_submit(
        &mut self,
        pane: &str,
        confirm: Confirm,
        seen: bool,
        now: u64,
    ) -> Result<Vec<u64>, DaemonError> {
        let taken = if seen {
            Taken::Seen
        } else if confirm.what.is_some() && self.submit_cut(&confirm.agent, &confirm.typed) {
            Taken::Cut
        } else {
            Taken::Lost
        };
        self.settle_taken(pane, confirm, taken, now)
    }

    /// Settle typed text by what became of it. Seen: a message is
    /// journaled delivered. Cut: Claude Code took only its end, and typing
    /// it again only repeats that end (a fragment typed 40 times into one
    /// orchestrator): it counts as delivered and a one-line notice names
    /// the message to read instead ([`cut_notice`]). Lost: it is typed
    /// again (a message stays queued, outbox text goes back to the front
    /// of the outbox), after the delivery gap; text that never showed after
    /// [`MAX_RETYPES`] more tries holds the pane ([`Hold::Unconfirmed`])
    /// until the user says to type anyway.
    pub(crate) fn settle_taken(
        &mut self,
        pane: &str,
        confirm: Confirm,
        taken: Taken,
        now: u64,
    ) -> Result<Vec<u64>, DaemonError> {
        let Some(what) = confirm.what else {
            return Ok(Vec::new());
        };
        let key = match &what {
            Typed::Message(id) => id.clone(),
            Typed::Outgoing(entry) => format!("outbox:{}", entry.text),
            Typed::Digest(ids) => format!("digest:{}", ids.join(",")),
            Typed::Notice(_) => format!("notice:{pane}"),
        };
        if taken == Taken::Cut {
            self.sleep.retypes.remove(&key);
            self.sleep.held_before.remove(&key);
            let pane_id = PaneId(pane.to_string());
            let ids = match what {
                Typed::Message(id) => vec![id],
                Typed::Digest(ids) => ids,
                Typed::Outgoing(entry) => {
                    tracing::warn!(%pane, agent = %confirm.agent.0, what = entry.what, "only the end of the typed text reached the agent; not typed again");
                    return Ok(Vec::new());
                }
                Typed::Notice(_) => {
                    tracing::warn!(%pane, agent = %confirm.agent.0, "only the end of the restart notice reached the agent; not typed again");
                    return Ok(Vec::new());
                }
            };
            tracing::warn!(%pane, agent = %confirm.agent.0, messages = ?ids, "only the end of a typed message reached the agent; counted as delivered, its ID typed instead");
            let mut seqs = Vec::new();
            for id in &ids {
                seqs.extend(self.message_submitted(id, &pane_id, &confirm.agent)?);
            }
            self.sleep.last_delivery.insert(pane.to_string(), now);
            self.sleep
                .outbox
                .entry(pane.to_string())
                .or_default()
                .push_back(Outgoing {
                    agent: confirm.agent.clone(),
                    text: cut_notice(&ids),
                    what: "cut-off notice",
                });
            return Ok(seqs);
        }
        if taken == Taken::Seen {
            self.sleep.retypes.remove(&key);
            self.sleep.retype_sightings.remove(&key);
            self.sleep.held_before.remove(&key);
            return match what {
                Typed::Message(id) => {
                    self.message_submitted(&id, &PaneId(pane.to_string()), &confirm.agent)
                }
                Typed::Digest(ids) => {
                    let mut seqs = Vec::new();
                    for id in ids {
                        seqs.extend(self.message_submitted(
                            &id,
                            &PaneId(pane.to_string()),
                            &confirm.agent,
                        )?);
                    }
                    Ok(seqs)
                }
                Typed::Outgoing(_) | Typed::Notice(_) => Ok(Vec::new()),
            };
        }
        let tries = {
            let tries = self.sleep.retypes.entry(key.clone()).or_insert(0);
            *tries += 1;
            *tries
        };
        self.sleep.last_delivery.insert(pane.to_string(), now);
        if let Typed::Notice(notice) = what {
            if tries > MAX_RETYPES {
                // Never held for: the agent has its plan and messages without it.
                tracing::warn!(%pane, agent = %confirm.agent.0, tries, "restart notice never showed as sent; dropped");
                self.sleep.retypes.remove(&key);
            } else {
                tracing::warn!(%pane, agent = %confirm.agent.0, tries, "restart notice left the input box without showing as sent; typing it again");
                self.sleep.notices.entry(pane.to_string()).or_insert(
                    crate::restart_notice::OwedNotice {
                        journaled: true,
                        ..notice
                    },
                );
            }
            return Ok(Vec::new());
        }
        self.sleep
            .retype_sightings
            .insert(key.clone(), confirm.before);
        if let Typed::Outgoing(entry) = &what {
            self.sleep
                .outbox
                .entry(pane.to_string())
                .or_default()
                .push_front(entry.clone());
        }
        if tries > MAX_RETYPES && self.sleep.held_before.remove(&key) {
            // Held once, released by a turn end, and lost again: the agent
            // reacts to what reaches it, so typing it again only repeats a
            // fragment. It counts as delivered, the queue goes on.
            tracing::warn!(%pane, agent = %confirm.agent.0, tries, "typed text never showed as sent, again after its hold; counted as delivered");
            self.sleep.retypes.remove(&key);
            self.sleep.retype_sightings.remove(&key);
            let pane_id = PaneId(pane.to_string());
            if let Typed::Outgoing(_) = &what {
                if let Some(outbox) = self.sleep.outbox.get_mut(pane) {
                    outbox.pop_front();
                }
            }
            return match what {
                Typed::Message(id) => self.message_submitted(&id, &pane_id, &confirm.agent),
                Typed::Digest(ids) => {
                    let mut seqs = Vec::new();
                    for id in ids {
                        seqs.extend(self.message_submitted(&id, &pane_id, &confirm.agent)?);
                    }
                    Ok(seqs)
                }
                Typed::Outgoing(_) | Typed::Notice(_) => Ok(Vec::new()),
            };
        }
        if tries > MAX_RETYPES {
            tracing::warn!(%pane, agent = %confirm.agent.0, tries, "typed text never showed as sent; held until the user says to type anyway");
            self.sleep.retypes.remove(&key);
            self.sleep.held_before.insert(key.clone());
            self.sleep.unconfirmed.insert(confirm.agent.0.clone());
        } else {
            tracing::warn!(%pane, agent = %confirm.agent.0, tries, "typed text left the input box without showing as sent; typing it again");
        }
        Ok(Vec::new())
    }

    /// Whether `agent` took `typed` as a prompt: more of its [`Sightings`]
    /// than `before` it was typed. Its Claude Code transcript has it once
    /// more (sent, or queued while a turn runs), or its screen as last
    /// drawn shows its start or end once more above the input box (text
    /// still in the box is not sent).
    pub(crate) fn submit_seen(&mut self, agent: &AgentId, typed: &str, before: Sightings) -> bool {
        if signs(typed).0.is_empty() {
            return true;
        }
        let now = self.sightings(agent, typed);
        now.transcript > before.transcript || now.screen > before.screen
    }

    /// `typed`'s [`Sightings`] in `agent`'s transcript and on its screen now.
    pub(crate) fn sightings(&mut self, agent: &AgentId, typed: &str) -> Sightings {
        let (head, tail) = signs(typed);
        if head.is_empty() {
            return Sightings::default();
        }
        let transcript = self.transcript(agent).map_or(0, |path| {
            sambl_harness_claude::recent_prompts(&path, TRANSCRIPT_TAIL)
                .iter()
                .filter(|prompt| plain(prompt).contains(&head))
                .count()
        });
        let screen = self.drawn_screen(agent).map_or(0, |screen| {
            let shown = plain(&crate::dialog::above_input_box(&screen));
            let ends = shown.matches(head.as_str()).count();
            if tail == head {
                ends
            } else {
                ends + shown.matches(tail.as_str()).count()
            }
        });
        Sightings { transcript, screen }
    }

    /// Whether `agent` took only the end of `typed`: one of the last
    /// prompts of its Claude Code transcript (sent, or queued while a turn
    /// ran) is a cut-off end of it ([`cut_end_of`]).
    pub(crate) fn submit_cut(&mut self, agent: &AgentId, typed: &str) -> bool {
        let Some(path) = self.transcript(agent) else {
            return false;
        };
        sambl_harness_claude::recent_prompts(&path, TRANSCRIPT_TAIL)
            .iter()
            .rev()
            .take(CUT_PROMPTS)
            .any(|prompt| cut_end_of(prompt, typed))
    }

    /// The transcript of `agent`'s Claude Code session, once it wrote one
    /// (in its account's folder).
    fn transcript(&mut self, agent: &AgentId) -> Option<std::path::PathBuf> {
        let pane = self.live_agent_pane(agent).ok()??;
        let profile = self.pane(&pane).ok()?.restart?.profile;
        let config = self.claude_folder_of(&profile)?;
        let native = profile.native_session?;
        if native.provider != sambl_harness_claude::PROVIDER {
            return None;
        }
        if let Some(path) = self.sleep.transcripts.get(&native.value) {
            return Some(path.clone());
        }
        let path = sambl_harness_claude::transcript_path(&config, &native.value)?;
        self.sleep.transcripts.insert(native.value, path.clone());
        Some(path)
    }

    /// Write the user's held keys of panes no longer owed a confirming
    /// key, or owed one longer than its wait (a dialog came up: the user
    /// must be able to answer it).
    fn release_held_keys(&mut self, now: u64) {
        let agents: Vec<String> = self.sleep.held_keys.keys().cloned().collect();
        for agent in agents {
            let agent_id = AgentId(agent.clone());
            let pane = self.live_agent_pane(&agent_id).ok().flatten();
            let owed = pane
                .as_ref()
                .and_then(|pane| self.sleep.confirm.get(&pane.0))
                .is_some_and(|confirm| {
                    now.saturating_sub(confirm.at) < self.wake_tuning.confirm_submit_ms
                });
            if owed {
                continue;
            }
            let Some(bytes) = self.sleep.held_keys.remove(&agent) else {
                continue;
            };
            if let Some(pty) = self.live_pty(&agent_id) {
                if let Err(error) = write_raw(&pty, &bytes) {
                    tracing::warn!(%error, %agent, "could not write the user's held keys");
                }
            }
        }
    }
}

/// Longest a cloud follow-up may take (ADR-009 section 3: 3-5 s seen).
#[cfg(sambl_cloud)]
pub(crate) const CLOUD_FOLLOW_UP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Longest text one follow-up carries: Windows caps a command line at
/// 32767 characters.
#[cfg(sambl_cloud)]
const CLOUD_FOLLOW_UP_MAX_CHARS: usize = 30_000;

/// What a cloud follow-up came to: `Ok` only on `{"ok":true}`.
#[cfg(sambl_cloud)]
pub(crate) type FollowUp = Result<(), String>;

/// Send `text` to cloud `session` as a follow-up: `claude -p "<text>"
/// --cloud <session> --output-format json`, from `dir` (the workspace's
/// launcher clone), without the `SAMBL_*`/`CLAUDE*`/`ANTHROPIC*`
/// variables but the config folder of the session's non-default `account`
/// (`cloud_start::launcher_env`), within [`CLOUD_FOLLOW_UP_TIMEOUT`]. This replaces typing into
/// a pane for a cloud attempt: there is no input box to wait for and no
/// submit to confirm. Delivered only when Claude Code answers
/// `{"ok":true,...}`; anything else is the error to show. In test mode
/// only the fake `claude` runs (the guard panics on a real one). Runs
/// outside the daemon lock.
#[cfg(sambl_cloud)]
pub(crate) fn cloud_follow_up(
    dir: &std::path::Path,
    session: &str,
    text: &str,
    account: Option<&ClaudeAccountRef>,
) -> FollowUp {
    use std::io::Read;
    let path = std::env::var_os("PATH").unwrap_or_default();
    let binary = match crate::test_mode::fake_launch("claude") {
        Some(fake) => fake,
        None => sambl_harness_claude::resolve_executable(
            &path,
            std::env::var_os("SAMBL_CLAUDE_BIN").as_deref(),
        )?
        .to_string_lossy()
        .into_owned(),
    };
    let text: String = if text.chars().count() > CLOUD_FOLLOW_UP_MAX_CHARS {
        let kept: String = text.chars().take(CLOUD_FOLLOW_UP_MAX_CHARS).collect();
        format!("{kept}\n[cut by Sambl: the rest did not fit one follow-up]")
    } else {
        text.to_string()
    };
    let args = [
        "-p",
        text.as_str(),
        "--cloud",
        session,
        "--output-format",
        "json",
    ];
    crate::test_mode::guard(&binary, &args, &path, Some(dir));
    let mut command = crate::worktrees::quiet_command(&binary);
    command
        .args(args)
        .current_dir(dir)
        // The real git first, past Git's launcher (`sambl_natives::git`).
        .env("PATH", sambl_natives::git::child_path(&path))
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let (dropped, account_env) =
        crate::cloud_start::launcher_env(crate::cloud_start::dropped_env(), account);
    for name in dropped {
        command.env_remove(name);
    }
    if let Some((name, value)) = account_env {
        command.env(name, value);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("claude -p --cloud did not start: {error}"))?;
    let reader = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut out = Vec::new();
            if let Some(mut pipe) = pipe {
                let _ = pipe.read_to_end(&mut out);
            }
            String::from_utf8_lossy(&out).into_owned()
        })
    };
    let stdout = reader(child.stdout.take().map(|pipe| Box::new(pipe) as _));
    let stderr = reader(child.stderr.take().map(|pipe| Box::new(pipe) as _));
    let deadline = std::time::Instant::now() + CLOUD_FOLLOW_UP_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) if std::time::Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(std::time::Duration::from_millis(50)),
            Err(error) => return Err(format!("claude -p --cloud: {error}")),
        }
    };
    let stdout = stdout.join().unwrap_or_default();
    let stderr = stderr.join().unwrap_or_default();
    let Some(status) = status else {
        return Err(format!(
            "claude -p --cloud gave no answer within {} s",
            CLOUD_FOLLOW_UP_TIMEOUT.as_secs()
        ));
    };
    follow_up_answer(&stdout, &stderr, status.code())
}

/// Judge a follow-up's output: `{"ok":true}` on a line of stdout is
/// delivered; else the answer's error, stderr or the exit code.
#[cfg(sambl_cloud)]
pub(crate) fn follow_up_answer(stdout: &str, stderr: &str, code: Option<i32>) -> FollowUp {
    let answer = stdout
        .lines()
        .rev()
        .find_map(|line| serde_json::from_str::<serde_json::Value>(line.trim()).ok())
        .filter(serde_json::Value::is_object);
    if let Some(answer) = &answer {
        if answer.get("ok").and_then(serde_json::Value::as_bool) == Some(true) {
            return Ok(());
        }
        if let Some(error) = answer.get("error").and_then(|error| {
            error
                .as_str()
                .map(str::to_string)
                .or_else(|| error.get("message")?.as_str().map(str::to_string))
        }) {
            return Err(format!("the session answered ok:false: {error}"));
        }
        return Err("the session answered ok:false".into());
    }
    let said = stderr
        .lines()
        .chain(stdout.lines())
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.chars().take(300).collect::<String>());
    Err(match (said, code) {
        (Some(line), _) => format!("claude -p --cloud failed: {line}"),
        (None, Some(code)) => format!("claude -p --cloud exited with {code} and no answer"),
        (None, None) => "claude -p --cloud ended with no answer".into(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(sambl_cloud)]
    #[test]
    fn a_follow_up_is_delivered_only_on_ok_true() {
        let ok = r#"{"ok":true,"session_id":"session_1","url":"https://claude.ai/code/session_1"}"#;
        assert_eq!(follow_up_answer(ok, "", Some(0)), Ok(()));
        let refused = r#"{"ok":false,"session_id":"session_1","error":"session is archived"}"#;
        assert_eq!(
            follow_up_answer(refused, "", Some(1)),
            Err("the session answered ok:false: session is archived".into())
        );
        assert_eq!(
            follow_up_answer(r#"{"ok":false}"#, "", Some(1)),
            Err("the session answered ok:false".into())
        );
        assert_eq!(
            follow_up_answer("Sent.", "", Some(0)),
            Err("claude -p --cloud failed: Sent.".into())
        );
        assert_eq!(
            follow_up_answer("", "Error: not logged in", Some(1)),
            Err("claude -p --cloud failed: Error: not logged in".into())
        );
        assert_eq!(
            follow_up_answer("", "", Some(3)),
            Err("claude -p --cloud exited with 3 and no answer".into())
        );
    }

    /// Text that never shows as sent is held once; a turn end lifts the
    /// hold and it is typed again; lost again, it counts as delivered and
    /// the pane is not held a second time (it was retyped 7 times in a row).
    #[test]
    fn text_lost_again_after_its_hold_counts_as_delivered_instead_of_looping() {
        let mut daemon = Daemon::in_memory().unwrap();
        let agent = AgentId("agent-1".into());
        let entry = Outgoing {
            agent: agent.clone(),
            text: "a long notice".into(),
            what: "test",
        };
        let fail = |daemon: &mut Daemon| {
            // Typing it takes it off the outbox; a failed submit puts it back.
            if let Some(outbox) = daemon.sleep.outbox.get_mut("pane-1") {
                outbox.pop_front();
            }
            let mut confirm = Confirm::new(&agent, 0, "a long notice", false);
            confirm.what = Some(Typed::Outgoing(entry.clone()));
            daemon
                .settle_taken("pane-1", confirm, Taken::Lost, 0)
                .unwrap();
        };
        for _ in 0..=MAX_RETYPES {
            fail(&mut daemon);
        }
        assert!(daemon.sleep.unconfirmed.contains("agent-1"), "held once");
        assert_eq!(daemon.sleep.outbox["pane-1"].len(), 1, "kept to type again");
        daemon.turn_ended(&agent);
        assert!(
            !daemon.sleep.unconfirmed.contains("agent-1"),
            "a turn end lifts it"
        );
        for _ in 0..=MAX_RETYPES {
            fail(&mut daemon);
        }
        assert!(
            !daemon.sleep.unconfirmed.contains("agent-1"),
            "not held a second time"
        );
        assert!(
            daemon.sleep.outbox["pane-1"].is_empty(),
            "counted as delivered, not typed again"
        );
        assert!(daemon.sleep.held_before.is_empty());
    }

    /// Claude Code took only the end of a message (the reply hint's
    /// `y '...'`, typed again 40 times): it is not typed again, nor is the
    /// pane held; a one-line notice names the message instead.
    #[test]
    fn a_message_that_arrived_cut_off_is_not_typed_again() {
        let mut daemon = Daemon::in_memory().unwrap();
        let agent = AgentId("agent-1".into());
        let typed = "[Sambl message message-7] note from agent-2\nline one\nReply: sambl message send --to \"agent-2\" --body '...'";
        let mut confirm = Confirm::new(&agent, 0, typed, false);
        confirm.what = Some(Typed::Message("message-7".into()));
        daemon
            .settle_taken("pane-1", confirm, Taken::Cut, 0)
            .unwrap();
        assert!(daemon.sleep.retypes.is_empty(), "not counted as a retype");
        assert!(!daemon.sleep.unconfirmed.contains("agent-1"), "not held");
        let outbox: Vec<&Outgoing> = daemon.sleep.outbox["pane-1"].iter().collect();
        assert_eq!(outbox.len(), 1);
        assert_eq!(
            outbox[0].text,
            "[Sambl] Only the end of message message-7 reached you; its start was lost while it was typed. Read it in full: sambl message show message-7"
        );
        assert!(!outbox[0].text.contains('\n'));
        // Cut-off outbox text (that notice itself) just goes.
        let mut confirm = Confirm::new(&agent, 0, &outbox[0].text.clone(), false);
        confirm.what = Some(Typed::Outgoing(outbox[0].clone()));
        daemon.sleep.outbox.clear();
        daemon
            .settle_taken("pane-1", confirm, Taken::Cut, 0)
            .unwrap();
        assert!(daemon
            .sleep
            .outbox
            .get("pane-1")
            .is_none_or(VecDeque::is_empty));
    }

    #[test]
    fn a_prompt_that_is_the_end_of_typed_text_is_a_cut() {
        let typed = "[Sambl message message-220301] message from agent-220221\nRelease trees … [truncated]\nReply: sambl message send --run run-107723 --from agent-220287 --to \"agent-220221\" --body '...'";
        // Seen in booking's transcripts on 2026-10-29.
        assert!(cut_end_of("y '...'", typed));
        assert!(cut_end_of(
            "un run-107723 --from agent-220287 --to \"agent-220221\" --body '...'",
            typed
        ));
        assert!(cut_end_of(
            "truncated]\nReply: sambl message send --run run-107723 --from agent-220287 --to \"agent-220221\" --body '...'",
            typed
        ));
        // The whole text, the user's own words, too short to tell.
        assert!(!cut_end_of(typed, typed));
        assert!(!cut_end_of("what about the tests?", typed));
        assert!(!cut_end_of("'...'", typed));
        assert!(!cut_end_of("", typed));
    }

    #[test]
    fn submit_writes_paste_claude_text_and_send_its_submit_key_separately() {
        let text = "hello\nworld";
        let zero = std::time::Duration::ZERO;
        assert_eq!(
            submit_writes(text, Some(AgentCli::Claude)),
            vec![
                (zero, b"\x1b[200~hello\nworld\x1b[201~".to_vec()),
                (CLAUDE_SUBMIT_GAP, b"\r".to_vec())
            ]
        );
        // An ESC in the text cannot end the paste early.
        assert_eq!(
            submit_writes("a\x1b[201~b", Some(AgentCli::Claude))[0].1,
            b"\x1b[200~a[201~b\x1b[201~".to_vec()
        );
        let text = "hello world";
        assert!(CLAUDE_SUBMIT_GAP >= std::time::Duration::from_millis(20));
        let line = b"hello world\r\n".to_vec();
        assert_eq!(
            submit_writes(text, Some(AgentCli::Omp)),
            vec![(zero, line.clone())]
        );
        assert_eq!(submit_writes(text, None), vec![(zero, line)]);
    }

    #[test]
    fn a_submit_shows_by_the_start_or_end_of_its_text() {
        let typed = "[Sambl message message-7] open-briefs from daemon: Did the user's message answer your open briefs?\nThe user wrote to you\n- brief-1: Which cache?";
        let (head, tail) = signs(typed);
        assert_eq!(head, "Samblmessagemessage7openbriefsfromdaemonDidtheus");
        assert_eq!(tail.chars().count(), SIGN_CHARS);
        assert!(tail.ends_with("brief1Whichcache"));
        // Claude Code's echo, wrapped and with its marker.
        assert!(plain(
            "\u{276F} [Sambl message message-7] open-briefs from\n  daemon: Did the user's"
        )
        .contains(&head));
        let (head, tail) = signs("ok");
        assert_eq!((head.as_str(), tail.as_str()), ("ok", "ok"));
    }

    #[test]
    fn the_confirming_key_goes_only_to_the_typed_text() {
        let typed = "[Sambl message m-1] note from tester: hello there, a long line";
        // Wrapped anywhere, or scrolled to its end.
        assert!(shows_typed(
            "[Sambl message m-1] note from te ster: hello",
            typed
        ));
        assert!(shows_typed("there, a long line", typed));
        assert!(shows_typed("[Pasted text #1 +12 lines]", typed));
        // Submitted already, or the user's own text.
        assert!(!shows_typed("", typed));
        assert!(!shows_typed("what about the tests?", typed));
        assert!(!shows_typed("hello there, a long line and more", typed));
        // Typed behind a restart notice whose submit was lost: it still sits there.
        assert!(shows_typed(
            "Sambl daemon restarted at 06:16 UTC. Nothing changed. [Sambl message m-1] note from tester: hello there, a long line",
            typed
        ));
    }

    /// A restart notice whose submit never showed is owed again (journaled
    /// once), and after its retypes dropped without holding the pane.
    #[test]
    fn a_restart_notice_that_never_shows_is_typed_again_then_dropped() {
        let mut daemon = Daemon::in_memory().unwrap();
        let agent = AgentId("agent-1".into());
        let notice = crate::restart_notice::OwedNotice {
            agent_id: agent.clone(),
            attempt_id: None,
            restarted_at: 0,
            down_ms: None,
            journaled: false,
        };
        let fail = |daemon: &mut Daemon| {
            daemon.sleep.notices.remove("pane-1");
            let mut confirm = Confirm::new(&agent, 0, "Sambl daemon restarted", false);
            confirm.what = Some(Typed::Notice(notice.clone()));
            daemon.settle_submit("pane-1", confirm, false, 0).unwrap();
        };
        for _ in 0..MAX_RETYPES {
            fail(&mut daemon);
            let owed = &daemon.sleep.notices["pane-1"];
            assert!(owed.journaled, "journaled once, typed again");
        }
        fail(&mut daemon);
        assert!(!daemon.sleep.notices.contains_key("pane-1"), "dropped");
        assert!(!daemon.sleep.unconfirmed.contains("agent-1"), "never held");
        assert!(daemon.sleep.retypes.is_empty());

        // Seen: settled, nothing owed.
        let mut confirm = Confirm::new(&agent, 0, "Sambl daemon restarted", false);
        confirm.what = Some(Typed::Notice(notice));
        daemon.settle_submit("pane-1", confirm, true, 0).unwrap();
        assert!(!daemon.sleep.notices.contains_key("pane-1"));
    }
}
