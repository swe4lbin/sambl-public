//! Agent screens: Claude Code's own selection dialogs and the agents'
//! input boxes (docs/c4.md, "Claude Code dialogs", "Typing into agent
//! panes").
//!
//! Besides the folder trust prompt (`trust`), Claude Code opens modal
//! selection dialogs of its own: "Teach auto mode about your environment?
//! ❯ 1. Yes / 2. Not now / 3. Don't show again", permission questions,
//! and more. Text typed while one is up goes into the dialog, and the submit key
//! picks the focused option: Claude Code 2.1.283 started /auto-mode-setup
//! that way when a message arrived (final verification of run-29635). So
//! every live agent pane is watched, and nothing is typed into it unless its
//! rendered screen positively shows the agent's idle input box
//! ([`input_box`]; `deliver` holds everything else). A recognised Claude
//! Code dialog also raises an attention item showing it. Sambl never sends
//! it a key; whoever answers it is the user. When it closes, the item
//! clears and what waited is typed.

use crate::{screen, trust, Daemon, DaemonError};
use sambl_wire::*;
use std::collections::HashMap;

/// How the footers Claude Code draws under a selection list start ("Enter
/// to confirm", "Enter to select", "Enter to set as default" under /model)
/// and what they end with.
const FOOTER_START: &str = "Enter to ";
const FOOTER_KEYS: [&str; 2] = ["Esc to cancel", "Esc to exit"];
/// A dialog's footer is among this many last non-blank lines of the screen:
/// the dialog takes the input box's place at the bottom.
const FOOTER_TAIL: usize = 3;
/// Most lines above the footer a dialog is looked for in, and kept.
const MAX_LINES: usize = 24;
/// A pane printing output is looked at only once it has been quiet this
/// long (a dialog waits, a busy turn does not), or after `LOOK_EVERY_MS`.
const QUIET_MS: u64 = 250;
const LOOK_EVERY_MS: u64 = 2_000;

/// A line without the side borders of a boxed dialog.
fn unframed(line: &str) -> &str {
    line.trim()
        .trim_matches(|ch| matches!(ch, '\u{2502}' | '\u{2503}' | '\u{2551}' | '|'))
        .trim()
}

/// A character horizontal rules and box edges are drawn with.
fn is_rule_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{2500}'
            | '\u{2501}'
            | '\u{2550}'
            | '\u{254C}'
            | '\u{256D}'
            | '\u{256E}'
            | '\u{2570}'
            | '\u{256F}'
            | '\u{250C}'
            | '\u{2510}'
            | '\u{2514}'
            | '\u{2518}'
            | '\u{250F}'
            | '\u{2513}'
            | '\u{2517}'
            | '\u{251B}'
            | '\u{2554}'
            | '\u{2557}'
            | '\u{255A}'
            | '\u{255D}'
            | '\u{2594}'
            | '\u{2581}'
            | '-'
    )
}

/// A horizontal rule or box edge: where a dialog's block starts.
pub(crate) fn is_rule(line: &str) -> bool {
    let text = line.trim();
    text.chars().count() >= 8 && text.chars().all(is_rule_char)
}

/// A rule or box edge that may carry a label ("╭─ model ───╮"): starts
/// and ends with rule characters, which are at least half of it.
fn is_frame(line: &str) -> bool {
    let text = line.trim();
    let count = text.chars().count();
    count >= 8
        && text.chars().next().is_some_and(is_rule_char)
        && text.chars().last().is_some_and(is_rule_char)
        && text.chars().filter(|ch| is_rule_char(*ch)).count() * 2 >= count
}

/// Most lines an input box may hold, and most non-blank lines (status
/// line, mode, hints) below it.
const MAX_BOX_ROWS: usize = 40;
const STATUS_TAIL: usize = 8;

/// An agent's input box as its screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InputBox {
    /// What is typed in it, lines joined by a space; empty when nothing is
    /// (Claude Code's `Try "..."` placeholder, or any placeholder text when
    /// cell styles are known, [`input_box_styled`], is nothing).
    pub text: String,
}

/// Lines a dialog footer starts or ends with: under an input box, they
/// mean the box is not where keys go. Any case: Claude Code 2.1.348 draws
/// "enter to confirm · esc to cancel".
fn is_footer(text: &str) -> bool {
    let text = text.to_lowercase();
    text.starts_with(&FOOTER_START.to_lowercase())
        || FOOTER_KEYS
            .iter()
            .any(|keys| text.contains(&keys.to_lowercase()))
}

/// Only status lines below `row`: a few, none of them a dialog footer.
fn only_status_below(lines: &[&str], row: usize) -> bool {
    let below: Vec<&str> = lines[row + 1..]
        .iter()
        .map(|line| unframed(line))
        .filter(|text| !text.is_empty())
        .collect();
    below.len() <= STATUS_TAIL && !below.iter().any(|text| is_footer(text))
}

/// Box rows' text, joined, without the prompt marker of the first (which
/// `marker` requires).
fn box_text<'a>(rows: impl Iterator<Item = &'a str>, marker: bool) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for row in rows {
        let text = row.trim();
        if parts.is_empty() {
            if text.is_empty() && marker {
                continue;
            }
            let rest = text.strip_prefix(trust::MARKERS);
            if marker && rest.is_none() {
                return None;
            }
            parts.push(rest.unwrap_or(text).trim().to_string());
        } else {
            parts.push(text.to_string());
        }
    }
    if marker && parts.is_empty() {
        return None;
    }
    let text = parts
        .join(" ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // omp's drawn cursor (when the terminal's own is hidden) is no text.
    let text = text.trim_end_matches(OMP_CURSOR).trim_end().to_string();
    // Claude Code's suggestion in an empty box.
    let placeholder = text.starts_with("Try \"") && text.ends_with('"');
    Some(if placeholder { String::new() } else { text })
}

/// The rows of the two rules around an input box at the bottom of the
/// screen, with rows between them.
fn ruled_rows(lines: &[&str]) -> Option<(usize, usize)> {
    let bottom = lines.iter().rposition(|line| is_frame(line))?;
    if !only_status_below(lines, bottom) {
        return None;
    }
    let top = (bottom.saturating_sub(MAX_BOX_ROWS + 1)..bottom)
        .rev()
        .find(|row| is_frame(lines[*row]))?;
    (top + 1 < bottom).then_some((top, bottom))
}

/// `screen` without Claude Code's input box and what is under it: the
/// lines above the last rule whose next non-blank line starts with the
/// prompt marker. Text still sitting unsent in the box is no sign it was
/// sent; a box too tall for [`ruled_rows`] is cut here too. The whole
/// screen when no such rule shows.
pub(crate) fn above_input_box(screen: &str) -> String {
    let lines: Vec<&str> = screen.lines().collect();
    let top = (0..lines.len()).rev().find(|row| {
        is_frame(lines[*row])
            && lines[row + 1..]
                .iter()
                .map(|line| line.trim())
                .find(|line| !line.is_empty())
                .is_some_and(|line| line.starts_with(trust::MARKERS))
    });
    match top {
        Some(top) => lines[..top].join("\n"),
        None => screen.to_string(),
    }
}

/// An input box between two rules at the bottom of the screen: Claude
/// Code's (its first line starts with the prompt marker, `marker`), and
/// omp's "pi", "rule" and "claude" composers.
fn ruled_box(lines: &[&str], marker: bool) -> Option<InputBox> {
    let (top, bottom) = ruled_rows(lines)?;
    let text = box_text(
        lines[top + 1..bottom].iter().map(|line| unframed(line)),
        marker,
    )?;
    Some(InputBox { text })
}

/// The cursor omp draws after the text when the terminal's is hidden.
const OMP_CURSOR: char = '\u{258F}';

/// omp's "box" composer at the bottom of the screen: a top edge
/// ("╭── status ──╮"), side-bordered rows, and its last row drawn into the
/// bottom edge ("╰─ text ─╯"), or a plain bottom edge under the rows. Its
/// rows never start with a selection marker: a framed selection (omp's
/// tool approval, "╭─ Allow tool: bash ─╮ … ❯ Approve") is no composer.
fn omp_box(lines: &[&str]) -> Option<InputBox> {
    const TOP: [char; 4] = ['\u{256D}', '\u{250C}', '\u{250F}', '\u{2554}'];
    const TOP_END: [char; 4] = ['\u{256E}', '\u{2510}', '\u{2513}', '\u{2557}'];
    const BOTTOM: [char; 4] = ['\u{2570}', '\u{2514}', '\u{2517}', '\u{255A}'];
    const BOTTOM_END: [char; 4] = ['\u{256F}', '\u{2518}', '\u{251B}', '\u{255D}'];
    const SIDE: [char; 4] = ['\u{2502}', '\u{2503}', '\u{2551}', '\u{2588}'];
    let bottom = lines.iter().rposition(|line| {
        let text = line.trim();
        text.starts_with(BOTTOM) && text.ends_with(BOTTOM_END)
    })?;
    if !only_status_below(lines, bottom) {
        return None;
    }
    let top = (bottom.saturating_sub(MAX_BOX_ROWS + 1)..bottom)
        .rev()
        .find(|row| {
            let text = lines[*row].trim();
            text.starts_with(TOP) && text.ends_with(TOP_END)
        })?;
    let mut rows: Vec<&str> = Vec::new();
    for line in &lines[top + 1..bottom] {
        let text = line.trim();
        if !text.starts_with(SIDE) {
            return None;
        }
        let row = text.trim_start_matches(SIDE).trim_end_matches(SIDE);
        if row.trim_start().starts_with(trust::MARKERS) {
            return None;
        }
        rows.push(row);
    }
    let last = lines[bottom]
        .trim()
        .trim_start_matches(BOTTOM)
        .trim_end_matches(BOTTOM_END)
        .trim()
        .trim_start_matches('\u{2500}')
        .trim_end_matches('\u{2500}');
    rows.push(last);
    let text = box_text(rows.into_iter(), false)?;
    Some(InputBox { text })
}

/// omp's "band" composer, its default: the last rows of the screen, the
/// first drawn flush left after "╰─ ", the others indented under it, and
/// nothing below them (the status band is above).
fn omp_band(lines: &[&str]) -> Option<InputBox> {
    let last = lines.iter().rposition(|line| !line.trim().is_empty())?;
    let first = (last.saturating_sub(MAX_BOX_ROWS)..=last)
        .rev()
        .find(|row| {
            let line = lines[*row].trim_end();
            line.starts_with("\u{2570}\u{2500}") && !line.ends_with('\u{256F}')
        })?;
    let rest = &lines[first + 1..=last];
    if !rest.iter().all(|line| line.starts_with("   ")) {
        return None;
    }
    let head = lines[first]
        .trim_end()
        .trim_start_matches('\u{2570}')
        .trim_start_matches('\u{2500}');
    let text = box_text(std::iter::once(head).chain(rest.iter().copied()), false)?;
    Some(InputBox { text })
}

/// omp's composers docked over a blank line and its status bar (or at
/// the very bottom while it has no status yet): "rule" (a rule, then rows
/// the first of which starts with the `❯` marker), "field" (rows drawn
/// between `▐` and `▌`) and "rail" (rows after `▎`).
fn omp_docked(lines: &[&str]) -> Option<InputBox> {
    const FIELD: char = '\u{2590}';
    const RAIL: char = '\u{258E}';
    let last = lines.iter().rposition(|line| !line.trim().is_empty())?;
    let bottom = if lines[last].starts_with([FIELD, RAIL, '\u{276F}']) {
        last
    } else {
        // The blank line between the composer and the status bar.
        let gap = (last.saturating_sub(STATUS_TAIL)..last)
            .rev()
            .find(|row| lines[*row].trim().is_empty())?;
        // A status bar has no rules (in the "claude" and "pi" styles, the
        // blank line above the composer is no gap).
        if gap == 0
            || lines[gap - 1].trim().is_empty()
            || !only_status_below(lines, gap)
            || lines[gap + 1..].iter().any(|line| is_frame(line))
        {
            return None;
        }
        gap - 1
    };
    let row = lines[bottom].trim_end();
    let (left, right): (char, &[char]) = if row.starts_with(FIELD) {
        (FIELD, &['\u{258C}', '\u{2588}'])
    } else if row.starts_with(RAIL) {
        (RAIL, &[])
    } else {
        // "rule": the rule above the rows.
        let top = (bottom.saturating_sub(MAX_BOX_ROWS)..bottom)
            .rev()
            .find(|row| is_frame(lines[*row]))?;
        let text = box_text(lines[top + 1..=bottom].iter().map(|line| line.trim()), true)?;
        return Some(InputBox { text });
    };
    let mut top = bottom;
    while top > 0 && bottom - top < MAX_BOX_ROWS && lines[top - 1].starts_with(left) {
        top -= 1;
    }
    let rows = lines[top..=bottom].iter().map(|line| {
        line.trim_end()
            .trim_start_matches(left)
            .trim_end_matches(right)
    });
    let text = box_text(rows, false)?;
    Some(InputBox { text })
}

/// The agent's input box when the rendered screen positively shows it at
/// the bottom, where keys go; `None` for a dialog, a prompt, a login or
/// update screen, a busy screen without the box, or anything unknown.
/// omp 18's composers (`composer.shape`, packages/tui/src/components/
/// composer) are recognised but "borderless" (a `❯` row right above its
/// status bar, too like conversation text): typing into it waits for the
/// user (or Type anyway on the input-held item).
pub(crate) fn input_box(screen: &str, cli: AgentCli) -> Option<InputBox> {
    if trust::parse_prompt(screen).is_some() {
        return None;
    }
    let lines: Vec<&str> = screen.lines().collect();
    match cli {
        AgentCli::Claude => ruled_box(&lines, true),
        AgentCli::Omp if framed_selection(screen) => None,
        AgentCli::Omp => omp_box(&lines)
            .or_else(|| omp_band(&lines))
            .or_else(|| omp_docked(&lines))
            .or_else(|| ruled_box(&lines, false)),
    }
}

/// [`input_box`] on a screen whose cell styles are known: `typed` gives
/// its rows with placeholder text blanked ([`screen::Term::typed_rows`]).
/// Claude Code draws in its empty box, on one row and dim (with the
/// terminal's cursor before it, or a reverse-video one on its first
/// letter): `Try "..."`, a prompt suggestion after a turn ("yes, run the
/// tests"), or the queued-messages hint. A box holding nothing else holds
/// nothing (stage-89445, run 5).
pub(crate) fn input_box_styled(
    screen: &str,
    typed: impl FnOnce() -> Vec<String>,
    cli: AgentCli,
) -> Option<InputBox> {
    let mut found = input_box(screen, cli)?;
    if cli != AgentCli::Claude || found.text.is_empty() {
        return Some(found);
    }
    let lines: Vec<&str> = screen.lines().collect();
    let Some((top, bottom)) = ruled_rows(&lines) else {
        return Some(found);
    };
    // A placeholder takes one row (Claude Code truncates it); text over
    // more rows was typed, whatever its style.
    let rows_used = lines[top + 1..bottom]
        .iter()
        .filter(|line| !unframed(line).is_empty())
        .count();
    if rows_used != 1 {
        return Some(found);
    }
    let typed = typed();
    if let Some(rows) = typed.get(top + 1..bottom) {
        let left = rows.iter().map(|row| unframed(row)).collect::<String>();
        if left
            .trim()
            .trim_start_matches(trust::MARKERS)
            .trim()
            .is_empty()
        {
            found.text.clear();
        }
    }
    Some(found)
}

/// An option line: whether the selection marker is on it, whether it is
/// numbered ("1. Yes"), and the column its text starts at.
fn option(line: &str) -> Option<(bool, bool, usize)> {
    let text = unframed(line);
    let marked = text.starts_with(trust::MARKERS);
    let rest = if marked {
        text.trim_start_matches(trust::MARKERS).trim_start()
    } else {
        text
    };
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let numbered = (1..=2).contains(&digits)
        && rest[digits..].starts_with(['.', ')'])
        && rest[digits + 1..].starts_with(' ')
        && !rest[digits + 1..].trim().is_empty();
    if !marked && !numbered {
        return None;
    }
    let column = line.chars().count() - line[line.find(rest)?..].chars().count();
    Some((marked, numbered, column))
}

/// The dialog at the bottom of a rendered Claude Code screen, as its
/// non-blank lines from its title to its footer. `None` for the folder trust
/// prompt, which `trust` handles, and for every other screen.
pub(crate) fn parse_dialog(screen: &str) -> Option<Vec<String>> {
    if trust::parse_prompt(screen).is_some() {
        return None;
    }
    let lines: Vec<&str> = screen.lines().collect();
    let filled: Vec<usize> = (0..lines.len())
        .filter(|row| !unframed(lines[*row]).is_empty() && !is_rule(lines[*row]))
        .collect();
    let footer = filled
        .iter()
        .rev()
        .take(FOOTER_TAIL)
        .copied()
        .find(|row| is_footer(unframed(lines[*row])))?;
    // Claude Code frames its input box with rules: a footer above one is
    // conversation text.
    if lines[footer + 1..].iter().any(|line| is_rule(line)) {
        return None;
    }
    // The block starts under the nearest rule above its text (a boxed
    // dialog's bottom edge sits between its options and the footer).
    let mut start = footer.saturating_sub(MAX_LINES);
    let mut text_seen = false;
    for row in (start..footer).rev() {
        if is_rule(lines[row]) {
            if text_seen {
                start = row + 1;
                break;
            }
        } else if !unframed(lines[row]).is_empty() {
            text_seen = true;
        }
    }
    let options: Vec<(usize, (bool, bool, usize))> = (start..footer)
        .filter_map(|row| Some((row, option(lines[row])?)))
        .collect();
    let numbered = options
        .iter()
        .filter(|(_, (_, numbered, _))| *numbered)
        .count();
    let marked: Vec<&(usize, (bool, bool, usize))> = options
        .iter()
        .filter(|(_, (marked, _, _))| *marked)
        .collect();
    // An unnumbered list: the marked option and a neighbour aligned with it.
    let listed = match marked.as_slice() {
        [(row, (_, _, column))] => [row.wrapping_sub(1), row + 1]
            .into_iter()
            .filter(|next| (start..footer).contains(next))
            .any(|next| {
                let line = lines[next];
                let text = unframed(line);
                !text.is_empty()
                    && line.chars().count() - line[line.find(text).unwrap_or(0)..].chars().count()
                        == *column
            }),
        _ => false,
    };
    if numbered < 2 && !listed {
        return None;
    }
    Some(
        (start..=footer)
            .map(|row| unframed(lines[row]))
            .filter(|text| !text.is_empty())
            .map(str::to_string)
            .collect(),
    )
}

/// Non-blank lines at the bottom of a screen a selection is looked for in.
const SELECTION_TAIL: usize = 12;

/// What Claude Code's status line says while a turn runs (under its
/// input box since 2.1.x, on the spinner line in older versions).
const TURN_RUNNING: &str = "esc to interrupt";
/// Last non-blank lines of the screen the busy status is looked for in.
const TURN_TAIL: usize = 12;

/// Whether Claude Code's `screen` says a turn still runs: its input box
/// shows while it does, but keys typed while it ends (its Stop hook runs)
/// can be lost.
pub(crate) fn turn_running(screen: &str) -> bool {
    screen
        .lines()
        .filter(|line| !line.trim().is_empty())
        .rev()
        .take(TURN_TAIL)
        .any(|line| line.contains(TURN_RUNNING))
}

/// Whether `screen` shows something that takes keys in the input box's
/// place: the trust prompt, a dialog (recognised as Claude Code's or not),
/// or a numbered option with the selection marker on it near the bottom
/// (a permission question: "❯ 1. Yes", with or without a footer).
/// Never typed into, not even when the user says to type anyway.
pub(crate) fn covers_input(screen: &str) -> bool {
    if trust::parse_prompt(screen).is_some()
        || parse_dialog(screen).is_some()
        || framed_selection(screen)
    {
        return true;
    }
    screen
        .lines()
        .filter(|line| !unframed(line).is_empty())
        .rev()
        .take(SELECTION_TAIL)
        .any(|line| matches!(option(line), Some((true, true, _))))
}

/// A framed selection at the bottom of the screen, as omp draws its tool
/// approval and ask dialogs: a side-bordered footer line ending in "esc
/// cancel" ("│ up/down navigate  enter select  esc cancel │").
fn framed_selection(screen: &str) -> bool {
    screen
        .lines()
        .filter(|line| !unframed(line).is_empty())
        .rev()
        .take(SELECTION_TAIL)
        .any(|line| {
            let text = unframed(line).to_lowercase();
            line.trim_start()
                .starts_with(['\u{2502}', '\u{2503}', '\u{2551}'])
                && (text.contains("esc cancel") || text.contains("esc to cancel"))
        })
}

/// Claude Code's first-run or signed-out screens: the login method
/// picker, and the theme picker that starts onboarding.
pub(crate) fn login_screen(screen: &str) -> bool {
    screen.contains("Select login method")
        || screen.contains("Choose the text style that looks best with your terminal")
}

/// The daemon's screen watches of live agent panes.
#[derive(Debug, Default)]
pub(crate) struct DialogState {
    /// By agent id: every live agent looked at once, agent CLI or not.
    watches: HashMap<String, DialogWatch>,
    /// Items left from before a restart were cleared.
    swept: bool,
    /// Screens are drawn outside the lock by the wake pump thread
    /// (`take_looks`), and saved there (`sleep`), not by `pump_wakes`.
    pub(crate) outside: bool,
}

/// A live agent's screen, as last looked at.
#[derive(Debug, Clone)]
struct DialogWatch {
    /// The agent's pane and CLI; `None` when it is no agent CLI (never
    /// looked at: nothing tells its input box).
    pane: Option<(PaneId, AgentCli)>,
    /// Ring end at the last look.
    seen_end: u64,
    /// When the screen was last rendered.
    looked_at: u64,
    /// Claude Code's dialog lines while one is up.
    lines: Option<Vec<String>>,
    /// The input box, while the screen shows it.
    input: Option<InputBox>,
    /// The screen, fed the output after `seen_end` at each look (not
    /// rendered from the ring's tail: that loses Claude Code's input box
    /// under a spinner animating for minutes). Made again from the tail
    /// when the pane's size changed or the ring dropped unseen output.
    term: Option<screen::Term>,
    /// Claude Code's folder trust prompt is on the screen.
    trust: bool,
    /// A dialog or a trust prompt is on the screen, recognised as Claude
    /// Code's or not (an omp pane's too).
    covered: bool,
    /// Claude Code's status line says a turn runs ([`turn_running`]).
    busy: bool,
    /// Claude Code shows its login screen or theme picker
    /// ([`login_screen`]): its account needs setup.
    login: bool,
    /// That was noted for the pane's account (once per showing).
    login_noted: bool,
    /// The lines the attention item shows, while it is up.
    raised: Option<Vec<String>>,
    /// The pane's size, read once from the panes table and kept in step by
    /// `session-resize` (`Daemon::screen_resized`).
    size: (u16, u16),
}

/// A look at an agent's screen, taken under the lock: the output not yet
/// drawn (or the tail, `fresh`), and the screen it is drawn on, taken out of
/// the watch. [`Look::run`] needs no lock.
pub(crate) struct Look {
    agent: String,
    cli: AgentCli,
    bytes: Vec<u8>,
    end: u64,
    fresh: bool,
    size: (u16, u16),
    term: Option<screen::Term>,
    now: u64,
}

/// What a [`Look`] saw, for `Daemon::apply_look`.
pub(crate) struct Looked {
    agent: String,
    term: screen::Term,
    end: u64,
    now: u64,
    trust: bool,
    lines: Option<Vec<String>>,
    input: Option<InputBox>,
    covered: bool,
    busy: bool,
    login: bool,
}

impl Look {
    /// Draw the output and read what the screen shows.
    pub(crate) fn run(self) -> Looked {
        let (cols, rows) = self.size;
        let mut term = match self.term {
            Some(term) if !self.fresh => term,
            _ => screen::Term::new(cols, rows),
        };
        term.feed(&self.bytes);
        let shown = term.visible();
        let cli = self.cli;
        // Only Claude Code has the trust prompt (and its attention item).
        let trust = cli == AgentCli::Claude && trust::parse_prompt(&shown).is_some();
        let lines = (cli == AgentCli::Claude)
            .then(|| parse_dialog(&shown))
            .flatten();
        let input = input_box_styled(&shown, || term.typed_rows(), cli);
        let busy = cli == AgentCli::Claude && turn_running(&shown);
        let login = cli == AgentCli::Claude && login_screen(&shown);
        Looked {
            busy,
            login,
            agent: self.agent,
            covered: lines.is_some() || covers_input(&shown),
            term,
            end: self.end,
            now: self.now,
            trust,
            lines,
            input,
        }
    }
}

/// What an agent's screen allows typing, at a fresh look.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Screen {
    /// Not an agent CLI the daemon can read (a shell): nothing to check.
    Unknown,
    /// Claude Code's folder trust prompt is up or being answered.
    Trust,
    /// Claude Code shows one of its dialogs.
    Dialog,
    /// The input box is not on screen (a prompt, a login, update or error
    /// screen, a dialog not recognised as one).
    NoInputBox,
    /// The input box is up, holding this text.
    Input(InputBox),
}

impl Daemon {
    /// Whether `agent`'s Claude Code shows a dialog now. Looks at new output
    /// first, so a delivery right after the dialog opened sees it.
    #[cfg(all(test, windows))]
    pub(crate) fn claude_dialog_open(&mut self, agent: &AgentId) -> bool {
        self.look_screen(agent, true);
        self.dialogs
            .watches
            .get(&agent.0)
            .is_some_and(|watch| watch.lines.is_some())
    }

    /// `agent`'s screen now: rendered again if output arrived since the
    /// last look, so neither the trust prompt nor a dialog that just opened
    /// is missed (`trust_prompt_open` alone is only as fresh as the pump).
    pub(crate) fn input_screen(&mut self, agent: &AgentId) -> Screen {
        if self.trust_prompt_open(agent) {
            return Screen::Trust;
        }
        self.look_screen(agent, true);
        let Some(watch) = self.dialogs.watches.get(&agent.0) else {
            return Screen::Unknown;
        };
        if watch.pane.is_none() {
            return Screen::Unknown;
        }
        if watch.trust {
            Screen::Trust
        } else if watch.lines.is_some() {
            Screen::Dialog
        } else if let Some(input) = &watch.input {
            Screen::Input(input.clone())
        } else {
            Screen::NoInputBox
        }
    }

    /// Whether `agent`'s screen, as last looked at, shows a dialog or a
    /// prompt (recognised or not as the agent's own).
    pub(crate) fn screen_covered(&self, agent: &AgentId) -> bool {
        self.dialogs
            .watches
            .get(&agent.0)
            .is_some_and(|watch| watch.trust || watch.covered)
    }

    /// Whether `agent`'s screen, as last looked at, shows its input box up
    /// and empty, with no dialog, prompt or running turn over it: the agent
    /// takes typed text now.
    pub(crate) fn input_box_idle(&self, agent: &AgentId) -> bool {
        self.dialogs.watches.get(&agent.0).is_some_and(|watch| {
            watch.pane.is_some()
                && !watch.trust
                && !watch.covered
                && !watch.busy
                && watch.lines.is_none()
                && watch
                    .input
                    .as_ref()
                    .is_some_and(|input| input.text.is_empty())
        })
    }

    /// Whether `agent`'s Claude Code said a turn runs when last looked at.
    pub(crate) fn screen_busy(&self, agent: &AgentId) -> bool {
        self.dialogs
            .watches
            .get(&agent.0)
            .is_some_and(|watch| watch.busy)
    }

    /// `agent`'s screen as last drawn, however much output followed.
    pub(crate) fn drawn_screen(&self, agent: &AgentId) -> Option<String> {
        let watch = self.dialogs.watches.get(&agent.0)?;
        watch.term.as_ref().map(screen::Term::visible)
    }

    /// `agent`'s screen, if it was looked at since its last output.
    pub(crate) fn seen_screen(&self, agent: &AgentId) -> Option<String> {
        let watch = self.dialogs.watches.get(&agent.0)?;
        let end = self.rings.get(&agent.0)?.lock().ok()?.end;
        (watch.seen_end == end)
            .then(|| watch.term.as_ref().map(screen::Term::visible))
            .flatten()
    }

    /// Render `agent`'s screen when it changed (unless `force`, only once
    /// its output paused) and note what it shows.
    fn look_screen(&mut self, agent: &AgentId, force: bool) {
        if let Some(look) = self.take_look(agent, force) {
            self.apply_look(look.run());
        }
    }

    /// A look at `agent`'s screen when it changed (unless `force`, only once
    /// its output paused): the output to draw, copied under the ring's lock,
    /// and the screen to draw it on. The pane's size is read once.
    fn take_look(&mut self, agent: &AgentId, force: bool) -> Option<Look> {
        if !self.dialogs.watches.contains_key(&agent.0) {
            // Not journaled yet: asked again next time.
            let Ok(Some(pane_id)) = self.live_agent_pane(agent) else {
                return None;
            };
            let cli = self.agent_cli(agent).ok().flatten();
            let size = self
                .pane(&pane_id)
                .ok()
                .and_then(|pane| pane.restart)
                .map_or((80, 24), |restart| (restart.cols, restart.rows));
            self.dialogs.watches.insert(
                agent.0.clone(),
                DialogWatch {
                    pane: cli.map(|cli| (pane_id, cli)),
                    seen_end: 0,
                    looked_at: 0,
                    lines: None,
                    input: None,
                    term: None,
                    trust: false,
                    covered: false,
                    busy: false,
                    login: false,
                    login_noted: false,
                    raised: None,
                    size,
                },
            );
        }
        let now = self.now();
        let ring = self.rings.get(&agent.0).cloned()?;
        let watch = self.dialogs.watches.get_mut(&agent.0)?;
        let (_, cli) = watch.pane.clone()?;
        let (end, last_output) = ring.lock().map(|ring| (ring.end, ring.last_output)).ok()?;
        if (end == watch.seen_end && watch.looked_at > 0)
            || (!force
                && now.saturating_sub(last_output) < QUIET_MS
                && now.saturating_sub(watch.looked_at) < LOOK_EVERY_MS)
        {
            return None;
        }
        let (cols, rows) = watch.size;
        // Only output not yet drawn (or the tail) is copied under the
        // ring's lock.
        let seen = watch
            .term
            .as_ref()
            .filter(|term| term.size() == (cols, rows))
            .map(|_| watch.seen_end);
        let (bytes, end, fresh) = ring
            .lock()
            .map(|ring| {
                let held = ring.bytes.len() as u64;
                match seen {
                    Some(seen) if seen <= ring.end && ring.end - seen <= held => {
                        let from = (held - (ring.end - seen)) as usize;
                        (ring.bytes.range(from..).copied().collect(), ring.end, false)
                    }
                    _ => (screen::screen_tail(&ring.bytes, cols, rows), ring.end, true),
                }
            })
            .ok()?;
        Some(Look {
            agent: agent.0.clone(),
            cli,
            bytes,
            end,
            fresh,
            size: (cols, rows),
            term: if fresh { None } else { watch.term.take() },
            now,
        })
    }

    /// Note what a look saw. A look overtaken by a later one (a delivery
    /// looks for itself while the pump's look runs outside the lock) is
    /// dropped.
    pub(crate) fn apply_look(&mut self, looked: Looked) {
        let Some(watch) = self.dialogs.watches.get_mut(&looked.agent) else {
            return;
        };
        if watch.term.is_some() && looked.end <= watch.seen_end && watch.looked_at > 0 {
            return;
        }
        watch.term = Some(looked.term);
        watch.covered = looked.covered;
        watch.seen_end = looked.end;
        watch.looked_at = looked.now;
        watch.lines = looked.lines;
        watch.input = looked.input;
        watch.trust = looked.trust;
        watch.busy = looked.busy;
        watch.login = looked.login;
        if !looked.login {
            watch.login_noted = false;
        }
    }

    /// Looks the pump takes at every live agent's screen, drawn outside the
    /// lock (serving: the wake pump thread) and noted with `apply_look`
    /// before `pump_wakes` raises or clears dialog items.
    pub(crate) fn take_looks(&mut self) -> Vec<Look> {
        self.dialogs.outside = true;
        let agents: Vec<AgentId> = self
            .ptys
            .keys()
            .cloned()
            .map(AgentId)
            .filter(|agent| self.live_pty(agent).is_some())
            .collect();
        agents
            .iter()
            .filter_map(|agent| self.take_look(agent, false))
            .collect()
    }

    /// `session-resize`: the screen is drawn at the new size from now on.
    pub(crate) fn screen_resized(&mut self, agent: &AgentId, cols: u16, rows: u16) {
        if let Some(watch) = self.dialogs.watches.get_mut(&agent.0) {
            watch.size = (cols, rows);
        }
    }

    /// Look at every live Claude Code pane and keep its attention item in
    /// step: raised while a dialog is up, cleared once it closed or the
    /// agent ended. Called on every wake pump.
    pub(crate) fn pump_dialogs(&mut self) -> Result<Vec<u64>, DaemonError> {
        let mut seqs = Vec::new();
        if !self.dialogs.swept {
            // Nothing is watched yet: every item is from before a restart.
            self.dialogs.swept = true;
            let stale: Vec<String> = self
                .journal
                .attention()?
                .into_iter()
                .filter(|item| item.kind.as_deref() == Some(ATTENTION_CLAUDE_DIALOG))
                .map(|item| item.id)
                .collect();
            for id in stale {
                seqs.extend(self.clear_attention(&id)?);
            }
        }
        let gone: Vec<String> = self
            .dialogs
            .watches
            .keys()
            .filter(|agent| self.live_pty(&AgentId((*agent).clone())).is_none())
            .cloned()
            .collect();
        for agent in gone {
            let Some(watch) = self.dialogs.watches.remove(&agent) else {
                continue;
            };
            if let (Some((pane_id, _)), Some(_)) = (watch.pane, watch.raised) {
                seqs.extend(self.clear_attention(&claude_dialog_attention_id(&pane_id))?);
            }
        }
        let agents: Vec<String> = self.ptys.keys().cloned().collect();
        for agent in agents {
            let agent = AgentId(agent);
            if self.live_pty(&agent).is_none() {
                continue;
            }
            // The wake pump thread looks outside the lock.
            if !self.dialogs.outside {
                self.look_screen(&agent, false);
            }
            let Some(watch) = self.dialogs.watches.get(&agent.0) else {
                continue;
            };
            let Some((pane_id, _)) = watch.pane.clone() else {
                continue;
            };
            // Signed out, or never set up: its account needs setup
            // (`claude_setup`).
            if watch.login && !watch.login_noted {
                if let Some(watch) = self.dialogs.watches.get_mut(&agent.0) {
                    watch.login_noted = true;
                }
                tracing::warn!(pane = %pane_id.0, agent = %agent.0, "Claude Code shows its login screen");
                seqs.extend(self.note_claude_login_screen(&pane_id)?);
            }
            let Some(watch) = self.dialogs.watches.get(&agent.0) else {
                continue;
            };
            if watch.lines == watch.raised {
                continue;
            }
            let lines = watch.lines.clone();
            match &lines {
                Some(lines) => seqs.extend(self.raise_dialog(&agent, &pane_id, lines)?),
                None => {
                    tracing::info!(pane = %pane_id.0, agent = %agent.0, "Claude Code's dialog closed");
                    seqs.extend(self.clear_attention(&claude_dialog_attention_id(&pane_id))?);
                }
            }
            if let Some(watch) = self.dialogs.watches.get_mut(&agent.0) {
                watch.raised = lines;
            }
        }
        Ok(seqs)
    }

    /// "Claude Code is showing a dialog in <pane>", with its lines.
    fn raise_dialog(
        &mut self,
        agent: &AgentId,
        pane_id: &PaneId,
        lines: &[String],
    ) -> Result<Vec<u64>, DaemonError> {
        let Ok(pane) = self.pane(pane_id) else {
            return Ok(Vec::new());
        };
        tracing::info!(pane = %pane.id.0, agent = %agent.0, dialog = %lines.join(" | "), "Claude Code is showing a dialog; nothing is typed into its pane until it closes");
        let attempt = self.active_worker_pane(&pane)?.and_then(|id| {
            self.journal
                .attempts()
                .ok()?
                .into_iter()
                .find(|a| a.id == id)
        });
        let name = if pane.title.trim().is_empty() {
            pane.id.0.clone()
        } else {
            pane.title.trim().to_string()
        };
        let item = AttentionItem {
            id: claude_dialog_attention_id(&pane.id),
            label: format!("Claude Code is showing a dialog in {name}"),
            run_id: Some(pane.run_id.clone()),
            kind: Some(ATTENTION_CLAUDE_DIALOG.into()),
            stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
            attempt_id: attempt.map(|attempt| attempt.id),
            agent_id: Some(agent.clone()),
            screen_lines: lines.to_vec(),
            ..Default::default()
        };
        Ok(vec![self
            .journal
            .append(&Event::AttentionUpserted { item })?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lowercase_footer_is_a_footer() {
        // Claude Code 2.1.348 (2026-12-15).
        assert!(is_footer("enter to confirm \u{00B7} esc to cancel"));
        assert!(is_footer("Enter to confirm \u{00B7} Esc to cancel"));
        assert!(!is_footer("? for shortcuts"));
    }

    /// The dialog Claude Code 2.1.283 opened after its first answer (final
    /// verification of run-29635), under the conversation.
    const AUTO_MODE: &str = " \u{25CF} ANANAB\n\n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\n Teach auto mode about your environment?\n\n \u{276F} 1. Yes\n   2. Not now\n   3. Don't show again\n\n Enter to confirm \u{00B7} Esc to cancel\n";

    #[test]
    fn finds_a_numbered_dialog_and_its_lines() {
        assert_eq!(
            parse_dialog(AUTO_MODE),
            Some(vec![
                "Teach auto mode about your environment?".to_string(),
                "\u{276F} 1. Yes".into(),
                "2. Not now".into(),
                "3. Don't show again".into(),
                "Enter to confirm \u{00B7} Esc to cancel".into(),
            ])
        );
        // Boxed, with the marker as ">" and a different footer.
        let boxed = "\u{256D}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256E}\n\u{2502} Do you want to proceed? \u{2502}\n\u{2502} > 1. Yes \u{2502}\n\u{2502}   2. No  \u{2502}\n\u{2570}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256F}\n   Esc to cancel";
        let lines = parse_dialog(boxed).expect("boxed dialog");
        assert_eq!(lines[0], "Do you want to proceed?");
        assert_eq!(lines.last().unwrap(), "Esc to cancel");
    }

    /// Claude Code 2.1.283's /model picker (docs/verification/claude-dialog).
    #[test]
    fn finds_the_model_picker() {
        let rule = "\u{2500}".repeat(60);
        let picker = format!(
            "\u{276F} /model\n\n{rule}\n Select model\n Switch between Claude models.\n\n \u{276F} 1.  Default (recommended) \u{2714}  Opus 5.5\n   2.  Opus 5.5                 For complex work\n   3.  Fable 5.1                For your toughest challenges\n \u{2193} 4.  Haiku 4.5                Fastest for quick answers\n   \u{2026} +2 models\n\n \u{25CF} High effort \u{2190}/\u{2192} to adjust\n\n Enter to set as default \u{00B7} s to use this session only \u{00B7} Esc to cancel\n"
        );
        let lines = parse_dialog(&picker).expect("picker");
        assert_eq!(lines[0], "Select model");
        assert!(lines.last().unwrap().starts_with("Enter to set as default"));
    }

    #[test]
    fn finds_an_unnumbered_marker_list() {
        let list = " Pick one\n\n \u{276F} Keep going\n   Stop here\n\n Enter to select \u{00B7} Esc to cancel";
        assert!(parse_dialog(list).is_some());
        // A lone marker line is not a list.
        assert!(parse_dialog(" Pick one\n\n \u{276F} Keep going\n\n Enter to select").is_none());
    }

    #[test]
    fn the_trust_prompt_and_ordinary_screens_are_not_dialogs() {
        let trust = " Quick safety check: Is this a project you created or one you trust?\n\n \u{276F} No, exit\n   Yes, I trust this folder\n\n Enter to confirm \u{00B7} Esc to cancel";
        assert!(parse_dialog(trust).is_none());
        let idle = "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\n\u{276F} \n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\n  \u{23F5}\u{23F5} auto mode on (shift+tab to cycle)";
        assert!(parse_dialog(idle).is_none());
        // A dialog quoted in the conversation, with the input box below it.
        let quoted = format!("{AUTO_MODE}\n{idle}");
        assert!(parse_dialog(&quoted).is_none());
        // The footer without options.
        assert!(parse_dialog(" Search history\n > foo\n\n Esc to cancel").is_none());
    }

    fn typed(text: &str) -> Option<InputBox> {
        Some(InputBox { text: text.into() })
    }

    /// Text sitting unsent in Claude Code's box is no sign of a submit:
    /// the screen above the box is what counts, also for a box too tall for
    /// `input_box` (a restart notice and a message typed behind it).
    #[test]
    fn above_input_box_leaves_out_the_box_even_a_tall_one() {
        let rule = "\u{2500}".repeat(60);
        let status = "  \u{23F5}\u{23F5} bypass permissions on (shift+tab to cycle)";
        let conversation = " \u{25CF} done before\n\n\u{273B} Baked for 2s";
        let idle = format!("{conversation}\n\n{rule}\n\u{276F}\u{00A0}\n{rule}\n{status}\n");
        assert_eq!(above_input_box(&idle).trim_end(), conversation);
        let lines: Vec<String> = (0..60).map(|n| format!("  notice line {n}")).collect();
        let tall = format!(
            "{conversation}\n\n{rule}\n\n\u{276F} Sambl daemon restarted\n{}\n{rule}\n{status}\n",
            lines.join("\n")
        );
        assert_eq!(input_box(&tall, AgentCli::Claude), None);
        assert_eq!(above_input_box(&tall).trim_end(), conversation);
        // No box: all of it.
        assert_eq!(above_input_box(conversation), conversation);
    }

    /// Claude Code 2.1.283's idle screen (docs/verification/sessions):
    /// the conversation, a spinner line, the ruled box with the prompt
    /// marker (and a no-break space), a status line under it.
    #[test]
    fn claude_input_box_is_found_only_when_it_is_at_the_bottom() {
        let rule = "\u{2500}".repeat(60);
        let idle = format!(
            " \u{25CF} EGNARO\n\n\u{273B} Churned for 2s \u{00B7} done 12:59\n\n{rule}\n\u{276F}\u{00A0}\n{rule}\n  \u{23F5}\u{23F5} auto mode on (shift+tab to cycle)\n"
        );
        assert_eq!(input_box(&idle, AgentCli::Claude), typed(""));
        // Default permission mode: the footer says "manual mode".
        let manual = idle.replace(
            "\u{23F5}\u{23F5} auto mode on (shift+tab to cycle)",
            "\u{23F8} manual mode on \u{00B7} ? for shortcuts",
        );
        assert_eq!(input_box(&manual, AgentCli::Claude), typed(""));
        // Its first-run suggestion is no text.
        let hint = format!("{rule}\n\u{276F}\u{00A0}Try \"how do I log an error?\"\n{rule}\n");
        assert_eq!(input_box(&hint, AgentCli::Claude), typed(""));
        // Text typed and wrapped over two lines, or a newline left by a
        // submit key read as part of the text.
        let wrapped = format!("{rule}\n\u{276F} Sambl message: hello\n  there\n\n{rule}\n");
        assert_eq!(
            input_box(&wrapped, AgentCli::Claude),
            typed("Sambl message: hello there")
        );
        // The older boxed input.
        let boxed = "\u{256D}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256E}\n\u{2502} >      \u{2502}\n\u{2570}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{256F}\n  ? for shortcuts";
        assert_eq!(input_box(boxed, AgentCli::Claude), typed(""));
    }

    /// The input box of the screen `bytes` draw, its cell styles known.
    fn styled(bytes: &str, cli: AgentCli) -> Option<InputBox> {
        let mut term = screen::Term::new(80, 12);
        term.feed(bytes.as_bytes());
        input_box_styled(&term.visible(), || term.typed_rows(), cli)
    }

    /// Claude Code 2.1.283 draws a placeholder in its empty box: the
    /// cursor (reverse video) on its first letter, the rest dim. The
    /// prompt suggestion after a turn (stage-89445, run 5) is one, and is
    /// nothing typed; text typed over it is.
    #[test]
    fn dim_placeholder_text_in_claudes_box_is_nothing_typed() {
        let rule = "\u{2500}".repeat(80);
        let draw = |row: &str| {
            format!(
                "\x1b[2J\x1b[H  wait instead.\r\n\u{273B} Cogitated for 5s \u{00B7} done 20:37\r\n\x1b[38;2;136;136;136m{rule}\x1b[39m\r\n\u{276F}\u{00A0}{row}\r\n\x1b[38;2;136;136;136m{rule}\x1b[39m\r\n  \u{23F5}\u{23F5} bypass permissions on (shift+tab to cycle)"
            )
        };
        let suggestion = draw("\x1b[7mr\x1b[27m\x1b[2mun it in the background instead\x1b[22m");
        // Plain text, it reads as typed (so it held every message).
        assert_eq!(
            input_box(
                &screen::visible(draw("run it in the background instead").as_bytes(), 80, 12),
                AgentCli::Claude
            ),
            typed("run it in the background instead")
        );
        assert_eq!(styled(&suggestion, AgentCli::Claude), typed(""));
        // Unfocused: all of it dim. `Try "..."`, styled or not.
        let unfocused = draw("\x1b[2mrun it in the background instead\x1b[22m");
        assert_eq!(styled(&unfocused, AgentCli::Claude), typed(""));
        let hint = draw("\x1b[7mT\x1b[27m\x1b[2mry \"fix lint errors\"\x1b[22m");
        assert_eq!(styled(&hint, AgentCli::Claude), typed(""));
        assert_eq!(
            styled(&draw("Try \"fix lint errors\""), AgentCli::Claude),
            typed("")
        );
        // Typed: the first key replaces the suggestion; a dim completion
        // after typed text; the cursor on a typed letter.
        assert_eq!(
            styled(&draw("r\x1b[7m \x1b[27m"), AgentCli::Claude),
            typed("r")
        );
        assert_eq!(
            styled(&draw("/he\x1b[2mlp\x1b[22m"), AgentCli::Claude),
            typed("/help")
        );
        assert_eq!(
            styled(&draw("\x1b[7mo\x1b[27mk"), AgentCli::Claude),
            typed("ok")
        );
        // Typed text wrapped onto a second row, dim text in the first.
        let two = format!(
            "\x1b[2J\x1b[H{rule}\r\n\u{276F} \x1b[2mdim\x1b[22m\r\n  typed on\r\n{rule}\r\n"
        );
        assert_eq!(styled(&two, AgentCli::Claude), typed("dim typed on"));
        // Over two rows it is no placeholder, even all dim.
        let dim_two =
            format!("\x1b[2J\x1b[H{rule}\r\n\u{276F} \x1b[2mdim\r\n  rows\x1b[22m\r\n{rule}\r\n");
        assert_eq!(styled(&dim_two, AgentCli::Claude), typed("dim rows"));
        // As Claude Code 2.1.283 drew a suggestion through ConPTY (run 8 of
        // verify-claude-delivery-e2e): the box line drawn, then the dim
        // text with the terminal's cursor at its start.
        let conpty = concat!(
            "\x1b[2J\x1b[H\x1b[38;2;153;153;153m\u{273B}\x1b[1CBaked for 4s \u{00B7} do\x1b[1Ce 21:49\x1b[K\x1b[m\r\n\x1b[K\x1b[38;2;136;136;136m\r\n",
            "\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\x1b[m\r\n",
            "\u{276F}\u{00A0}\r\n\x1b[38;2;136;136;136m\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\x1b[m\r\n",
            "  \x1b[38;2;255;107;128m\u{23F5}\u{23F5} bypass permissions on \x1b[38;2;153;153;153m(shift+tab to cycle) \u{00B7} \u{2190} for agents\x1b[m",
            "\x1b[4;3H\x1b[?25h\x1b[?25l\x1b[2myes, run the tests\x1b[4;3H\x1b[?25h\x1b[22m",
        );
        assert_eq!(
            input_box(
                &screen::visible(conpty.as_bytes(), 80, 12),
                AgentCli::Claude
            ),
            typed("yes, run the tests")
        );
        assert_eq!(styled(conpty, AgentCli::Claude), typed(""));
        let over = format!("{conpty}y\x1b[?25l\x1b[4;3Hy\x1b[K\x1b[?25h");
        assert_eq!(styled(&over, AgentCli::Claude), typed("y"));
        // omp's composers are read as before.
        let omp = format!(
            "\u{256D}{}\u{256E}\r\n\u{2570}\u{2500} \x1b[2mdim\x1b[22m \u{2500}\u{256F}",
            "\u{2500}".repeat(40)
        );
        assert_eq!(styled(&omp, AgentCli::Omp), typed("dim"));
    }

    /// Claude Code 2.1.283 mid-turn and idle (docs/verification/sessions,
    /// restart-notice): its status line under the box says "esc to
    /// interrupt" only while a turn runs.
    #[test]
    fn a_running_turn_shows_in_claude_codes_status_line() {
        let rule = "\u{2500}".repeat(60);
        let busy = format!(
            "\u{2722} Blanching\u{2026}\n{rule}\n\u{276F}\u{00A0}\n{rule}\n  \u{23F5}\u{23F5} auto mode on (shift+tab to cycle) \u{00B7} esc to interrupt \u{00B7} \u{2190} for agents\n"
        );
        assert!(turn_running(&busy));
        assert_eq!(input_box(&busy, AgentCli::Claude), typed(""));
        let idle = busy.replace(" \u{00B7} esc to interrupt", "");
        assert!(!turn_running(&idle));
        // Older versions: on the spinner line above the box.
        let older = format!("\u{273B} Pondering\u{2026} (esc to interrupt \u{00B7} 12 tokens)\n{rule}\n\u{276F} \n{rule}\n");
        assert!(turn_running(&older));
        // Far up in the conversation it is no status.
        let quoted = format!("esc to interrupt\n{}{idle}", "line\n".repeat(TURN_TAIL));
        assert!(!turn_running(&quoted));
    }

    #[test]
    fn claude_dialogs_prompts_and_unknown_screens_have_no_input_box() {
        let rule = "\u{2500}".repeat(60);
        // The auto-mode dialog and the /model picker replace the box.
        assert_eq!(input_box(AUTO_MODE, AgentCli::Claude), None);
        let picker = format!(
            "{rule}\n Select model\n\n \u{276F} 1. Default\n   2. Opus\n\n Enter to set as default \u{00B7} Esc to cancel\n"
        );
        assert_eq!(input_box(&picker, AgentCli::Claude), None);
        // A dialog under an old input box.
        let idle = format!("{rule}\n\u{276F} \n{rule}\n");
        assert_eq!(
            input_box(&format!("{idle}{AUTO_MODE}"), AgentCli::Claude),
            None
        );
        // A boxed permission question: rules around it, no prompt marker.
        let permission = format!(
            "{rule}\n Bash command\n   rm -rf build\n Do you want to proceed?\n \u{276F} 1. Yes\n   2. No\n{rule}\n"
        );
        assert_eq!(input_box(&permission, AgentCli::Claude), None);
        // The trust prompt, a login screen, a rate limit, nothing at all.
        let trust = format!("{rule}\n Accessing workspace:\n\n C:\\w\n\n Quick safety check: Is this a project you created or one you trust?\n\n \u{276F} No, exit\n   Yes, I trust this folder\n\n Enter to confirm \u{00B7} Esc to cancel\n");
        assert_eq!(input_box(&trust, AgentCli::Claude), None);
        let login = " Select login method:\n\n \u{276F} 1. Claude account with subscription\n   2. Anthropic Console account\n";
        assert_eq!(input_box(login, AgentCli::Claude), None);
        let limit = format!("{idle}\n Claude usage limit reached. Your limit will reset at 5pm.\n\n /upgrade to increase your usage limit.\n\n \u{276F} 1. Stop and wait for limit to reset\n   2. Request more\n\n Enter to confirm \u{00B7} Esc to cancel\n");
        assert_eq!(input_box(&limit, AgentCli::Claude), None);
        assert_eq!(input_box("", AgentCli::Claude), None);
        // Many lines under the box: output, not a status line.
        let below = format!("{idle}{}", "output\n".repeat(STATUS_TAIL + 1));
        assert_eq!(input_box(&below, AgentCli::Claude), None);
    }

    /// omp's composers (its packages/tui/src/components/composer): the
    /// "box" (not its default, "band": see screen_fixtures_tests), with its
    /// status in the top edge and the last row drawn into the bottom edge,
    /// and the ruled "pi" style.
    #[test]
    fn omp_input_box_in_its_box_and_ruled_composers() {
        let top = format!(
            "\u{256D}\u{2500}\u{2500} opus \u{00B7} 12% {}\u{256E}",
            "\u{2500}".repeat(40)
        );
        let empty = format!("Working on it.\n\n{top}\n\u{2570}\u{2500}                                       \u{2500}\u{256F}\n");
        assert_eq!(input_box(&empty, AgentCli::Omp), typed(""));
        let text = format!("{top}\n\u{2502}  first line                            \u{2502}\n\u{2570}\u{2500} second                              \u{2500}\u{256F}\n");
        assert_eq!(input_box(&text, AgentCli::Omp), typed("first line second"));
        let rule = "\u{2500}".repeat(50);
        let pi = format!("{rule}\n \n{rule}\n ~/w (main)\n \u{2191}12k \u{2193}3k $0.12  opus\n");
        assert_eq!(input_box(&pi, AgentCli::Omp), typed(""));
        // The "claude" composer's prompt marker is no text.
        let marked = format!("{rule}\n\u{276F} \n{rule}\n");
        assert_eq!(input_box(&marked, AgentCli::Omp), typed(""));
        // A selector between rules in the composer's place is not empty.
        let selector = format!("{rule}\n \u{2192} Yes, continue\n   No, stop\n{rule}\n");
        assert_ne!(input_box(&selector, AgentCli::Omp), typed(""));
        // A screen without a composer.
        assert_eq!(input_box("omp is updating...\n", AgentCli::Omp), None);
    }
}
