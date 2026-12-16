//! Testing levels and their settings chain: built-in -> global settings ->
//! workspace -> plan (-> stage, next). Every layer is a [`TestingSettings`]
//! whose unset (`None`) values follow the layer above; the most specific set
//! value wins. [`BUILT_IN_TESTING`] is the only place the defaults live.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// How much a stage tests before it is done. Ordered from least to most.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum TestLevel {
    /// Build/type-check the changed packages plus one test that reproduces
    /// the bug; no fmt, lint or e2e.
    Hotfix,
    /// Build, fmt, lint, new tests and the existing tests of the touched
    /// modules.
    ChangeOnly,
    /// Change-only plus the full suites of the changed packages.
    Affected,
    /// All suites plus the e2e checks relevant to the stage.
    Full,
}

impl TestLevel {
    pub const ALL: [TestLevel; 4] = [
        TestLevel::Hotfix,
        TestLevel::ChangeOnly,
        TestLevel::Affected,
        TestLevel::Full,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            TestLevel::Hotfix => "hotfix",
            TestLevel::ChangeOnly => "change-only",
            TestLevel::Affected => "affected",
            TestLevel::Full => "full",
        }
    }

    /// Display label ("Change only").
    pub fn label(self) -> &'static str {
        match self {
            TestLevel::Hotfix => "Hotfix",
            TestLevel::ChangeOnly => "Change only",
            TestLevel::Affected => "Affected",
            TestLevel::Full => "Full",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase().replace('_', "-");
        Self::ALL.into_iter().find(|level| level.as_str() == text)
    }

    /// What a worker runs at this level, as one sentence.
    pub fn what_to_run(self) -> &'static str {
        match self {
            TestLevel::Hotfix => "build/type-check only the changed packages plus ONE test that reproduces the bug (fails before the fix, passes after); no fmt, lint or e2e",
            TestLevel::ChangeOnly => "build, fmt, lint, your new tests and the existing tests of the modules you touched",
            TestLevel::Affected => "build, fmt, lint, your new tests and the full test suites of every package you changed",
            TestLevel::Full => "all test suites plus the e2e checks relevant to the stage",
        }
    }

    /// What a stage at this level leaves out (the brief names e2e scripts
    /// below full separately).
    pub fn what_not_to_run(self) -> &'static str {
        match self {
            TestLevel::Hotfix => "fmt, lint, other tests and whole test suites",
            TestLevel::ChangeOnly => "whole test suites (workspace-wide or of entire packages)",
            TestLevel::Affected => "the suites of packages you did not change",
            TestLevel::Full => "e2e checks unrelated to this stage",
        }
    }
}

/// The structured part of a `test-commands` knowledge entry: what to run at
/// each level in this workspace. The entry's body holds the notes ("ng test
/// needs 16-29 GB; use --include <spec>"); its `repos` the repos the commands
/// apply to (empty = all). Commands may hold placeholders the worker fills in
/// ([`TEST_COMMAND_PLACEHOLDERS`]). Each list is a level's own additions: a
/// stage at `affected` also runs what `change-only` lists, so lower levels'
/// commands are not repeated.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TestCommands {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hotfix: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub change_only: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub affected: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub full: Vec<String>,
    /// The workspace's e2e scripts: run at `full` when relevant, else
    /// deferred to the final verification.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub e2e: Vec<String>,
    /// Checks that run real agent CLIs (they cost money), run as the plan's
    /// real-agent rule says.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub real_agent: Vec<String>,
}

/// Placeholders test commands may use, and what the worker fills in.
pub const TEST_COMMAND_PLACEHOLDERS: [(&str, &str); 3] = [
    ("{changed_files}", "the files you changed"),
    (
        "{changed_packages}",
        "the packages (crates, npm packages) those files belong to",
    ),
    (
        "{test_filter}",
        "a name filter matching your new tests and the tests of the modules you touched",
    ),
];

/// Most commands in one list of a [`TestCommands`].
pub const TEST_COMMANDS_LIST_MAX: usize = 12;
/// Longest single command, in characters: the same as a `sambl check run
/// --commands` command. Not a shell limit: a local check runs it through
/// cmd.exe (8191 characters), a check host gets it on stdin. Until
/// 2026-12-05 it was 300, only to keep briefs short; briefs and prompts now
/// cut a long command for display instead (`shown_command`).
pub const TEST_COMMAND_MAX: usize = 2000;
/// Longest command a brief or prompt shows whole; what runs is never cut.
pub const TEST_COMMAND_SHOWN: usize = 300;

/// `command` as a brief or prompt shows it: whole up to
/// [`TEST_COMMAND_SHOWN`] characters, else its start and "…"; with its
/// length in characters when it was cut.
pub fn shown_command(command: &str) -> (String, Option<usize>) {
    let length = command.chars().count();
    if length <= TEST_COMMAND_SHOWN {
        return (command.to_string(), None);
    }
    let start: String = command.chars().take(TEST_COMMAND_SHOWN - 1).collect();
    (format!("{}…", start.trim_end()), Some(length))
}

impl TestCommands {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The level's own list (not the lower levels' it includes).
    pub fn level(&self, level: TestLevel) -> &[String] {
        match level {
            TestLevel::Hotfix => &self.hotfix,
            TestLevel::ChangeOnly => &self.change_only,
            TestLevel::Affected => &self.affected,
            TestLevel::Full => &self.full,
        }
    }

    /// Everything a stage at `level` runs from the level lists: hotfix runs
    /// its own; the others run change-only's and each level's up to theirs.
    pub fn runs_at(&self, level: TestLevel) -> Vec<String> {
        let levels: Vec<TestLevel> = match level {
            TestLevel::Hotfix => vec![TestLevel::Hotfix],
            _ => TestLevel::ALL
                .into_iter()
                .filter(|candidate| *candidate != TestLevel::Hotfix && *candidate <= level)
                .collect(),
        };
        let mut out: Vec<String> = Vec::new();
        for candidate in levels {
            for command in self.level(candidate) {
                if !out.contains(command) {
                    out.push(command.clone());
                }
            }
        }
        out
    }

    /// Named lists, for validation and display.
    pub fn lists(&self) -> [(&'static str, &[String]); 6] {
        [
            ("hotfix", &self.hotfix),
            ("change-only", &self.change_only),
            ("affected", &self.affected),
            ("full", &self.full),
            ("e2e", &self.e2e),
            ("real-agent", &self.real_agent),
        ]
    }

    /// Trimmed one-line commands, blanks and repeats dropped; refused when a
    /// list is too long, a command too long or nothing is left.
    pub fn normalized(&self) -> Result<TestCommands, String> {
        fn clean(name: &str, list: &[String]) -> Result<Vec<String>, String> {
            let mut out: Vec<String> = Vec::new();
            for command in list {
                let command = command.trim();
                if command.is_empty() {
                    continue;
                }
                if command.contains('\n') || command.contains('\r') {
                    return Err(format!("{name} test commands are one line each"));
                }
                let length = command.chars().count();
                if length > TEST_COMMAND_MAX {
                    return Err(format!(
                        "{name} has a test command of {length} characters; the limit is {TEST_COMMAND_MAX} (as for sambl check run --commands): move the long part into a script in the repo"
                    ));
                }
                split_command_limits(command)
                    .map_err(|error| format!("{name} test command `{command}`: {error}"))?;
                if !out.iter().any(|known| known == command) {
                    out.push(command.to_string());
                }
            }
            if out.len() > TEST_COMMANDS_LIST_MAX {
                return Err(format!(
                    "{name} has {} test commands; keep it to {TEST_COMMANDS_LIST_MAX}",
                    out.len()
                ));
            }
            Ok(out)
        }
        let commands = TestCommands {
            hotfix: clean("hotfix", &self.hotfix)?,
            change_only: clean("change-only", &self.change_only)?,
            affected: clean("affected", &self.affected)?,
            full: clean("full", &self.full)?,
            e2e: clean("e2e", &self.e2e)?,
            real_agent: clean("real-agent", &self.real_agent)?,
        };
        if commands.is_empty() {
            return Err("a test-commands entry needs at least one command (--hotfix, --change-only, --affected, --full, --e2e or --real-agent)".into());
        }
        Ok(commands)
    }
}

/// One check command's own limits, beating the testing settings: from a
/// leading `[sambl no-output=<minutes> command-limit=<minutes>]` on a test
/// command, or `sambl check run --no-output-minutes/--command-limit-minutes`
/// for its `--commands`. `None` = the settings' value; 0 = off.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
pub struct CommandLimits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_output_minutes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_limit_minutes: Option<u32>,
}

impl CommandLimits {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// `self`, with what it leaves unset taken from `below`.
    pub fn or(self, below: CommandLimits) -> CommandLimits {
        CommandLimits {
            no_output_minutes: self.no_output_minutes.or(below.no_output_minutes),
            command_limit_minutes: self.command_limit_minutes.or(below.command_limit_minutes),
        }
    }

    /// Checked: each 0 (off) up to [`CHECK_STEP_LIMIT_MAX_MINUTES`].
    pub fn validate(&self) -> Result<(), String> {
        check_step_limit("no-output limit", self.no_output_minutes)?;
        check_step_limit("command limit", self.command_limit_minutes)
    }

    /// In plain words for a brief: "no output for 60 min, 90 min in all".
    pub fn describe(&self) -> String {
        let mut parts = Vec::new();
        match self.no_output_minutes {
            Some(0) => parts.push("no no-output limit".to_string()),
            Some(minutes) => parts.push(format!("stopped after {minutes} min without output")),
            None => {}
        }
        match self.command_limit_minutes {
            Some(0) => parts.push("no limit of its own".to_string()),
            Some(minutes) => parts.push(format!("stopped after {minutes} min in all")),
            None => {}
        }
        parts.join(", ")
    }

    /// The annotation that gives a command these limits.
    pub fn annotation(&self) -> String {
        let mut out = String::from("[sambl");
        if let Some(minutes) = self.no_output_minutes {
            out.push_str(&format!(" no-output={minutes}"));
        }
        if let Some(minutes) = self.command_limit_minutes {
            out.push_str(&format!(" command-limit={minutes}"));
        }
        out.push(']');
        out
    }
}

/// Opens the annotation of a test command's own limits.
pub const COMMAND_LIMITS_PREFIX: &str = "[sambl";

/// A test command's own limits and the bare command after them: a leading
/// `[sambl no-output=<minutes> command-limit=<minutes>]` (either or both,
/// whole minutes, 0 = off) is taken off; a command without one is returned
/// as it is, with no limits of its own. An annotation that is unclosed,
/// empty, names an unknown limit, repeats one or gives no whole number of
/// minutes is an error, never a limit silently ignored. Its input paths
/// (`inputs=`, [`split_command_annotation`]) are checked and dropped.
pub fn split_command_limits(command: &str) -> Result<(CommandLimits, &str), String> {
    split_command_annotation(command).map(|(limits, _, bare)| (limits, bare))
}

/// [`split_command_limits`], with the input paths the annotation declares:
/// `inputs=<path>,<path>,...` (repo-relative, forward slashes: `dir/` a
/// folder, `file`, a pattern with `*`, `?` or `**`, or `area:<name>` from
/// the repo's `scripts/check-areas.json`). A check keys its reuse of the
/// command on the Git ids of those paths instead of the whole tree
/// (`CheckCommand::inputs`). Empty = none declared.
pub fn split_command_annotation(
    command: &str,
) -> Result<(CommandLimits, Vec<String>, &str), String> {
    parse_command_annotation(command)
        .map(|(annotation, bare)| (annotation.limits, annotation.inputs, bare))
}

/// What a leading `[sambl ...]` annotation of a test command declares.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CommandAnnotation {
    pub limits: CommandLimits,
    /// `inputs=` ([`split_command_annotation`]).
    pub inputs: Vec<String>,
    /// `light`: a short command of little memory (a formatter, a linter, a
    /// leak scan) that runs without the heavy-job slot when every command
    /// of its check that runs is light (`CheckCommand::light`).
    pub light: bool,
    /// What it needs to run in a cloud session's Linux VM ([`CloudNeeds`]);
    /// local checks ignore it.
    pub cloud: CloudNeeds,
}

/// What a test command needs in a cloud session's Linux VM, declared in
/// its annotation (`[sambl services=postgres images=postgres:15-alpine
/// repos=web history long] <command>`): services to bring up, Docker
/// images to pre-pull, other repos side by side, full Git history, a long
/// run (in the background, polled), the secrets it reads (never moved:
/// it stays deferred) or that it runs on Windows only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CloudNeeds {
    /// `services=`: services by name (`docker`, `postgres`, `postgis`,
    /// `redis`, `chrome`, ...).
    pub services: Vec<String>,
    /// `images=`: Docker images it runs (pre-pulled: tests may use
    /// `--pull=never`).
    pub images: Vec<String>,
    /// `repos=`: other repos of the workspace it needs side by side.
    pub repos: Vec<String>,
    /// `credentials=`: env vars holding real secrets it needs.
    pub secrets: Vec<String>,
    /// `history`: it reads Git history (a shallow clone is unshallowed).
    pub history: bool,
    /// `long`: it runs longer than a foreground command may.
    pub long: bool,
    /// `windows`: it runs on Windows only.
    pub windows: bool,
}

impl CloudNeeds {
    pub fn is_empty(&self) -> bool {
        *self == CloudNeeds::default()
    }
}

/// The names of a `services=`, `images=`, `repos=` or `credentials=` value:
/// comma-separated, no spaces, each made of `allowed` characters.
fn cloud_names(
    key: &str,
    value: &str,
    allowed: impl Fn(char) -> bool,
) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for item in value.split(',') {
        if item.is_empty() || !item.chars().all(&allowed) {
            return Err(format!(
                "bad {key} '{item}': {key}=<name>,<name>,... without spaces"
            ));
        }
        if !out.iter().any(|known| known == item) {
            out.push(item.to_string());
        }
    }
    Ok(out)
}

/// The whole annotation of a test command and the bare command after it
/// ([`split_command_annotation`], plus the `light` flag).
pub fn parse_command_annotation(command: &str) -> Result<(CommandAnnotation, &str), String> {
    const USAGE: &str =
        "use [sambl light no-output=<minutes> command-limit=<minutes> inputs=<path>,area:<name>,... services=<name>,... images=<image>,... repos=<repo>,... credentials=<VAR>,... history long windows] <command> (each part optional, 0 = off)";
    let trimmed = command.trim_start();
    let opens = trimmed
        .get(..COMMAND_LIMITS_PREFIX.len())
        .is_some_and(|head| head.eq_ignore_ascii_case(COMMAND_LIMITS_PREFIX));
    let after = &trimmed[if opens {
        COMMAND_LIMITS_PREFIX.len()
    } else {
        0
    }..];
    if !opens || !(after.starts_with(']') || after.starts_with(char::is_whitespace)) {
        return Ok((CommandAnnotation::default(), command.trim()));
    }
    let Some(close) = after.find(']') else {
        return Err(format!("the limits annotation has no closing ]; {USAGE}"));
    };
    let mut limits = CommandLimits::default();
    let mut inputs: Option<Vec<String>> = None;
    let mut light = false;
    let mut cloud = CloudNeeds::default();
    let mut lists_given: Vec<String> = Vec::new();
    for pair in after[..close].split_whitespace() {
        let flag = match pair.to_ascii_lowercase().as_str() {
            "light" => Some(&mut light),
            "history" => Some(&mut cloud.history),
            "long" => Some(&mut cloud.long),
            "windows" => Some(&mut cloud.windows),
            _ => None,
        };
        if let Some(flag) = flag {
            if *flag {
                return Err(format!("{pair} is given twice"));
            }
            *flag = true;
            continue;
        }
        let Some((key, value)) = pair.split_once('=') else {
            return Err(format!("bad limit '{pair}'; {USAGE}"));
        };
        if key.eq_ignore_ascii_case("inputs") {
            if inputs.is_some() {
                return Err(format!("{key} is given twice"));
            }
            inputs = Some(check_inputs(value)?);
            continue;
        }
        let lower = key.to_ascii_lowercase();
        let name = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
        let list = match lower.as_str() {
            "services" => Some((&mut cloud.services, cloud_names(&lower, value, name)?)),
            "images" => Some((
                &mut cloud.images,
                cloud_names(&lower, value, |c| name(c) || matches!(c, '/' | ':' | '@'))?,
            )),
            "repos" => Some((
                &mut cloud.repos,
                cloud_names(&lower, value, |c| name(c) || c == '/')?,
            )),
            "credentials" => Some((
                &mut cloud.secrets,
                cloud_names(&lower, value, |c| c.is_ascii_alphanumeric() || c == '_')?,
            )),
            _ => None,
        };
        if let Some((slot, names)) = list {
            if lists_given.contains(&lower) {
                return Err(format!("{key} is given twice"));
            }
            lists_given.push(lower);
            *slot = names;
            continue;
        }
        let slot = match key.to_ascii_lowercase().as_str() {
            "no-output" => &mut limits.no_output_minutes,
            "command-limit" => &mut limits.command_limit_minutes,
            _ => return Err(format!("unknown limit '{key}'; {USAGE}")),
        };
        if slot.is_some() {
            return Err(format!("{key} is given twice"));
        }
        let minutes: u32 = value
            .parse()
            .map_err(|_| format!("bad {key} '{value}': whole minutes, 0 = off"))?;
        *slot = Some(minutes);
    }
    if limits.is_unset() && inputs.is_none() && !light && cloud.is_empty() {
        return Err(format!(
            "the limits annotation sets no limit, no inputs, no cloud need and not light; {USAGE}"
        ));
    }
    limits.validate()?;
    let bare = after[close + 1..].trim();
    if bare.is_empty() {
        return Err("no command after the limits annotation".into());
    }
    Ok((
        CommandAnnotation {
            limits,
            inputs: inputs.unwrap_or_default(),
            light,
            cloud,
        },
        bare,
    ))
}

/// The input paths of an `inputs=` value, checked: repo-relative with
/// forward slashes, no `..`, no drive or leading slash, or `area:<name>`.
fn check_inputs(value: &str) -> Result<Vec<String>, String> {
    let mut out: Vec<String> = Vec::new();
    for item in value.split(',') {
        let bad = |why: &str| Err(format!("bad input '{item}': {why}"));
        if item.is_empty() {
            return bad("empty (inputs=<path>,<path>,... without spaces)");
        }
        if let Some(name) = item.strip_prefix("area:") {
            if name.is_empty()
                || !name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                return bad("an area name is letters, digits, - and _");
            }
        } else {
            if item.contains('\\') {
                return bad("use forward slashes");
            }
            if item.starts_with('/') || item.contains(':') {
                return bad("relative to the repo (no drive, no leading /)");
            }
            let segments: Vec<&str> = item.trim_end_matches('/').split('/').collect();
            if segments
                .iter()
                .any(|segment| segment.is_empty() || *segment == "." || *segment == "..")
            {
                return bad("no empty, . or .. parts");
            }
        }
        if !out.iter().any(|known| known == item) {
            out.push(item.to_string());
        }
    }
    Ok(out)
}

/// What the final verification of a plan runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FinalVerificationMode {
    None,
    FullSuites,
    #[serde(rename = "full-suites-e2e")]
    FullSuitesE2e,
}

impl FinalVerificationMode {
    pub const ALL: [FinalVerificationMode; 3] = [
        FinalVerificationMode::None,
        FinalVerificationMode::FullSuites,
        FinalVerificationMode::FullSuitesE2e,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FinalVerificationMode::None => "none",
            FinalVerificationMode::FullSuites => "full-suites",
            FinalVerificationMode::FullSuitesE2e => "full-suites-e2e",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase().replace('_', "-");
        Self::ALL.into_iter().find(|mode| mode.as_str() == text)
    }
}

/// When the final verification runs. After landing = land first, verify in
/// the background, raise attention and propose a fix stage on failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FinalVerificationWhen {
    BeforeLanding,
    AfterLanding,
}

impl FinalVerificationWhen {
    pub const ALL: [FinalVerificationWhen; 2] = [
        FinalVerificationWhen::BeforeLanding,
        FinalVerificationWhen::AfterLanding,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FinalVerificationWhen::BeforeLanding => "before-landing",
            FinalVerificationWhen::AfterLanding => "after-landing",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase().replace('_', "-");
        Self::ALL.into_iter().find(|when| when.as_str() == text)
    }
}

/// Whether a Verify plan run after a passing one skips the commands of
/// repos whose tree is what that pass tested (incremental), or runs them
/// all (full). The first verification of a plan is always full.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum FinalVerificationScope {
    Incremental,
    Full,
}

impl FinalVerificationScope {
    pub const ALL: [FinalVerificationScope; 2] = [
        FinalVerificationScope::Incremental,
        FinalVerificationScope::Full,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            FinalVerificationScope::Incremental => "incremental",
            FinalVerificationScope::Full => "full",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase().replace('_', "-");
        Self::ALL.into_iter().find(|scope| scope.as_str() == text)
    }
}

/// Final verification of one settings layer; each part follows the layer
/// above while unset.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct FinalVerification {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<FinalVerificationMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub when: Option<FinalVerificationWhen>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<FinalVerificationScope>,
}

impl FinalVerification {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }
}

/// Checks that run real agent CLIs (they cost money).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RealAgentChecks {
    Never,
    FinalOnly,
    EveryStage,
}

impl RealAgentChecks {
    pub const ALL: [RealAgentChecks; 3] = [
        RealAgentChecks::Never,
        RealAgentChecks::FinalOnly,
        RealAgentChecks::EveryStage,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            RealAgentChecks::Never => "never",
            RealAgentChecks::FinalOnly => "final-only",
            RealAgentChecks::EveryStage => "every-stage",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase().replace('_', "-");
        Self::ALL.into_iter().find(|checks| checks.as_str() == text)
    }
}

/// Time budget in minutes per test level and for the final verification.
/// Over budget raises an attention item; nothing is ever killed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TestBudgets {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hotfix: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change_only: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub affected: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub full: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub final_verification: Option<u32>,
}

impl TestBudgets {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// The budget of a stage level.
    pub fn level(&self, level: TestLevel) -> Option<u32> {
        match level {
            TestLevel::Hotfix => self.hotfix,
            TestLevel::ChangeOnly => self.change_only,
            TestLevel::Affected => self.affected,
            TestLevel::Full => self.full,
        }
    }
}

/// Smallest and largest budget a layer may set, in minutes.
pub const TEST_BUDGET_MIN_MINUTES: u32 = 1;
pub const TEST_BUDGET_MAX_MINUTES: u32 = 600;

/// Testing values of one layer of the chain (global settings, a workspace,
/// a plan). `None` everywhere = follow the layer above; journals written
/// before testing levels existed load that way.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct TestingSettings {
    /// Level a stage runs at unless the orchestrator picks another one
    /// within `min_test_level..=max_test_level`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub test_level: Option<TestLevel>,
    /// Lowest level the orchestrator may choose without asking the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_test_level: Option<TestLevel>,
    /// Highest level the orchestrator may choose without asking the user.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_test_level: Option<TestLevel>,
    #[serde(default, skip_serializing_if = "FinalVerification::is_unset")]
    pub final_verification: FinalVerification,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub real_agent_checks: Option<RealAgentChecks>,
    #[serde(default, skip_serializing_if = "TestBudgets::is_unset")]
    pub budgets: TestBudgets,
    /// An attempt running longer than this many times its level's budget,
    /// without being stalled, gets an over-budget attention item.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over_budget_multiple: Option<u32>,
    /// A check command that prints nothing for this many minutes is
    /// stopped (0 = never; ADR-007).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_output_minutes: Option<u32>,
    /// A check command that runs this many minutes is stopped, whatever
    /// the check's own time limit (0 = off: the check's limit alone).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_limit_minutes: Option<u32>,
}

/// Largest no-output or per-command limit a layer or a command may set, in
/// minutes (0 = off).
pub const CHECK_STEP_LIMIT_MAX_MINUTES: u32 = 1440;

/// Smallest and largest over-budget multiple a layer may set.
pub const OVER_BUDGET_MULTIPLE_MIN: u32 = 1;
pub const OVER_BUDGET_MULTIPLE_MAX: u32 = 20;

/// The built-in defaults, the top of the chain. Every value is set.
pub const BUILT_IN_TESTING: TestingSettings = TestingSettings {
    test_level: Some(TestLevel::ChangeOnly),
    min_test_level: Some(TestLevel::Hotfix),
    max_test_level: Some(TestLevel::Full),
    final_verification: FinalVerification {
        mode: Some(FinalVerificationMode::FullSuitesE2e),
        when: Some(FinalVerificationWhen::BeforeLanding),
        scope: Some(FinalVerificationScope::Incremental),
    },
    real_agent_checks: Some(RealAgentChecks::FinalOnly),
    budgets: TestBudgets {
        hotfix: Some(5),
        change_only: Some(15),
        affected: Some(30),
        full: Some(60),
        final_verification: Some(120),
    },
    over_budget_multiple: Some(3),
    no_output_minutes: Some(20),
    command_limit_minutes: Some(0),
};

impl TestingSettings {
    pub fn is_unset(&self) -> bool {
        *self == Self::default()
    }

    /// The rules a layer must satisfy on its own: `min_test_level <=
    /// max_test_level`, `test_level` between them, budgets
    /// 1..=600 minutes.
    pub fn validate(&self) -> Result<(), String> {
        if let (Some(min), Some(max)) = (self.min_test_level, self.max_test_level) {
            if min > max {
                return Err(format!(
                    "min test level {} is above max test level {}",
                    min.as_str(),
                    max.as_str()
                ));
            }
        }
        if let Some(level) = self.test_level {
            if let Some(min) = self.min_test_level.filter(|min| level < *min) {
                return Err(format!(
                    "test level {} is below min test level {}",
                    level.as_str(),
                    min.as_str()
                ));
            }
            if let Some(max) = self.max_test_level.filter(|max| level > *max) {
                return Err(format!(
                    "test level {} is above max test level {}",
                    level.as_str(),
                    max.as_str()
                ));
            }
        }
        let budgets = [
            ("hotfix", self.budgets.hotfix),
            ("change-only", self.budgets.change_only),
            ("affected", self.budgets.affected),
            ("full", self.budgets.full),
            ("final verification", self.budgets.final_verification),
        ];
        for (name, minutes) in budgets {
            if let Some(minutes) = minutes.filter(|minutes| {
                !(TEST_BUDGET_MIN_MINUTES..=TEST_BUDGET_MAX_MINUTES).contains(minutes)
            }) {
                return Err(format!(
                    "{name} budget {minutes} min is outside {TEST_BUDGET_MIN_MINUTES}..{TEST_BUDGET_MAX_MINUTES} minutes"
                ));
            }
        }
        if let Some(multiple) = self.over_budget_multiple.filter(|multiple| {
            !(OVER_BUDGET_MULTIPLE_MIN..=OVER_BUDGET_MULTIPLE_MAX).contains(multiple)
        }) {
            return Err(format!(
                "over-budget multiple {multiple} is outside {OVER_BUDGET_MULTIPLE_MIN}..{OVER_BUDGET_MULTIPLE_MAX}"
            ));
        }
        check_step_limit("no-output limit", self.no_output_minutes)?;
        check_step_limit("command limit", self.command_limit_minutes)?;
        Ok(())
    }
}

/// A no-output or per-command limit in minutes, checked: 0 (off) up to
/// [`CHECK_STEP_LIMIT_MAX_MINUTES`].
fn check_step_limit(name: &str, minutes: Option<u32>) -> Result<(), String> {
    match minutes {
        Some(minutes) if minutes > CHECK_STEP_LIMIT_MAX_MINUTES => Err(format!(
            "{name} {minutes} min is outside 0..{CHECK_STEP_LIMIT_MAX_MINUTES} minutes (0 = off)"
        )),
        _ => Ok(()),
    }
}

/// Testing presets offered when a plan is created (`sambl plan create
/// --preset`, the create-plan dialog). A preset only writes explicit values
/// into the plan's testing layer at creation; they stay editable in Plan
/// settings, and the plan does not remember the preset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum PlanPreset {
    /// Writes nothing: the plan follows Settings and its workspace, which
    /// are the built-in defaults until changed there.
    Normal,
    /// Hotfix level only, full suites after landing, no real-agent checks,
    /// 5 minute budget.
    Hotfix,
    /// At least affected, full suites and e2e before landing.
    Careful,
    /// Full level for every stage (min and max full), full suites and e2e
    /// before landing, real-agent checks every stage.
    Release,
}

impl PlanPreset {
    pub const ALL: [PlanPreset; 4] = [
        PlanPreset::Normal,
        PlanPreset::Hotfix,
        PlanPreset::Careful,
        PlanPreset::Release,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PlanPreset::Normal => "normal",
            PlanPreset::Hotfix => "hotfix",
            PlanPreset::Careful => "careful",
            PlanPreset::Release => "release",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|preset| preset.as_str() == text)
    }

    /// One line, for pickers and `--help`.
    pub fn description(self) -> &'static str {
        match self {
            PlanPreset::Normal => "Settings and workspace defaults (built-in: change only per stage, full + e2e before landing)",
            PlanPreset::Hotfix => "Hotfix level only, full suites after landing, no real-agent checks, 5 min budget",
            PlanPreset::Careful => "At least affected per stage, full + e2e before landing",
            PlanPreset::Release => "Full per stage, full + e2e before landing, real-agent checks every stage",
        }
    }

    /// The plan layer the preset writes.
    pub fn testing(self) -> TestingSettings {
        match self {
            PlanPreset::Normal => TestingSettings::default(),
            PlanPreset::Hotfix => TestingSettings {
                test_level: Some(TestLevel::Hotfix),
                max_test_level: Some(TestLevel::Hotfix),
                final_verification: FinalVerification {
                    mode: Some(FinalVerificationMode::FullSuites),
                    when: Some(FinalVerificationWhen::AfterLanding),
                    ..Default::default()
                },
                real_agent_checks: Some(RealAgentChecks::Never),
                budgets: TestBudgets {
                    hotfix: Some(5),
                    ..Default::default()
                },
                ..Default::default()
            },
            PlanPreset::Careful => TestingSettings {
                test_level: Some(TestLevel::Affected),
                min_test_level: Some(TestLevel::Affected),
                final_verification: FinalVerification {
                    mode: Some(FinalVerificationMode::FullSuitesE2e),
                    when: Some(FinalVerificationWhen::BeforeLanding),
                    ..Default::default()
                },
                ..Default::default()
            },
            PlanPreset::Release => TestingSettings {
                test_level: Some(TestLevel::Full),
                min_test_level: Some(TestLevel::Full),
                max_test_level: Some(TestLevel::Full),
                final_verification: FinalVerification {
                    mode: Some(FinalVerificationMode::FullSuitesE2e),
                    when: Some(FinalVerificationWhen::BeforeLanding),
                    ..Default::default()
                },
                real_agent_checks: Some(RealAgentChecks::EveryStage),
                ..Default::default()
            },
        }
    }
}

/// Where an effective testing value comes from.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, JsonSchema,
)]
#[serde(rename_all = "kebab-case")]
pub enum TestingSource {
    BuiltIn,
    /// The daemon-wide settings.
    Settings,
    Workspace,
    Plan,
    Stage,
    /// Raised at worker done because the diff touched a risky path of the
    /// workspace knowledge (attempts only).
    RiskyPaths,
}

impl TestingSource {
    pub fn as_str(self) -> &'static str {
        match self {
            TestingSource::BuiltIn => "built-in",
            TestingSource::Settings => "settings",
            TestingSource::Workspace => "workspace",
            TestingSource::Plan => "plan",
            TestingSource::Stage => "stage",
            TestingSource::RiskyPaths => "risky-paths",
        }
    }

    /// Display suffix: "built-in default", "from workspace".
    pub fn label(self) -> &'static str {
        match self {
            TestingSource::BuiltIn => "built-in default",
            TestingSource::Settings => "from settings",
            TestingSource::Workspace => "from workspace",
            TestingSource::Plan => "from plan",
            TestingSource::Stage => "from stage",
            TestingSource::RiskyPaths => "raised for risky paths",
        }
    }
}

/// An effective value and the layer that set it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Sourced<T> {
    pub value: T,
    pub source: TestingSource,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EffectiveTestBudgets {
    pub hotfix: Sourced<u32>,
    pub change_only: Sourced<u32>,
    pub affected: Sourced<u32>,
    pub full: Sourced<u32>,
    pub final_verification: Sourced<u32>,
}

impl EffectiveTestBudgets {
    /// Minutes a stage at `level` may test before it is over budget.
    pub fn level(&self, level: TestLevel) -> Sourced<u32> {
        match level {
            TestLevel::Hotfix => self.hotfix,
            TestLevel::ChangeOnly => self.change_only,
            TestLevel::Affected => self.affected,
            TestLevel::Full => self.full,
        }
    }
}

/// Every testing value resolved through the chain, with its source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct EffectiveTesting {
    pub test_level: Sourced<TestLevel>,
    pub min_test_level: Sourced<TestLevel>,
    pub max_test_level: Sourced<TestLevel>,
    pub final_verification_mode: Sourced<FinalVerificationMode>,
    pub final_verification_when: Sourced<FinalVerificationWhen>,
    /// Older daemons leave it out: the built-in default.
    #[serde(default = "built_in_final_verification_scope")]
    pub final_verification_scope: Sourced<FinalVerificationScope>,
    pub real_agent_checks: Sourced<RealAgentChecks>,
    pub budgets: EffectiveTestBudgets,
    /// Older daemons leave it out: the built-in default.
    #[serde(default = "built_in_over_budget_multiple")]
    pub over_budget_multiple: Sourced<u32>,
    /// Minutes a check command may print nothing (0 = off). Older daemons
    /// leave it out: the built-in default.
    #[serde(default = "built_in_no_output_minutes")]
    pub no_output_minutes: Sourced<u32>,
    /// Minutes a check command may run (0 = off).
    #[serde(default = "built_in_command_limit_minutes")]
    pub command_limit_minutes: Sourced<u32>,
}

fn built_in(get: impl Fn(&TestingSettings) -> Option<u32>) -> Sourced<u32> {
    Sourced {
        value: get(&BUILT_IN_TESTING).expect("built-in testing sets every value"),
        source: TestingSource::BuiltIn,
    }
}

fn built_in_final_verification_scope() -> Sourced<FinalVerificationScope> {
    Sourced {
        value: BUILT_IN_TESTING
            .final_verification
            .scope
            .expect("built-in testing sets every value"),
        source: TestingSource::BuiltIn,
    }
}

fn built_in_over_budget_multiple() -> Sourced<u32> {
    built_in(|testing| testing.over_budget_multiple)
}

fn built_in_no_output_minutes() -> Sourced<u32> {
    built_in(|testing| testing.no_output_minutes)
}

fn built_in_command_limit_minutes() -> Sourced<u32> {
    built_in(|testing| testing.command_limit_minutes)
}

/// Resolve testing values over `layers`, ordered from the least specific
/// (after the built-in defaults) to the most specific. Each value comes from
/// the last layer that sets it. Then the level range is made consistent:
/// when `min > max`, the bound set by the less specific layer yields to the
/// other (a plan's max hotfix beats a workspace's min affected), and a
/// `test_level` outside the range becomes the bound it crossed, with that
/// bound's source. Stages add their layer (`TestingSource::Stage`) here.
pub fn resolve_testing(layers: &[(TestingSource, &TestingSettings)]) -> EffectiveTesting {
    fn pick<T: Copy>(
        layers: &[(TestingSource, &TestingSettings)],
        get: impl Fn(&TestingSettings) -> Option<T>,
    ) -> Sourced<T> {
        layers
            .iter()
            .rev()
            .find_map(|(source, layer)| {
                get(layer).map(|value| Sourced {
                    value,
                    source: *source,
                })
            })
            .unwrap_or_else(|| Sourced {
                value: get(&BUILT_IN_TESTING).expect("built-in testing sets every value"),
                source: TestingSource::BuiltIn,
            })
    }
    let mut min = pick(layers, |layer| layer.min_test_level);
    let mut max = pick(layers, |layer| layer.max_test_level);
    if min.value > max.value {
        if min.source > max.source {
            max = min;
        } else {
            min = max;
        }
    }
    let mut level = pick(layers, |layer| layer.test_level);
    if level.value < min.value {
        level = min;
    } else if level.value > max.value {
        level = max;
    }
    EffectiveTesting {
        test_level: level,
        min_test_level: min,
        max_test_level: max,
        final_verification_mode: pick(layers, |layer| layer.final_verification.mode),
        final_verification_when: pick(layers, |layer| layer.final_verification.when),
        final_verification_scope: pick(layers, |layer| layer.final_verification.scope),
        real_agent_checks: pick(layers, |layer| layer.real_agent_checks),
        budgets: EffectiveTestBudgets {
            hotfix: pick(layers, |layer| layer.budgets.hotfix),
            change_only: pick(layers, |layer| layer.budgets.change_only),
            affected: pick(layers, |layer| layer.budgets.affected),
            full: pick(layers, |layer| layer.budgets.full),
            final_verification: pick(layers, |layer| layer.budgets.final_verification),
        },
        over_budget_multiple: pick(layers, |layer| layer.over_budget_multiple),
        no_output_minutes: pick(layers, |layer| layer.no_output_minutes),
        command_limit_minutes: pick(layers, |layer| layer.command_limit_minutes),
    }
}

/// A plan's effective testing values: built-in -> global settings ->
/// its workspace (`None` = no workspace record yet) -> the plan.
pub fn effective_testing(
    global: &crate::GlobalSettings,
    workspace: Option<&crate::WorkspaceSettings>,
    plan: &crate::PlanSettings,
) -> EffectiveTesting {
    let mut layers = vec![(TestingSource::Settings, &global.testing)];
    if let Some(workspace) = workspace {
        layers.push((TestingSource::Workspace, &workspace.testing));
    }
    layers.push((TestingSource::Plan, &plan.testing));
    resolve_testing(&layers)
}

/// Longest `test_level_reason` a stage takes, in characters.
pub const TEST_LEVEL_REASON_MAX: usize = 200;

/// Who set a stage's test level: the user (UI, or the CLI outside a Sambl
/// pane) or an agent. Agents stay within the plan's level range; the user
/// may pick any level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "role", rename_all = "kebab-case")]
pub enum TestLevelSetter {
    User,
    Agent { agent_id: crate::AgentId },
}

/// A stage's test level choice as a whole, as `StageEdited` carries it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct StageTestLevel {
    /// `None` = the plan's effective default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<TestLevel>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub set_by: Option<TestLevelSetter>,
}

/// The level an attempt runs at, fixed when it starts: a later stage edit
/// only affects the next attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AttemptTestLevel {
    pub level: TestLevel,
    /// `Stage` when the stage set it, else the plan chain's source;
    /// `RiskyPaths` once worker done raised it.
    pub source: TestingSource,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    /// The risky-path matches that raised it (`source: RiskyPaths`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub risky: Vec<crate::RiskyMatch>,
}

impl AttemptTestLevel {
    /// The level a stage runs at: its own when set (whatever the plan's
    /// range: agents are held to it when they set it, the user is not), else
    /// the plan's effective default.
    pub fn of(stage: &crate::Stage, plan: &EffectiveTesting) -> Self {
        match stage.test_level {
            Some(level) => AttemptTestLevel {
                level,
                source: TestingSource::Stage,
                reason: stage.test_level_reason.clone(),
                risky: Vec::new(),
            },
            None => AttemptTestLevel {
                level: plan.test_level.value,
                source: plan.test_level.source,
                reason: stage.test_level_reason.clone(),
                risky: Vec::new(),
            },
        }
    }
}

/// Normalise a test level reason to one trimmed line; refuse one over
/// [`TEST_LEVEL_REASON_MAX`] characters.
pub fn normalize_test_level_reason(reason: &str) -> Result<String, String> {
    let line = reason.split_whitespace().collect::<Vec<_>>().join(" ");
    let length = line.chars().count();
    if length > TEST_LEVEL_REASON_MAX {
        return Err(format!(
            "test level reason is {length} characters; keep it to one line of at most {TEST_LEVEL_REASON_MAX}"
        ));
    }
    Ok(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{GlobalSettings, PlanSettings, WorkspaceSettings};

    #[test]
    fn stage_level_wins_over_the_plan_default_and_reasons_are_one_line() {
        let plan = effective_testing(&GlobalSettings::default(), None, &PlanSettings::default());
        let mut stage: crate::Stage = serde_json::from_value(serde_json::json!({
            "id": "stage-1", "kind": "implementor", "title": "t", "status": "queued",
            "progress": 0.0, "done_items": 0, "total_items": 0, "owner": null,
            "gate": false, "proposed_by": "human", "accepted": true,
        }))
        .unwrap();
        assert_eq!(stage.test_level, None);
        assert_eq!(
            AttemptTestLevel::of(&stage, &plan),
            AttemptTestLevel {
                level: TestLevel::ChangeOnly,
                source: TestingSource::BuiltIn,
                reason: String::new(),
                risky: Vec::new(),
            }
        );
        stage.test_level = Some(TestLevel::Full);
        stage.test_level_reason = "touches migrations".into();
        stage.test_level_set_by = Some(TestLevelSetter::Agent {
            agent_id: crate::AgentId("agent-1".into()),
        });
        let fixed = AttemptTestLevel::of(&stage, &plan);
        assert_eq!(fixed.level, TestLevel::Full);
        assert_eq!(fixed.source, TestingSource::Stage);
        let json = serde_json::to_value(&stage).unwrap();
        assert_eq!(json["test_level"], "full");
        assert_eq!(json["test_level_reason"], "touches migrations");
        assert_eq!(
            json["test_level_set_by"],
            serde_json::json!({"role": "agent", "agent_id": "agent-1"})
        );
        assert_eq!(
            serde_json::to_value(TestLevelSetter::User).unwrap(),
            serde_json::json!({"role": "user"})
        );

        assert_eq!(
            normalize_test_level_reason("  docs only\n  change ").unwrap(),
            "docs only change"
        );
        assert!(normalize_test_level_reason(&"x".repeat(TEST_LEVEL_REASON_MAX)).is_ok());
        assert!(
            normalize_test_level_reason(&"x".repeat(TEST_LEVEL_REASON_MAX + 1))
                .unwrap_err()
                .contains("one line")
        );
    }

    fn level(level: TestLevel) -> TestingSettings {
        TestingSettings {
            test_level: Some(level),
            ..Default::default()
        }
    }

    #[test]
    fn presets_write_valid_plan_layers() {
        assert!(PlanPreset::Normal.testing().is_unset());
        for preset in PlanPreset::ALL {
            preset.testing().validate().unwrap();
            assert_eq!(
                PlanPreset::parse(&preset.as_str().to_uppercase()),
                Some(preset)
            );
        }
        assert_eq!(PlanPreset::parse("yolo"), None);
        // Hotfix beats a workspace asking for more.
        let workspace = WorkspaceSettings {
            testing: TestingSettings {
                min_test_level: Some(TestLevel::Affected),
                ..Default::default()
            },
            ..Default::default()
        };
        let plan = PlanSettings {
            testing: PlanPreset::Hotfix.testing(),
            ..Default::default()
        };
        let hotfix = effective_testing(&GlobalSettings::default(), Some(&workspace), &plan);
        assert_eq!(hotfix.test_level.value, TestLevel::Hotfix);
        assert_eq!(hotfix.max_test_level.value, TestLevel::Hotfix);
        assert_eq!(hotfix.min_test_level.value, TestLevel::Hotfix);
        assert_eq!(hotfix.budgets.hotfix.value, 5);
        assert_eq!(
            hotfix.final_verification_when.value,
            FinalVerificationWhen::AfterLanding
        );
        let plan = PlanSettings {
            testing: PlanPreset::Careful.testing(),
            ..Default::default()
        };
        let careful = effective_testing(&GlobalSettings::default(), None, &plan);
        assert_eq!(careful.test_level.value, TestLevel::Affected);
        assert_eq!(careful.min_test_level.value, TestLevel::Affected);
        assert_eq!(careful.max_test_level.source, TestingSource::BuiltIn);
        let plan = PlanSettings {
            testing: PlanPreset::Release.testing(),
            ..Default::default()
        };
        let release = effective_testing(&GlobalSettings::default(), Some(&workspace), &plan);
        for level in [
            release.test_level,
            release.min_test_level,
            release.max_test_level,
        ] {
            assert_eq!(level.value, TestLevel::Full);
            assert_eq!(level.source, TestingSource::Plan);
        }
        assert_eq!(
            release.final_verification_mode.value,
            FinalVerificationMode::FullSuitesE2e
        );
        assert_eq!(
            release.final_verification_when.value,
            FinalVerificationWhen::BeforeLanding
        );
        assert_eq!(release.real_agent_checks.value, RealAgentChecks::EveryStage);
    }

    #[test]
    fn unset_everywhere_resolves_to_the_built_in_defaults() {
        let effective =
            effective_testing(&GlobalSettings::default(), None, &PlanSettings::default());
        let built_in = |value| Sourced {
            value,
            source: TestingSource::BuiltIn,
        };
        assert_eq!(effective.test_level, built_in(TestLevel::ChangeOnly));
        assert_eq!(effective.min_test_level, built_in(TestLevel::Hotfix));
        assert_eq!(effective.max_test_level, built_in(TestLevel::Full));
        assert_eq!(
            effective.final_verification_mode.value,
            FinalVerificationMode::FullSuitesE2e
        );
        assert_eq!(
            effective.final_verification_when.value,
            FinalVerificationWhen::BeforeLanding
        );
        assert_eq!(
            effective.real_agent_checks.value,
            RealAgentChecks::FinalOnly
        );
        let minutes: Vec<u32> = TestLevel::ALL
            .into_iter()
            .map(|level| effective.budgets.level(level).value)
            .collect();
        assert_eq!(minutes, [5, 15, 30, 60]);
        assert_eq!(
            effective.budgets.final_verification,
            Sourced {
                value: 120,
                source: TestingSource::BuiltIn
            }
        );
    }

    #[test]
    fn each_layer_overrides_the_one_above_and_reports_its_source() {
        let global = level(TestLevel::Hotfix);
        let workspace = level(TestLevel::Affected);
        let plan = level(TestLevel::Full);
        let resolve =
            |layers: &[(TestingSource, &TestingSettings)]| resolve_testing(layers).test_level;
        assert_eq!(
            resolve(&[(TestingSource::Settings, &global)]),
            Sourced {
                value: TestLevel::Hotfix,
                source: TestingSource::Settings
            }
        );
        assert_eq!(
            resolve(&[
                (TestingSource::Settings, &global),
                (TestingSource::Workspace, &workspace)
            ]),
            Sourced {
                value: TestLevel::Affected,
                source: TestingSource::Workspace
            }
        );
        assert_eq!(
            resolve(&[
                (TestingSource::Settings, &global),
                (TestingSource::Workspace, &workspace),
                (TestingSource::Plan, &plan)
            ]),
            Sourced {
                value: TestLevel::Full,
                source: TestingSource::Plan
            }
        );
        // The stage hook: a stage layer beats the plan.
        let stage = level(TestLevel::Hotfix);
        assert_eq!(
            resolve(&[(TestingSource::Plan, &plan), (TestingSource::Stage, &stage)]),
            Sourced {
                value: TestLevel::Hotfix,
                source: TestingSource::Stage
            }
        );
    }

    #[test]
    fn unset_values_fall_through_per_field() {
        let global = GlobalSettings {
            testing: TestingSettings {
                real_agent_checks: Some(RealAgentChecks::Never),
                budgets: TestBudgets {
                    full: Some(90),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..GlobalSettings::default()
        };
        let workspace = WorkspaceSettings {
            testing: TestingSettings {
                final_verification: FinalVerification {
                    when: Some(FinalVerificationWhen::AfterLanding),
                    mode: None,
                    scope: None,
                },
                ..Default::default()
            },
            ..WorkspaceSettings::default()
        };
        let plan = PlanSettings {
            testing: TestingSettings {
                budgets: TestBudgets {
                    hotfix: Some(7),
                    ..Default::default()
                },
                ..Default::default()
            },
            ..PlanSettings::default()
        };
        let effective = effective_testing(&global, Some(&workspace), &plan);
        assert_eq!(effective.test_level.source, TestingSource::BuiltIn);
        assert_eq!(
            effective.real_agent_checks,
            Sourced {
                value: RealAgentChecks::Never,
                source: TestingSource::Settings
            }
        );
        assert_eq!(
            effective.final_verification_when,
            Sourced {
                value: FinalVerificationWhen::AfterLanding,
                source: TestingSource::Workspace
            }
        );
        assert_eq!(
            effective.final_verification_mode.source,
            TestingSource::BuiltIn
        );
        assert_eq!(
            effective.budgets.full,
            Sourced {
                value: 90,
                source: TestingSource::Settings
            }
        );
        assert_eq!(
            effective.budgets.hotfix,
            Sourced {
                value: 7,
                source: TestingSource::Plan
            }
        );
        assert_eq!(effective.budgets.affected.source, TestingSource::BuiltIn);
    }

    #[test]
    fn level_range_conflicts_go_to_the_more_specific_layer() {
        // Workspace floor affected, plan ceiling hotfix: the plan wins.
        let workspace = TestingSettings {
            min_test_level: Some(TestLevel::Affected),
            ..Default::default()
        };
        let plan = TestingSettings {
            max_test_level: Some(TestLevel::Hotfix),
            ..Default::default()
        };
        let effective = resolve_testing(&[
            (TestingSource::Workspace, &workspace),
            (TestingSource::Plan, &plan),
        ]);
        let hotfix_from_plan = Sourced {
            value: TestLevel::Hotfix,
            source: TestingSource::Plan,
        };
        assert_eq!(effective.min_test_level, hotfix_from_plan);
        assert_eq!(effective.max_test_level, hotfix_from_plan);
        // The built-in change-only level is above the ceiling: clamped to it.
        assert_eq!(effective.test_level, hotfix_from_plan);

        // A plan floor lifts the inherited level.
        let careful = TestingSettings {
            min_test_level: Some(TestLevel::Affected),
            ..Default::default()
        };
        let effective = resolve_testing(&[(TestingSource::Plan, &careful)]);
        assert_eq!(
            effective.test_level,
            Sourced {
                value: TestLevel::Affected,
                source: TestingSource::Plan
            }
        );
        assert_eq!(effective.max_test_level.source, TestingSource::BuiltIn);
    }

    #[test]
    fn validation_rejects_inverted_ranges_and_out_of_range_budgets() {
        assert!(TestingSettings::default().validate().is_ok());
        assert!(BUILT_IN_TESTING.validate().is_ok());
        let inverted = TestingSettings {
            min_test_level: Some(TestLevel::Full),
            max_test_level: Some(TestLevel::Affected),
            ..Default::default()
        };
        assert_eq!(
            inverted.validate().unwrap_err(),
            "min test level full is above max test level affected"
        );
        let equal = TestingSettings {
            test_level: Some(TestLevel::Hotfix),
            max_test_level: Some(TestLevel::Hotfix),
            ..Default::default()
        };
        assert!(equal.validate().is_ok());
        let above = TestingSettings {
            test_level: Some(TestLevel::Full),
            max_test_level: Some(TestLevel::Affected),
            ..Default::default()
        };
        assert!(above
            .validate()
            .unwrap_err()
            .contains("above max test level"));
        let below = TestingSettings {
            test_level: Some(TestLevel::Hotfix),
            min_test_level: Some(TestLevel::Affected),
            ..Default::default()
        };
        assert!(below
            .validate()
            .unwrap_err()
            .contains("below min test level"));
        for (minutes, ok) in [(0, false), (1, true), (600, true), (601, false)] {
            let budgets = TestingSettings {
                budgets: TestBudgets {
                    final_verification: Some(minutes),
                    ..Default::default()
                },
                ..Default::default()
            };
            assert_eq!(budgets.validate().is_ok(), ok, "{minutes} minutes");
        }
        let zero = TestingSettings {
            budgets: TestBudgets {
                change_only: Some(0),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            zero.validate().unwrap_err(),
            "change-only budget 0 min is outside 1..600 minutes"
        );
    }

    #[test]
    fn wire_names_and_round_trip() {
        let settings = TestingSettings {
            test_level: Some(TestLevel::ChangeOnly),
            min_test_level: Some(TestLevel::Hotfix),
            max_test_level: Some(TestLevel::Full),
            final_verification: FinalVerification {
                mode: Some(FinalVerificationMode::FullSuitesE2e),
                when: Some(FinalVerificationWhen::AfterLanding),
                ..Default::default()
            },
            real_agent_checks: Some(RealAgentChecks::EveryStage),
            budgets: TestBudgets {
                final_verification: Some(120),
                ..Default::default()
            },
            over_budget_multiple: Some(4),
            no_output_minutes: Some(45),
            command_limit_minutes: Some(0),
        };
        let json = serde_json::to_value(settings).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "test_level": "change-only",
                "min_test_level": "hotfix",
                "max_test_level": "full",
                "final_verification": {"mode": "full-suites-e2e", "when": "after-landing"},
                "real_agent_checks": "every-stage",
                "budgets": {"final_verification": 120},
                "over_budget_multiple": 4,
                "no_output_minutes": 45,
                "command_limit_minutes": 0,
            })
        );
        assert_eq!(
            serde_json::from_value::<TestingSettings>(json).unwrap(),
            settings
        );
        assert_eq!(
            serde_json::to_string(&TestingSettings::default()).unwrap(),
            "{}"
        );
        for level in TestLevel::ALL {
            assert_eq!(TestLevel::parse(level.as_str()), Some(level));
            assert_eq!(
                serde_json::to_value(level).unwrap(),
                serde_json::Value::from(level.as_str())
            );
        }
        for mode in FinalVerificationMode::ALL {
            assert_eq!(
                serde_json::to_value(mode).unwrap(),
                serde_json::Value::from(mode.as_str())
            );
        }
        for checks in RealAgentChecks::ALL {
            assert_eq!(
                serde_json::to_value(checks).unwrap(),
                serde_json::Value::from(checks.as_str())
            );
        }
        assert_eq!(TestLevel::parse("change_only"), Some(TestLevel::ChangeOnly));
        assert_eq!(TestLevel::parse("medium"), None);
    }

    #[test]
    fn check_step_limits_layer_like_the_other_values() {
        let effective = resolve_testing(&[]);
        assert_eq!(
            effective.no_output_minutes,
            Sourced {
                value: 20,
                source: TestingSource::BuiltIn
            }
        );
        assert_eq!(effective.command_limit_minutes.value, 0);
        let workspace = TestingSettings {
            no_output_minutes: Some(40),
            command_limit_minutes: Some(90),
            ..Default::default()
        };
        let plan = TestingSettings {
            no_output_minutes: Some(0),
            ..Default::default()
        };
        let effective = resolve_testing(&[
            (TestingSource::Workspace, &workspace),
            (TestingSource::Plan, &plan),
        ]);
        assert_eq!(
            effective.no_output_minutes,
            Sourced {
                value: 0,
                source: TestingSource::Plan
            }
        );
        assert_eq!(
            effective.command_limit_minutes,
            Sourced {
                value: 90,
                source: TestingSource::Workspace
            }
        );
        // Older daemons leave them out of the effective values.
        let mut json = serde_json::to_value(effective).unwrap();
        json.as_object_mut().unwrap().remove("no_output_minutes");
        json.as_object_mut()
            .unwrap()
            .remove("command_limit_minutes");
        let old: EffectiveTesting = serde_json::from_value(json).unwrap();
        assert_eq!(old.no_output_minutes.value, 20);
        assert_eq!(old.command_limit_minutes.source, TestingSource::BuiltIn);
        // 0 is off; above a day is refused.
        assert!(plan.validate().is_ok());
        let long = TestingSettings {
            command_limit_minutes: Some(CHECK_STEP_LIMIT_MAX_MINUTES + 1),
            ..Default::default()
        };
        assert_eq!(
            long.validate().unwrap_err(),
            "command limit 1441 min is outside 0..1440 minutes (0 = off)"
        );
    }

    #[test]
    fn a_command_takes_its_own_limits_from_a_leading_annotation() {
        assert_eq!(
            split_command_limits("  npx ng test --watch=false "),
            Ok((CommandLimits::default(), "npx ng test --watch=false"))
        );
        // Shell brackets and other leading brackets are commands.
        for plain in ["[ -f x ] && make", "[sambl-x] y", "[samblno-output=1] y"] {
            assert_eq!(
                split_command_limits(plain),
                Ok((CommandLimits::default(), plain))
            );
        }
        assert_eq!(
            split_command_limits("[sambl no-output=60 command-limit=90]  npx ng test"),
            Ok((
                CommandLimits {
                    no_output_minutes: Some(60),
                    command_limit_minutes: Some(90),
                },
                "npx ng test"
            ))
        );
        assert_eq!(
            split_command_limits("[Sambl command-limit=0] e2e.mjs {changed_files}"),
            Ok((
                CommandLimits {
                    no_output_minutes: None,
                    command_limit_minutes: Some(0),
                },
                "e2e.mjs {changed_files}"
            ))
        );
        let limits = CommandLimits {
            no_output_minutes: Some(60),
            command_limit_minutes: Some(90),
        };
        assert_eq!(limits.annotation(), "[sambl no-output=60 command-limit=90]");
        assert_eq!(
            split_command_limits(&format!("{} x", limits.annotation())),
            Ok((limits, "x"))
        );
        assert_eq!(
            limits.describe(),
            "stopped after 60 min without output, stopped after 90 min in all"
        );

        let error = |command: &str| split_command_limits(command).unwrap_err();
        assert!(error("[sambl timeout=5] x").starts_with("unknown limit 'timeout'"));
        assert!(error("[sambl no-output=5 x").starts_with("the limits annotation has no closing ]"));
        assert!(error("[sambl no-output] x").starts_with("bad limit 'no-output'"));
        assert_eq!(
            error("[sambl no-output=5m] x"),
            "bad no-output '5m': whole minutes, 0 = off"
        );
        assert_eq!(
            error("[sambl no-output=-1] x"),
            "bad no-output '-1': whole minutes, 0 = off"
        );
        assert_eq!(
            error("[sambl no-output=1 no-output=2] x"),
            "no-output is given twice"
        );
        assert!(error("[sambl] x").starts_with("the limits annotation sets no limit"));
        assert!(error("[sambl inputs=] x").starts_with("bad input ''"));
        assert!(error("[sambl inputs=a,,b] x").starts_with("bad input ''"));
        assert!(error("[sambl inputs=../x] x").starts_with("bad input '../x'"));
        assert!(error("[sambl inputs=C:/x] x").starts_with("bad input 'C:/x'"));
        assert!(error("[sambl inputs=/x] x").starts_with("bad input '/x'"));
        assert!(error("[sambl inputs=a\\b] x").starts_with("bad input 'a\\b'"));
        assert!(error("[sambl inputs=area:u|i] x").starts_with("bad input 'area:u|i'"));
        assert_eq!(
            error("[sambl inputs=a inputs=b] x"),
            "inputs is given twice"
        );
        assert_eq!(
            error("[sambl no-output=5]  "),
            "no command after the limits annotation"
        );
        assert_eq!(
            error("[sambl command-limit=5000] x"),
            "command limit 5000 min is outside 0..1440 minutes (0 = off)"
        );

        // A test-commands entry refuses a bad one, naming the command.
        let entry = TestCommands {
            full: vec!["[sambl no-ouput=60] npx ng test".into()],
            ..Default::default()
        };
        assert!(entry.normalized().unwrap_err().starts_with(
            "full test command `[sambl no-ouput=60] npx ng test`: unknown limit 'no-ouput'"
        ));
        let entry = TestCommands {
            full: vec!["[sambl no-output=60] npx ng test".into()],
            ..Default::default()
        };
        assert_eq!(entry.normalized().unwrap(), entry);
    }

    #[test]
    fn a_command_is_marked_light_by_a_bare_light_in_its_annotation() {
        assert_eq!(
            parse_command_annotation("[sambl light] cargo fmt --all -- --check"),
            Ok((
                CommandAnnotation {
                    light: true,
                    ..CommandAnnotation::default()
                },
                "cargo fmt --all -- --check"
            ))
        );
        // With inputs and limits, in any order and case; the other forms
        // drop it.
        let (marks, bare) =
            parse_command_annotation("[sambl inputs=area:export LIGHT no-output=5] node x.mjs")
                .unwrap();
        assert_eq!(bare, "node x.mjs");
        assert!(marks.light);
        assert_eq!(marks.inputs, ["area:export"]);
        assert_eq!(marks.limits.no_output_minutes, Some(5));
        assert_eq!(
            split_command_annotation("[sambl light inputs=a/] y"),
            Ok((CommandLimits::default(), vec!["a/".to_string()], "y"))
        );
        assert_eq!(
            split_command_limits("[sambl light] y"),
            Ok((CommandLimits::default(), "y"))
        );
        // Unmarked and plain commands are not light.
        assert!(!parse_command_annotation("cargo fmt").unwrap().0.light);
        assert!(
            !parse_command_annotation("[sambl no-output=5] x")
                .unwrap()
                .0
                .light
        );
        let error = |command: &str| parse_command_annotation(command).unwrap_err();
        assert_eq!(error("[sambl light light] x"), "light is given twice");
        assert!(error("[sambl light=yes] x").starts_with("unknown limit 'light'"));
        assert!(error("[sambl lite] x").starts_with("bad limit 'lite'"));
        assert_eq!(
            error("[sambl light]"),
            "no command after the limits annotation"
        );
        let entry = TestCommands {
            change_only: vec!["[sambl light] cargo fmt --all -- --check".into()],
            ..Default::default()
        };
        assert_eq!(entry.normalized().unwrap(), entry);
    }

    #[test]
    fn an_annotation_declares_what_a_command_needs_in_the_cloud() {
        let (marks, bare) = parse_command_annotation(
            "[sambl services=postgres,postgis images=postgres:15-alpine,ghcr.io/o/i@sha256:ab repos=web,tools/dev credentials=PAY_TEST_KEY history long no-output=30] npm run test:db",
        )
        .unwrap();
        assert_eq!(bare, "npm run test:db");
        assert_eq!(marks.limits.no_output_minutes, Some(30));
        assert_eq!(
            marks.cloud,
            CloudNeeds {
                services: vec!["postgres".into(), "postgis".into()],
                images: vec!["postgres:15-alpine".into(), "ghcr.io/o/i@sha256:ab".into()],
                repos: vec!["web".into(), "tools/dev".into()],
                secrets: vec!["PAY_TEST_KEY".into()],
                history: true,
                long: true,
                windows: false,
            }
        );
        // A cloud need alone is an annotation; local runs keep the bare command.
        assert_eq!(
            split_command_limits("[sambl windows] build.cmd"),
            Ok((CommandLimits::default(), "build.cmd"))
        );
        let error = |command: &str| parse_command_annotation(command).unwrap_err();
        assert_eq!(error("[sambl long long] x"), "long is given twice");
        assert_eq!(error("[sambl repos=a repos=b] x"), "repos is given twice");
        assert!(error("[sambl credentials=A-B] x").starts_with("bad credentials 'A-B'"));
        assert!(error("[sambl images=] x").starts_with("bad images ''"));
    }

    #[test]
    fn test_commands_take_up_to_2000_characters_and_briefs_cut_them() {
        let long = format!("npx vitest run {}", "x".repeat(TEST_COMMAND_MAX - 15));
        assert_eq!(long.chars().count(), TEST_COMMAND_MAX);
        let entry = TestCommands {
            affected: vec![long.clone()],
            ..Default::default()
        };
        assert_eq!(entry.normalized().unwrap(), entry);
        let entry = TestCommands {
            affected: vec![format!("{long}y")],
            ..Default::default()
        };
        assert_eq!(
            entry.normalized().unwrap_err(),
            "affected has a test command of 2001 characters; the limit is 2000 (as for sambl check run --commands): move the long part into a script in the repo"
        );
        // Shown whole up to 300 characters, else cut with its length.
        let short = "cargo test -p sambl-wire";
        assert_eq!(shown_command(short), (short.to_string(), None));
        let (shown, cut) = shown_command(&long);
        assert_eq!(cut, Some(TEST_COMMAND_MAX));
        assert_eq!(shown.chars().count(), TEST_COMMAND_SHOWN);
        assert!(
            shown.starts_with("npx vitest run xxx") && shown.ends_with("x…"),
            "{shown}"
        );
        let exact = "y".repeat(TEST_COMMAND_SHOWN);
        assert_eq!(shown_command(&exact), (exact.clone(), None));
    }

    #[test]
    fn legacy_settings_load_with_testing_unset() {
        let global: GlobalSettings =
            serde_json::from_str(r#"{"default_cli":"claude","auto_accept_stages":true}"#).unwrap();
        assert!(global.testing.is_unset());
        let plan: PlanSettings = serde_json::from_str(
            r#"{"granularity":"balanced","worker_assignment":"fresh","start_policy":"auto"}"#,
        )
        .unwrap();
        assert!(plan.testing.is_unset());
        let workspace: WorkspaceSettings =
            serde_json::from_str(r#"{"workspace_id":"root:c:/w","base_branches":[]}"#).unwrap();
        assert!(workspace.testing.is_unset());
        // Unset testing is left out, so old readers see the old shape.
        assert!(!serde_json::to_string(&plan).unwrap().contains("testing"));
        assert!(!serde_json::to_string(&global).unwrap().contains("testing"));
    }
}
