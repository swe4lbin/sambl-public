//! Risky paths (docs/subplans-and-workspace-knowledge.md, "Risky paths"):
//! workspace knowledge entries in the `risky-paths` section name a
//! repo-relative glob and the minimum testing level a change to it needs. The
//! daemon checks an attempt's actual diff against them at worker done and holds
//! the merge until the attempt runs at that level (or the user accepts the
//! risk).

use crate::{KnowledgeId, TestLevel};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The structured part of a `risky-paths` knowledge entry; the entry's body
/// is the reason, its `repos` the repos the glob applies to (empty = all).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RiskyPath {
    /// Repo-relative glob, `/`-separated: `*` and `?` within one path
    /// segment, `**` for any number of segments. A pattern also covers
    /// everything below a directory it names (`packages/journal` =
    /// `packages/journal/**`). Anchored at the repo root: `**/*.sql` for any
    /// depth.
    pub glob: String,
    /// The least level a change to a matching file is tested at.
    pub min_level: TestLevel,
}

/// One changed file that matched a risky path above the attempt's level.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RiskyMatch {
    /// Repo of a multi-repo workspace, relative to its root; `""` otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// The changed file, relative to its repo.
    pub path: String,
    pub glob: String,
    pub min_level: TestLevel,
    /// The entry's body.
    pub reason: String,
    pub knowledge_id: KnowledgeId,
}

/// Longest risky-path glob, in characters.
pub const RISKY_GLOB_MAX: usize = 200;

/// Attention `kind` of a merge held for risky paths whose worker has
/// exited: "Rerun at level X" (`AttemptRiskyResolve`).
pub const ATTENTION_RISKY_RERUN: &str = "risky-rerun";
/// Attention `kind` of a merge held because risky paths need a level above
/// the plan's max level: the user allows the higher level for the stage or
/// accepts the risk (`AttemptRiskyResolve`).
pub const ATTENTION_RISKY_CEILING: &str = "risky-ceiling";

/// Attention id of an attempt's held merge: one per attempt.
pub fn risky_attention_id(attempt_id: &str) -> String {
    format!("risky:{attempt_id}")
}

/// `glob` trimmed and `/`-separated, or why it can't be a risky path.
pub fn normalize_risky_glob(glob: &str) -> Result<String, String> {
    let glob = glob.trim().replace('\\', "/");
    let glob = glob.trim_start_matches("./").to_string();
    if glob.is_empty() {
        return Err("a risky path needs a glob".into());
    }
    if glob.chars().count() > RISKY_GLOB_MAX {
        return Err(format!(
            "risky path glob is longer than {RISKY_GLOB_MAX} characters"
        ));
    }
    let bytes = glob.as_bytes();
    let absolute = glob.starts_with('/')
        || (bytes.len() >= 2 && bytes[1] == b':' && bytes[0].is_ascii_alphabetic());
    if absolute || glob.split('/').any(|part| part == "..") {
        return Err(format!(
            "risky path glob {glob} must be relative to the repo root, without `..`"
        ));
    }
    if glob.contains('\n') {
        return Err("a risky path glob is one line".into());
    }
    Ok(glob.trim_end_matches('/').to_string())
}

/// Whether repo-relative `path` falls under `glob` (see [`RiskyPath::glob`]).
pub fn risky_glob_matches(glob: &str, path: &str) -> bool {
    let glob = glob.trim().replace('\\', "/");
    let path = path.trim().replace('\\', "/");
    let pattern: Vec<&str> = glob
        .trim_start_matches("./")
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    let segments: Vec<&str> = path
        .trim_start_matches("./")
        .split('/')
        .filter(|part| !part.is_empty())
        .collect();
    !pattern.is_empty() && match_segments(&pattern, &segments)
}

/// `pattern` against `path`, segment by segment; a pattern that runs out
/// first matched a directory the path lies under.
fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    match pattern.split_first() {
        None => true,
        Some((&"**", rest)) => (0..=path.len()).any(|skip| match_segments(rest, &path[skip..])),
        Some((first, rest)) => match path.split_first() {
            Some((segment, tail)) => match_segment(first, segment) && match_segments(rest, tail),
            None => false,
        },
    }
}

/// One segment: `*` = any run of characters, `?` = one character.
fn match_segment(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    let mut star: Option<(usize, usize)> = None;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some((p, t));
            p += 1;
        } else if let Some((star_p, star_t)) = star {
            p = star_p + 1;
            t = star_t + 1;
            star = Some((star_p, star_t + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// The level after `level`: what a risky path recorded from a miss at
/// `level` asks for. `None` after `full`.
pub fn next_test_level(level: TestLevel) -> Option<TestLevel> {
    TestLevel::ALL
        .into_iter()
        .find(|candidate| *candidate > level)
}

/// The glob a miss proposes for `files`: the file itself, else their
/// deepest common directory (`dir/**`), else `**`.
pub fn glob_for_files(files: &[String]) -> String {
    let files: Vec<Vec<&str>> = files
        .iter()
        .map(|file| {
            file.trim()
                .trim_start_matches("./")
                .split(['/', '\\'])
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
        })
        .filter(|parts| !parts.is_empty())
        .collect();
    match files.as_slice() {
        [] => "**".into(),
        [only] => only.join("/"),
        [first, others @ ..] => {
            let mut common = first.len().saturating_sub(1);
            for other in others {
                common = common.min(
                    first
                        .iter()
                        .zip(other.iter())
                        .take_while(|(a, b)| a == b)
                        .count(),
                );
                common = common.min(other.len().saturating_sub(1));
            }
            if common == 0 {
                "**".into()
            } else {
                format!("{}/**", first[..common].join("/"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs_match_segments_stars_and_directories() {
        let yes = [
            (
                "packages/natives/src/conpty.rs",
                "packages/natives/src/conpty.rs",
            ),
            ("packages/journal", "packages/journal/src/lib.rs"),
            ("packages/journal/", "packages/journal/src/lib.rs"),
            ("packages/*/src/lib.rs", "packages/daemon/src/lib.rs"),
            ("**/migrations/*.sql", "db/migrations/001.sql"),
            ("**/migrations/*.sql", "migrations/001.sql"),
            ("packages/**/land*.rs", "packages/daemon/src/landing.rs"),
            ("src/?.rs", "src/a.rs"),
            ("**", "anything/at/all"),
            ("./a\\b.rs", "a/b.rs"),
        ];
        for (glob, path) in yes {
            assert!(risky_glob_matches(glob, path), "{glob} should match {path}");
        }
        let no = [
            ("packages/journal", "packages/journal-extra/lib.rs"),
            ("packages/*/src/lib.rs", "packages/daemon/src/x/lib.rs"),
            ("*.rs", "src/a.rs"),
            ("src/?.rs", "src/ab.rs"),
            ("**/migrations/*.sql", "db/migrations/001.rs"),
            ("", "a.rs"),
        ];
        for (glob, path) in no {
            assert!(
                !risky_glob_matches(glob, path),
                "{glob} should not match {path}"
            );
        }
    }

    #[test]
    fn globs_are_normalized_and_refused_outside_the_repo() {
        assert_eq!(normalize_risky_glob(" ./a\\b/ ").unwrap(), "a/b");
        assert!(normalize_risky_glob("").is_err());
        assert!(normalize_risky_glob("/etc").is_err());
        assert!(normalize_risky_glob("C:/x").is_err());
        assert!(normalize_risky_glob("a/../b").is_err());
        assert!(normalize_risky_glob(&"a".repeat(201)).is_err());
    }

    #[test]
    fn misses_propose_the_next_level_and_a_common_glob() {
        assert_eq!(
            next_test_level(TestLevel::Hotfix),
            Some(TestLevel::ChangeOnly)
        );
        assert_eq!(next_test_level(TestLevel::Affected), Some(TestLevel::Full));
        assert_eq!(next_test_level(TestLevel::Full), None);
        assert_eq!(glob_for_files(&["a/b/c.rs".into()]), "a/b/c.rs");
        assert_eq!(
            glob_for_files(&[
                "pk/journal/src/lib.rs".into(),
                "pk/journal/src/m/x.rs".into()
            ]),
            "pk/journal/src/**"
        );
        assert_eq!(glob_for_files(&["a.rs".into(), "b/c.rs".into()]), "**");
        assert_eq!(glob_for_files(&["a/x.rs".into(), "a".into()]), "**");
        assert_eq!(glob_for_files(&[]), "**");
    }
}
