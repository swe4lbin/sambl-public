//! Production work on the user's go (ADR-008 amendment of 2026-11-21,
//! part 5, approved in brief-316917 on 2026-11-22): per workspace, the
//! repos a release pushes to (`ProdRepo`: release branch, order) and the
//! named commands the user allows (`ProdCheck`: read checks agents may run,
//! pre-push, deploy and post-push commands a release runs). Only the user
//! edits it; Sambl stores no credentials (commands use what they find: the
//! gh login, the user's environment). Every run is journaled
//! (`ProdCommandRan`), its output only in a log under the data folder.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// Default time limit of a production command.
pub const PROD_TIMEOUT_DEFAULT_SECS: u32 = 300;
/// Longest time limit a production command may have.
pub const PROD_TIMEOUT_MAX_SECS: u32 = 3 * 60 * 60;
/// Longest accepted check name and command.
pub const PROD_NAME_MAX: usize = 60;
pub const PROD_COMMAND_MAX: usize = 2000;

/// When a named production command runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum ProdWhen {
    /// A read-only check the user, the workspace's roles and orchestrators
    /// run by name (`sambl prod check run`).
    Read,
    /// Before a release pushes (its repo's, or every release's without one).
    PrePush,
    /// After the push, the deploy itself (when CI does not deploy).
    Deploy,
    /// After the push and deploy: `gh run watch`, a health URL.
    PostPush,
}

impl ProdWhen {
    pub const ALL: [ProdWhen; 4] = [
        ProdWhen::Read,
        ProdWhen::PrePush,
        ProdWhen::Deploy,
        ProdWhen::PostPush,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            ProdWhen::Read => "read",
            ProdWhen::PrePush => "pre-push",
            ProdWhen::Deploy => "deploy",
            ProdWhen::PostPush => "post-push",
        }
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim().to_ascii_lowercase();
        Self::ALL.into_iter().find(|when| when.as_str() == text)
    }
}

/// A repo a release pushes to: a pinned SHA goes to
/// `origin/<release_branch>`, fast-forward only, repos in `order`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProdRepo {
    /// Path below the workspace root; empty for a single-repo workspace.
    #[serde(default)]
    pub repo: String,
    pub release_branch: String,
    /// Lower pushes first; equal orders keep the order they were added in.
    #[serde(default)]
    pub order: u32,
}

/// A named production command the user added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProdCheck {
    pub name: String,
    pub command: String,
    pub when: ProdWhen,
    /// The repo it runs in (and, for a release command, whose step it
    /// belongs to); `None`: the workspace root, and a release command runs
    /// once for the whole release (pre-push before the first repo, deploy
    /// and post-push after the last).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    pub timeout_secs: u32,
    /// The user confirmed a command the lint reads as a write.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub write_confirmed: bool,
    /// Epoch ms.
    #[serde(default)]
    pub added_at: String,
}

/// A workspace's production config (`WorkspaceSettings::production`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProductionConfig {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub repos: Vec<ProdRepo>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub checks: Vec<ProdCheck>,
}

impl ProductionConfig {
    pub fn is_empty(&self) -> bool {
        self.repos.is_empty() && self.checks.is_empty()
    }

    /// The repos in push order.
    pub fn ordered_repos(&self) -> Vec<&ProdRepo> {
        let mut repos: Vec<&ProdRepo> = self.repos.iter().collect();
        repos.sort_by_key(|repo| repo.order);
        repos
    }

    pub fn repo(&self, repo: &str) -> Option<&ProdRepo> {
        self.repos.iter().find(|candidate| candidate.repo == repo)
    }

    pub fn check(&self, name: &str) -> Option<&ProdCheck> {
        self.checks.iter().find(|check| check.name == name)
    }

    /// The commands of `when` for `repo` (`None`: the release-wide ones),
    /// in the order they were added.
    pub fn commands(&self, when: ProdWhen, repo: Option<&str>) -> Vec<&ProdCheck> {
        self.checks
            .iter()
            .filter(|check| check.when == when && check.repo.as_deref() == repo)
            .collect()
    }
}

/// What in `command` reads as a write to production (the lint on
/// `WorkspaceProdCheckAdd`); empty when nothing does. Such a command is
/// added only with the user's `confirm_write`.
pub fn prod_write_findings(command: &str) -> Vec<&'static str> {
    let upper = command.to_ascii_uppercase();
    let words: Vec<&str> = upper
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty())
        .collect();
    let mut found: Vec<&'static str> = ["DELETE", "DROP", "TRUNCATE", "UPDATE", "INSERT"]
        .into_iter()
        .filter(|word| words.contains(word))
        .collect();
    let lower = command.to_ascii_lowercase();
    // Shell words: split at blanks and the shell's command separators.
    let tokens: Vec<&str> = lower
        .split(|c: char| c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')'))
        .filter(|token| !token.is_empty())
        .collect();
    let push = tokens.contains(&"push");
    if tokens.contains(&"rm") {
        found.push("rm");
    }
    if lower.contains("--force") || push && tokens.contains(&"-f") {
        found.push("--force");
    }
    if lower.contains("+refs") || push && tokens.iter().any(|token| token.starts_with('+')) {
        found.push("+refs");
    }
    if lower.contains("rotate") {
        found.push("rotate");
    }
    found
}

/// One run of a named production command (`ProdCommandRan`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProdRun {
    pub workspace_id: String,
    pub name: String,
    pub command: String,
    pub when: ProdWhen,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    /// "user", or the agent that asked (a role's or orchestrator's).
    pub by: String,
    /// The release brief whose Push ran it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brief_id: Option<String>,
    /// Epoch ms it started.
    pub at: String,
    /// `None` when it did not exit by itself (timed out, could not start).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    pub duration_ms: u64,
    /// The log file under the data folder: the output is only there.
    pub log: String,
    /// Why it failed, when it did ("timed out after 5 min").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

impl ProdRun {
    pub fn passed(&self) -> bool {
        self.error.is_none() && self.exit_code == Some(0)
    }
}

/// A SHA to release (`ReleaseProposeSha`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReleasePin {
    #[serde(default)]
    pub repo: String,
    pub sha: String,
}

/// One repo of a release by SHA, as its brief showed it
/// (`ReleasePushSha`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReleaseShaStep {
    #[serde(default)]
    pub repo: String,
    pub release_branch: String,
    /// `origin/<release_branch>` the brief showed; empty when it had none.
    #[serde(default)]
    pub from: String,
    /// The full SHA to push.
    pub sha: String,
}

/// `sambl prod log`: runs and pushes, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProdLog {
    #[serde(default)]
    pub runs: Vec<ProdRun>,
    #[serde(default)]
    pub pushes: Vec<crate::ReleasePushRecord>,
}

/// `sambl workspace prod show`: the config and each command's last run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ProdShow {
    pub workspace_id: String,
    #[serde(default)]
    pub config: ProductionConfig,
    #[serde(default)]
    pub last_runs: Vec<ProdRun>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_lint_reads_writes_and_leaves_reads() {
        for command in [
            "psql -c 'DELETE FROM bookings'",
            "psql -c \"drop table x\"",
            "psql -c 'truncate t'",
            "psql -c 'update t set a=1'",
            "psql -c 'INSERT INTO t VALUES (1)'",
            "rm -rf dist",
            "cd x && rm y",
            "git push --force origin main",
            "git push origin +main",
            "git push origin +refs/heads/main",
            "gh secret rotate",
        ] {
            assert!(!prod_write_findings(command).is_empty(), "{command}");
        }
        for command in [
            "psql -c 'SELECT count(*) FROM bookings'",
            "gh run list --branch master --limit 5",
            "curl -fsS https://example.com/health",
            "netlify status",
            "psql -c 'select updated_at from t'",
        ] {
            assert_eq!(
                prod_write_findings(command),
                Vec::<&str>::new(),
                "{command}"
            );
        }
    }

    #[test]
    fn commands_split_by_repo_and_when() {
        let check = |name: &str, when, repo: Option<&str>| ProdCheck {
            name: name.into(),
            command: "true".into(),
            when,
            repo: repo.map(str::to_string),
            timeout_secs: 60,
            write_confirmed: false,
            added_at: String::new(),
        };
        let config = ProductionConfig {
            repos: vec![
                ProdRepo {
                    repo: "b".into(),
                    release_branch: "master".into(),
                    order: 2,
                },
                ProdRepo {
                    repo: "a".into(),
                    release_branch: "main".into(),
                    order: 1,
                },
            ],
            checks: vec![
                check("credits", ProdWhen::PrePush, None),
                check("a-ci", ProdWhen::PostPush, Some("a")),
                check("rows", ProdWhen::Read, None),
            ],
        };
        let order: Vec<&str> = config
            .ordered_repos()
            .iter()
            .map(|repo| repo.repo.as_str())
            .collect();
        assert_eq!(order, ["a", "b"]);
        assert_eq!(config.commands(ProdWhen::PrePush, None).len(), 1);
        assert_eq!(config.commands(ProdWhen::PostPush, Some("a")).len(), 1);
        assert!(config.commands(ProdWhen::PostPush, Some("b")).is_empty());
    }
}
