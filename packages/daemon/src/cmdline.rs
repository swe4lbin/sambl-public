//! The Windows command-line limit of an agent spawn
//! (docs/subplans-and-workspace-knowledge.md, Size cap). `CreateProcessW`
//! takes at most 32,767 UTF-16 units, and the orchestrator context, an
//! ad-hoc agent's context (`--append-system-prompt`/`--system-prompt`) and
//! a worker's brief (its first prompt) all go on the command line, with the
//! workspace knowledge in them. A launch whose command line would pass
//! [`COMMAND_LINE_SAFE_MAX`] is fitted, in this order, and logged:
//!
//! 1. The long text goes to a file the CLI reads itself: Claude Code's
//!    `--append-system-prompt-file <file>`, omp's `--append-system-prompt
//!    <file>` (omp takes text or a file there) and omp's `@<file>` first
//!    message.
//! 2. Otherwise (a Claude Code worker brief, omp's `--system-prompt`) the
//!    knowledge bodies of that text are shortened, as few as needed: the
//!    block is rendered again with a smaller bodies cap, so the entries
//!    dropped move to its index (an orchestrator's, which stays complete)
//!    or its count of entries to search (a worker's).
//! 3. Then optional sections are swapped for a short line each, in the
//!    order given (a fresh worker's earlier-work sections, `earlier_work`).
//! 4. Should even that not be enough (long plan notes), the whole text goes
//!    to a file and the argument becomes a short prompt to read it.
//!
//! Never silent: each step is logged with what moved, and a launch that
//! still does not fit fails with the numbers.

use crate::knowledge::Rendered;
use sambl_wire::{AgentCli, KnowledgeId};
use std::path::{Path, PathBuf};

/// `CreateProcessW`'s limit on a command line, in UTF-16 units with the
/// terminating zero.
pub(crate) const COMMAND_LINE_MAX: usize = 32_767;

/// The longest command line Sambl builds for an agent: the limit less a
/// margin for what this count cannot see (the executable's resolved path
/// may differ from the name the profile gives).
pub(crate) const COMMAND_LINE_SAFE_MAX: usize = 30_000;

/// Arguments shorter than this are never relocated.
const RELOCATE_MIN: usize = 1_000;

/// UTF-16 units `arg` takes on a command line, quoted the way
/// `sambl_natives` quotes it for `CreateProcessW`.
fn quoted_len(arg: &str) -> usize {
    let units: Vec<u16> = arg.encode_utf16().collect();
    let plain = !units.is_empty()
        && !units.iter().any(|&c| {
            [' ', '\t', '\n', '\x0b', '"']
                .iter()
                .any(|&q| c == q as u16)
        });
    if plain {
        return units.len();
    }
    let mut len = 2;
    let mut backslashes = 0;
    for &c in &units {
        if c == '\\' as u16 {
            backslashes += 1;
            continue;
        }
        len += if c == '"' as u16 {
            backslashes * 2 + 2
        } else {
            backslashes + 1
        };
        backslashes = 0;
    }
    len + backslashes * 2
}

/// UTF-16 units of the command line `program` and `args` make, without
/// the terminating zero.
pub(crate) fn command_line_chars(program: &str, args: &[String]) -> usize {
    quoted_len(program) + args.iter().map(|arg| 1 + quoted_len(arg)).sum::<usize>()
}

/// Text moved out of the command line into a file.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Relocated {
    /// What it was: `--append-system-prompt`, `first prompt`, ...
    pub what: String,
    pub file: PathBuf,
    /// Its characters.
    pub chars: usize,
}

/// Knowledge bodies dropped from the command line (now index lines, or
/// counted by a worker block's search line).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct KnowledgeCut {
    /// The bodies cap the block was rendered with in the end.
    pub cap: usize,
    /// The entries no longer in full, in fill order.
    pub entries: Vec<KnowledgeId>,
    /// Characters of bodies dropped (header and headings included).
    pub chars: usize,
}

/// A section of a prompt that may go before the prompt is relocated to a
/// file: `text`, verbatim in the prompt, becomes `replacement`.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Optional {
    /// What it is, for the log.
    pub what: &'static str,
    pub text: String,
    pub replacement: String,
}

/// What [`fit_command_line`] did.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Fit {
    /// Command line characters before and after.
    pub before: usize,
    pub after: usize,
    pub relocated: Vec<Relocated>,
    pub knowledge: Option<KnowledgeCut>,
    /// Optional sections left out (their `what`).
    pub dropped: Vec<&'static str>,
}

impl Fit {
    pub(crate) fn changed(&self) -> bool {
        !self.relocated.is_empty() || self.knowledge.is_some() || !self.dropped.is_empty()
    }

    /// One line for the log.
    pub(crate) fn summary(&self) -> String {
        let mut parts = Vec::new();
        for moved in &self.relocated {
            parts.push(format!(
                "{} ({} chars) read from {}",
                moved.what,
                moved.chars,
                moved.file.display()
            ));
        }
        if let Some(cut) = &self.knowledge {
            let ids: Vec<&str> = cut.entries.iter().map(|id| id.0.as_str()).collect();
            parts.push(format!(
                "knowledge bodies cut to {} chars: {} entries ({} chars) no longer in full: {}",
                cut.cap,
                ids.len(),
                cut.chars,
                ids.join(", ")
            ));
        }
        for what in &self.dropped {
            parts.push(format!("{what} left out"));
        }
        format!(
            "agent command line {} chars (safe limit {COMMAND_LINE_SAFE_MAX}) -> {}: {}",
            self.before,
            self.after,
            parts.join("; ")
        )
    }
}

/// The argument at `index` and the flag it belongs to: `Some(flag)` for
/// `--flag value` and `--flag=value` (then `inline` is the prefix).
struct Arg {
    index: usize,
    flag: Option<&'static str>,
    inline: bool,
}

/// Where `flag`'s value is in `argv`.
fn flag_value(argv: &[String], flag: &'static str) -> Option<Arg> {
    let equals = format!("{flag}=");
    if let Some(at) = argv.iter().position(|arg| arg == flag) {
        return (at + 1 < argv.len()).then_some(Arg {
            index: at + 1,
            flag: Some(flag),
            inline: false,
        });
    }
    argv.iter()
        .position(|arg| arg.starts_with(&equals))
        .map(|index| Arg {
            index,
            flag: Some(flag),
            inline: true,
        })
}

fn value_of<'a>(argv: &'a [String], arg: &Arg) -> &'a str {
    let raw = argv[arg.index].as_str();
    match (arg.inline, arg.flag) {
        (true, Some(flag)) => &raw[flag.len() + 1..],
        _ => raw,
    }
}

/// The long texts of a launch: the system-prompt flag's value, and a
/// worker's first prompt (its last argument).
fn prompt_args(argv: &[String], worker: bool) -> Vec<Arg> {
    let mut found: Vec<Arg> = [
        sambl_harness_claude::SYSTEM_PROMPT_FLAG,
        "--append-system-prompt",
        "--system-prompt",
    ]
    .into_iter()
    .filter_map(|flag| flag_value(argv, flag))
    .collect();
    found.dedup_by_key(|arg| arg.index);
    if worker && !argv.is_empty() && !found.iter().any(|arg| arg.index == argv.len() - 1) {
        found.push(Arg {
            index: argv.len() - 1,
            flag: None,
            inline: false,
        });
    }
    found
}

/// The prompt argument holding `text`.
fn holder_of(argv: &[String], worker: bool, text: &str) -> Option<usize> {
    if text.is_empty() {
        return None;
    }
    prompt_args(argv, worker)
        .into_iter()
        .map(|arg| arg.index)
        .find(|&index| argv[index].contains(text))
}

/// `bare` (a copy of `argv`) with every optional section swapped out.
fn drop_optional(argv: &[String], bare: &mut [String], worker: bool, optional: &[Optional]) {
    for section in optional {
        if let Some(index) = holder_of(argv, worker, &section.text) {
            bare[index] = bare[index].replacen(&section.text, &section.replacement, 1);
        }
    }
}

fn write_prompt(dir: &Path, name: &str, text: &str) -> Result<PathBuf, String> {
    std::fs::create_dir_all(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let file = dir.join(name);
    std::fs::write(&file, text).map_err(|error| format!("{}: {error}", file.display()))?;
    Ok(file)
}

/// Step 1: move each long prompt the CLI can read from a file into one
/// under `dir`.
fn relocate_supported(
    cli: AgentCli,
    argv: &mut [String],
    worker: bool,
    dir: &Path,
) -> Result<Vec<Relocated>, String> {
    let mut moved = Vec::new();
    // From the back, so indexes stay valid when a flag is rewritten.
    let mut args = prompt_args(argv, worker);
    args.sort_by_key(|arg| std::cmp::Reverse(arg.index));
    for arg in args {
        let text = value_of(argv, &arg).to_string();
        if text.chars().count() < RELOCATE_MIN {
            continue;
        }
        let what = arg.flag.unwrap_or("first prompt");
        let supported = match (cli, arg.flag) {
            (AgentCli::Claude, Some(flag)) => flag == sambl_harness_claude::SYSTEM_PROMPT_FLAG,
            (AgentCli::Omp, Some(flag)) => flag == "--append-system-prompt",
            (AgentCli::Omp, None) => true,
            (AgentCli::Claude, None) => false,
        };
        if !supported {
            continue;
        }
        let name = format!("{}.md", what.trim_start_matches('-').replace(' ', "-"));
        let file = write_prompt(dir, &name, &text)?;
        let path = file.to_string_lossy().into_owned();
        match (cli, arg.flag) {
            (AgentCli::Claude, Some(_)) => {
                let flag = format!("{}-file", sambl_harness_claude::SYSTEM_PROMPT_FLAG);
                if arg.inline {
                    argv[arg.index] = format!("{flag}={path}");
                } else {
                    argv[arg.index - 1] = flag;
                    argv[arg.index] = path;
                }
            }
            (AgentCli::Omp, Some(flag)) if arg.inline => {
                argv[arg.index] = format!("{flag}={path}");
            }
            (AgentCli::Omp, Some(_)) => argv[arg.index] = path,
            _ => argv[arg.index] = format!("@{path}"),
        }
        moved.push(Relocated {
            what: what.to_string(),
            file,
            chars: text.chars().count(),
        });
    }
    Ok(moved)
}

/// Fit a launch's command line (`program` and `argv`) under
/// [`COMMAND_LINE_SAFE_MAX`] (see the module docs). `worker`: the last
/// argument is a worker's first prompt. `dir` takes the prompt files.
/// `knowledge` renders the launch's knowledge block with a given bodies
/// cap (`cap` the one it was rendered with): its text is in one of the
/// prompts. `optional`: sections that may go, in this order, before a
/// prompt is relocated whole. Errs when nothing fits, or a file cannot be
/// written.
pub(crate) fn fit_command_line(
    cli: AgentCli,
    worker: bool,
    program: &str,
    argv: &mut [String],
    dir: &Path,
    knowledge: Option<(&dyn Fn(usize) -> Rendered, usize)>,
    optional: &[Optional],
) -> Result<Fit, String> {
    let before = command_line_chars(program, argv);
    let mut fit = Fit {
        before,
        after: before,
        ..Default::default()
    };
    if before <= COMMAND_LINE_SAFE_MAX {
        return Ok(fit);
    }
    fit.relocated = relocate_supported(cli, argv, worker, dir)?;
    fit.after = command_line_chars(program, argv);
    if let Some((render, cap)) = knowledge.filter(|_| fit.after > COMMAND_LINE_SAFE_MAX) {
        let first = render(cap);
        let holder = prompt_args(argv, worker)
            .into_iter()
            .map(|arg| arg.index)
            .find(|&index| !first.text.is_empty() && argv[index].contains(&first.text));
        // Not even without any bodies (and optional sections): leave
        // them, the text goes to a file whole (step 4).
        let enough = holder.is_some_and(|index| {
            let mut bare = argv.to_vec();
            bare[index] = bare[index].replacen(&first.text, &render(0).text, 1);
            drop_optional(argv, &mut bare, worker, optional);
            command_line_chars(program, &bare) <= COMMAND_LINE_SAFE_MAX
        });
        if let Some(index) = holder.filter(|_| enough) {
            let mut current = first.clone();
            let mut cap = cap;
            while fit.after > COMMAND_LINE_SAFE_MAX && current.full > 0 {
                // Dropped bodies come back as index lines: cut a little
                // more than the excess and repeat until it fits.
                let excess = fit.after - COMMAND_LINE_SAFE_MAX;
                cap = cap.saturating_sub(excess + excess / 4 + 100);
                let next = render(cap);
                argv[index] = argv[index].replacen(&current.text, &next.text, 1);
                current = next;
                fit.after = command_line_chars(program, argv);
                if cap == 0 {
                    break;
                }
            }
            let kept: Vec<&KnowledgeId> = current
                .entries
                .iter()
                .filter(|entry| entry.full)
                .map(|entry| &entry.id)
                .collect();
            fit.knowledge = Some(KnowledgeCut {
                cap,
                entries: first
                    .entries
                    .iter()
                    .filter(|entry| entry.full && !kept.contains(&&entry.id))
                    .map(|entry| entry.id.clone())
                    .collect(),
                chars: first.body_chars.saturating_sub(current.body_chars),
            });
        }
    }
    if fit.after > COMMAND_LINE_SAFE_MAX && !optional.is_empty() {
        // Step 3, only when it is enough: else everything goes to the file.
        let mut bare = argv.to_vec();
        drop_optional(argv, &mut bare, worker, optional);
        if command_line_chars(program, &bare) <= COMMAND_LINE_SAFE_MAX {
            for section in optional {
                if fit.after <= COMMAND_LINE_SAFE_MAX {
                    break;
                }
                if let Some(index) = holder_of(argv, worker, &section.text) {
                    argv[index] = argv[index].replacen(&section.text, &section.replacement, 1);
                    fit.dropped.push(section.what);
                    fit.after = command_line_chars(program, argv);
                }
            }
        }
    }
    if fit.after > COMMAND_LINE_SAFE_MAX {
        // Step 4: the longest prompt to a file, read on the agent's first
        // turn.
        if let Some(arg) = prompt_args(argv, worker)
            .into_iter()
            .filter(|arg| !value_of(argv, arg).starts_with('@'))
            .max_by_key(|arg| value_of(argv, arg).len())
        {
            let text = value_of(argv, &arg).to_string();
            let what = arg.flag.unwrap_or("first prompt");
            let name = format!("{}-full.md", what.trim_start_matches('-').replace(' ', "-"));
            let file = write_prompt(dir, &name, &text)?;
            let pointer = format!(
                "Your Sambl {} is {} characters, more than a Windows command line holds: read the file {} in full now and follow it as if it were written here.",
                if arg.flag.is_some() { "context" } else { "brief" },
                text.chars().count(),
                file.display()
            );
            argv[arg.index] = match (arg.inline, arg.flag) {
                (true, Some(flag)) => format!("{flag}={pointer}"),
                _ => pointer,
            };
            fit.relocated.push(Relocated {
                what: what.to_string(),
                file,
                chars: text.chars().count(),
            });
            fit.after = command_line_chars(program, argv);
        }
    }
    if fit.after > COMMAND_LINE_SAFE_MAX {
        return Err(format!(
            "the agent command line is {} characters, over the safe limit of {COMMAND_LINE_SAFE_MAX} (Windows allows {COMMAND_LINE_MAX}) even after {}",
            fit.after,
            if fit.changed() {
                fit.summary()
            } else {
                "nothing could be moved".into()
            }
        ));
    }
    Ok(fit)
}
