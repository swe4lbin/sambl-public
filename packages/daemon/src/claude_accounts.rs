//! Which Claude account a Claude Code session runs under
//! (docs/investigations/2026-12-multi-account.md, sections 3, 4 and 6).
//!
//! Each account is its own Claude config folder with its own login and
//! transcripts. A pane records the account it launched under
//! (`AgentProfile::claude_account`), a cloud attempt too
//! (`CloudAttempt::claude_account`); everything that reads or writes in a
//! config folder for a session asks here for that session's folder, never
//! for one folder of the daemon. The default account (`main`, no folder)
//! runs without `CLAUDE_CONFIG_DIR`: setting it, even to `~/.claude`, would
//! make Claude Code read another global config. Every other account gets
//! its recorded folder string unchanged, every time.
//!
//! A fresh session's account is chosen by its plan, parent plan,
//! workspace or the global default ([`sambl_wire::resolve_claude_account`]);
//! a role pane by its workspace. A resume keeps the account it recorded.

use crate::{Daemon, DaemonError};
use sambl_journal::{Journal, JournalError};
use sambl_wire::{
    resolve_claude_account, workspace_key, AgentProfile, ClaudeAccountChoice, ClaudeAccountRef,
    GlobalSettings, PlanSettings, RunId, WorkspaceSettings,
};
use std::collections::HashSet;
use std::path::PathBuf;

/// The variable a session of `account` launches with: `None` for the
/// default account (and panes recorded before accounts), which never get
/// one from Sambl; else `CLAUDE_CONFIG_DIR` with the recorded folder.
pub(crate) fn config_dir_env(account: Option<&ClaudeAccountRef>) -> Option<(&'static str, &str)> {
    account
        .and_then(|account| account.config_dir.as_deref())
        .map(|dir| (sambl_harness_claude::CONFIG_DIR_ENV, dir))
}

/// The account a fresh Claude Code session of `run_id` launches under, and
/// where that choice comes from: a role's run takes its workspace's; a plan
/// or session its own `claude_account`, else its parent plans', its
/// workspace's, the global default, the default account. A pane of no
/// known run takes the global default. Journal reads only (the phone's
/// reads call it off the daemon lock).
pub(crate) fn choice_for_run(
    journal: &Journal,
    run_id: &RunId,
) -> Result<ClaudeAccountChoice, JournalError> {
    let global = journal.global_settings()?;
    let workspace_of = |key: &str| -> Result<Option<WorkspaceSettings>, JournalError> {
        Ok(journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == key))
    };
    if let Some(role) = crate::role_panes::role_with_run(journal, run_id)? {
        let workspace = workspace_of(&role.workspace_id)?;
        return Ok(resolve_claude_account(&global, workspace.as_ref(), &[]));
    }
    let Some(run) = journal.run(run_id)? else {
        return Ok(resolve_claude_account(&global, None, &[]));
    };
    let workspace = workspace_of(&workspace_key(&run.root, &run.id))?;
    let mut chain: Vec<PlanSettings> = vec![run.settings];
    let mut seen: HashSet<RunId> = HashSet::from([run.id]);
    let mut parent = run.parent;
    while let Some(id) = parent.filter(|id| seen.insert(id.clone())) {
        let Some(up) = journal.run(&id)? else {
            break;
        };
        chain.push(up.settings);
        parent = up.parent;
    }
    let chain: Vec<&PlanSettings> = chain.iter().collect();
    Ok(resolve_claude_account(&global, workspace.as_ref(), &chain))
}

/// Accounts are named on plans and panes only while more than one is
/// enabled: with one, every pane is on it.
pub(crate) fn accounts_shown(global: &GlobalSettings) -> bool {
    global
        .claude_account_registry()
        .iter()
        .filter(|account| account.enabled)
        .count()
        > 1
}

/// The label of the account `account` names (its id when it is no longer
/// registered or has no label).
pub(crate) fn account_label(global: &GlobalSettings, account: &ClaudeAccountRef) -> String {
    global
        .claude_account_registry()
        .into_iter()
        .find(|registered| registered.id == account.id)
        .map(|registered| registered.label.trim().to_string())
        .filter(|label| !label.is_empty())
        .unwrap_or_else(|| account.id.clone())
}

impl Daemon {
    /// The account a fresh Claude Code session of `run_id` launches under,
    /// and where that choice comes from ([`choice_for_run`]).
    pub(crate) fn claude_account_choice(
        &self,
        run_id: &RunId,
    ) -> Result<ClaudeAccountChoice, DaemonError> {
        Ok(choice_for_run(&self.journal, run_id)?)
    }

    /// The account a fresh Claude Code session of `run_id` launches under
    /// ([`Self::claude_account_choice`]); the default account when the
    /// journal cannot say.
    pub(crate) fn claude_account_for_launch(&self, run_id: &RunId) -> ClaudeAccountRef {
        match self.claude_account_choice(run_id) {
            Ok(choice) => choice.account.reference(),
            Err(error) => {
                tracing::warn!(run = %run_id.0, %error, "Claude account choice unread; default account");
                ClaudeAccountRef::main()
            }
        }
    }

    /// `WorkspaceSetClaudeAccount`.
    pub(crate) fn set_workspace_claude_account(
        &mut self,
        workspace_id: String,
        account: Option<String>,
    ) -> Result<Vec<u64>, DaemonError> {
        if !self
            .journal
            .runs()?
            .iter()
            .any(|run| workspace_key(&run.root, &run.id) == workspace_id)
        {
            return Err(DaemonError::Rejected(format!(
                "unknown workspace {workspace_id}"
            )));
        }
        let mut settings = self
            .journal
            .workspace_settings()?
            .into_iter()
            .find(|settings| settings.workspace_id == workspace_id)
            .unwrap_or_else(|| WorkspaceSettings {
                workspace_id: workspace_id.clone(),
                ..Default::default()
            });
        settings.claude_account = self.checked_claude_account_pick(account, None)?;
        Ok(vec![self.journal.append(
            &sambl_wire::Event::WorkspaceSettingsChanged { settings },
        )?])
    }

    /// Refuses a plan's `claude_account` that names no enabled account
    /// (`RunSetSettings`); a blank one is inherit.
    pub(crate) fn checked_plan_claude_account(
        &self,
        run_id: &RunId,
        mut settings: PlanSettings,
    ) -> Result<PlanSettings, DaemonError> {
        let previous = self
            .journal
            .run(run_id)?
            .and_then(|run| run.settings.claude_account);
        settings.claude_account =
            self.checked_claude_account_pick(settings.claude_account, previous.as_deref())?;
        Ok(settings)
    }

    /// `account` trimmed, blank = `None`, refused unless it names an
    /// enabled registered account. `kept` (the value stored now) passes as
    /// it is, so an unrelated settings change never fails for an account
    /// disabled since.
    pub(crate) fn checked_claude_account_pick(
        &self,
        account: Option<String>,
        kept: Option<&str>,
    ) -> Result<Option<String>, DaemonError> {
        let Some(id) = account
            .map(|id| id.trim().to_string())
            .filter(|id| !id.is_empty())
        else {
            return Ok(None);
        };
        if kept == Some(id.as_str()) {
            return Ok(Some(id));
        }
        let registry = self.journal.global_settings()?.claude_account_registry();
        match registry.iter().find(|account| account.id == id) {
            Some(account) if account.enabled => Ok(Some(id)),
            Some(_) => Err(DaemonError::Rejected(format!(
                "Claude account {id} is disabled: enable it first (sambl claude-account enable {id})"
            ))),
            None => Err(DaemonError::Rejected(format!(
                "unknown Claude account {id}: one of {} (sambl claude-account list)",
                registry
                    .iter()
                    .map(|account| account.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ))),
        }
    }

    /// The config folder of `account`'s sessions: its recorded folder, or
    /// for the default account the daemon's (`claude_config`; a folder of
    /// its own under test).
    pub(crate) fn claude_folder(&self, account: Option<&ClaudeAccountRef>) -> Option<PathBuf> {
        match account.and_then(|account| account.config_dir.as_deref()) {
            Some(dir) => Some(PathBuf::from(dir)),
            None => self.claude_config.clone(),
        }
    }

    /// The config folder of the Claude Code session `profile` (a pane's
    /// launch record) runs under: where its transcripts are, and the only
    /// folder a resume of it may look in.
    pub(crate) fn claude_folder_of(&self, profile: &AgentProfile) -> Option<PathBuf> {
        self.claude_folder(profile.claude_account.as_ref())
    }

    /// The default account's folder: shared by every account where one
    /// folder must serve them all (a role's auto memory).
    pub(crate) fn default_claude_folder(&self) -> Option<PathBuf> {
        self.claude_folder(None)
    }

    /// The usage store's name of `account` (`usage::account_key` keys it):
    /// its folder; the default account's is the one the daemon sees
    /// (`CLAUDE_CONFIG_DIR`, else `~/.claude`), as before accounts.
    pub(crate) fn usage_account_of(&self, account: Option<&ClaudeAccountRef>) -> String {
        match account.and_then(|account| account.config_dir.as_deref()) {
            Some(dir) => dir.to_string(),
            None => self.usage_account(),
        }
    }
}

#[cfg(test)]
#[path = "claude_accounts_tests.rs"]
mod tests;
