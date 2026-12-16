//! Stalled workers (docs/daemon-ops.md, "Stalled workers").
//!
//! A worker process that exists is not a worker making progress: one can
//! wait at a prompt, on a hung command or at a trust dialog for hours. So
//! each running attempt's real progress is tracked, in memory:
//!
//! - output: new words on its pane. Spinners, timers and redraws of what is
//!   already on screen bring no new words, so they don't count; a build or
//!   test run that keeps printing does.
//! - typed input into its pane (`SessionSend`).
//! - a commit or branch switch in its checkout(s), read from Git's files
//!   (`worktrees::head_tip_from_files`), never by running git.
//! - `sambl worker heartbeat|progress|repo add` and messages it sends.
//! - CPU use of its process tree (the pane's job, Windows): at least a
//!   quarter of a core over a check counts, so a quiet build still works.
//!
//! A worker none of these moved for the plan's `worker_stall_minutes` is
//! stalled: it is nudged once through the normal submit path and its
//! attempt gets `stalled_since`. Still stalled after as many minutes more,
//! it gets a `worker-stalled` attention item and the plan's orchestrator a
//! message. Nothing is failed or killed. Progress clears it all at once.
//! A worker with an open question (`sambl worker ask`) waits on someone
//! else, so it is never stalled; nor is one at a Claude usage limit
//! (`usage_limit`) before its reset: it cannot answer a nudge.

use crate::{screen, Daemon, DaemonError};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// How often running attempts are checked (daemon clock ms).
pub(crate) const STALL_CHECK_MS: u64 = 15_000;
/// CPU use, in thousandths of one core over a check, that counts as work.
const BUSY_CPU_PERMILLE: u64 = 250;
/// Output words shorter than this are ignored: fragments of redraws.
const MIN_WORD_CHARS: usize = 3;
/// Words remembered per attempt (twice this at most, in two generations).
const KNOWN_WORDS: usize = 4096;
/// Screen lines an attention item keeps.
const SCREEN_LINES: usize = 12;
/// `message_type` of the nudge typed into a stalled worker.
pub(crate) const NUDGE_MESSAGE_TYPE: &str = "stall_nudge";
/// `message_type` of the orchestrator's notice about a stalled worker.
const STALLED_MESSAGE_TYPE: &str = "worker_stalled";

/// CPU time (ms) of an agent's process tree; injectable for tests.
pub type CpuProbe = Arc<dyn Fn(&AgentId) -> Option<u64> + Send + Sync>;

/// What the nudge says.
pub(crate) fn nudge_text(minutes: u32) -> String {
    format!(
        "You have made no visible progress for {minutes} minutes. If you are blocked, say what you need with sambl message send --to orchestrator. If you are done, report with sambl worker done. Otherwise continue."
    )
}

#[derive(Default)]
pub(crate) struct StallState {
    /// By attempt id.
    tracks: HashMap<String, Track>,
    last_check: Option<u64>,
    /// Replaces the pane jobs' CPU time (tests).
    pub(crate) cpu_probe: Option<CpuProbe>,
    /// Attempts whose over-budget item was raised (and maybe dismissed
    /// since): raised once per level.
    pub(crate) over_budget: HashSet<String>,
}

/// One running attempt's progress signals as last seen.
struct Track {
    agent: AgentId,
    /// When a signal last moved (daemon clock ms).
    last_progress: u64,
    /// When it was last nudged, while stalled.
    nudged_at: Option<u64>,
    /// Its `worker-stalled` item is up.
    flagged: bool,
    /// Its attempt has `stalled_since` in the journal.
    stalled: bool,
    /// Ring cursor up to which output was read.
    seen_end: u64,
    words: Words,
    tips: Vec<Option<String>>,
    /// CPU time (ms) and when it was read.
    cpu: Option<(u64, u64)>,
}

/// Words seen on a pane, in two generations so the set stays bounded.
#[derive(Default)]
pub(crate) struct Words {
    known: HashSet<String>,
    older: HashSet<String>,
}

impl Words {
    fn seen(&self, word: &str) -> bool {
        // A redraw may repaint only part of a word, and a line wrap may
        // split one: a fragment of a known word is not new.
        let within = |set: &HashSet<String>| set.iter().any(|known| known.contains(word));
        self.known.contains(word)
            || self.older.contains(word)
            || within(&self.known)
            || within(&self.older)
    }

    /// Remember `words`; true when one of them was new. A spinner repeats
    /// a few words, so each distinct one is looked up once.
    pub(crate) fn learn(&mut self, words: Vec<String>) -> bool {
        self.learn_first_new(words).is_some()
    }

    /// Remember `words`; the first new one, if any.
    pub(crate) fn learn_first_new(&mut self, words: Vec<String>) -> Option<String> {
        let mut new = None;
        let distinct: HashSet<String> = words.into_iter().collect();
        for word in distinct {
            if self.known.contains(&word) {
                continue;
            }
            if new.is_none() && !self.seen(&word) {
                new = Some(word.clone());
            }
            if self.known.len() >= KNOWN_WORDS {
                self.older = std::mem::take(&mut self.known);
            }
            self.known.insert(word);
        }
        new
    }
}

/// The words of terminal output: runs of letters, escape sequences
/// (colors, cursor moves, window titles) left out.
pub(crate) fn output_words(bytes: &[u8]) -> Vec<String> {
    let text = String::from_utf8_lossy(bytes);
    let mut words = Vec::new();
    let mut word = String::new();
    let mut flush = |word: &mut String| {
        if word.chars().count() >= MIN_WORD_CHARS {
            words.push(std::mem::take(word));
        } else {
            word.clear();
        }
    };
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\x1b' {
            flush(&mut word);
            match chars.next() {
                Some('[') => {
                    for next in chars.by_ref() {
                        if ('@'..='~').contains(&next) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    while let Some(next) = chars.next() {
                        if next == '\x07' || (next == '\x1b' && chars.next_if_eq(&'\\').is_some()) {
                            break;
                        }
                    }
                }
                Some('O') => {
                    chars.next();
                }
                _ => {}
            }
        } else if ch.is_alphabetic() {
            word.push(ch);
        } else {
            flush(&mut word);
        }
    }
    flush(&mut word);
    words
}

/// The words a pane may show of `text` typed into it: as typed, and as a
/// console in line mode echoes it, which drops the line feeds it is typed
/// and so joins the last word of a line to the first of the next.
pub(crate) fn typed_words(text: &str) -> Vec<String> {
    let mut words = output_words(text.as_bytes());
    words.extend(output_words(text.replace(['\r', '\n'], "").as_bytes()));
    words
}

/// The last non-blank lines of a screen.
fn last_lines(screen: &str) -> Vec<String> {
    let mut lines: Vec<String> = screen
        .lines()
        .map(|line| line.trim_end().to_string())
        .filter(|line| !line.trim().is_empty())
        .collect();
    let keep = lines.len().saturating_sub(SCREEN_LINES);
    lines.drain(..keep);
    lines
}

impl Daemon {
    /// Replace the CPU time source (tests).
    pub fn set_cpu_probe(&mut self, probe: CpuProbe) {
        self.stall.cpu_probe = Some(probe);
    }

    /// Minutes without progress after which a worker of `run` is stalled; 0 = off.
    pub(crate) fn stall_minutes(&self, run: Option<&Run>) -> Result<u32, DaemonError> {
        Ok(
            match run.and_then(|run| run.settings.worker_stall_minutes) {
                Some(minutes) => minutes,
                None => self.journal.global_settings()?.worker_stall_minutes,
            },
        )
    }

    fn cpu_time(&self, agent: &AgentId) -> Option<u64> {
        match &self.stall.cpu_probe {
            Some(probe) => probe(agent),
            None => self.memory.cpu_time_ms(agent),
        }
    }

    /// The Git checkouts `attempt`'s worker commits in: its repo checkouts,
    /// else its worktree, else the folder its pane was launched in.
    fn stall_checkouts(&self, attempt: &StageAttempt, panes: &[Pane]) -> Vec<PathBuf> {
        if let Some(worktree) = &attempt.worktree {
            if !worktree.repos.is_empty() {
                return worktree
                    .repos
                    .iter()
                    .map(|repo| PathBuf::from(&repo.path))
                    .collect();
            }
            return vec![PathBuf::from(&worktree.path)];
        }
        let pane_id = format!("pane-{}", attempt.id);
        panes
            .iter()
            .find(|pane| pane.id.0 == pane_id)
            .and_then(|pane| pane.restart.as_ref())
            .map(|restart| PathBuf::from(&restart.cwd))
            .into_iter()
            .collect()
    }

    fn checkout_tips(dirs: &[PathBuf]) -> Vec<Option<String>> {
        dirs.iter()
            .map(|dir| crate::worktrees::head_tip_from_files(Path::new(dir)))
            .collect()
    }

    /// A new track, with what is there now as its baseline.
    fn new_track(&self, agent: &AgentId, tips: Vec<Option<String>>, now: u64) -> Track {
        let mut track = Track {
            agent: agent.clone(),
            last_progress: now,
            nudged_at: None,
            flagged: false,
            stalled: false,
            seen_end: 0,
            words: Words::default(),
            tips,
            cpu: self.cpu_time(agent).map(|cpu| (cpu, now)),
        };
        if let Some(ring) = self.rings.get(&agent.0).and_then(|ring| ring.lock().ok()) {
            let bytes: Vec<u8> = ring.bytes.iter().copied().collect();
            track.words.learn(output_words(&bytes));
            track.seen_end = ring.end;
        }
        track
    }

    /// What moved since the last check (a new word of output, the checkout
    /// or CPU use), if anything. Updates what `track` has seen.
    fn polled_progress(
        &self,
        track: &mut Track,
        tips: Vec<Option<String>>,
        now: u64,
    ) -> Option<String> {
        let mut moved = None;
        if let Some(ring) = self
            .rings
            .get(&track.agent.0)
            .and_then(|ring| ring.lock().ok())
        {
            if ring.end != track.seen_end {
                let from = track.seen_end.clamp(ring.start, ring.end);
                let bytes: Vec<u8> = ring
                    .bytes
                    .iter()
                    .skip((from - ring.start) as usize)
                    .copied()
                    .collect();
                track.seen_end = ring.end;
                if let Some(word) = track.words.learn_first_new(output_words(&bytes)) {
                    moved = Some(format!("new output ({word:?})"));
                }
            }
        }
        if tips != track.tips {
            track.tips = tips;
            moved.get_or_insert_with(|| "a commit or branch switch".into());
        }
        // A check the worker started runs outside its session.
        if self.checks.busy_agent(&track.agent.0) {
            moved.get_or_insert_with(|| "a running check".into());
        }
        if let Some(cpu) = self.cpu_time(&track.agent) {
            if let Some((before, at)) = track.cpu {
                let elapsed = now.saturating_sub(at);
                if elapsed > 0 && cpu.saturating_sub(before) * 1000 >= elapsed * BUSY_CPU_PERMILLE {
                    moved.get_or_insert_with(|| "CPU use".into());
                }
            }
            track.cpu = Some((cpu, now));
        }
        moved
    }

    /// Something the worker of `agent` did that the daemon handles itself
    /// (a worker command, a message it sent) is progress, and shows it works
    /// again after a usage limit (`usage_limit`).
    pub(crate) fn note_worker_progress(&mut self, agent: &str) -> Result<Vec<u64>, DaemonError> {
        let mut seqs =
            self.usage_limit_worked(&AgentId(agent.into()), "a worker command or message")?;
        seqs.extend(self.note_typed_progress(agent)?);
        Ok(seqs)
    }

    /// Typed input into `agent`'s pane is progress, but not a sign it works
    /// again after a usage limit: the turn it starts may hit the same one.
    pub(crate) fn note_typed_progress(&mut self, agent: &str) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        let Some((attempt_id, track)) = self
            .stall
            .tracks
            .iter_mut()
            .find(|(_, track)| track.agent.0 == agent)
        else {
            return Ok(Vec::new());
        };
        track.last_progress = now;
        let attempt_id = attempt_id.clone();
        self.clear_stall(&attempt_id, "input or a worker command")
    }

    /// Back to not stalled: `stalled_since` and the attention item go.
    /// `why` names the progress, for the log.
    fn clear_stall(&mut self, attempt_id: &str, why: &str) -> Result<Vec<u64>, DaemonError> {
        let Some(track) = self.stall.tracks.get_mut(attempt_id) else {
            return Ok(Vec::new());
        };
        let was = track.stalled || track.flagged;
        track.nudged_at = None;
        track.flagged = false;
        track.stalled = false;
        if !was {
            return Ok(Vec::new());
        }
        tracing::info!(attempt = %attempt_id, why, "worker made progress again");
        Ok(vec![self.journal.append(&Event::AttemptStallChanged {
            attempt_id: attempt_id.into(),
            stalled_since: None,
        })?])
    }

    /// Check running attempts for stalls, at most every [`STALL_CHECK_MS`].
    pub(crate) fn check_stalls(&mut self) -> Result<Vec<u64>, DaemonError> {
        let now = self.now();
        if self
            .stall
            .last_check
            .is_some_and(|last| now.saturating_sub(last) < STALL_CHECK_MS)
        {
            return Ok(Vec::new());
        }
        self.stall.last_check = Some(now);
        // The active ones only, by the status index: decoding every attempt
        // (thousands on a long-used journal) asked for a 4 MiB block each
        // round, the size the 2026-12-04 out-of-memory aborts named.
        let active: Vec<StageAttempt> = self.journal.active_attempts()?;
        let live = |attempt: &StageAttempt| {
            attempt
                .agent_id
                .as_ref()
                .is_some_and(|agent| self.ptys.contains_key(&agent.0))
        };
        let live_ids: HashSet<String> = active
            .iter()
            .filter(|attempt| live(attempt))
            .map(|attempt| attempt.id.clone())
            .collect();
        self.stall
            .tracks
            .retain(|attempt, _| live_ids.contains(attempt));
        if active.is_empty() {
            return Ok(Vec::new());
        }
        let runs = self.journal.runs()?;
        let panes = self.journal.panes()?;
        let mut asking: HashSet<String> = self
            .journal
            .attention()?
            .into_iter()
            .filter(|item| item.kind.as_deref() == Some(ATTENTION_QUESTION))
            .filter_map(|item| item.attempt_id)
            .collect();
        asking.extend(self.asking_attempts()?);
        let mut seqs = Vec::new();
        for attempt in &active {
            // A cloud attempt's stalls are its status branch's
            // (`cloud_mailbox`).
            if attempt.cloud.is_some() && attempt.agent_id.is_none() {
                continue;
            }
            if !live_ids.contains(&attempt.id) {
                // Not live (asleep, relaunching): nothing to judge, and a
                // stall from before (another daemon) is over.
                if attempt.stalled_since.is_some() {
                    seqs.push(self.journal.append(&Event::AttemptStallChanged {
                        attempt_id: attempt.id.clone(),
                        stalled_since: None,
                    })?);
                }
                continue;
            }
            let Some(agent) = attempt.agent_id.clone() else {
                continue;
            };
            let run = runs.iter().find(|run| run.id == attempt.run_id);
            let minutes = self.stall_minutes(run)?;
            let tips = Self::checkout_tips(&self.stall_checkouts(attempt, &panes));
            let mut track = match self.stall.tracks.remove(&attempt.id) {
                Some(track) if track.agent == agent => track,
                // New, or relaunched as another agent: start over.
                _ => self.new_track(&agent, tips.clone(), now),
            };
            // A stall the journal holds but this daemon never saw (or lost
            // track of) is over.
            if attempt.stalled_since.is_some() && !track.stalled {
                seqs.push(self.journal.append(&Event::AttemptStallChanged {
                    attempt_id: attempt.id.clone(),
                    stalled_since: None,
                })?);
            }
            let moved = self.polled_progress(&mut track, tips, now);
            let waiting_for_answer = asking.contains(&attempt.id);
            let why = match moved {
                Some(moved) => Some(moved),
                None if waiting_for_answer => Some("an open question".to_string()),
                // It cannot answer before the reset (`usage_limit`).
                None if self.usage_limited(&agent)? => Some("a usage limit".to_string()),
                None if minutes == 0 => Some("detection is off".to_string()),
                None => None,
            };
            if why.is_some() {
                track.last_progress = now;
            }
            self.stall.tracks.insert(attempt.id.clone(), track);
            if let Some(why) = why {
                seqs.extend(self.clear_stall(&attempt.id, &why)?);
                continue;
            }
            let window = u64::from(minutes) * 60_000;
            let track = &self.stall.tracks[&attempt.id];
            let (last_progress, nudged_at, flagged) =
                (track.last_progress, track.nudged_at, track.flagged);
            match nudged_at {
                None if self.elapsed_since(now, last_progress) >= window => {
                    tracing::info!(attempt = %attempt.id, agent = %agent.0, minutes, "worker stalled; nudging it");
                    seqs.push(self.journal.append(&Event::AttemptStallChanged {
                        attempt_id: attempt.id.clone(),
                        stalled_since: Some(last_progress.to_string()),
                    })?);
                    if let Some(track) = self.stall.tracks.get_mut(&attempt.id) {
                        track.stalled = true;
                    }
                    seqs.extend(self.nudge(attempt, &agent, minutes)?);
                }
                Some(nudged) if !flagged && self.elapsed_since(now, nudged) >= window => {
                    tracing::warn!(attempt = %attempt.id, agent = %agent.0, minutes, "worker still stalled after its nudge");
                    seqs.extend(self.flag_stall(attempt, &agent, run, last_progress, now)?);
                }
                _ => {}
            }
        }
        // Over budget, among live attempts that are not stalled now.
        // Read again: the loop above may have changed them.
        let live: Vec<StageAttempt> = self
            .journal
            .active_attempts()?
            .into_iter()
            .filter(|attempt| live_ids.contains(&attempt.id))
            .collect();
        seqs.extend(self.check_budgets(&live, now)?);
        Ok(seqs)
    }

    /// Type the nudge into the worker's pane (queued like any message while
    /// it can't take one). Its echo is not progress.
    fn nudge(
        &mut self,
        attempt: &StageAttempt,
        agent: &AgentId,
        minutes: u32,
    ) -> Result<Vec<u64>, DaemonError> {
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: attempt.run_id.clone(),
            from: "daemon".into(),
            to: agent.0.clone(),
            message_type: NUDGE_MESSAGE_TYPE.into(),
            subject: "No visible progress".into(),
            body: nudge_text(minutes),
            stage_id: Some(attempt.stage_id.clone()),
            attempt_id: Some(attempt.id.clone()),
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        let now = self.now();
        if let Some(track) = self.stall.tracks.get_mut(&attempt.id) {
            track.nudged_at = Some(now);
            // What the pane echoes of it is known already.
            let notice = crate::message_notification(&message);
            track.words.learn(typed_words(&notice));
        }
        let mut seqs = vec![self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?];
        seqs.extend(self.deliver_message(&message));
        Ok(seqs)
    }

    /// The attention item and the orchestrator's notice for a worker still
    /// stalled after its nudge.
    fn flag_stall(
        &mut self,
        attempt: &StageAttempt,
        agent: &AgentId,
        run: Option<&Run>,
        last_progress: u64,
        now: u64,
    ) -> Result<Vec<u64>, DaemonError> {
        if let Some(track) = self.stall.tracks.get_mut(&attempt.id) {
            track.flagged = true;
        }
        let stage = self
            .stage_for_run(&attempt.run_id, &attempt.stage_id)
            .map(|stage| stage.title)
            .unwrap_or_else(|_| attempt.stage_id.0.clone());
        let minutes = self.elapsed_since(now, last_progress) / 60_000;
        let screen_lines = self.stall_screen(agent);
        let label = format!(
            "Worker {} of '{stage}' ({}) made no visible progress for {minutes} minutes and did not react to a nudge.",
            agent.0, attempt.id
        );
        let mut seqs = vec![self.journal.append(&Event::AttentionUpserted {
            item: AttentionItem {
                id: worker_stalled_attention_id(&attempt.id),
                label: label.clone(),
                run_id: Some(attempt.run_id.clone()),
                kind: Some(ATTENTION_WORKER_STALLED.into()),
                stage_id: Some(attempt.stage_id.clone()),
                attempt_id: Some(attempt.id.clone()),
                agent_id: Some(agent.clone()),
                screen_lines: screen_lines.clone(),
                ..AttentionItem::default()
            },
        })?];
        let screen = if screen_lines.is_empty() {
            "Its screen is empty.".to_string()
        } else {
            format!("Its screen ends with:\n{}", screen_lines.join("\n"))
        };
        let message = OrchestrationMessage {
            id: self.fresh_id("message"),
            run_id: attempt.run_id.clone(),
            from: "daemon".into(),
            to: "orchestrator".into(),
            message_type: STALLED_MESSAGE_TYPE.into(),
            subject: format!("Worker stalled: {stage}"),
            body: format!(
                "{label} Nothing was stopped; the user sees it under Needs you. {screen}\nIf you know what it needs, tell it: sambl message send --run {} --from orchestrator --to {} --body '...'.",
                attempt.run_id.0, attempt.stage_id.0
            ),
            stage_id: Some(attempt.stage_id.clone()),
            attempt_id: Some(attempt.id.clone()),
            created_at: Self::now_millis().to_string(),
            attention_id: None,
            queued_for: None,
            delivered_at: None,
            undeliverable: None,
            route: None,
        };
        seqs.push(self.journal.append(&Event::MessageCreated {
            message: message.clone(),
        })?);
        // A plan without an orchestrator pane keeps it in the journal.
        if run.is_some() {
            seqs.extend(self.deliver_message(&message));
        }
        Ok(seqs)
    }

    /// The last lines of a live agent's screen.
    pub(crate) fn stall_screen(&self, agent: &AgentId) -> Vec<String> {
        last_lines(&self.visible_screen(agent))
    }

    /// A live agent's whole screen, blank lines included.
    pub(crate) fn visible_screen(&self, agent: &AgentId) -> String {
        // The screen kept up to date since the pane started, when watched.
        if let Some(shown) = self.seen_screen(agent) {
            return shown;
        }
        let (cols, rows) = self
            .journal
            .agents()
            .ok()
            .and_then(|agents| agents.into_iter().find(|candidate| candidate.id == *agent))
            .and_then(|agent| self.pane(&agent.pane_id).ok())
            .and_then(|pane| pane.restart)
            .map_or((80, 24), |restart| (restart.cols, restart.rows));
        let Some(bytes) = self
            .rings
            .get(&agent.0)
            .and_then(|ring| ring.lock().ok())
            .map(|ring| screen::screen_tail(&ring.bytes, cols, rows))
        else {
            return String::new();
        };
        screen::visible(&bytes, cols, rows)
    }

    /// `AttemptNudge`: nudge a running attempt's worker again.
    pub(crate) fn nudge_attempt(&mut self, attempt_id: &str) -> Result<Vec<u64>, DaemonError> {
        let attempt = self
            .journal
            .attempt(attempt_id)?
            .ok_or_else(|| DaemonError::Rejected(format!("unknown attempt {attempt_id}")))?;
        let agent = attempt
            .agent_id
            .clone()
            .filter(|agent| {
                matches!(
                    attempt.status,
                    AttemptStatus::Created | AttemptStatus::Running
                ) && self.ptys.contains_key(&agent.0)
            })
            .ok_or_else(|| {
                DaemonError::Rejected(format!("attempt {attempt_id} has no running worker"))
            })?;
        let run = self.journal.run(&attempt.run_id)?;
        let minutes = match self.stall_minutes(run.as_ref())? {
            0 => DEFAULT_WORKER_STALL_MINUTES,
            minutes => minutes,
        };
        self.nudge(&attempt, &agent, minutes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_skip_escape_sequences_digits_and_fragments() {
        let words = output_words(
            b"\x1b]0;Title words\x07\x1b[38;5;12mCompiling\x1b[0m sambl-daemon v0.1 (12s) a ok",
        );
        assert_eq!(words, ["Compiling", "sambl", "daemon"]);
    }

    #[test]
    fn spinners_and_redraws_bring_no_new_words() {
        let mut words = Words::default();
        assert!(words.learn(output_words(
            "✻ Pondering… (esc to interrupt · 12 tokens)".as_bytes()
        )));
        for tick in 0..50 {
            let frame = format!("\r\x1b[2K✢ Pondering… ({tick}s · ↓ {} tokens)", tick * 7);
            assert!(!words.learn(output_words(frame.as_bytes())), "{frame}");
        }
        // Part of a known word, as a diffing redraw or a wrap writes it.
        assert!(!words.learn(output_words(b"\x1b[5Gndering")));
        assert!(words.learn(output_words(b"Running tests")));
    }

    #[test]
    fn a_line_mode_echo_of_the_nudge_brings_no_new_words() {
        let notice = "[Sambl message message-5] stall_nudge from daemon (stage stage-2, attempt attempt-3): No visible progress\nYou have made no visible progress for 1 minutes.";
        let mut words = Words::default();
        words.learn(output_words(
            b"fake agent ready; it echoes each line it got",
        ));
        words.learn(typed_words(notice));
        // Echoed as typed, and with the line feed dropped.
        assert!(!words.learn(output_words(format!("got: {notice}").as_bytes())));
        let joined = notice.replace('\n', "");
        assert!(!words.learn(output_words(format!("got: {joined}").as_bytes())));
        assert!(words.learn(output_words(b"got: Compiling the module")));
    }

    #[test]
    fn known_words_stay_bounded() {
        let mut words = Words::default();
        let many: Vec<String> = (0..(3 * KNOWN_WORDS))
            .map(|n| {
                let letters: String = format!("{n:x}")
                    .chars()
                    .map(|c| (b'g' + c.to_digit(16).unwrap() as u8) as char)
                    .collect();
                format!("word{letters}")
            })
            .collect();
        assert!(words.learn(many));
        assert!(words.known.len() + words.older.len() <= 2 * KNOWN_WORDS);
    }

    #[test]
    fn screens_keep_their_last_non_blank_lines() {
        let screen = (1..=20)
            .map(|n| {
                if n % 2 == 0 {
                    String::new()
                } else {
                    format!("line {n}   ")
                }
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            last_lines(&screen),
            (1..=20)
                .filter(|n| n % 2 == 1)
                .map(|n| format!("line {n}"))
                .collect::<Vec<_>>()
        );
    }
}
