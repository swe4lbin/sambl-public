//! The Claude Code auto-memory folder a role shares (ADR-008 amendment
//! part 3, option A, approved in brief-316917 on 2026-11-22).
//!
//! A role's `memory_dir` is `auto`, `off` or an absolute path. `auto` is
//! Claude Code's own folder for the workspace root:
//! `<claude config>/projects/<key>/memory`, where `<key>` is the path of the
//! git repo's main worktree (worktrees share their repo's folder), else the
//! root itself, with every character but ASCII letters and digits replaced
//! by `-` (Claude Code 2.1.283; it cuts keys past 200 characters and adds a
//! hash, which no Sambl root reaches). So the Coordinator reads and writes
//! the memory the workspace's Claude Code orchestrators use.
//!
//! - A Claude Code role pane starts with `--settings <role folder>/
//!   claude-settings.json` holding `autoMemoryDirectory`, which Claude Code
//!   honours from `--settings` (checked against 2.1.283), beside the push
//!   guard's deny rules every Claude Code role pane gets
//!   ([`ROLE_DENY_RULES`]). The spawn merges
//!   that file into the pane's hooks settings: Claude Code keeps only the
//!   last `--settings` (`sambl_harness_claude::with_session_hooks`).
//! - An omp role pane's brief names the folder and carries its index.
//! - Every brief says which memory wins (the state file) and that a rule
//!   every agent must follow belongs in workspace knowledge.
//! - [`ATTENTION_ROLE_MEMORY_INDEX_LARGE`] stands while `MEMORY.md` is past
//!   [`INDEX_LINES_MAX`] lines or [`INDEX_BYTES_MAX`] bytes: Claude Code
//!   loads only its first 200 lines or 25 KB.
//! - Once a day the folder is copied into the role's folder
//!   (`memory-copies/<YYYY-MM-DD>`), kept [`COPY_KEEP_DAYS`] days: the
//!   folder itself has no history.

use crate::role_duties::local_day;
use crate::role_panes::role_pane_id;
use crate::{Daemon, DaemonError};
use sambl_wire::*;
use std::path::{Path, PathBuf};

/// `MEMORY.md` past this many lines raises the size item (Claude Code
/// loads the first 200).
pub(crate) const INDEX_LINES_MAX: usize = 180;
/// `MEMORY.md` past this many bytes raises the size item (Claude Code
/// loads the first 25 KB).
pub(crate) const INDEX_BYTES_MAX: u64 = 24 * 1024;
/// Lines of `MEMORY.md` an omp role's brief carries, as Claude Code loads.
const INDEX_BRIEF_LINES: usize = 200;
const INDEX_BRIEF_BYTES: usize = 25 * 1024;
/// Days a daily copy of the folder is kept.
pub(crate) const COPY_KEEP_DAYS: u64 = 14;
/// The copies' folder inside the role's folder.
pub(crate) const COPIES_DIR: &str = "memory-copies";
/// The settings file a Claude Code role pane starts with.
pub(crate) const SETTINGS_FILE: &str = "claude-settings.json";
/// The memory folder's index.
pub(crate) const INDEX_FILE: &str = "MEMORY.md";
/// Claude Code deny rules every Claude Code role pane starts with (ADR-008
/// amendment part 5): no `git push`, no `--force`, no `push -f`. Claude
/// Code 2.1.283 applies a deny rule to every subcommand of a compound
/// command (`cd x && git push`, `$(git push)`, a `for` body), and a space
/// before `*` is a word boundary. Defense in depth, not a sandbox: its docs
/// say a rule covers the usual invocation, not the program, so `git -C .
/// push` passes `git push *` (hence `git * push *`), and `sh -c '...'` or a
/// script passes every rule. The guard is that a push goes through the
/// daemon on the user's Push answer.
pub(crate) const ROLE_DENY_RULES: [&str; 4] = [
    "Bash(git push *)",
    "Bash(git * push *)",
    "Bash(* push -f*)",
    "Bash(* --force*)",
];
/// How often the pump looks at the folders (size item, daily copy).
const CHECK_EVERY_MS: u64 = 10 * 60_000;
const DAY_MS: u64 = 24 * 60 * 60_000;

/// `memory_dir` as given, checked: `auto`, `off` or an absolute path.
pub(crate) fn validate_memory_dir(value: &str) -> Result<String, String> {
    let value = value.trim();
    if value.eq_ignore_ascii_case(ROLE_MEMORY_AUTO) {
        return Ok(ROLE_MEMORY_AUTO.into());
    }
    if value.eq_ignore_ascii_case(ROLE_MEMORY_OFF) {
        return Ok(ROLE_MEMORY_OFF.into());
    }
    if Path::new(value).is_absolute() {
        return Ok(value.into());
    }
    Err(format!(
        "memory dir '{value}' is none of auto, off or an absolute path"
    ))
}

/// Claude Code's project key of `path`: every character but ASCII letters
/// and digits becomes `-` (`C:\Users\x\battle` -> `C--Users-x-battle`).
pub(crate) fn claude_project_key(path: &str) -> String {
    path.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The folder whose key Claude Code uses for `root`: the main worktree of
/// the git repo holding it (a linked worktree's `.git` file points at its
/// repo), else `root` itself.
pub(crate) fn memory_project_root(root: &Path) -> PathBuf {
    for dir in root.ancestors() {
        let dot_git = dir.join(".git");
        if dot_git.is_dir() {
            return dir.to_path_buf();
        }
        if dot_git.is_file() {
            return linked_main_worktree(dir, &dot_git).unwrap_or_else(|| dir.to_path_buf());
        }
    }
    root.to_path_buf()
}

/// The main worktree of the linked worktree `dir` (`.git` file
/// `gitdir: <repo>/.git/worktrees/<name>`, whose `commondir` names the
/// repo's `.git`).
fn linked_main_worktree(dir: &Path, dot_git: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(dot_git).ok()?;
    let gitdir = text.lines().find_map(|line| line.strip_prefix("gitdir:"))?;
    let gitdir = dir.join(gitdir.trim());
    let common = std::fs::read_to_string(gitdir.join("commondir"))
        .map(|common| gitdir.join(common.trim()))
        .unwrap_or_else(|_| gitdir.join("..").join(".."));
    let common = std::path::absolute(&common).ok()?;
    let common = normalize(&common);
    (common.file_name()? == ".git").then(|| common.parent().map(Path::to_path_buf))?
}

/// `path` without `.` and `..` components (no file system access).
fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

/// Claude Code's auto-memory folder for workspace root `root`.
pub(crate) fn auto_memory_folder(claude_config: &Path, root: &str) -> PathBuf {
    let project = memory_project_root(Path::new(root));
    claude_config
        .join("projects")
        .join(claude_project_key(&project.to_string_lossy()))
        .join("memory")
}

/// `MEMORY.md`'s lines and bytes in `folder`; `None` when it has none.
pub(crate) fn index_size(folder: &Path) -> Option<(usize, u64)> {
    let text = std::fs::read(folder.join(INDEX_FILE)).ok()?;
    let lines = String::from_utf8_lossy(&text).lines().count();
    Some((lines, text.len() as u64))
}

/// Whether an index of this size is near Claude Code's load limit.
pub(crate) fn index_large(lines: usize, bytes: u64) -> bool {
    lines > INDEX_LINES_MAX || bytes > INDEX_BYTES_MAX
}

/// The brief's section on the shared folder: where it is and which memory
/// wins; for an agent other than Claude Code (which loads it itself) also
/// the start of its index.
pub(crate) fn memory_brief(folder: &Path, cli: AgentCli) -> String {
    let mut out = format!(
        "\n## Shared memory\nYour auto-memory folder is {} ({INDEX_FILE}, its index, and one file per fact), shared with this workspace's Claude Code orchestrators: read it, and add facts there the way they do. Your state file stays the source of truth for rules, promises and decisions. A rule every agent must follow (workers and omp agents too) goes into workspace knowledge (`sambl workspace knowledge propose`), since memory reaches only Claude Code panes of this project. Never delete another agent's memory file without the user.\n",
        folder.display()
    );
    if cli != AgentCli::Claude {
        match std::fs::read_to_string(folder.join(INDEX_FILE)) {
            Ok(index) => {
                let mut head = String::new();
                for line in index.lines().take(INDEX_BRIEF_LINES) {
                    if head.len() + line.len() + 1 > INDEX_BRIEF_BYTES {
                        break;
                    }
                    head.push_str(line);
                    head.push('\n');
                }
                out.push_str(&format!(
                    "Its index (first {INDEX_BRIEF_LINES} lines at most):\n```markdown\n{}```\n",
                    head
                ));
            }
            Err(_) => out.push_str(&format!("It has no {INDEX_FILE} yet.\n")),
        }
    }
    out
}

/// Copy `folder` into `copies/<day>` unless that copy exists; `true` when
/// it copied.
pub(crate) fn copy_daily(folder: &Path, copies: &Path, day: &str) -> std::io::Result<bool> {
    let target = copies.join(day);
    if target.exists() || !folder.is_dir() {
        return Ok(false);
    }
    // Into a partial folder first, so a failed copy is retried next time.
    let partial = copies.join(format!("{day}.partial"));
    if partial.exists() {
        std::fs::remove_dir_all(&partial)?;
    }
    copy_tree(folder, &partial)?;
    std::fs::rename(&partial, &target)?;
    Ok(true)
}

fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_tree(&entry.path(), &to.join(entry.file_name()))?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), to.join(entry.file_name()))?;
        }
    }
    Ok(())
}

/// Remove the copies in `copies` dated before `oldest` (`YYYY-MM-DD`);
/// the removed names.
pub(crate) fn prune_copies(copies: &Path, oldest: &str) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(copies) else {
        return Vec::new();
    };
    let mut removed = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let day = name.strip_suffix(".partial").unwrap_or(&name);
        if !is_day(day) || day >= oldest {
            continue;
        }
        match std::fs::remove_dir_all(entry.path()) {
            Ok(()) => removed.push(name),
            Err(error) => tracing::warn!(%error, copy = %name, "old memory copy not removed"),
        }
    }
    removed.sort();
    removed
}

fn is_day(name: &str) -> bool {
    name.len() == 10
        && name.char_indices().all(|(i, c)| {
            if i == 4 || i == 7 {
                c == '-'
            } else {
                c.is_ascii_digit()
            }
        })
}

/// Attention id of a role's size item.
pub(crate) fn index_large_attention_id(pane_id: &PaneId) -> String {
    format!("{ATTENTION_ROLE_MEMORY_INDEX_LARGE}:{}", pane_id.0)
}

/// When the pump last looked (in `DutyRuntime`).
#[derive(Default)]
pub(crate) struct MemoryRuntime {
    last_check: Option<u64>,
}

impl Daemon {
    /// The folder `role` shares (`memory_dir` resolved); `None` when off,
    /// or auto with no Claude Code config or workspace root known.
    pub(crate) fn role_memory_folder(&self, role: &Role) -> Option<PathBuf> {
        match role.memory_dir_setting() {
            ROLE_MEMORY_OFF => None,
            ROLE_MEMORY_AUTO => {
                let root = self.workspace_root(&role.workspace_id);
                if root.is_empty() {
                    return None;
                }
                // The default account's folder, whatever account the
                // role's pane runs under: one memory for every account.
                Some(auto_memory_folder(&self.default_claude_folder()?, &root))
            }
            path => Some(PathBuf::from(path)),
        }
    }

    /// `role`'s Claude Code settings file, written into its folder: the
    /// push guard's deny rules ([`ROLE_DENY_RULES`]) and, when it shares
    /// one, its memory folder.
    pub(crate) fn role_claude_settings(&self, role: &Role) -> Result<PathBuf, DaemonError> {
        let dir = self.role_work_dir(&role.workspace_id, &role.id);
        std::fs::create_dir_all(&dir).map_err(sambl_natives::NativeError::from)?;
        let file = dir.join(SETTINGS_FILE);
        let mut settings = serde_json::json!({
            "permissions": { "deny": ROLE_DENY_RULES },
        });
        if let Some(folder) = self.role_memory_folder(role) {
            settings["autoMemoryDirectory"] = folder.to_string_lossy().into();
        }
        std::fs::write(&file, format!("{settings:#}\n"))
            .map_err(sambl_natives::NativeError::from)?;
        Ok(file)
    }

    /// From the duty pump, at most every [`CHECK_EVERY_MS`]: each sharing
    /// role's size item and daily copy.
    pub(crate) fn pump_role_memory(&mut self, now: u64) -> Result<Vec<u64>, DaemonError> {
        let runtime = &mut self.sleep.roles.duty.memory;
        if runtime
            .last_check
            .is_some_and(|last| now.saturating_sub(last) < CHECK_EVERY_MS)
        {
            return Ok(Vec::new());
        }
        runtime.last_check = Some(now);
        let offset = *self
            .sleep
            .roles
            .duty
            .tz_offset_minutes
            .get_or_insert_with(sambl_natives::local_utc_offset_minutes);
        let today = local_day(now, offset).0;
        let oldest = local_day(now.saturating_sub((COPY_KEEP_DAYS - 1) * DAY_MS), offset).0;
        let mut seqs = Vec::new();
        for role in self.journal.roles()? {
            let folder = self.role_memory_folder(&role);
            seqs.extend(self.memory_index_item(&role, folder.as_deref())?);
            let Some(folder) = folder else { continue };
            let copies = self
                .role_work_dir(&role.workspace_id, &role.id)
                .join(COPIES_DIR);
            match copy_daily(&folder, &copies, &today) {
                Ok(true) => tracing::info!(role = %role.id, %today, "shared memory folder copied"),
                Ok(false) => {}
                Err(error) => {
                    tracing::warn!(%error, role = %role.id, "shared memory folder not copied")
                }
            }
            prune_copies(&copies, &oldest);
        }
        Ok(seqs)
    }

    /// Raise, update or clear `role`'s size item for `folder`.
    fn memory_index_item(
        &mut self,
        role: &Role,
        folder: Option<&Path>,
    ) -> Result<Vec<u64>, DaemonError> {
        let pane_id = role_pane_id(&role.workspace_id, &role.id);
        let id = index_large_attention_id(&pane_id);
        let size = folder
            .and_then(|folder| index_size(folder).map(|size| (folder, size)))
            .filter(|(_, (lines, bytes))| index_large(*lines, *bytes));
        let Some((folder, (lines, bytes))) = size else {
            return self.clear_attention(&id);
        };
        let label = format!(
            "The shared memory index {} has {lines} lines, {} KB: Claude Code loads only its first 200 lines or 25 KB, so later entries go unread. Merge or prune entries.",
            folder.join(INDEX_FILE).display(),
            bytes.div_ceil(1024)
        );
        let current = self.journal.attention()?;
        if current
            .iter()
            .any(|item| item.id == id && item.label == label)
        {
            return Ok(Vec::new());
        }
        let item = AttentionItem {
            id,
            label,
            pane_id: Some(pane_id),
            kind: Some(ATTENTION_ROLE_MEMORY_INDEX_LARGE.into()),
            ..Default::default()
        };
        Ok(vec![self
            .journal
            .append(&Event::AttentionUpserted { item })?])
    }
}
