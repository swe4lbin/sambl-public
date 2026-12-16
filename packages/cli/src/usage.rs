//! The command table behind `--help` and flag checking. Every `sambl`
//! command and subcommand has its usage lines here, and the flags a command
//! accepts are exactly the ones its usage lines name before their `  (`
//! explanation (`[common]` stands for the flags `parse_common` takes), so
//! the usage text and what is accepted cannot drift apart. main() runs
//! [`gate`] before any dispatch: `--help` or `-h` anywhere prints the
//! command's usage and exits 0, an unknown flag is refused with the
//! command's usage; neither reaches the daemon.

mod table;

pub(crate) use table::commands;

/// What `[common]` stands for: the flags `parse_common` takes.
const COMMON_FLAGS: &str = "[--project <path>] [--id <n>] [--trace <id>] [--json]";

/// Flags that take no value in every command that has them.
const ALWAYS_SWITCHES: &[&str] = &["--json"];

/// One command or subcommand.
pub(crate) struct Command {
    /// The words after `sambl`, e.g. `["plan", "land"]`.
    pub words: &'static [&'static str],
    /// Its usage lines: `  sambl <words> <flags>  (<explanation>)`.
    pub usage: Vec<String>,
    /// The flags it accepts that take no value; every other flag its usage
    /// names takes the next argument as its value.
    pub switches: &'static [&'static str],
    /// Printed after the usage lines, also in the top-level usage.
    pub notes: Vec<String>,
    /// Printed only by the command's own `--help`.
    pub details: Option<&'static str>,
}

impl Command {
    pub(crate) fn new(
        words: &'static [&'static str],
        switches: &'static [&'static str],
        usage: Vec<String>,
    ) -> Self {
        Command {
            words,
            usage,
            switches,
            notes: Vec::new(),
            details: None,
        }
    }

    pub(crate) fn notes(mut self, notes: Vec<String>) -> Self {
        self.notes = notes;
        self
    }

    pub(crate) fn details(mut self, details: &'static str) -> Self {
        self.details = Some(details);
        self
    }

    /// Every flag the command accepts, from its usage lines.
    pub(crate) fn flags(&self) -> Vec<String> {
        let mut flags = Vec::new();
        for line in &self.usage {
            let syntax = syntax(line);
            for flag in flags_in(syntax).chain(if syntax.contains("[common]") {
                flags_in(COMMON_FLAGS).collect::<Vec<_>>()
            } else {
                Vec::new()
            }) {
                if !flags.contains(&flag) {
                    flags.push(flag);
                }
            }
        }
        flags
    }

    fn takes_value(&self, flag: &str) -> bool {
        !self.switches.contains(&flag) && !ALWAYS_SWITCHES.contains(&flag)
    }

    /// The first argument that is a flag this command does not accept.
    /// Values of accepted flags are skipped, so `--text -x` is fine.
    fn unknown_flag<'a>(&self, args: &'a [String]) -> Option<&'a str> {
        let flags = self.flags();
        let mut i = 0;
        while i < args.len() {
            let arg = args[i].as_str();
            if is_flag(arg) {
                if !flags.iter().any(|flag| flag == arg) {
                    return Some(arg);
                }
                if self.takes_value(arg) {
                    i += 1;
                }
            }
            i += 1;
        }
        None
    }

    fn name(&self) -> String {
        format!("sambl {}", self.words.join(" "))
    }
}

/// `--word`: a flag. `-` (stdin), `--` and `-5` are not.
fn is_flag(arg: &str) -> bool {
    arg.strip_prefix("--")
        .and_then(|name| name.chars().next())
        .is_some_and(|first| first.is_ascii_alphanumeric())
}

/// The part of a usage line that names flags: before its explanation.
fn syntax(line: &str) -> &str {
    let line = line.trim_start();
    line.split("  (").next().unwrap_or(line)
}

/// The `--flag` names in a piece of usage text.
fn flags_in(text: &str) -> impl Iterator<Item = String> + '_ {
    text.match_indices("--").filter_map(move |(at, _)| {
        let before = text[..at].chars().next_back();
        if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '-') {
            return None;
        }
        let name: String = text[at + 2..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        name.chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphanumeric())
            .then(|| format!("--{name}"))
    })
}

/// `panes` is `pane`, `roles` is `role`, `decisions` is `decision`.
fn canonical(word: &str) -> &str {
    match word {
        "panes" => "pane",
        "roles" => "role",
        "decisions" => "decision",
        other => other,
    }
}

/// The longest run of leading words that names commands of the table,
/// skipping common flags given before the subcommand (`plan --json list`).
fn locate(table: &[Command], args: &[String]) -> Vec<&'static str> {
    let mut words: Vec<&'static str> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        match arg {
            "--project" | "--id" | "--trace" => {
                i += 2;
                continue;
            }
            "--json" => {
                i += 1;
                continue;
            }
            _ if arg.starts_with('-') => break,
            _ => {}
        }
        let word = if words.is_empty() {
            canonical(arg)
        } else {
            arg
        };
        let depth = words.len();
        let next = table.iter().find_map(|command| {
            (command.words.len() > depth
                && command.words[..depth] == words[..]
                && command.words[depth] == word)
                .then(|| command.words[depth])
        });
        match next {
            Some(next) => words.push(next),
            None => break,
        }
        i += 1;
    }
    words
}

/// Asked for help: `--help` or `-h` anywhere, also as a flag's value.
fn wants_help(args: &[String]) -> bool {
    args.iter().any(|arg| arg == "--help" || arg == "-h")
}

/// Run before dispatch with the arguments after the program name: prints
/// help and exits 0 when asked for, refuses an unknown flag (exit 1, as
/// every failed command: hooks read exit 2 as a decision); returns when the
/// command may go on.
pub(crate) fn gate(args: &[String]) {
    let table = commands();
    let words = locate(&table, args);
    if wants_help(args) || words.is_empty() && args.is_empty() {
        print!("{}", help(&table, &words));
        std::process::exit(0);
    }
    if let Err(refusal) = check(&table, &words, args) {
        eprint!("{refusal}");
        std::process::exit(1);
    }
}

/// `Err` with the message and usage when an argument is a flag the command
/// does not accept.
fn check(table: &[Command], words: &[&str], args: &[String]) -> Result<(), String> {
    let Some(command) = table.iter().find(|command| command.words == words) else {
        return Ok(());
    };
    let Some(flag) = command.unknown_flag(args) else {
        return Ok(());
    };
    let name = command.name();
    let why = match flag.split_once('=') {
        Some((known, value)) if command.flags().iter().any(|f| f == known) => {
            format!("sambl: {name} takes '{known} <value>', not '{flag}': write '{known} {value}'")
        }
        _ => format!("sambl: unknown flag '{flag}' for `{name}`; nothing was done"),
    };
    Err(format!("{why}\n{}", help(table, words)))
}

/// The usage lines of `words` and every command below it, or the whole
/// table for no words.
pub(crate) fn help(table: &[Command], words: &[&str]) -> String {
    let mut out = String::new();
    if words.is_empty() {
        out.push_str(&format!(
            "sambl cli (protocol v{})\n",
            sambl_wire::PROTOCOL_VERSION
        ));
    }
    out.push_str("usage:\n");
    let mut printed: Vec<&str> = Vec::new();
    let mut common = false;
    for command in table
        .iter()
        .filter(|command| command.words.starts_with(words))
    {
        for line in command.usage.iter().chain(&command.notes) {
            if printed.contains(&line.as_str()) {
                continue;
            }
            printed.push(line);
            common |= syntax(line).contains("[common]");
            out.push_str(line);
            out.push('\n');
        }
        if command.words == words {
            if let Some(details) = command.details {
                out.push('\n');
                out.push_str(details);
                out.push('\n');
            }
        }
    }
    if common {
        out.push_str(&format!("  [common] = {COMMON_FLAGS}\n"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(line: &str) -> Vec<String> {
        line.split_whitespace().map(str::to_string).collect()
    }

    fn checked(line: &str) -> Result<(), String> {
        let table = commands();
        let args = args(line);
        let words = locate(&table, &args);
        check(&table, &words, &args)
    }

    #[test]
    fn every_command_has_usage_naming_its_words() {
        let table = commands();
        for command in &table {
            assert!(!command.usage.is_empty(), "{}", command.name());
            for line in &command.usage {
                assert!(
                    line.starts_with("  sambl "),
                    "{}: usage line must start with '  sambl ': {line}",
                    command.name()
                );
            }
        }
    }

    #[test]
    fn every_switch_is_a_flag_of_its_usage() {
        for command in &commands() {
            let flags = command.flags();
            for switch in command.switches {
                assert!(
                    flags.iter().any(|flag| flag == switch),
                    "{}: switch {switch} is not in its usage",
                    command.name()
                );
            }
        }
    }

    #[test]
    fn a_switch_is_never_followed_by_a_value_in_its_usage() {
        for command in &commands() {
            for line in &command.usage {
                let syntax = syntax(line);
                for switch in command.switches {
                    for (at, _) in syntax.match_indices(switch) {
                        let after = &syntax[at + switch.len()..];
                        if after.starts_with(|c: char| c.is_ascii_alphanumeric() || c == '-') {
                            continue; // a longer flag, e.g. --full-x
                        }
                        assert!(
                            !after.starts_with(" <"),
                            "{}: switch {switch} looks like it takes a value: {syntax}",
                            command.name()
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn words_are_unique_and_resolve_to_themselves() {
        let table = commands();
        for (i, command) in table.iter().enumerate() {
            assert!(
                !table[..i].iter().any(|other| other.words == command.words),
                "{} listed twice",
                command.name()
            );
            let words: Vec<String> = command.words.iter().map(|w| w.to_string()).collect();
            assert_eq!(locate(&table, &words), command.words, "{}", command.name());
        }
    }

    /// Every `"--flag"` literal the CLI source reads is accepted by some
    /// command, so no working flag is refused for lack of a usage line.
    #[test]
    fn every_flag_the_code_reads_is_in_some_usage() {
        const SOURCES: &[&str] = &[
            include_str!("main.rs"),
            include_str!("brief.rs"),
            include_str!("check.rs"),
            include_str!("decision.rs"),
            include_str!("fork.rs"),
            include_str!("messages.rs"),
            include_str!("notes.rs"),
            include_str!("prod.rs"),
            include_str!("release.rs"),
            include_str!("restart.rs"),
            include_str!("roles.rs"),
            include_str!("scratch.rs"),
            include_str!("scratch/legacy_clean.rs"),
            include_str!("settings.rs"),
            include_str!("sliders.rs"),
            include_str!("testing.rs"),
        ];
        // Not sambl flags: git arguments the CLI passes on, and flags its
        // own tests show being refused.
        const NOT_OURS: &[&str] = &[
            "--no-optional-locks",
            "--porcelain",
            "--count",
            "--token",
            "--colour",
            "--force",
        ];
        let accepted: Vec<String> = commands().iter().flat_map(Command::flags).collect();
        let mut missing = Vec::new();
        #[allow(unused_mut)]
        let mut sources = SOURCES.to_vec();
        // Private build only (build.rs): the check host's command.
        #[cfg(sambl_check_host)]
        sources.push(include_str!("check_host.rs"));
        for source in sources {
            for (at, _) in source.match_indices("\"--") {
                let name: String = source[at + 3..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                    .collect();
                let literal = format!("--{name}");
                if name.is_empty()
                    || !source[at + 3 + name.len()..].starts_with('"')
                    || NOT_OURS.contains(&literal.as_str())
                    || accepted.contains(&literal)
                    || missing.contains(&literal)
                {
                    continue;
                }
                missing.push(literal);
            }
        }
        assert!(
            missing.is_empty(),
            "read by the code, in no usage: {missing:?}"
        );
    }

    #[test]
    fn flags_are_read_from_the_syntax_part_only() {
        let command = Command::new(
            &["x"],
            &["--b"],
            vec![
                "  sambl x --a <v> [--b] [--c|--d <n>] [common]  (see --e and sambl y --f)".into(),
            ],
        );
        assert_eq!(
            command.flags(),
            [
                "--a",
                "--b",
                "--c",
                "--d",
                "--project",
                "--id",
                "--trace",
                "--json"
            ]
        );
    }

    #[test]
    fn locate_skips_common_flags_and_aliases() {
        let table = commands();
        assert_eq!(
            locate(&table, &args("plan --json land --run r")),
            ["plan", "land"]
        );
        assert_eq!(
            locate(&table, &args("panes wake --previous")),
            ["pane", "wake"]
        );
        assert_eq!(locate(&table, &args("bogus --help")), Vec::<&str>::new());
        assert_eq!(locate(&table, &args("plan bogus")), ["plan"]);
    }

    #[test]
    fn unknown_flags_are_refused_and_values_skipped() {
        let refused = checked("plan add --run r --kind k --title t --bogus").unwrap_err();
        assert!(refused.contains("unknown flag '--bogus'"), "{refused}");
        assert!(refused.contains("sambl plan add --run <id>"), "{refused}");
        assert!(checked("plan add --run r --kind k --title --bogus --spec x").is_ok());
        assert!(checked("message send --to user --body --not-a-flag").is_ok());
        assert!(checked("plan list --json --project . --id 3 --trace t").is_ok());
        let equals = checked("plan status --run=r").unwrap_err();
        assert!(equals.contains("write '--run r'"), "{equals}");
        assert!(
            checked("knowledge-nothing --bogus").is_ok(),
            "unknown commands fail later"
        );
    }

    /// `check run --no-reuse` (a switch) and `release last` came in on a
    /// branch next to the table; the gate must not refuse them.
    #[test]
    fn check_no_reuse_and_release_last_are_accepted() {
        assert!(checked("check run --no-reuse --final --no-wait").is_ok());
        assert!(checked("check run --no-reuse --commands c --final").is_ok());
        assert!(checked("release last --repo web --workspace w --json").is_ok());
        assert!(checked("release last --sha x").is_err());
        assert_eq!(
            locate(&commands(), &args("release last")),
            ["release", "last"]
        );
    }

    /// Flags the code read before the table existed although no usage line
    /// named them: now named, so they keep working.
    #[test]
    fn flags_read_but_once_undocumented_are_accepted() {
        for line in [
            "worker progress --progress 0.5 --done 1 --total 2 --status running --run r --attempt a --agent g",
            "worker done --outcome succeeded --summary s --run r --attempt a --agent g",
            "worker ask --question q --wait --from f --text",
            "worker repo add web --no-wait --run r --attempt a --agent g",
            "brief ask --title t --run r --from f --attempt a",
            "brief answer --brief b --by me --choice c",
            "brief escalate b --brief b --by me --note n",
            "brief dismiss b",
            "message send --to user --body b --type t --subject s --stage st --attempt a",
            "check run --run r --attempt a --agent g --final --no-wait",
            "decision record --kind rule --text t --root d",
            "role claim --run r --role coordinator",
            "role show --root d --state",
            "prod check run --name n --workspace w",
            "workspace prod check add --name n --command c --when read --root d --confirm-write",
            "workspace knowledge edit kn-1 --repos web --body-file f --workspace w --unpin",
            "workspace knowledge flag kn-1 --reason r --root d",
            "agent digest",
            "remote input --device d --allow on --json",
        ] {
            assert!(checked(line).is_ok(), "{line}: {:?}", checked(line));
        }
        for refused in [
            "plan resume --run r --stop-workers",
            "plan preview --run r --base-sha a",
            "remote disable --url u",
            "workspace knowledge retire kn-1 --body b",
            "workspace knowledge reject kp-1 --title t",
            "worker ask --question q --kind deploy",
            "snapshot --trace t",
            "daemon stop --json",
        ] {
            assert!(checked(refused).is_err(), "{refused}");
        }
        // Private build only (build.rs): the check host's commands and flags.
        #[cfg(sambl_check_host)]
        {
            for line in [
                "workspace check-host set --local x --clear-local --on",
                "workspace check-host pin --fingerprint SHA256:x",
                "check-host set --root d --setup s --repo web --off",
            ] {
                assert!(checked(line).is_ok(), "{line}: {:?}", checked(line));
            }
        }
        #[cfg(not(sambl_check_host))]
        assert!(!commands()
            .iter()
            .any(|command| command.words.first() == Some(&"check-host")));
        // Private build only (build.rs): the command is in the table when its source is.
        #[cfg(sambl_autostart)]
        assert!(checked("daemon autostart on --project p --json").is_ok());
        #[cfg(not(sambl_autostart))]
        assert!(!commands()
            .iter()
            .any(|command| command.words == ["daemon", "autostart"]));
    }

    #[test]
    fn help_covers_the_command_and_its_subcommands() {
        let table = commands();
        let land = help(&table, &["plan", "land"]);
        assert!(
            land.contains("sambl plan land --run <id> --base-sha"),
            "{land}"
        );
        assert!(!land.contains("sambl plan add"), "{land}");
        assert!(land.contains("[common] = "), "{land}");
        let plan = help(&table, &["plan"]);
        assert!(plan.contains("sambl plan add") && plan.contains("sambl plan land"));
        let top = help(&table, &[]);
        assert!(top.starts_with("sambl cli (protocol v"), "{top}");
        assert!(top.contains("sambl message send") && top.contains("sambl check run"));
    }
}
