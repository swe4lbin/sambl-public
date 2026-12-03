//! What a push of a branch would run: a small line-based reader of GitHub
//! Actions workflows (no YAML dependency), plus the Prisma migration check of
//! a landing preview. Files are read from a commit with `git show`, so a
//! branch's own copy decides. Nothing here fetches or writes.

use sambl_wire::{PendingMigration, PushTrigger, TriggerClass};
use std::path::Path;

/// Stdout of a successful git command.
fn git(repo: &Path, args: &[&str]) -> Option<String> {
    let _running = crate::repo_watch::git_starting(args).ok()?;
    let out = crate::worktrees::quiet_command("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// `path` as committed at `rev`.
pub fn show(repo: &Path, rev: &str, path: &str) -> Option<String> {
    git(repo, &["show", &format!("{rev}:{path}")])
}

/// Workflow files (`.github/workflows/*.yml|*.yaml`) at `rev`.
pub fn workflow_files(repo: &Path, rev: &str) -> Vec<String> {
    git(repo, &["ls-tree", "--name-only", rev, ".github/workflows/"])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|path| path.ends_with(".yml") || path.ends_with(".yaml"))
        .map(str::to_string)
        .collect()
}

/// CI and hosting configs that deploy on push but aren't analysed.
pub fn other_ci_configs(repo: &Path, rev: &str) -> Vec<String> {
    const OTHER: [&str; 5] = [
        "vercel.json",
        "netlify.toml",
        ".gitlab-ci.yml",
        "azure-pipelines.yml",
        "bitbucket-pipelines.yml",
    ];
    git(repo, &["ls-tree", "--name-only", rev])
        .unwrap_or_default()
        .lines()
        .map(str::trim)
        .filter(|name| OTHER.contains(name))
        .map(|name| format!("{name} (present, not analysed)"))
        .collect()
}

/// A push-triggered workflow at `rev` and its text.
pub struct Triggered {
    pub trigger: PushTrigger,
    pub text: String,
}

/// Every workflow at `rev` that a push of `branch` triggers, classified.
pub fn push_triggers(repo: &Path, rev: &str, branch: &str) -> Vec<Triggered> {
    workflow_files(repo, rev)
        .into_iter()
        .filter_map(|file| {
            let text = show(repo, rev, &file)?;
            let trigger = analyse(&file, &text, branch)?;
            Some(Triggered { trigger, text })
        })
        .collect()
}

/// Whether a trigger may deploy: classified deploy, or not classified.
pub fn may_deploy(trigger: &PushTrigger) -> bool {
    trigger.class != TriggerClass::Ci
}

// -- Line reader ------------------------------------------------------------

/// One meaningful line: comment stripped, indentation measured.
#[derive(Debug, Clone)]
struct Line {
    /// 1-based line number.
    no: usize,
    indent: usize,
    text: String,
}

fn lines(text: &str) -> Vec<Line> {
    text.lines()
        .enumerate()
        .filter_map(|(i, raw)| {
            let stripped = strip_comment(raw);
            let trimmed = stripped.trim();
            if trimmed.is_empty() || trimmed == "---" {
                return None;
            }
            Some(Line {
                no: i + 1,
                indent: raw.len() - raw.trim_start().len(),
                text: trimmed.to_string(),
            })
        })
        .collect()
}

/// `raw` without a `#` comment (a `#` at the start or after whitespace,
/// outside quotes).
fn strip_comment(raw: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev = ' ';
    for (i, c) in raw.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '\'' || c == '"' => quote = Some(c),
            None if c == '#' && prev.is_whitespace() => return &raw[..i],
            None => {}
        }
        prev = c;
    }
    raw
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    for q in ['"', '\''] {
        if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// `key: value` of a mapping line (`value` may be empty).
fn key_value(text: &str) -> Option<(&str, &str)> {
    let text = text.strip_prefix("- ").unwrap_or(text).trim_start();
    let mut quote: Option<char> = None;
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if (c == '\'' || c == '"') && i == 0 => quote = Some(c),
            None if c == ':' => {
                let rest = &text[i + 1..];
                if rest.is_empty() || rest.starts_with(' ') || rest.starts_with('\t') {
                    return Some((unquote(&text[..i]), rest.trim()));
                }
            }
            None if c == '[' || c == '{' => return None,
            None => {}
        }
    }
    None
}

/// The lines nested under `lines[at]` (deeper indentation).
fn children(lines: &[Line], at: usize) -> &[Line] {
    let indent = lines[at].indent;
    let end = lines[at + 1..]
        .iter()
        .position(|line| line.indent <= indent)
        .map_or(lines.len(), |n| at + 1 + n);
    &lines[at + 1..end]
}

/// Minimal flow-style YAML: `[a, b]`, `{k: v}`, scalars.
#[derive(Debug, Clone, PartialEq)]
enum Flow {
    Scalar(String),
    List(Vec<Flow>),
    Map(Vec<(String, Flow)>),
}

impl Flow {
    fn parse(text: &str) -> Flow {
        let chars: Vec<char> = text.trim().chars().collect();
        let mut at = 0;
        Self::value(&chars, &mut at)
    }

    fn value(chars: &[char], at: &mut usize) -> Flow {
        Self::skip_ws(chars, at);
        match chars.get(*at) {
            Some('[') => {
                *at += 1;
                let mut items = Vec::new();
                loop {
                    Self::skip_ws(chars, at);
                    match chars.get(*at) {
                        None => break,
                        Some(']') => {
                            *at += 1;
                            break;
                        }
                        Some(',') => *at += 1,
                        _ => items.push(Self::value(chars, at)),
                    }
                }
                Flow::List(items)
            }
            Some('{') => {
                *at += 1;
                let mut entries = Vec::new();
                loop {
                    Self::skip_ws(chars, at);
                    match chars.get(*at) {
                        None => break,
                        Some('}') => {
                            *at += 1;
                            break;
                        }
                        Some(',') => *at += 1,
                        _ => {
                            let key = Self::scalar(chars, at, true);
                            Self::skip_ws(chars, at);
                            let value = if chars.get(*at) == Some(&':') {
                                *at += 1;
                                Self::value(chars, at)
                            } else {
                                Flow::Scalar(String::new())
                            };
                            entries.push((key, value));
                        }
                    }
                }
                Flow::Map(entries)
            }
            _ => Flow::Scalar(Self::scalar(chars, at, false)),
        }
    }

    fn scalar(chars: &[char], at: &mut usize, key: bool) -> String {
        Self::skip_ws(chars, at);
        if let Some(&q) = chars.get(*at).filter(|c| **c == '"' || **c == '\'') {
            *at += 1;
            let start = *at;
            while chars.get(*at).is_some_and(|c| *c != q) {
                *at += 1;
            }
            let out: String = chars[start..(*at).min(chars.len())].iter().collect();
            *at += 1;
            return out;
        }
        let start = *at;
        while let Some(c) = chars.get(*at) {
            if matches!(c, ',' | ']' | '}') || (key && *c == ':') {
                break;
            }
            *at += 1;
        }
        chars[start..*at]
            .iter()
            .collect::<String>()
            .trim()
            .to_string()
    }

    fn skip_ws(chars: &[char], at: &mut usize) {
        while chars.get(*at).is_some_and(|c| c.is_whitespace()) {
            *at += 1;
        }
    }

    fn strings(&self) -> Vec<String> {
        match self {
            Flow::Scalar(s) if s.is_empty() => Vec::new(),
            Flow::Scalar(s) => vec![s.clone()],
            Flow::List(items) => items.iter().flat_map(Flow::strings).collect(),
            Flow::Map(_) => Vec::new(),
        }
    }

    fn get(&self, key: &str) -> Option<&Flow> {
        match self {
            Flow::Map(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
}

// -- Push triggers ------------------------------------------------------------

/// How a workflow's `on:` treats pushes.
#[derive(Debug, Clone, PartialEq)]
enum PushSpec {
    /// No push trigger.
    None,
    /// Every branch push.
    Any,
    Filtered {
        branches: Option<Vec<String>>,
        branches_ignore: Option<Vec<String>>,
        /// `tags`/`tags-ignore` present: without a branch filter, branch
        /// pushes don't trigger.
        tags: bool,
    },
}

impl PushSpec {
    fn triggers(&self, branch: &str) -> bool {
        match self {
            PushSpec::None => false,
            PushSpec::Any => true,
            PushSpec::Filtered {
                branches,
                branches_ignore,
                tags,
            } => match (branches, branches_ignore) {
                (Some(patterns), _) => filter_matches(patterns, branch),
                (None, Some(patterns)) => !patterns.iter().any(|p| glob(p, branch)),
                (None, None) => !tags,
            },
        }
    }

    fn from_flow(push: &Flow) -> PushSpec {
        match push {
            Flow::Map(_) => {
                let list = |key: &str| push.get(key).map(Flow::strings);
                let spec = PushSpec::Filtered {
                    branches: list("branches"),
                    branches_ignore: list("branches-ignore"),
                    tags: push.get("tags").is_some() || push.get("tags-ignore").is_some(),
                };
                spec.normalized()
            }
            _ => PushSpec::Any,
        }
    }

    fn normalized(self) -> PushSpec {
        match self {
            PushSpec::Filtered {
                branches: None,
                branches_ignore: None,
                tags: false,
            } => PushSpec::Any,
            other => other,
        }
    }
}

/// GitHub's ordered include/`!exclude` branch filter.
fn filter_matches(patterns: &[String], branch: &str) -> bool {
    let mut matched = false;
    for pattern in patterns {
        match pattern.strip_prefix('!') {
            Some(negated) => {
                if glob(negated, branch) {
                    matched = false;
                }
            }
            None => {
                if glob(pattern, branch) {
                    matched = true;
                }
            }
        }
    }
    matched
}

/// Filter glob: `**` matches anything, `*` anything but `/`, `?` one
/// character other than `/`.
fn glob(pattern: &str, text: &str) -> bool {
    fn go(p: &[char], t: &[char]) -> bool {
        match p.first() {
            None => t.is_empty(),
            Some('*') if p.get(1) == Some(&'*') => (0..=t.len()).any(|n| go(&p[2..], &t[n..])),
            Some('*') => {
                for n in 0..=t.len() {
                    if go(&p[1..], &t[n..]) {
                        return true;
                    }
                    if t.get(n) == Some(&'/') {
                        break;
                    }
                }
                false
            }
            Some('?') => t.first().is_some_and(|c| *c != '/') && go(&p[1..], &t[1..]),
            Some(c) => t.first() == Some(c) && go(&p[1..], &t[1..]),
        }
    }
    let p: Vec<char> = unquote(pattern).chars().collect();
    let t: Vec<char> = text.chars().collect();
    go(&p, &t)
}

/// The `on:` line index and how it treats pushes.
fn push_spec(lines: &[Line]) -> (Option<usize>, PushSpec) {
    let Some(at) = lines.iter().position(|line| {
        line.indent == 0
            && key_value(&line.text).is_some_and(|(key, _)| key == "on" || key == "true")
    }) else {
        return (None, PushSpec::None);
    };
    let (_, value) = key_value(&lines[at].text).unwrap_or_default();
    if !value.is_empty() {
        let spec = match Flow::parse(value) {
            Flow::Scalar(event) => {
                if event == "push" {
                    PushSpec::Any
                } else {
                    PushSpec::None
                }
            }
            list @ Flow::List(_) => {
                if list.strings().iter().any(|event| event == "push") {
                    PushSpec::Any
                } else {
                    PushSpec::None
                }
            }
            map @ Flow::Map(_) => map.get("push").map_or(PushSpec::None, PushSpec::from_flow),
        };
        return (Some(at), spec);
    }
    let block = children(lines, at);
    let Some(level) = block.first().map(|line| line.indent) else {
        return (Some(at), PushSpec::None);
    };
    for (i, line) in block.iter().enumerate() {
        if line.indent != level {
            continue;
        }
        if let Some(item) = line.text.strip_prefix("- ") {
            if unquote(item) == "push" {
                return (Some(at), PushSpec::Any);
            }
            continue;
        }
        let Some((key, value)) = key_value(&line.text) else {
            continue;
        };
        if key != "push" {
            continue;
        }
        if !value.is_empty() && value != "null" && value != "~" {
            return (Some(at), PushSpec::from_flow(&Flow::parse(value)));
        }
        return (Some(at), push_filters(block, i));
    }
    (Some(at), PushSpec::None)
}

/// The block-style filters under `push:` (`block[at]`).
fn push_filters(block: &[Line], at: usize) -> PushSpec {
    let filters = children(block, at);
    let Some(level) = filters.first().map(|line| line.indent) else {
        return PushSpec::Any;
    };
    let mut branches = None;
    let mut branches_ignore = None;
    let mut tags = false;
    for (i, line) in filters.iter().enumerate() {
        if line.indent != level {
            continue;
        }
        let Some((key, value)) = key_value(&line.text) else {
            continue;
        };
        let values = || -> Vec<String> {
            if !value.is_empty() {
                return Flow::parse(value).strings();
            }
            children(filters, i)
                .iter()
                .filter_map(|item| item.text.strip_prefix('-'))
                .map(|item| unquote(item).to_string())
                .collect()
        };
        match key {
            "branches" => branches = Some(values()),
            "branches-ignore" => branches_ignore = Some(values()),
            "tags" | "tags-ignore" => tags = true,
            _ => {}
        }
    }
    PushSpec::Filtered {
        branches,
        branches_ignore,
        tags,
    }
    .normalized()
}

// -- Classification -------------------------------------------------------------

const DEPLOY_PHRASES: [&str; 6] = [
    "appleboy/ssh-action",
    "aws-actions/",
    "azure/webapps-deploy",
    "firebase deploy",
    "docker push",
    "environment: production",
];
const DEPLOY_TOOLS: [&str; 8] = [
    "vercel", "netlify", "flyctl", "railway", "kubectl", "ssh", "scp", "rsync",
];
const CI_WORDS: [&str; 14] = [
    "test",
    "lint",
    "check",
    "build",
    "ci",
    "typecheck",
    "tsc",
    "clippy",
    "fmt",
    "format",
    "pytest",
    "jest",
    "vitest",
    "coverage",
];

fn tokens(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|token| !token.is_empty())
        .map(str::to_string)
        .collect()
}

fn deploy_signal(text: &str) -> bool {
    let lower = text.to_lowercase();
    // `cargo build --release` is a build flag, not a release.
    let lower = lower.replace("--release", "");
    DEPLOY_PHRASES.iter().any(|phrase| lower.contains(phrase))
        || tokens(&lower).iter().any(|token| {
            ["deploy", "release", "publish"]
                .iter()
                .any(|word| token.starts_with(word))
                || token == "production"
                || token == "prod"
                || DEPLOY_TOOLS.contains(&token.as_str())
        })
}

fn ci_signal(text: &str) -> bool {
    let lower = text.to_lowercase().replace("npm ci", "npm install");
    // `actions/checkout` is in nearly every workflow.
    tokens(&lower).iter().any(|token| {
        token != "checkout"
            && CI_WORDS
                .iter()
                .any(|word| token == word || (word.len() > 3 && token.starts_with(word)))
    })
}

/// A workflow's push trigger for `branch`, classified; `None` when a push of
/// `branch` doesn't run it.
pub fn analyse(file: &str, text: &str, branch: &str) -> Option<PushTrigger> {
    let lines = lines(text);
    let (on_at, spec) = push_spec(&lines);
    if !spec.triggers(branch) {
        return None;
    }
    let on_block: Vec<usize> = on_at
        .map(|at| {
            std::iter::once(lines[at].no)
                .chain(children(&lines, at).iter().map(|line| line.no))
                .collect()
        })
        .unwrap_or_default();
    let body: Vec<&Line> = lines
        .iter()
        .filter(|line| !on_block.contains(&line.no))
        .collect();
    let base_name = file.rsplit('/').next().unwrap_or(file);
    let name = lines
        .iter()
        .find(|line| line.indent == 0 && key_value(&line.text).is_some_and(|(k, _)| k == "name"))
        .and_then(|line| key_value(&line.text).map(|(_, v)| unquote(v).to_string()))
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| base_name.to_string());
    let evidence = |line: &Line| format!("{file}:{}: {}", line.no, line.text);
    let (class, evidence) = if let Some(line) = body.iter().find(|line| deploy_signal(&line.text)) {
        (TriggerClass::Deploy, evidence(line))
    } else if deploy_signal(base_name.trim_end_matches(".yml").trim_end_matches(".yaml")) {
        (
            TriggerClass::Deploy,
            format!("{file}: file name {base_name}"),
        )
    } else if let Some(line) = body.iter().find(|line| ci_signal(&line.text)) {
        (TriggerClass::Ci, evidence(line))
    } else {
        let on = on_at.map_or_else(|| format!("{file}: on push"), |at| evidence(&lines[at]));
        (TriggerClass::Unknown, on)
    };
    Some(PushTrigger {
        file: file.to_string(),
        name,
        class,
        evidence,
    })
}

// -- Prisma migrations ------------------------------------------------------------

const PRISMA_DEPLOY: &str = "prisma migrate deploy";

/// Whether `path` is `**/prisma/migrations/<dir>/migration.sql`.
pub fn is_prisma_migration(path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    parts.len() >= 4
        && parts[parts.len() - 1] == "migration.sql"
        && parts[parts.len() - 3] == "migrations"
        && parts[parts.len() - 4] == "prisma"
}

/// Prisma migrations added in `base...plan`.
pub fn added_prisma_migrations(repo: &Path, base: &str, plan: &str) -> Vec<String> {
    git(
        repo,
        &[
            "diff",
            "--name-only",
            "--diff-filter=A",
            &format!("{base}...{plan}"),
        ],
    )
    .unwrap_or_default()
    .lines()
    .map(str::trim)
    .filter(|path| is_prisma_migration(path))
    .map(str::to_string)
    .collect()
}

/// npm/pnpm/yarn script names a command line runs.
fn script_refs(text: &str) -> Vec<String> {
    const NOT_SCRIPTS: [&str; 12] = [
        "install", "i", "ci", "add", "exec", "dlx", "x", "remove", "config", "set", "prune",
        "rebuild",
    ];
    let words: Vec<&str> = text
        .split(|c: char| c.is_whitespace() || matches!(c, '&' | ';' | '|' | '"' | '\'' | '`'))
        .filter(|word| !word.is_empty())
        .collect();
    let mut refs = Vec::new();
    for (i, word) in words.iter().enumerate() {
        if !matches!(*word, "npm" | "pnpm" | "yarn" | "bun") {
            continue;
        }
        // Skip flags such as `--prefix api` or `-w`.
        let mut next = i + 1;
        while let Some(flag) = words.get(next).filter(|w| w.starts_with('-')) {
            next += if matches!(*flag, "--prefix" | "--filter" | "-C" | "--cwd" | "--dir") {
                2
            } else {
                1
            };
        }
        let Some(verb) = words.get(next) else {
            continue;
        };
        let script = match *verb {
            "run" | "run-script" => words.get(next + 1).copied(),
            "start" | "test" | "t" if *word == "npm" => {
                Some(if *verb == "start" { "start" } else { "test" })
            }
            verb if *word != "npm" && !NOT_SCRIPTS.contains(&verb) => Some(verb),
            _ => None,
        };
        if let Some(script) = script.filter(|s| !s.starts_with('-')) {
            refs.push(script.to_string());
        }
    }
    refs
}

/// `package.json` scripts reachable from `start` (with pre/post hooks)
/// whose body runs `prisma migrate deploy`: `(script, body)`.
fn script_applying(
    scripts: &serde_json::Map<String, serde_json::Value>,
    start: &[String],
) -> Option<(String, String)> {
    let mut queue: Vec<String> = start.to_vec();
    let mut seen = Vec::new();
    while let Some(name) = queue.pop() {
        if seen.contains(&name) || seen.len() > 64 {
            continue;
        }
        seen.push(name.clone());
        for hook in [format!("pre{name}"), name.clone(), format!("post{name}")] {
            let Some(body) = scripts.get(&hook).and_then(|v| v.as_str()) else {
                continue;
            };
            if body.contains(PRISMA_DEPLOY) {
                return Some((hook, body.to_string()));
            }
            queue.extend(script_refs(body));
        }
    }
    None
}

/// Where a push of the base applies Prisma migrations: a triggered workflow
/// running `prisma migrate deploy`, or a `package.json` script, `Dockerfile`
/// or `Procfile` it invokes that does. Files are read at `rev`.
pub fn prisma_applied_by(
    repo: &Path,
    rev: &str,
    triggered: &[Triggered],
    migrations: &[String],
) -> Option<String> {
    // Package roots: the repo root and each migration's package.
    let mut dirs = vec![String::new()];
    for path in migrations {
        let parts: Vec<&str> = path.split('/').collect();
        let dir = parts[..parts.len() - 4].join("/");
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    let at = |dir: &str, name: &str| {
        if dir.is_empty() {
            name.to_string()
        } else {
            format!("{dir}/{name}")
        }
    };
    let packages: Vec<(String, serde_json::Map<String, serde_json::Value>)> = dirs
        .iter()
        .filter_map(|dir| {
            let path = at(dir, "package.json");
            let json: serde_json::Value = serde_json::from_str(&show(repo, rev, &path)?).ok()?;
            Some((path, json.get("scripts")?.as_object()?.clone()))
        })
        .collect();
    let via_scripts = |origin: &str, text: &str| -> Option<String> {
        let refs = script_refs(text);
        if refs.is_empty() {
            return None;
        }
        packages.iter().find_map(|(path, scripts)| {
            let (script, body) = script_applying(scripts, &refs)?;
            Some(format!("{origin} → {path} scripts.{script}: {body}"))
        })
    };
    let check_file = |path: &str| -> Option<String> {
        let text = show(repo, rev, path)?;
        text.lines().enumerate().find_map(|(i, line)| {
            let origin = format!("{path}:{}: {}", i + 1, line.trim());
            if line.contains(PRISMA_DEPLOY) {
                Some(origin)
            } else {
                via_scripts(&origin, line)
            }
        })
    };
    for workflow in triggered {
        let file = &workflow.trigger.file;
        let lower = workflow.text.to_lowercase();
        for line in lines(&workflow.text) {
            let origin = format!("{file}:{}: {}", line.no, line.text);
            if line.text.contains(PRISMA_DEPLOY) {
                return Some(origin);
            }
            if let Some(found) = via_scripts(&origin, &line.text) {
                return Some(found);
            }
        }
        if lower.contains("docker") {
            let mut dockerfiles: Vec<String> =
                dirs.iter().map(|dir| at(dir, "Dockerfile")).collect();
            for line in workflow.text.lines() {
                let words: Vec<&str> = line.split_whitespace().collect();
                for pair in words.windows(2) {
                    if matches!(pair[0], "-f" | "--file" | "file:") {
                        dockerfiles.push(unquote(pair[1]).trim_start_matches("./").to_string());
                    }
                }
            }
            if let Some(found) = dockerfiles.iter().find_map(|path| check_file(path)) {
                return Some(format!("{file} builds {found}"));
            }
        }
        if ["heroku", "dokku", "procfile"]
            .iter()
            .any(|word| lower.contains(word))
        {
            if let Some(found) = dirs.iter().find_map(|dir| check_file(&at(dir, "Procfile"))) {
                return Some(format!("{file} deploys {found}"));
            }
        }
    }
    None
}

/// Pending Prisma migrations of a landing and the warning, if any.
pub fn pending_prisma(
    repo: &Path,
    base: &str,
    plan: &str,
    base_branch: &str,
    triggered: &[Triggered],
) -> (Vec<PendingMigration>, Option<String>) {
    let added = added_prisma_migrations(repo, base, plan);
    if added.is_empty() {
        return (Vec::new(), None);
    }
    let applied_by = prisma_applied_by(repo, plan, triggered, &added);
    let names: Vec<&str> = added
        .iter()
        .map(|path| {
            let parts: Vec<&str> = path.split('/').collect();
            parts[parts.len() - 2]
        })
        .collect();
    let warning = applied_by.is_none().then(|| {
        let what = format!(
            "{} new migration{} ({})",
            added.len(),
            if added.len() == 1 { "" } else { "s" },
            names.join(", ")
        );
        if triggered.is_empty() {
            format!(
                "{what}; no workflow runs on a push of {base_branch}, so nothing applies them. Apply them to the target database yourself."
            )
        } else {
            format!(
                "{what}; the deploy workflow has no prisma migrate step. Apply them to the target database yourself."
            )
        }
    });
    let pending = added
        .into_iter()
        .map(|path| PendingMigration {
            tool: "prisma".into(),
            path,
            applied_by: applied_by.clone(),
        })
        .collect();
    (pending, warning)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn class(text: &str, branch: &str) -> Option<TriggerClass> {
        analyse(".github/workflows/w.yml", text, branch).map(|t| t.class)
    }

    #[test]
    fn push_forms_and_branch_filters() {
        let any = "on: push\njobs:\n  a:\n    steps:\n      - run: npm test\n";
        assert_eq!(class(any, "main"), Some(TriggerClass::Ci));
        let list = "on: [pull_request, push]\njobs:\n  a:\n    steps:\n      - run: make it\n";
        assert_eq!(class(list, "x"), Some(TriggerClass::Unknown));
        let pr_only = "on: [pull_request]\njobs: {}\n";
        assert_eq!(class(pr_only, "main"), None);
        let block = "\"on\":\n  push:\n    branches:\n      - master\n      - 'release/**'\n  pull_request:\njobs:\n  deploy:\n    runs-on: x\n";
        assert_eq!(class(block, "master"), Some(TriggerClass::Deploy));
        assert_eq!(class(block, "release/1.2/x"), Some(TriggerClass::Deploy));
        assert_eq!(class(block, "dev"), None);
        let flow = "on:\n  push:\n    branches: [ main, 'feature/*', '!feature/skip' ]\n";
        assert!(class(flow, "main").is_some());
        assert!(class(flow, "feature/a").is_some());
        assert!(class(flow, "feature/a/b").is_none(), "* stops at /");
        assert!(class(flow, "feature/skip").is_none(), "negated");
        let ignore = "on:\n  push:\n    branches-ignore: [dev, 'wip/**']\n";
        assert!(class(ignore, "main").is_some());
        assert!(class(ignore, "wip/x/y").is_none());
        let tags_only = "on:\n  push:\n    tags:\n      - 'v*'\n  workflow_dispatch:\njobs:\n  publish:\n    steps: []\n";
        assert_eq!(
            class(tags_only, "main"),
            None,
            "tags-only push filters don't count"
        );
        let paths_only = "on:\n  push:\n    paths: ['src/**']\n";
        assert!(class(paths_only, "main").is_some());
        let bare = "on:\n  push:\n  workflow_dispatch:\n";
        assert!(class(bare, "anything").is_some());
        let item = "on:\n  - push\n";
        assert!(class(item, "anything").is_some());
        let flow_map = "on: {push: {branches: [prod]}}\n";
        assert!(class(flow_map, "prod").is_some());
        assert!(class(flow_map, "main").is_none());
    }

    #[test]
    fn deploy_heuristics_and_evidence() {
        let acme_web = "name: CI/CD\non:\n  push:\n    branches: [ master ]\njobs:\n  build:\n    runs-on: ubuntu-latest\n    steps:\n      - uses: actions/checkout@v4\n      - uses: appleboy/ssh-action@v1.0.3\n        with:\n          script: pm2 restart all\n";
        let trigger = analyse(".github/workflows/main.yml", acme_web, "master").unwrap();
        assert_eq!(trigger.class, TriggerClass::Deploy);
        assert_eq!(trigger.name, "CI/CD");
        assert_eq!(
            trigger.evidence,
            ".github/workflows/main.yml:10: - uses: appleboy/ssh-action@v1.0.3"
        );
        let env = "on: push\njobs:\n  a:\n    environment: production\n";
        assert_eq!(class(env, "main"), Some(TriggerClass::Deploy));
        let rust = "on: push\njobs:\n  a:\n    steps:\n      - run: cargo build --release\n";
        assert_eq!(class(rust, "main"), Some(TriggerClass::Ci));
        let comment = "on: push # deploy later\njobs:\n  a:\n    steps:\n      - run: ./go.sh\n";
        assert_eq!(class(comment, "main"), Some(TriggerClass::Unknown));
        let by_name = analyse(".github/workflows/deploy.yml", "on: push\n", "main").unwrap();
        assert_eq!(by_name.class, TriggerClass::Deploy);
        assert!(by_name.evidence.contains("file name deploy.yml"));
    }

    #[test]
    fn script_refs_and_migration_paths() {
        assert_eq!(
            script_refs("npm run build && npm start"),
            vec!["build", "start"]
        );
        assert_eq!(script_refs("pnpm --filter api deploy"), vec!["deploy"]);
        assert_eq!(
            script_refs("yarn install --frozen-lockfile"),
            Vec::<String>::new()
        );
        assert_eq!(script_refs("npm ci"), Vec::<String>::new());
        assert!(is_prisma_migration(
            "prisma/migrations/2026_init/migration.sql"
        ));
        assert!(is_prisma_migration(
            "apps/api/prisma/migrations/x/migration.sql"
        ));
        assert!(!is_prisma_migration(
            "prisma/migrations/migration_lock.toml"
        ));
        assert!(!is_prisma_migration("prisma/schema.prisma"));
    }
}
