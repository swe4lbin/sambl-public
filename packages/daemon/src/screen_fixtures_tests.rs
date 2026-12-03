//! Real agent screens against the input box detection (`dialog`).
//!
//! The fixtures in tests/fixtures/screens are raw pane output (ANSI, as
//! `sambl session tail` gives it) of live Claude Code 2.1.x panes, captured
//! read-only on 2026-10-01, trimmed to the shortest tail that draws the
//! same screen, with the user name in paths redacted. Their names give the
//! pane size. Each is drawn as the daemon draws it ([`screen::Term`] fed
//! the output in pieces) and classified as the daemon classifies it before
//! typing (`Daemon::input_hold`).
//!
//! Decisions they pin down (docs/c4.md, "Typing into agent panes"): an
//! idle, empty box is typed into; a busy Claude Code pane whose empty box
//! is drawn under its spinner is typed into too (Claude Code queues the
//! text into the running turn: orchestrators steer workers that way);
//! a box with text, a dialog, a permission question or the trust prompt
//! holds, also mid-turn.

use crate::{dialog, screen, trust};
use sambl_wire::AgentCli;

/// What the daemon makes of a screen before typing into it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Seen {
    /// The trust prompt or a dialog: held, never typed anyway.
    Covered,
    /// The idle, empty input box: typed into.
    Empty,
    /// The input box holds this text: held.
    Text(String),
    /// No input box recognised: held; `true` when a selection or prompt is
    /// on screen (no Type anyway offered).
    NoBox(bool),
}

fn classify(shown: &str, cli: AgentCli) -> Seen {
    let dialog = cli == AgentCli::Claude && dialog::parse_dialog(shown).is_some();
    if trust::parse_prompt(shown).is_some() || dialog {
        return Seen::Covered;
    }
    match dialog::input_box(shown, cli) {
        Some(input) if input.text.is_empty() => Seen::Empty,
        Some(input) => Seen::Text(input.text),
        None => Seen::NoBox(dialog::covers_input(shown)),
    }
}

/// `bytes` drawn as the daemon keeps a pane's screen: fed as it arrives.
fn fed(bytes: &[u8], cols: u16, rows: u16) -> String {
    let mut term = screen::Term::new(cols, rows);
    for piece in bytes.chunks(4093) {
        term.feed(piece);
    }
    term.visible()
}

/// `bytes` drawn from the ring's tail only, as before the screen was kept.
fn from_tail(bytes: &[u8], cols: u16, rows: u16) -> String {
    let ring: std::collections::VecDeque<u8> = bytes.iter().copied().collect();
    screen::visible(&screen::screen_tail(&ring, cols, rows), cols, rows)
}

macro_rules! fixture {
    ($name:literal) => {
        (
            $name,
            include_bytes!(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/tests/fixtures/screens/",
                $name,
                ".ansi"
            ))
            .as_slice(),
        )
    };
}

/// A fixture's pane size, from the end of its name ("...-111x32").
fn size(name: &str) -> (u16, u16) {
    let size = name.rsplit('-').next().expect("a size");
    let (cols, rows) = size.split_once('x').expect("cols x rows");
    (cols.parse().unwrap(), rows.parse().unwrap())
}

/// The Claude Code captures: idle orchestrators and a session at their
/// empty box (auto mode and bypass-permissions status lines, a recap above
/// the box, a background shell in the status line, a 78-column pane), and
/// busy workers whose box is drawn under the spinner.
const CLAUDE: [(&str, &[u8]); 11] = [
    fixture!("claude-80753-busy-long-spinner-100x30"),
    fixture!("claude-80763-idle-auto-mode-111x32"),
    fixture!("claude-80765-idle-auto-mode-111x32"),
    fixture!("claude-80771-idle-bypass-111x32"),
    fixture!("claude-80772-idle-bypass-111x32"),
    fixture!("claude-80775-idle-recap-auto-mode-111x32"),
    fixture!("claude-80776-busy-session-162x27"),
    fixture!("claude-80781-idle-recap-bypass-111x32"),
    fixture!("claude-80782-idle-recap-bypass-111x32"),
    fixture!("claude-80791-idle-shell-running-78x31"),
    fixture!("claude-80795-busy-worker-100x30"),
];

fn claude(name: &str) -> (String, (u16, u16)) {
    let (_, bytes) = CLAUDE
        .iter()
        .find(|(candidate, _)| *candidate == name)
        .expect("a fixture");
    let (cols, rows) = size(name);
    (fed(bytes, cols, rows), (cols, rows))
}

#[test]
fn real_claude_screens_show_their_empty_input_box() {
    for (name, bytes) in CLAUDE {
        let (cols, rows) = size(name);
        let shown = fed(bytes, cols, rows);
        let lines: Vec<&str> = shown.lines().collect();
        assert!(lines.len() <= usize::from(rows), "{name}");
        // What the screen shows by eye: the box, a status line under it,
        // and a finished turn or a running spinner above it.
        let status = lines.last().copied().unwrap_or_default();
        assert!(status.contains("\u{23F5}\u{23F5}"), "{name}: {status:?}");
        assert!(
            status.contains("auto mode on") || status.contains("bypass permissions on"),
            "{name}: {status:?}"
        );
        let busy = name.contains("-busy-");
        assert_eq!(
            status.contains("esc to interrupt"),
            busy,
            "{name}: {status:?}"
        );
        // The spinner line: "✻ Baked for 11s · done 14:12" once the turn
        // ended, "✽ Canoodling… (21m 3s · ↓ 87.5k tokens)" while it runs.
        let turn = lines
            .iter()
            .rev()
            .find(|line| {
                let mut chars = line.chars();
                chars.next().is_some_and(|ch| {
                    "\u{273B}\u{273D}\u{2736}\u{2733}\u{2722}\u{00B7}*".contains(ch)
                }) && chars.next() == Some(' ')
            })
            .copied()
            .unwrap_or_default();
        if busy {
            assert!(turn.contains("\u{2026} ("), "{name}: {turn:?}");
        } else {
            assert!(turn.contains(" \u{00B7} done "), "{name}: {turn:?}");
        }
        assert_eq!(
            classify(&shown, AgentCli::Claude),
            Seen::Empty,
            "{name}:\n{shown}"
        );
        assert!(!dialog::covers_input(&shown), "{name}");
    }
}

/// Claude Code in its default ("manual") permission mode: the footer under
/// the box reads "⏸ manual mode on · ? for shortcuts" when idle (kn-81891,
/// Claude Code 2.1.283). No real capture of that mode was at hand (every
/// pane above ran in auto or bypass mode), so these are two of the real
/// captures with only that footer rewritten (`-derived-` in the name).
const MANUAL_MODE: [(&str, &[u8]); 2] = [
    fixture!("claude-80763-derived-idle-manual-mode-111x32"),
    fixture!("claude-80795-derived-busy-manual-mode-100x30"),
];

#[test]
fn the_box_shows_in_manual_permission_mode_too() {
    for (name, bytes) in MANUAL_MODE {
        let (cols, rows) = size(name);
        let shown = fed(bytes, cols, rows);
        let status = shown.lines().last().unwrap_or_default();
        assert!(
            status.contains("\u{23F8} manual mode on \u{00B7} "),
            "{name}: {status:?}"
        );
        assert_eq!(
            status.contains("? for shortcuts"),
            name.contains("-idle-"),
            "{name}: {status:?}"
        );
        assert_eq!(
            classify(&shown, AgentCli::Claude),
            Seen::Empty,
            "{name}:\n{shown}"
        );
        assert!(!dialog::covers_input(&shown), "{name}");
    }
}

/// Detection keys on the box, not on footer texts: status lines it has
/// never seen (another mode, a hint, a background task) below the box
/// leave it recognised. Only a dialog's footer there ("Enter to confirm ·
/// Esc to cancel") or a screenful of lines means the box is not the input.
#[test]
fn unknown_footer_lines_under_a_real_box_keep_it() {
    let (name, bytes) = MANUAL_MODE[0];
    let (cols, rows) = size(name);
    let shown = fed(bytes, cols, rows);
    let status = row_of(&shown, "  \u{23F8}");
    let with = |lines: &[&str]| {
        let mut more = bytes.to_vec();
        more.extend(format!("\x1b[{status};1H\x1b[J").as_bytes());
        more.extend(lines.join("\r\n").as_bytes());
        classify(&fed(&more, cols, rows), AgentCli::Claude)
    };
    assert_eq!(
        with(&[
            "  \u{23F8} plan mode on (shift+tab to cycle)",
            "  \u{25FC} 2 background tasks \u{00B7} \u{2193} to view",
            "  New version available: 2.2.0 (run claude update)",
        ]),
        Seen::Empty
    );
    assert_eq!(with(&["  ? for shortcuts"]), Seen::Empty);
    assert_ne!(
        with(&["  Enter to confirm \u{00B7} Esc to cancel"]),
        Seen::Empty
    );
    let screenful: Vec<String> = (1..=9).map(|n| format!("  status line {n}")).collect();
    let screenful: Vec<&str> = screenful.iter().map(String::as_str).collect();
    assert_ne!(with(&screenful), Seen::Empty);
}

/// A turn that ran for 21 minutes: its spinner redrew one line for longer
/// than the ring's tail reaches back, so the tail alone shows no box (and
/// held everything for the worker); the kept screen still has it.
#[test]
fn a_long_turn_keeps_its_input_box_on_the_kept_screen() {
    let (name, bytes) = CLAUDE[0];
    let (cols, rows) = size(name);
    let tail = from_tail(bytes, cols, rows);
    assert_eq!(
        classify(&tail, AgentCli::Claude),
        Seen::NoBox(false),
        "{tail}"
    );
    assert_eq!(
        classify(&fed(bytes, cols, rows), AgentCli::Claude),
        Seen::Empty
    );
    // Every other capture draws the same from the tail.
    for (name, bytes) in &CLAUDE[1..] {
        let (cols, rows) = size(name);
        assert_eq!(
            from_tail(bytes, cols, rows),
            fed(bytes, cols, rows),
            "{name}"
        );
    }
}

/// The row (1-based) of a screen's last line starting with `prefix`.
fn row_of(shown: &str, prefix: &str) -> usize {
    shown
        .lines()
        .collect::<Vec<_>>()
        .iter()
        .rposition(|line| line.starts_with(prefix))
        .expect("the line")
        + 1
}

/// A real screen with more drawn over it as Claude Code draws it: cursor
/// to a row, erase, text.
fn drawn_over(name: &str, row: usize, lines: &[&str]) -> String {
    let (_, bytes) = CLAUDE.iter().find(|(n, _)| *n == name).unwrap();
    let (cols, rows) = size(name);
    let mut more = bytes.to_vec();
    more.extend(format!("\x1b[{row};1H\x1b[J").as_bytes());
    more.extend(lines.join("\r\n").as_bytes());
    fed(&more, cols, rows)
}

#[test]
fn text_in_a_real_box_holds() {
    for name in [
        "claude-80763-idle-auto-mode-111x32",
        "claude-80795-busy-worker-100x30",
    ] {
        let (shown, (cols, rows)) = claude(name);
        // The prompt marker alone on its line (trailing blanks dropped).
        let row = row_of(&shown, ">");
        let (_, bytes) = CLAUDE.iter().find(|(n, _)| *n == name).unwrap();
        let mut more = bytes.to_vec();
        // Typed after the prompt marker: the rest of the frame stays.
        more.extend(format!("\x1b[{row};3Hwhat about the tests?").as_bytes());
        let typed = fed(&more, cols, rows);
        assert_eq!(
            classify(&typed, AgentCli::Claude),
            Seen::Text("what about the tests?".into()),
            "{name}:\n{typed}"
        );
        // A long paste folded into its chip.
        let mut chip = bytes.to_vec();
        chip.extend(format!("\x1b[{row};3H[Pasted text #1 +12 lines]").as_bytes());
        assert_eq!(
            classify(&fed(&chip, cols, rows), AgentCli::Claude),
            Seen::Text("[Pasted text #1 +12 lines]".into())
        );
    }
}

/// Dialogs that open over the box, idle or mid-turn, always win.
#[test]
fn a_dialog_over_a_real_box_holds_also_mid_turn() {
    let rule = "\u{2500}".repeat(100);
    for name in [
        "claude-80795-busy-worker-100x30",
        "claude-80776-busy-session-162x27",
        "claude-80771-idle-bypass-111x32",
    ] {
        let (shown, _) = claude(name);
        let top = row_of(&shown, "\u{2500}\u{2500}\u{2500}") - 2;
        // A permission question in the box's place (Claude Code draws it
        // without a footer), under the spinner of the running turn.
        let permission = drawn_over(
            name,
            top,
            &[
                &rule,
                " Bash command",
                "",
                "   rm -rf build",
                "   Remove the build folder",
                "",
                " Do you want to proceed?",
                " \u{276F} 1. Yes",
                "   2. Yes, and don't ask again for rm commands in C:\\w",
                "   3. No, and tell Claude what to do differently (esc)",
            ],
        );
        assert_eq!(
            classify(&permission, AgentCli::Claude),
            Seen::NoBox(true),
            "{name}:\n{permission}"
        );
        // The auto-mode dialog, with its footer.
        let auto = drawn_over(
            name,
            top,
            &[
                &rule,
                " Teach auto mode about your environment?",
                "",
                " \u{276F} 1. Yes",
                "   2. Not now",
                "   3. Don't show again",
                "",
                " Enter to confirm \u{00B7} Esc to cancel",
            ],
        );
        assert_eq!(
            classify(&auto, AgentCli::Claude),
            Seen::Covered,
            "{name}:\n{auto}"
        );
        // The /model picker.
        let picker = drawn_over(
            name,
            top,
            &[
                &rule,
                " Select model",
                "",
                " \u{276F} 1. Default (recommended) \u{2714}  Opus 5.5",
                "   2. Fable 5.1",
                "",
                " Enter to set as default \u{00B7} s to use this session only \u{00B7} Esc to cancel",
            ],
        );
        assert_eq!(classify(&picker, AgentCli::Claude), Seen::Covered, "{name}");
    }
}

/// Sections of an omp fixture: name, and lines without their cell count
/// and bars ("[80] |line|").
fn sections(text: &str) -> Vec<(String, Vec<String>)> {
    let mut out: Vec<(String, Vec<String>)> = Vec::new();
    for line in text.lines() {
        if let Some(name) = line.strip_prefix("## ") {
            out.push((name.trim().to_string(), Vec::new()));
        } else if let Some((_, rest)) = line.split_once("] |") {
            let row = rest.strip_suffix('|').expect("a closing bar");
            out.last_mut().expect("a section").1.push(row.to_string());
        }
    }
    out
}

/// An omp screen at 80 x 24: conversation, then `bottom` drawn as omp
/// draws its last lines.
fn omp_screen(bottom: &[String]) -> String {
    let mut bytes = b"\x1b[2J\x1b[H".to_vec();
    for i in 0..30 {
        bytes.extend(format!("assistant line {i}\r\n").as_bytes());
    }
    bytes.extend(bottom.join("\r\n").as_bytes());
    fed(&bytes, 80, 24)
}

const OMP_COMPOSERS: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/screens/omp-18.2.11-composers.txt"
));
const OMP_BUSY: &str = include_str!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/tests/fixtures/screens/omp-18.2.11-busy-and-approval.txt"
));

/// Every composer omp 18.2.11 can draw (`composer.shape`): "band" (its
/// default), "box", "claude", "pi", "rule", "field" and "rail" are
/// recognised, empty or holding text, with the terminal's cursor or omp's
/// drawn one, with or without a session name or status; "borderless" (a
/// `❯` row right above the status bar) is not, so it is held and its
/// input-held item offers Type anyway.
#[test]
fn every_omp_composer_style() {
    let all = sections(OMP_COMPOSERS);
    assert_eq!(all.len(), 80, "8 styles x 10 variants");
    for (name, lines) in all {
        let mut parts = name.split('|');
        let style = parts.next().unwrap();
        let hello = parts.next() == Some("hello");
        // The blank line omp keeps above every composer but the band.
        let mut bottom = vec![String::new()];
        bottom.extend(lines);
        let shown = omp_screen(&bottom);
        let expected = match (style, hello) {
            ("borderless", _) => Seen::NoBox(false),
            (_, true) => Seen::Text("hello world".into()),
            (_, false) => Seen::Empty,
        };
        assert_eq!(
            classify(&shown, AgentCli::Omp),
            expected,
            "{name}:\n{shown}"
        );
    }
}

/// Mid-turn, omp keeps its composer under the working line and queues
/// what is typed as steering: typed into, like a busy Claude Code box. Its
/// tool approval takes the composer's place: held, never typed anyway.
#[test]
fn omp_mid_turn_and_its_tool_approval() {
    let all = sections(OMP_BUSY);
    assert_eq!(all.len(), 10);
    for (name, lines) in all {
        let shown = omp_screen(&lines);
        let expected = match name.as_str() {
            "borderless" => Seen::NoBox(false),
            "approval" => Seen::NoBox(true),
            _ => Seen::Empty,
        };
        assert_eq!(
            classify(&shown, AgentCli::Omp),
            expected,
            "{name}:\n{shown}"
        );
        assert!(name == "approval" || shown.contains("\u{238B} Working\u{2026}"));
    }
}
