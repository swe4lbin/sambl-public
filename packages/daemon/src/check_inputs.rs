//! The paths a check command reads, for reuse by input (`verify_reuse`).
//!
//! A test command may declare them in its annotation, `[sambl
//! inputs=packages/ui/,Cargo.lock,area:rust] <command>`
//! (`sambl_wire::split_command_annotation`); `area:<name>` is looked up in
//! the command's repo's `scripts/check-areas.json` ([`AREAS_FILE`], the file
//! the path guards read too, so guards and reuse cannot disagree). A check
//! gives each path its Git id in the tree it checks ([`fill_inputs`]): a
//! folder's tree id, a file's blob id, a digest of the files a pattern
//! matches, "-" for nothing there. They come from one `git ls-tree -r -t`
//! per repo ([`list_tree`]) of the same tree the whole-tree key uses (a
//! stage check's work tree, uncommitted and untracked files included; a
//! Verify plan check's HEAD after the merge), so no file is hashed twice.
//! A path no listing can answer (an unknown area, a repo Git cannot list)
//! leaves the command without ids: it keys on whole trees, as before.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use sambl_wire::{CheckCommand, CheckInput, CheckStepKind};
use sha2::{Digest, Sha256};

use crate::verify_reuse::RepoNow;

/// Where `area:<name>` inputs are looked up, in the command's repo.
pub(crate) const AREAS_FILE: &str = "scripts/check-areas.json";
/// Inputs a reused step names before "and N more".
const INPUTS_SHOWN: usize = 6;

/// The paths of a tree with their Git ids: folders (tree ids) and files
/// (blob ids), repo-relative with forward slashes.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Listing {
    /// Path -> (is a folder, id).
    paths: HashMap<String, (bool, String)>,
}

impl Listing {
    /// From `git ls-tree -r -t -z` output.
    pub(crate) fn parse(out: &[u8]) -> Listing {
        let mut paths = HashMap::new();
        for record in out.split(|byte| *byte == 0) {
            let record = String::from_utf8_lossy(record);
            // "<mode> <type> <id>\t<path>"
            let Some((head, path)) = record.split_once('\t') else {
                continue;
            };
            let mut parts = head.split(' ');
            let (Some(_), Some(kind), Some(id)) = (parts.next(), parts.next(), parts.next()) else {
                continue;
            };
            paths.insert(path.to_string(), (kind == "tree", id.to_string()));
        }
        Listing { paths }
    }

    /// The id of input `pattern` (relative to this tree): a folder's tree
    /// id ("dir/" or "dir"), a file's blob id, for a pattern with `*` or
    /// `?` a digest of the files it matches ([`pattern_matches`]), "-" when
    /// nothing is there.
    pub(crate) fn input_id(&self, pattern: &str) -> String {
        if !pattern.ends_with('/') && pattern.contains(['*', '?']) {
            let mut matched: Vec<(&String, &String)> = self
                .paths
                .iter()
                .filter(|(path, (folder, _))| !folder && pattern_matches(pattern, path))
                .map(|(path, (_, id))| (path, id))
                .collect();
            if matched.is_empty() {
                return "-".into();
            }
            matched.sort();
            let mut hash = Sha256::new();
            for (path, id) in matched {
                hash.update(format!("{path} {id}\n").as_bytes());
            }
            let digest: String = hash
                .finalize()
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect();
            return format!("g{}", &digest[..40]);
        }
        self.paths
            .get(pattern.trim_end_matches('/'))
            .map_or_else(|| "-".into(), |(_, id)| id.clone())
    }
}

/// Every path of `tree` in the repo at `dir`: one `git ls-tree -r -t`.
/// Runs Git: keep it off the daemon lock where the caller can.
pub(crate) fn list_tree(dir: &Path, tree: &str) -> Result<Listing, String> {
    let out = crate::worktrees::quiet_command("git")
        .arg("-C")
        .arg(dir)
        .args(["ls-tree", "-r", "-t", "-z", "--full-tree", tree])
        .output()
        .map_err(|error| format!("spawn git: {error}"))?;
    if !out.status.success() {
        return Err(format!(
            "git ls-tree failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    Ok(Listing::parse(&out.stdout))
}

/// List each known tree of `repos` ([`list_tree`]) from its dir in `dirs`
/// (rel, path), unless listed already. A repo Git cannot list stays
/// unlisted: its commands key on whole trees.
pub(crate) fn list_repos(repos: &mut [RepoNow], dirs: &[(String, PathBuf)]) {
    for now in repos.iter_mut() {
        if now.entries.is_some() {
            continue;
        }
        let (Some(tree), Some((_, dir))) = (
            now.tree.as_deref(),
            dirs.iter().find(|(repo, _)| *repo == now.repo),
        ) else {
            continue;
        };
        match list_tree(dir, tree) {
            Ok(listing) => now.entries = Some(Arc::new(listing)),
            Err(error) => {
                tracing::info!(repo = %now.repo, %error, "no tree listing for reuse by inputs");
            }
        }
    }
}

/// Whether `path` matches input `pattern` as `scripts/check-areas.json`
/// reads it: `dir/` covers everything below it, `*` and `?` match within a
/// path segment, `**` across segments (`**/` also none), anything else is
/// the one path.
pub(crate) fn pattern_matches(pattern: &str, path: &str) -> bool {
    if let Some(dir) = pattern.strip_suffix('/') {
        return path.len() > dir.len()
            && path.starts_with(dir)
            && path.as_bytes()[dir.len()] == b'/';
    }
    fn glob(pattern: &[u8], path: &[u8]) -> bool {
        match pattern {
            [] => path.is_empty(),
            [b'*', b'*', b'/', rest @ ..] => {
                glob(rest, path)
                    || (0..path.len()).any(|at| path[at] == b'/' && glob(rest, &path[at + 1..]))
            }
            [b'*', b'*', rest @ ..] => (0..=path.len()).any(|at| glob(rest, &path[at..])),
            [b'*', rest @ ..] => {
                let segment = path
                    .iter()
                    .position(|byte| *byte == b'/')
                    .unwrap_or(path.len());
                (0..=segment).any(|at| glob(rest, &path[at..]))
            }
            [b'?', rest @ ..] => {
                path.first().is_some_and(|byte| *byte != b'/') && glob(rest, &path[1..])
            }
            [byte, rest @ ..] => path.first() == Some(byte) && glob(rest, &path[1..]),
        }
    }
    glob(pattern.as_bytes(), path.as_bytes())
}

/// The inputs a command declares, each `area:<name>` replaced by the paths
/// `areas_file` gives it. An area it does not give (or no such file) stays
/// as it is and keys the command on whole trees ([`fill_inputs`]). Ids are
/// left empty.
pub(crate) fn resolve_inputs(declared: &[String], areas_file: &Path) -> Vec<CheckInput> {
    let mut areas: Option<serde_json::Value> = None;
    let mut out: Vec<CheckInput> = Vec::new();
    let mut push = |path: &str| {
        if !out.iter().any(|known| known.path == path) {
            out.push(CheckInput {
                path: path.to_string(),
                id: String::new(),
            });
        }
    };
    for input in declared {
        let Some(name) = input.strip_prefix("area:") else {
            push(input);
            continue;
        };
        let areas = areas.get_or_insert_with(|| {
            std::fs::read_to_string(areas_file)
                .ok()
                .and_then(|text| serde_json::from_str(&text).ok())
                .unwrap_or(serde_json::Value::Null)
        });
        let paths: Option<Vec<&str>> = areas
            .get(name)
            .and_then(|area| area.as_array())
            .and_then(|list| list.iter().map(|path| path.as_str()).collect());
        match paths {
            Some(paths) if !paths.is_empty() => paths.into_iter().for_each(&mut push),
            _ => push(input),
        }
    }
    out
}

/// Give the declared inputs of `steps` their ids in `repos` (each repo's
/// listing). A step's paths are relative to its repo; for a command at the
/// root of a multi-repo workspace they start with the repo they are in. A
/// step with an input no listing answers gets no ids at all (whole trees).
pub(crate) fn fill_inputs(steps: &mut [CheckCommand], repos: &[RepoNow]) {
    for step in steps.iter_mut() {
        if step.kind != CheckStepKind::Test || step.inputs.is_empty() {
            continue;
        }
        let ids: Option<Vec<String>> = step
            .inputs
            .iter()
            .map(|input| input_id_in(&step.repo, &input.path, repos))
            .collect();
        let ids = ids.unwrap_or_else(|| vec![String::new(); step.inputs.len()]);
        for (input, id) in step.inputs.iter_mut().zip(ids) {
            input.id = id;
        }
    }
}

/// The id of input `path` of a command in `repo` ("" = at the root).
fn input_id_in(repo: &str, path: &str, repos: &[RepoNow]) -> Option<String> {
    if path.starts_with("area:") {
        return None;
    }
    let (now, rel) = if !repo.is_empty() || repos.iter().any(|now| now.repo.is_empty()) {
        (repos.iter().find(|now| now.repo == repo)?, path)
    } else {
        repos.iter().find_map(|now| {
            let rest = path.strip_prefix(now.repo.as_str())?;
            match rest {
                "" | "/" => Some((now, "")),
                _ => rest.strip_prefix('/').map(|rest| (now, rest)),
            }
        })?
    };
    if rel.is_empty() {
        return now.tree.clone();
    }
    Some(now.entries.as_ref()?.input_id(rel))
}

/// Whether `step` keys its reuse on its declared inputs: it has some, all
/// with ids.
pub(crate) fn by_inputs(step: &CheckCommand) -> bool {
    !step.inputs.is_empty() && step.inputs.iter().all(|input| !input.id.is_empty())
}

/// Whether any test step of `steps` declares inputs (so its repos need a
/// listing).
pub(crate) fn wanted(steps: &[CheckCommand]) -> bool {
    steps
        .iter()
        .any(|step| step.kind == CheckStepKind::Test && !step.inputs.is_empty())
}

/// "packages/ui, packages/wire and 3 more": the inputs a reused step names.
pub(crate) fn named(step: &CheckCommand) -> String {
    let names: Vec<&str> = step
        .inputs
        .iter()
        .map(|input| input.path.trim_end_matches('/'))
        .collect();
    if names.len() <= INPUTS_SHOWN {
        return names.join(", ");
    }
    format!(
        "{} and {} more",
        names[..INPUTS_SHOWN].join(", "),
        names.len() - INPUTS_SHOWN
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listing(entries: &[(&str, bool, &str)]) -> Listing {
        Listing {
            paths: entries
                .iter()
                .map(|(path, folder, id)| (path.to_string(), (*folder, id.to_string())))
                .collect(),
        }
    }

    #[test]
    fn patterns_read_like_the_areas_file() {
        assert!(pattern_matches("packages/ui/", "packages/ui/src/a.tsx"));
        assert!(!pattern_matches("packages/ui/", "packages/ui"));
        assert!(!pattern_matches("packages/ui/", "packages/uix/a"));
        assert!(pattern_matches("**/*.rs", "lib.rs"));
        assert!(pattern_matches("**/*.rs", "packages/daemon/src/lib.rs"));
        assert!(!pattern_matches("**/*.rs", "packages/daemon/src/lib.rsx"));
        assert!(pattern_matches(
            "scripts/skip-if-untouched*.mjs",
            "scripts/skip-if-untouched.test.mjs"
        ));
        assert!(!pattern_matches("scripts/*.mjs", "scripts/lib/a.mjs"));
        assert!(pattern_matches("a?c", "abc"));
        assert!(!pattern_matches("a?c", "a/c"));
        assert!(pattern_matches("Cargo.lock", "Cargo.lock"));
        assert!(!pattern_matches("Cargo.lock", "x/Cargo.lock"));
    }

    #[test]
    fn an_input_id_is_a_tree_a_blob_a_digest_or_nothing() {
        let tree = listing(&[
            ("packages", true, "t0"),
            ("packages/ui", true, "t1"),
            ("packages/ui/a.ts", false, "b1"),
            ("Cargo.lock", false, "b2"),
            ("src/lib.rs", false, "b3"),
            ("src", true, "t2"),
        ]);
        assert_eq!(tree.input_id("packages/ui/"), "t1");
        assert_eq!(tree.input_id("packages/ui"), "t1");
        assert_eq!(tree.input_id("Cargo.lock"), "b2");
        assert_eq!(tree.input_id("rust-toolchain.toml"), "-");
        assert_eq!(tree.input_id("*.json"), "-");
        let rust = tree.input_id("**/*.rs");
        assert!(rust.starts_with('g') && rust.len() == 41, "{rust}");
        // Another file under the pattern changes the digest.
        let more = listing(&[("src/lib.rs", false, "b3"), ("src/main.rs", false, "b4")]);
        assert_ne!(more.input_id("**/*.rs"), rust);
        assert_eq!(
            listing(&[("src/lib.rs", false, "b3")]).input_id("**/*.rs"),
            rust
        );
    }

    #[test]
    fn the_listing_parses_ls_tree_output() {
        let out = b"040000 tree t1\tpackages\x00100644 blob b1\tpackages/a b.txt\0";
        let tree = Listing::parse(out);
        assert_eq!(tree.input_id("packages/"), "t1");
        assert_eq!(tree.input_id("packages/a b.txt"), "b1");
    }

    #[test]
    fn areas_resolve_from_the_file_and_unknown_ones_stay() {
        let scratch = crate::checks_tests::Dir::new("check-areas");
        let dir: &Path = &scratch.0;
        let file = dir.join("check-areas.json");
        std::fs::write(
            &file,
            r#"{"_about": "x", "ui": ["web/", "shared/"], "wire": ["shared/", "Cargo.lock"]}"#,
        )
        .unwrap();
        let declared: Vec<String> = ["area:ui", "area:wire", "extra.json", "area:nope"]
            .map(String::from)
            .to_vec();
        let paths: Vec<String> = resolve_inputs(&declared, &file)
            .into_iter()
            .map(|input| input.path)
            .collect();
        assert_eq!(
            paths,
            ["web/", "shared/", "Cargo.lock", "extra.json", "area:nope"]
        );
        // No file: the area stays, and keys the command on whole trees.
        let missing = resolve_inputs(&declared[..1], &dir.join("none.json"));
        assert_eq!(missing[0].path, "area:ui");
    }

    fn step(repo: &str, inputs: &[&str]) -> CheckCommand {
        CheckCommand {
            repo: repo.into(),
            command: "x".into(),
            dir: String::new(),
            kind: CheckStepKind::Test,
            remote: false,
            unchanged_since: None,
            knowledge: None,
            limits: Default::default(),
            inputs: inputs
                .iter()
                .map(|path| CheckInput {
                    path: path.to_string(),
                    id: String::new(),
                })
                .collect(),
            light: false,
        }
    }

    fn listed(repo: &str, tree: &str, entries: &[(&str, bool, &str)]) -> RepoNow {
        RepoNow {
            entries: Some(Arc::new(listing(entries))),
            ..RepoNow::known(repo, tree)
        }
    }

    #[test]
    fn inputs_get_ids_in_their_repo_or_none_at_all() {
        let repos = [
            listed("api", "tA", &[("src", true, "s1")]),
            listed(
                "web",
                "tW",
                &[("app", true, "a1"), ("package.json", false, "p1")],
            ),
        ];
        let mut steps = vec![
            step("web", &["app/", "package.json"]),
            step("", &["web/app/", "api", "web/missing.txt"]),
            step("web", &["area:ui"]),
            step("app-a", &["src/"]),
        ];
        fill_inputs(&mut steps, &repos);
        let ids = |step: &CheckCommand| -> Vec<String> {
            step.inputs.iter().map(|input| input.id.clone()).collect()
        };
        assert_eq!(ids(&steps[0]), ["a1", "p1"]);
        assert!(by_inputs(&steps[0]));
        assert_eq!(ids(&steps[1]), ["a1", "tA", "-"]);
        // An unknown area or repo: no ids, whole trees.
        assert_eq!(ids(&steps[2]), [""]);
        assert!(!by_inputs(&steps[2]));
        assert_eq!(ids(&steps[3]), [""]);
        // An unlisted repo answers no path.
        let mut steps = vec![step("api", &["src/"])];
        fill_inputs(&mut steps, &[RepoNow::known("api", "tA")]);
        assert!(!by_inputs(&steps[0]));
        assert!(!by_inputs(&step("api", &[])));
    }

    #[test]
    fn a_reused_step_names_its_inputs_shortly() {
        let few = step("", &["packages/ui/", "Cargo.lock"]);
        assert_eq!(named(&few), "packages/ui, Cargo.lock");
        let many = step("", &["a/", "b/", "c/", "d/", "e/", "f/", "g/", "h/"]);
        assert_eq!(named(&many), "a, b, c, d, e, f and 2 more");
    }
}
