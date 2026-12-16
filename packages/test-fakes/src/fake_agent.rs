//! Stand-in for an agent CLI (`omp`, `claude`, `codex`) in tests. Built by
//! this crate's build script, never linked into anything.
//!
//! It prints one line naming itself and its arguments, then echoes stdin
//! lines until stdin closes, like an idle agent waiting for input. It exits
//! on its own after `SAMBL_FAKE_AGENT_SECS` (default 600) in case nothing
//! reaps it. `--version` prints a version and exits. `--alloc-mb <n>`
//! commits and touches n MiB, prints whether it fit, and exits 0, or 3 when
//! an allocation was refused (memory-limit tests); `--after-ms <ms>` after
//! it waits that long first (for the watch to move a heavy process).
//! `--spawn-grandchild <file>` first starts a copy of itself with
//! `--hold <file>`, which writes its process id to the file and idles
//! until it is killed (or `SAMBL_FAKE_AGENT_SECS` passes), and waits for
//! the file. With `--then-exit` after the file it then exits 0 at once,
//! leaving the grandchild running, else it goes on as usual (kill-tree
//! tests).
//!
//! When its working folder holds `sambl-fake-trust.txt`, it first shows
//! Claude Code's folder trust prompt, drawn like Claude Code 2.1.283 draws
//! it (docs/verification/sessions/fixes-trust-prompt.txt), and reads keys
//! raw. The file names the preselected answer (`yes` or `no`) and, with
//! `split`, prints the prompt in pieces that cut through its phrases. Up
//! and Down move the selection and redraw it, Enter on "Yes, I trust this
//! folder" erases the prompt and goes on as usual, Enter on "No, exit"
//! exits 1 and Esc exits 2. Every key is appended to
//! `sambl-fake-trust-keys.txt` (`up`, `down`, `enter`, `esc`, `other:<hex>`).
//!
//! Named `claude` or `omp`, it then reads keys raw like the agent's TUI and
//! keeps an input box at the bottom of its screen, drawn like Claude Code
//! 2.1.283's (rules around the `❯` prompt) or omp's "box" composer, with
//! what is typed so far in it (the daemon types only into an idle, empty
//! box). CR submits the typed line (Claude: LF joins lines; omp drops the
//! LF of CRLF; bracketed-paste marks are dropped) and it prints `fake
//! <name> got: <line>`. Other names echo stdin lines in cooked mode.
//!
//! When its working folder holds `sambl-fake-dialog.txt`, it opens a
//! selection dialog in the box's place like the "Teach auto mode about
//! your environment?" one Claude Code 2.1.283 opened after an answer
//! (docs/verification/final-run-29635): at once, and again whenever the
//! line `dialog` is submitted. In the dialog, Esc closes it (`fake claude:
//! dialog cancelled`) and Enter picks the focused option (`fake claude:
//! dialog chose 1. Yes`); every key there is appended to
//! `sambl-fake-dialog-keys.txt` as for the trust prompt.
//!
//! When its working folder holds `sambl-fake-slow-submit.txt`, the first
//! CR after typed text only adds a newline in the box, as Claude Code
//! under load reads the submit key that follows a paste; the next CR
//! submits.
//!
//! When its working folder holds `sambl-fake-turn-end.txt` (a number of
//! milliseconds, optionally followed by `quiet`), the submitted line `end
//! turn` starts the end of a turn as Claude Code runs its Stop hook: for
//! that long it reads no keys, and every key typed meanwhile is dropped
//! (the console input is flushed after), while the status line under the
//! box says `esc to interrupt` (not with `quiet`), then it is idle again.
//! The answered-in-chat notice typed at the Stop hook was lost this way
//! (stage "Daemon messages marked delivered but lost").
//!
//! When its working folder holds `sambl-fake-late-show.txt` (a number of
//! milliseconds), a submitted line leaves the box at once but shows as
//! taken (`got: ...`) only that long after, keys typed meanwhile waiting:
//! Claude Code takes text typed while it ends a turn and writes the prompt
//! once the turn has ended, seconds later.
//!
//! When its working folder holds `sambl-fake-suggestion.txt`, it prints
//! `prompt suggestions on` (or `off`, when CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION
//! is `false`) and, named `claude` with suggestions on, shows the file's text
//! in its empty, idle box as Claude Code 2.1.283 draws a prompt suggestion:
//! a reverse-video cursor on the first letter, the rest dim. Nothing was
//! typed; the first key replaces it.
//!
//! When its working folder holds `sambl-fake-lost-start.txt`, the fake
//! named `claude` loses the start of text typed as keys, as a busy Claude
//! Code 2.1.283 on Windows did (stage "repeated reply-hint fragments"):
//! each LF typed outside a bracketed paste drops what the box held, so a
//! multi-line message typed as keys arrives as its last line. A bracketed
//! paste arrives whole. Every submitted prompt is appended to
//! `sambl-fake-prompts.txt`, one line each (LF written as `\n`). A number
//! in the file (milliseconds) keeps it busy that long after each prompt:
//! its status line says `esc to interrupt` while keys still go into the box.
//!
//! When its working folder holds `sambl-fake-keys.txt`, keys its box takes
//! no text from are named on screen (`fake <name> key: up`, `down`, `left`,
//! `right`, `esc`, `ctrl-c`, `tab`), and the submitted line `burst <n>`
//! prints n numbered, coloured lines as fast as it can, then `fake <name>:
//! burst done <n>` (the phone terminal's e2e: typed keys and fast output).
//! Its first line then gives only the number of arguments, so screenshots
//! show no local paths.
//!
//! When its working folder holds `sambl-fake-odd-box.txt`, the fake named
//! `claude` draws its input box in a layout the daemon's detection does not
//! know (`▌` before each row, no rules), as a future Claude Code might:
//! nothing is typed into it until the user says to type anyway.
//!
//! When its working folder holds `sambl-fake-args.txt`, each launch
//! appends its arguments to `sambl-fake-args-seen.txt`: one line,
//! tab-separated, LF written as `\n`.
//!
//! Named `claude` with `--cloud`, it plays Claude Code's cloud start and
//! follow-ups instead (`fake_cloud.rs`), never touching the network.

#[path = "fake_cloud.rs"]
mod cloud;

use std::io::{BufRead, Read, Write};

/// Raw keyboard input, as Claude Code (Node) sets it up.
#[cfg(windows)]
mod console {
    type Handle = *mut core::ffi::c_void;
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    const ENABLE_PROCESSED_INPUT: u32 = 0x1;
    const ENABLE_LINE_INPUT: u32 = 0x2;
    const ENABLE_ECHO_INPUT: u32 = 0x4;
    const ENABLE_VIRTUAL_TERMINAL_INPUT: u32 = 0x200;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetStdHandle(which: u32) -> Handle;
        fn GetConsoleMode(handle: Handle, mode: *mut u32) -> i32;
        fn SetConsoleMode(handle: Handle, mode: u32) -> i32;
        fn FlushConsoleInputBuffer(handle: Handle) -> i32;
    }

    /// Keys arrive as VT sequences, unechoed; returns the mode to restore.
    pub fn raw() -> Option<u32> {
        unsafe {
            let handle = GetStdHandle(STD_INPUT_HANDLE);
            let mut mode = 0;
            if GetConsoleMode(handle, &mut mode) == 0 {
                return None;
            }
            let raw = (mode & !(ENABLE_PROCESSED_INPUT | ENABLE_LINE_INPUT | ENABLE_ECHO_INPUT))
                | ENABLE_VIRTUAL_TERMINAL_INPUT;
            (SetConsoleMode(handle, raw) != 0).then_some(mode)
        }
    }

    /// Drop every key typed but not read yet.
    pub fn flush_input() {
        unsafe {
            FlushConsoleInputBuffer(GetStdHandle(STD_INPUT_HANDLE));
        }
    }

    pub fn restore(mode: u32) {
        unsafe {
            SetConsoleMode(GetStdHandle(STD_INPUT_HANDLE), mode);
        }
    }
}

#[cfg(not(windows))]
mod console {
    use std::process::{Command, Stdio};

    pub fn raw() -> Option<u32> {
        let status = Command::new("stty")
            .args(["raw", "-echo"])
            .stdin(Stdio::inherit())
            .status()
            .ok()?;
        status.success().then_some(0)
    }

    /// Keys typed meanwhile are not dropped here (the daemon's tests that
    /// need it run on Windows).
    pub fn flush_input() {}

    pub fn restore(_: u32) {
        let _ = Command::new("stty")
            .arg("sane")
            .stdin(Stdio::inherit())
            .status();
    }
}

/// Lines of the trust prompt from "Accessing workspace:" to the footer.
fn trust_lines(folder: &str, yes: bool) -> Vec<String> {
    let mut lines: Vec<String> = [
        "Accessing workspace:".to_string(),
        String::new(),
        format!(" {folder}"),
        String::new(),
        " Quick safety check: Is this a project you created or one you trust? (Like your".into(),
        " own code, a well-known open source project, or work from your team). If not,".into(),
        " take a moment to review what's in this folder first.".into(),
        String::new(),
        " Claude Code'll be able to read, edit, and execute files here.".into(),
        String::new(),
        " Security guide".into(),
        String::new(),
    ]
    .into();
    lines.extend(trust_options(yes));
    lines
}

/// The options and footer: the part a selection change redraws.
fn trust_options(yes: bool) -> Vec<String> {
    let (no_mark, yes_mark) = if yes { (" ", "\u{276F}") } else { ("\u{276F}", " ") };
    vec![
        format!(" {no_mark} No, exit"),
        format!(" {yes_mark} Yes, I trust this folder"),
        String::new(),
        " Enter to confirm \u{00B7} Esc to cancel".into(),
    ]
}

fn print_lines(lines: &[String]) {
    let mut out = std::io::stdout().lock();
    for line in lines {
        let _ = write!(out, "{line}\r\n");
    }
    let _ = out.flush();
}

/// Show the trust prompt and answer keys until Enter on Yes (returns) or
/// No (exits 1), or Esc (exits 2).
fn trust_prompt(mode: &str, cwd: &std::path::Path, log: &std::path::Path) {
    let mut yes = mode.split_whitespace().any(|word| word == "yes");
    let record = |key: &str| {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(log)
            .expect("open the trust key log");
        let _ = writeln!(file, "{key}");
    };
    let saved = console::raw();
    let lines = trust_lines(&cwd.to_string_lossy(), yes);
    if mode.split_whitespace().any(|word| word == "split") {
        // Cut inside the question and inside the Yes option, so no single
        // read holds a whole phrase.
        let text: String = lines.iter().map(|line| format!("{line}\r\n")).collect();
        let cuts = [
            text.find("created or").expect("question") + 3,
            text.find("I trust this").expect("yes option") + 4,
            text.find("to confirm").expect("footer"),
        ];
        let mut from = 0;
        for cut in cuts.into_iter().chain([text.len()]) {
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(text[from..cut].as_bytes());
            let _ = out.flush();
            drop(out);
            from = cut;
            std::thread::sleep(std::time::Duration::from_millis(300));
        }
    } else {
        print_lines(&lines);
    }
    let options = trust_options(yes).len();
    let mut stdin = std::io::stdin().lock();
    let mut buf = [0u8; 64];
    loop {
        let n = match stdin.read(&mut buf) {
            Ok(0) | Err(_) => std::process::exit(0),
            Ok(n) => n,
        };
        let mut at = 0;
        while at < n {
            let rest = &buf[at..n];
            let (key, used) = match rest {
                [0x1b, b'[' | b'O', b'A', ..] => ("up".to_string(), 3),
                [0x1b, b'[' | b'O', b'B', ..] => ("down".to_string(), 3),
                [0x1b] => ("esc".to_string(), 1),
                [b'\r' | b'\n', ..] => ("enter".to_string(), 1),
                [byte, ..] => (format!("other:{byte:02x}"), 1),
                [] => unreachable!(),
            };
            at += used;
            record(&key);
            match key.as_str() {
                "up" | "down" => {
                    yes = key == "down";
                    // Up to the options, erase them and draw them again.
                    print!("\x1b[{options}A\r\x1b[J");
                    print_lines(&trust_options(yes));
                }
                "enter" if yes => {
                    print!("\x1b[{}A\r\x1b[J", lines.len());
                    print_lines(&["fake claude: folder trusted".into()]);
                    if let Some(mode) = saved {
                        console::restore(mode);
                    }
                    return;
                }
                "enter" => {
                    print_lines(&["fake claude: No, exit".into()]);
                    std::process::exit(1);
                }
                "esc" => {
                    print_lines(&["fake claude: cancelled".into()]);
                    std::process::exit(2);
                }
                _ => {}
            }
        }
    }
}

/// The dialog, from the rule above it to its footer.
fn dialog_lines() -> Vec<String> {
    vec![
        "\u{2500}".repeat(40),
        " Teach auto mode about your environment?".into(),
        String::new(),
        " \u{276F} 1. Yes".into(),
        "   2. Not now".into(),
        "   3. Don't show again".into(),
        String::new(),
        " Enter to confirm \u{00B7} Esc to cancel".into(),
    ]
}

/// Which agent's input box the fake draws.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Style {
    /// Claude Code 2.1.283: rules around the prompt marker, a status line
    /// under them (docs/verification/sessions).
    Claude,
    /// omp's "box" composer: a top edge and the last row drawn into the
    /// bottom edge.
    Omp,
    /// An input box the daemon does not recognise.
    Odd,
}

/// Most characters of typed text the box shows: it shows the end of
/// longer text, as a box scrolled to its cursor does (a piece of what
/// was typed, so the daemon can tell its own text from the user's).
const BOX_TEXT: usize = 34;

/// The prompt suggestion the fake `claude` shows in its empty, idle box
/// (`sambl-fake-suggestion.txt`), unless suggestions are turned off.
static SUGGESTION: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// The input box holding `line`; `busy`: a turn runs (Claude Code's
/// status line says so).
fn input_lines(style: Style, line: &str, busy: bool) -> Vec<String> {
    let count = line.chars().count();
    let tail: String = line.chars().skip(count.saturating_sub(BOX_TEXT)).collect();
    let rows: Vec<&str> = tail.split('\n').collect();
    match style {
        Style::Claude => {
            let rule = "\u{2500}".repeat(40);
            let mut lines = vec![rule.clone()];
            for (index, row) in rows.iter().enumerate() {
                let lead = if index == 0 { "\u{276F} " } else { "  " };
                match SUGGESTION.get() {
                    // Drawn as Claude Code 2.1.283 draws a placeholder: the
                    // cursor (reverse video) on its first letter, the rest dim.
                    Some(text) if line.is_empty() && !busy => {
                        let mut chars = text.chars();
                        let first = chars.next().unwrap_or(' ');
                        let rest: String = chars.collect();
                        lines.push(format!(
                            "{lead}\x1b[7m{first}\x1b[27m\x1b[2m{rest}\x1b[22m"
                        ));
                    }
                    _ => lines.push(format!("{lead}{row}")),
                }
            }
            lines.push(rule);
            lines.push(if busy {
                "  esc to interrupt".into()
            } else {
                "  ? for shortcuts".into()
            });
            lines
        }
        Style::Omp => {
            let mut lines = vec![format!("\u{256D}{}\u{256E}", "\u{2500}".repeat(40))];
            for (index, row) in rows.iter().enumerate() {
                if index + 1 == rows.len() {
                    lines.push(format!("\u{2570}\u{2500} {row:<36} \u{2500}\u{256F}"));
                } else {
                    lines.push(format!("\u{2502}  {row:<36}  \u{2502}"));
                }
            }
            lines
        }
        Style::Odd => {
            let mut lines: Vec<String> = rows
                .iter()
                .map(|row| format!("\u{258C} {row}"))
                .collect();
            lines.push("   (an input box Sambl does not know)".into());
            lines
        }
    }
}

/// The bottom of the screen: the box, or the dialog in its place.
struct Bottom {
    /// Lines drawn last; the cursor waits at the end of the last one.
    drawn: usize,
}

impl Bottom {
    /// Erase what was drawn, print `output` above it, and draw `lines`.
    fn show(&mut self, output: &[String], lines: &[String]) {
        let mut text = String::from("\r");
        if self.drawn > 1 {
            text.push_str(&format!("\x1b[{}A", self.drawn - 1));
        }
        text.push_str("\x1b[J");
        for line in output {
            text.push_str(line);
            text.push_str("\r\n");
        }
        text.push_str(&lines.join("\r\n"));
        let mut out = std::io::stdout().lock();
        let _ = out.write_all(text.as_bytes());
        let _ = out.flush();
        self.drawn = lines.len();
    }
}

/// A key the box takes no text from, by name, and the bytes it used: the
/// arrows, a lone Esc, Ctrl+C and Tab (the phone's key row).
fn named_key(rest: &[u8]) -> Option<(&'static str, usize)> {
    match rest {
        [0x1b, b'[' | b'O', b'A', ..] => Some(("up", 3)),
        [0x1b, b'[' | b'O', b'B', ..] => Some(("down", 3)),
        [0x1b, b'[' | b'O', b'C', ..] => Some(("right", 3)),
        [0x1b, b'[' | b'O', b'D', ..] => Some(("left", 3)),
        [0x1b] => Some(("esc", 1)),
        [0x1b, next, ..] if *next != b'[' && *next != b'O' => Some(("esc", 1)),
        [0x03, ..] => Some(("ctrl-c", 1)),
        [b'\t', ..] => Some(("tab", 1)),
        _ => None,
    }
}

/// `n` numbered, coloured lines as fast as stdout takes them, in writes of
/// 200 lines: a fast agent's output (the phone terminal's frame-time check).
fn burst(n: usize) {
    let mut out = std::io::stdout().lock();
    let mut chunk = String::new();
    for i in 1..=n {
        chunk.push_str(&format!(
            "\x1b[2m{i:05}\x1b[0m \x1b[32mok\x1b[0m test retry::backoff_{} ... \x1b[36m{} ms\x1b[0m lorem ipsum dolor sit amet\r\n",
            i % 97,
            i % 13
        ));
        if i % 200 == 0 || i == n {
            let _ = out.write_all(chunk.as_bytes());
            let _ = out.flush();
            chunk.clear();
        }
    }
}

/// Read keys raw like the agent's TUI, with its input box at the bottom:
/// CR submits the typed line (LF joins lines for Claude Code; omp submits
/// on CR and drops the LF of CRLF), bracketed-paste marks are dropped, and
/// a submitted line is answered `fake <name> got: <line>`. With `dialog`,
/// the dialog is opened at once and on the line `dialog`. With `slow`,
/// the first CR after typed text becomes a newline in the box, as Claude
/// Code under load reads it; the next one submits.
/// Returns `false` at once when stdin is no terminal (a pipe): the caller
/// echoes lines instead.
/// With `turn_end` (milliseconds, quiet), the line `end turn` starts the
/// end of a turn that drops the keys typed during it. With `late`
/// (milliseconds), a submitted line shows as taken only that long after.
/// With `lost_start` (busy milliseconds), an LF typed outside a paste drops
/// the box's text and every prompt is logged (`sambl-fake-prompts.txt`).
/// With `keys`, keys the box takes no text from are named on screen and
/// `burst <n>` prints n lines as fast as it can (see `burst`).
#[allow(clippy::too_many_arguments)]
fn tui_session(
    name: &str,
    cwd: &std::path::Path,
    style: Style,
    dialog: bool,
    slow: bool,
    turn_end: Option<(u64, bool)>,
    late: Option<u64>,
    lost_start: Option<u64>,
    keys: bool,
) -> bool {
    let log = cwd.join("sambl-fake-dialog-keys.txt");
    let record = |key: &str| {
        let mut file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log)
            .expect("open the dialog key log");
        let _ = writeln!(file, "{key}");
    };
    if console::raw().is_none() {
        return false;
    }
    let mut bottom = Bottom { drawn: 0 };
    let mut open = dialog;
    let mut line = String::new();
    let mut swallowed = false;
    let mut after_cr = false;
    let mut pasting = false;
    let mut busy_until: Option<std::time::Instant> = None;
    let prompts = cwd.join("sambl-fake-prompts.txt");
    if open {
        bottom.show(&[], &dialog_lines());
    } else {
        bottom.show(&[], &input_lines(style, "", false));
    }
    let mut stdin = std::io::stdin().lock();
    let mut buf = [0u8; 4096];
    loop {
        let n = match stdin.read(&mut buf) {
            Ok(0) | Err(_) => return true,
            Ok(n) => n,
        };
        let mut at = 0;
        let mut dirty = false;
        while at < n {
            let rest = &buf[at..n];
            if open {
                let (key, used) = match rest {
                    [0x1b, b'[' | b'O', b'A', ..] => ("up".to_string(), 3),
                    [0x1b, b'[' | b'O', b'B', ..] => ("down".to_string(), 3),
                    [0x1b, ..] => ("esc".to_string(), 1),
                    [b'\r' | b'\n', ..] => ("enter".to_string(), 1),
                    [byte, ..] => (format!("other:{byte:02x}"), 1),
                    [] => unreachable!(),
                };
                at += used;
                record(&key);
                let said = match key.as_str() {
                    "esc" => "fake claude: dialog cancelled",
                    "enter" => "fake claude: dialog chose 1. Yes",
                    _ => continue,
                };
                open = false;
                bottom.show(&[said.into()], &input_lines(style, &line, false));
                continue;
            }
            let cr = after_cr;
            after_cr = false;
            if keys {
                if let Some((key, used)) = named_key(rest) {
                    at += used;
                    bottom.show(&[format!("fake {name} key: {key}")], &input_lines(style, &line, false));
                    continue;
                }
            }
            match rest {
                // A CSI sequence (bracketed-paste marks, keys): dropped.
                [0x1b, b'[', tail @ ..] => {
                    let len = tail
                        .iter()
                        .position(|byte| (0x40..=0x7e).contains(byte))
                        .map_or(tail.len(), |end| end + 1);
                    match &tail[..len] {
                        b"200~" => pasting = true,
                        b"201~" => pasting = false,
                        _ => {}
                    }
                    at += 2 + len;
                }
                [b'\r', ..] => {
                    at += 1;
                    after_cr = true;
                    if slow && !swallowed && !line.trim().is_empty() {
                        swallowed = true;
                        line.push('\n');
                        dirty = true;
                        continue;
                    }
                    swallowed = false;
                    dirty = false;
                    let submitted = std::mem::take(&mut line);
                    if let Some(busy) = lost_start.filter(|_| !submitted.trim().is_empty()) {
                        let mut file = std::fs::OpenOptions::new()
                            .create(true)
                            .append(true)
                            .open(&prompts)
                            .expect("open the prompt log");
                        let _ = writeln!(file, "{}", submitted.replace('\n', "\\n"));
                        busy_until = Some(
                            std::time::Instant::now() + std::time::Duration::from_millis(busy),
                        );
                    }
                    let submitted = submitted.split_whitespace().collect::<Vec<_>>().join(" ");
                    if submitted == "dialog" {
                        open = true;
                        bottom.show(&[], &dialog_lines());
                    } else if let (Some((ms, quiet)), "end turn") = (turn_end, submitted.as_str()) {
                        bottom.show(
                            &[format!("fake {name} got: {submitted}")],
                            &input_lines(style, "", !quiet),
                        );
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                        console::flush_input();
                        // Nor what came with the line.
                        at = n;
                        bottom.show(&[format!("fake {name}: turn ended")], &input_lines(style, "", false));
                    } else if let Some(n) = submitted
                        .strip_prefix("burst ")
                        .and_then(|n| n.parse::<usize>().ok())
                        .filter(|_| keys)
                    {
                        bottom.show(&[format!("fake {name} got: {submitted}")], &[]);
                        burst(n);
                        bottom.drawn = 0;
                        bottom.show(&[format!("fake {name}: burst done {n}")], &input_lines(style, "", false));
                    } else if submitted.is_empty() {
                        bottom.show(&[], &input_lines(style, "", false));
                    } else {
                        if let Some(ms) = late {
                            bottom.show(&[], &input_lines(style, "", false));
                            std::thread::sleep(std::time::Duration::from_millis(ms));
                        }
                        bottom.show(
                            &[format!("fake {name} got: {submitted}")],
                            &input_lines(style, "", false),
                        );
                    }
                }
                [b'\n', ..] => {
                    at += 1;
                    if lost_start.is_some() && !pasting {
                        line.clear();
                        dirty = true;
                    } else if !(style == Style::Omp && cr) {
                        line.push('\n');
                        dirty = true;
                    }
                }
                _ => {
                    let len = rest
                        .iter()
                        .position(|byte| matches!(byte, 0x1b | b'\r' | b'\n'))
                        .unwrap_or(rest.len())
                        .max(1);
                    line.push_str(&String::from_utf8_lossy(&rest[..len]));
                    at += len;
                    dirty = true;
                }
            }
        }
        if dirty && !open {
            let busy = busy_until.is_some_and(|until| std::time::Instant::now() < until);
            bottom.show(&[], &input_lines(style, &line, busy));
        }
    }
}

/// Commit and touch `mb` MiB in 16 MiB blocks, like a runaway test run.
/// Exits 0 when all of it fit, 3 when an allocation was refused.
fn allocate(mb: usize) -> i32 {
    const BLOCK: usize = 16 << 20;
    let mut held: Vec<Vec<u8>> = Vec::new();
    while held.len() * 16 < mb {
        let mut block = Vec::new();
        if block.try_reserve_exact(BLOCK).is_err() {
            println!("sambl fake alloc: refused after {} MB", held.len() * 16);
            return 3;
        }
        block.resize(BLOCK, 1);
        held.push(block);
    }
    println!("sambl fake alloc: {} MB ok", held.len() * 16);
    0
}

/// Marks this program as the test fake: the daemon's real-agent guard
/// (`packages/daemon/src/test_mode.rs`) launches an `omp`, `claude` or
/// `codex` only when its file holds these bytes. Same value as
/// `sambl_test_fakes::FAKE_AGENT_MARKER`.
static FAKE_AGENT_MARKER: [u8; 30] = *b"sambl-test-fake-agent-marker:1";

fn main() {
    // Read once so the marker stays in the executable.
    std::hint::black_box(&FAKE_AGENT_MARKER);
    let args: Vec<String> = std::env::args().skip(1).collect();
    let name = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.file_stem()?.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "agent".into());
    if args.first().map(String::as_str) == Some("--version") {
        println!("sambl-fake-{name} 0.0.0");
        return;
    }
    if name == "claude" && args.iter().any(|arg| arg == "--cloud") {
        std::process::exit(cloud::run(&args));
    }
    if args.first().map(String::as_str) == Some("--alloc-mb") {
        let mb = args.get(1).and_then(|mb| mb.parse().ok()).unwrap_or(0);
        if args.get(2).map(String::as_str) == Some("--after-ms") {
            let ms = args.get(3).and_then(|ms| ms.parse().ok()).unwrap_or(0);
            std::thread::sleep(std::time::Duration::from_millis(ms));
        }
        std::process::exit(allocate(mb));
    }
    let hold = args.first().map(String::as_str) == Some("--hold");
    if hold {
        if let Some(file) = args.get(1) {
            std::fs::write(file, std::process::id().to_string()).expect("write the pid file");
        }
    }
    if args.first().map(String::as_str) == Some("--spawn-grandchild") {
        let file = args.get(1).expect("--spawn-grandchild <file>");
        let exe = std::env::current_exe().expect("the fake's own path");
        std::process::Command::new(exe)
            .args(["--hold", file])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("start the grandchild");
        // Its id is in the file before this goes on.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while std::fs::read_to_string(file).map_or(true, |pid| pid.is_empty())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        if args.get(2).map(String::as_str) == Some("--then-exit") {
            println!("sambl fake {name}: started a grandchild and exits");
            return;
        }
    }
    let secs = std::env::var("SAMBL_FAKE_AGENT_SECS")
        .ok()
        .and_then(|secs| secs.parse().ok())
        .unwrap_or(600u64);
    std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(secs));
        std::process::exit(0);
    });
    let shown: Vec<String> = args
        .iter()
        .map(|arg| {
            let line = arg.lines().next().unwrap_or_default();
            line.chars().take(60).collect()
        })
        .collect();
    // Screenshots of the key-naming fake (sambl-fake-keys.txt) must not show local paths.
    let quiet_args = std::env::current_dir().is_ok_and(|cwd| cwd.join("sambl-fake-keys.txt").is_file());
    if quiet_args {
        println!("sambl fake {name}: {} args", args.len());
    } else {
        println!("sambl fake {name}: {} args {:?}", args.len(), shown);
    }
    if hold {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        // Which Claude config folder it was given: one line per launch, for
        // tests of the pane's Claude account.
        if cwd.join("sambl-fake-config-dir.txt").is_file() {
            let dir = std::env::var("CLAUDE_CONFIG_DIR").unwrap_or_else(|_| "<unset>".into());
            if let Ok(mut out) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(cwd.join("sambl-fake-config-dir-seen.txt"))
            {
                let _ = writeln!(out, "{dir}");
            }
        }
        // Its arguments: one line per launch, tab-separated (LF as `\n`),
        // for tests of the argv a pane is relaunched with.
        if cwd.join("sambl-fake-args.txt").is_file() {
            if let Ok(mut out) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(cwd.join("sambl-fake-args-seen.txt"))
            {
                let line: Vec<String> = args.iter().map(|arg| arg.replace('\n', "\\n")).collect();
                let _ = writeln!(out, "{}", line.join("\t"));
            }
        }
        if let Ok(mode) = std::fs::read_to_string(cwd.join("sambl-fake-trust.txt")) {
            trust_prompt(&mode, &cwd, &cwd.join("sambl-fake-trust-keys.txt"));
        }
        let odd = cwd.join("sambl-fake-odd-box.txt").is_file();
        let style = match name.as_str() {
            "claude" if odd => Some(Style::Odd),
            "claude" => Some(Style::Claude),
            "omp" => Some(Style::Omp),
            _ => None,
        };
        if let Some(style) = style {
            let suggestions =
                std::env::var("CLAUDE_CODE_ENABLE_PROMPT_SUGGESTION").as_deref() != Ok("false");
            if let Ok(text) = std::fs::read_to_string(cwd.join("sambl-fake-suggestion.txt")) {
                println!("sambl fake {name}: prompt suggestions {}", if suggestions { "on" } else { "off" });
                if suggestions && style == Style::Claude && !text.trim().is_empty() {
                    let _ = SUGGESTION.set(text.trim().to_string());
                }
            }
            let dialog = cwd.join("sambl-fake-dialog.txt").is_file();
            let slow = cwd.join("sambl-fake-slow-submit.txt").is_file();
            let turn_end = std::fs::read_to_string(cwd.join("sambl-fake-turn-end.txt"))
                .ok()
                .map(|mode| {
                    let ms = mode
                        .split_whitespace()
                        .next()
                        .and_then(|ms| ms.parse().ok())
                        .unwrap_or(1_500);
                    (ms, mode.split_whitespace().any(|word| word == "quiet"))
                });
            let late = std::fs::read_to_string(cwd.join("sambl-fake-late-show.txt"))
                .ok()
                .and_then(|ms| ms.trim().parse().ok());
            let lost_start = std::fs::read_to_string(cwd.join("sambl-fake-lost-start.txt"))
                .ok()
                .map(|ms| ms.trim().parse().unwrap_or(0));
            let keys = cwd.join("sambl-fake-keys.txt").is_file();
            if tui_session(&name, &cwd, style, dialog, slow, turn_end, late, lost_start, keys) {
                return;
            }
        }
    }
    for line in std::io::stdin().lock().lines() {
        match line {
            Ok(line) => println!("fake {name} got: {line}"),
            Err(_) => break,
        }
    }
}
