//! Claude Code's folder trust prompt (docs/c4.md, "Claude Code folder trust").
//!
//! Claude Code asks "Is this a project you created or one you trust?" the
//! first time it starts in a folder, and waits there, "No, exit" often
//! preselected. Every Claude Code launch (new pane, worker, wake, restart)
//! is watched for it: while the rendered screen shows the prompt and the
//! folder is one the user already works in (a workspace root or below it,
//! or one of Sambl's worktree folders), the daemon moves the selection to
//! "Yes, I trust this folder" with arrow keys, checks the marker is on it,
//! presses Enter and journals `ClaudeTrustAccepted` once the prompt is
//! gone. It never picks "No, exit" and never sends Esc. Anywhere else, or
//! with the setting off, the prompt is left alone and an attention item
//! says so. Claude Code's own config (`~/.claude.json`) is never written:
//! running Claude Code instances write it too, and nothing documents how a
//! concurrent outside write is merged, so one from here could be lost or
//! clobber theirs.

use crate::{disk, screen, Daemon, DaemonError};
use sambl_wire::*;
use std::path::{Component, Path, PathBuf};

/// How long after a launch the prompt is looked for.
const WATCH_MS: u64 = 120_000;
/// Another arrow key when the selection has not moved this long after one.
const ARROW_RETRY_MS: u64 = 1_500;
/// Another Enter when the prompt is still up this long after one (Claude
/// Code can drop the first key while it is still starting).
const ENTER_RETRY_MS: u64 = 5_000;
const MAX_ARROWS: u32 = 6;
const MAX_ENTERS: u32 = 3;
/// A complete prompt the daemon could not act on for this long (no
/// selection marker it knows) is left to the user.
const STUCK_MS: u64 = 15_000;

const QUESTION: &str = "Is this a project you created or one you trust";
const YES: &str = "Yes, I trust this folder";
const NO: &str = "No, exit";
const FOOTER: &str = "Enter to confirm";
const FOLDER_LABEL: &str = "Accessing workspace:";
/// Pointers a select list may mark its focused option with.
pub(crate) const MARKERS: [char; 5] = ['\u{276F}', '>', '\u{203A}', '\u{25B8}', '\u{2192}'];

pub(crate) const DOWN: &[u8] = b"\x1b[B";
pub(crate) const UP: &[u8] = b"\x1b[A";
pub(crate) const ENTER: &[u8] = b"\r";

/// The trust prompt as the screen shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TrustPrompt {
    /// Screen row of "Yes, I trust this folder".
    pub yes_row: usize,
    /// Screen row of the option the marker is on, if one is.
    pub selected: Option<usize>,
    /// The footer is drawn too, so the whole prompt is on screen.
    pub complete: bool,
    /// The folder after "Accessing workspace:", its wrapped lines joined.
    pub folder: Option<String>,
}

/// Find Claude Code's trust prompt on a rendered screen.
pub(crate) fn parse_prompt(screen: &str) -> Option<TrustPrompt> {
    let flat = screen.split_whitespace().collect::<Vec<_>>().join(" ");
    if !flat.contains(QUESTION) {
        return None;
    }
    let lines: Vec<&str> = screen.lines().collect();
    let yes_row = lines.iter().rposition(|line| line.contains(YES))?;
    let no_row = lines.iter().rposition(|line| line.contains(NO));
    let marked = |row: usize, label: &str| {
        let line = lines[row];
        line.find(label)
            .is_some_and(|at| line[..at].chars().any(|ch| MARKERS.contains(&ch)))
    };
    let selected = if marked(yes_row, YES) {
        Some(yes_row)
    } else {
        no_row.filter(|row| marked(*row, NO))
    };
    // Any case: Claude Code 2.1.348 draws "enter to confirm".
    let footer = FOOTER.to_lowercase();
    let complete = lines[yes_row..]
        .iter()
        .any(|line| line.to_lowercase().contains(&footer));
    Some(TrustPrompt {
        yes_row,
        selected,
        complete,
        folder: prompt_folder(&lines),
    })
}

/// "Accessing workspace:" and the lines up to the question, trimmed and
/// joined: Claude Code wraps a long path wherever the line ends.
fn prompt_folder(lines: &[&str]) -> Option<String> {
    let start = lines.iter().position(|line| line.contains(FOLDER_LABEL))?;
    let mut folder = String::new();
    for (index, line) in lines[start..].iter().enumerate() {
        let text = if index == 0 {
            &line[line.find(FOLDER_LABEL)? + FOLDER_LABEL.len()..]
        } else {
            line
        };
        if text.contains("Quick safety check") || text.contains(QUESTION) {
            break;
        }
        folder.push_str(text.trim());
    }
    (!folder.is_empty()).then_some(folder)
}

/// Comparable form of a path as text: separators unified, no whitespace
/// (a wrapped path may have lost or gained some), case folded on Windows.
fn squashed(path: &str) -> String {
    let text: String = path
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .map(|ch| if ch == '\\' { '/' } else { ch })
        .collect();
    let text = text.trim_end_matches('/').to_string();
    if cfg!(windows) {
        text.to_lowercase()
    } else {
        text
    }
}

/// The folder the prompt asks about: the pane's `cwd` or the ancestor of it
/// the prompt names. `None` when the prompt names some other folder.
pub(crate) fn trust_folder(cwd: &str, shown: Option<&str>) -> Option<PathBuf> {
    let cwd = PathBuf::from(cwd);
    let Some(shown) = shown else {
        return Some(cwd);
    };
    let home = std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" });
    let shown = match (shown.strip_prefix('~'), home) {
        (Some(rest), Some(home)) => format!("{}{rest}", home.to_string_lossy()),
        _ => shown.to_string(),
    };
    let wanted = squashed(&shown);
    cwd.ancestors()
        .find(|folder| squashed(&folder.to_string_lossy()) == wanted)
        .map(Path::to_path_buf)
}

/// `path` resolved (links, `..`, short names) where it exists, without
/// Windows' `\\?\` prefix.
fn resolved(path: &Path) -> PathBuf {
    let Ok(real) = std::fs::canonicalize(path) else {
        return path.to_path_buf();
    };
    let text = real.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        PathBuf::from(format!(r"\\{rest}"))
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        PathBuf::from(rest)
    } else {
        real
    }
}

/// Whether `path` is `root` or inside it, compared component by component.
pub(crate) fn within(path: &Path, root: &Path) -> bool {
    let (path, root) = (resolved(path), resolved(root));
    // An unresolved `..` could climb out of the root.
    if path.components().any(|part| part == Component::ParentDir) {
        return false;
    }
    let key = |part: Component| {
        let text = part.as_os_str().to_string_lossy().into_owned();
        if cfg!(windows) {
            text.to_lowercase()
        } else {
            text
        }
    };
    let mut path = path.components().map(key);
    let root: Vec<String> = root.components().map(key).collect();
    !root.is_empty() && root.iter().all(|part| path.next().as_ref() == Some(part))
}

/// A Claude Code launch being watched for the prompt.
#[derive(Debug, Clone)]
pub(crate) struct TrustWatch {
    pane_id: PaneId,
    cwd: String,
    started: u64,
    /// Ring end at the last look: unchanged output is not rendered again.
    seen_end: u64,
    /// The prompt was on screen at the last look.
    showing: bool,
    /// When the complete prompt was first seen.
    first_seen: Option<u64>,
    arrows: u32,
    enters: u32,
    /// When the last key went in, and the selection it saw then.
    last_key: Option<(u64, Option<usize>)>,
    /// The folder Enter trusted, until the prompt is seen gone.
    accepting: Option<String>,
    /// An attention item is up for this prompt; no more keys.
    raised: bool,
}

impl TrustWatch {
    pub(crate) fn new(pane_id: PaneId, cwd: String, started: u64) -> Self {
        Self {
            pane_id,
            cwd,
            started,
            seen_end: 0,
            showing: false,
            first_seen: None,
            arrows: 0,
            enters: 0,
            last_key: None,
            accepting: None,
            raised: false,
        }
    }
}

impl Daemon {
    /// Folders whose trust prompt is answered: every workspace root, the
    /// role panes' folders, and the `sambl-plans`/`sambl-worktrees` folders of each worktree root (the
    /// legacy ones in `%TEMP%` only while they exist).
    pub(crate) fn trust_scope(&self) -> Result<Vec<PathBuf>, DaemonError> {
        let mut scope: Vec<PathBuf> = self
            .journal
            .runs()?
            .into_iter()
            .map(|run| run.root.trim().to_string())
            .filter(|root| !root.is_empty())
            .map(PathBuf::from)
            .filter(|root| root.is_absolute())
            .collect();
        // Role panes start in their own folders there (ADR-008).
        scope.push(self.roles_root());
        let temp = disk::temp_worktree_base();
        for base in self.worktree_bases() {
            let legacy =
                disk::same_path(&base, &temp) && !disk::same_path(&base, &self.worktree_root);
            for folder in ["sambl-plans", "sambl-worktrees"] {
                let folder = base.join(folder);
                if !legacy || folder.is_dir() {
                    scope.push(folder);
                }
            }
        }
        Ok(scope)
    }

    /// Whether panes of `run` answer the prompt: the workspace's choice,
    /// else the global one (default on).
    pub(crate) fn auto_accept_claude_trust(&self, run: Option<&Run>) -> Result<bool, DaemonError> {
        let global = self.journal.global_settings()?.auto_accept_claude_trust;
        Ok(run
            .and_then(|run| self.workspace_settings_of(run).auto_accept_claude_trust)
            .unwrap_or(global))
    }

    /// `WorkspaceSetClaudeTrust`.
    pub(crate) fn set_claude_trust(
        &mut self,
        workspace_id: String,
        auto_accept: Option<bool>,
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
        settings.auto_accept_claude_trust = auto_accept;
        Ok(vec![self
            .journal
            .append(&Event::WorkspaceSettingsChanged { settings })?])
    }

    /// Watch a Claude Code launch for the trust prompt.
    pub(crate) fn watch_trust(&mut self, agent_id: &AgentId, pane_id: PaneId, cwd: String) {
        let now = self.now();
        self.trust
            .insert(agent_id.0.clone(), TrustWatch::new(pane_id, cwd, now));
    }

    /// The agent's trust prompt is up or being answered: nothing else may be
    /// typed into it (a message's Enter would answer the prompt).
    pub(crate) fn trust_prompt_open(&self, agent_id: &AgentId) -> bool {
        self.trust
            .get(&agent_id.0)
            .is_some_and(|watch| watch.showing || watch.accepting.is_some())
    }

    /// Look at every watched launch; cheap when their output did not change.
    /// Called on every wake pump.
    pub(crate) fn pump_trust(&mut self) -> Result<Vec<u64>, DaemonError> {
        if self.trust.is_empty() {
            return Ok(Vec::new());
        }
        let now = self.now();
        let mut seqs = Vec::new();
        let agents: Vec<String> = self.trust.keys().cloned().collect();
        for agent in agents {
            let Some(mut watch) = self.trust.remove(&agent) else {
                continue;
            };
            let agent_id = AgentId(agent);
            let (keep, events) = self.check_trust(&agent_id, &mut watch, now)?;
            seqs.extend(events);
            if keep {
                self.trust.insert(agent_id.0, watch);
            } else if watch.raised {
                seqs.extend(self.clear_attention(&claude_trust_attention_id(&watch.pane_id))?);
            }
        }
        Ok(seqs)
    }

    /// One look at a watched launch. Returns whether to keep watching.
    fn check_trust(
        &mut self,
        agent_id: &AgentId,
        watch: &mut TrustWatch,
        now: u64,
    ) -> Result<(bool, Vec<u64>), DaemonError> {
        let Some(ring) = self.rings.get(&agent_id.0).cloned() else {
            return Ok((false, Vec::new()));
        };
        let Some(pty) = self.live_pty(agent_id) else {
            return Ok((false, Vec::new()));
        };
        let Ok(end) = ring.lock().map(|ring| ring.end) else {
            return Ok((false, Vec::new()));
        };
        // Once left to the user, only new output is looked at.
        let retry = !watch.raised
            && match (watch.last_key, &watch.accepting) {
                (Some((at, _)), Some(_)) => now.saturating_sub(at) >= ENTER_RETRY_MS,
                (Some((at, _)), None) => now.saturating_sub(at) >= ARROW_RETRY_MS,
                (None, _) => false,
            };
        let stuck = !watch.raised
            && watch
                .first_seen
                .is_some_and(|at| self.elapsed_since(now, at) >= STUCK_MS);
        if end == watch.seen_end && !retry && !stuck {
            let idle = !watch.showing && watch.accepting.is_none() && !watch.raised;
            return Ok((
                !(idle && self.elapsed_since(now, watch.started) >= WATCH_MS),
                Vec::new(),
            ));
        }
        // The panes table is read only for output not looked at yet.
        let Ok(pane) = self.pane(&watch.pane_id) else {
            return Ok((false, Vec::new()));
        };
        let (cols, rows) = pane
            .restart
            .as_ref()
            .map_or((80, 24), |restart| (restart.cols, restart.rows));
        // Only the tail a screen is drawn from is copied under the lock.
        let Ok((bytes, end)) = ring
            .lock()
            .map(|ring| (screen::screen_tail(&ring.bytes, cols, rows), ring.end))
        else {
            return Ok((false, Vec::new()));
        };
        watch.seen_end = end;
        let Some(prompt) = parse_prompt(&screen::visible(&bytes, cols, rows)) else {
            watch.showing = false;
            if let Some(folder) = watch.accepting.take() {
                let at = now.to_string();
                tracing::info!(pane = %watch.pane_id.0, agent = %agent_id.0, %folder, %at, "accepted Claude Code's folder trust prompt");
                let seq = self.journal.append(&Event::ClaudeTrustAccepted {
                    pane_id: watch.pane_id.clone(),
                    agent_id: agent_id.clone(),
                    folder,
                    at,
                })?;
                return Ok((false, vec![seq]));
            }
            // Answered by someone else, or never shown within the window.
            let keep = !watch.raised && self.elapsed_since(now, watch.started) < WATCH_MS;
            return Ok((keep, Vec::new()));
        };
        watch.showing = true;
        let run = self.run_by_id(&pane.run_id);
        let shown = prompt.folder.clone();
        let folder = trust_folder(&watch.cwd, shown.as_deref());
        let named = shown.unwrap_or_else(|| watch.cwd.clone());
        if !self.auto_accept_claude_trust(run.as_ref())? {
            // Sessions keep the hint in the session view.
            if run.as_ref().is_some_and(Run::is_session) {
                return Ok((true, Vec::new()));
            }
            let seqs = self.raise_trust(agent_id, watch, &pane, &named, "auto-accept is off")?;
            return Ok((true, seqs));
        }
        let scope = self.trust_scope()?;
        let in_scope = folder
            .as_ref()
            .is_some_and(|folder| scope.iter().any(|root| within(folder, root)));
        if !in_scope {
            let seqs = self.raise_trust(
                agent_id,
                watch,
                &pane,
                &named,
                "outside the workspace and Sambl's worktree folders",
            )?;
            return Ok((true, seqs));
        }
        if watch.raised || !prompt.complete {
            return Ok((true, Vec::new()));
        }
        let first_seen = *watch.first_seen.get_or_insert(now);
        // Output of a redraw that still shows the old selection: wait for
        // the rest, unless the key seems lost.
        if let Some((_, before)) = watch.last_key {
            if !retry && prompt.selected == before {
                return Ok((true, Vec::new()));
            }
        }
        let key = match prompt.selected {
            Some(row) if row == prompt.yes_row => {
                if watch.enters >= MAX_ENTERS {
                    let seqs = self.raise_trust(
                        agent_id,
                        watch,
                        &pane,
                        &named,
                        "the prompt stayed after Enter",
                    )?;
                    return Ok((true, seqs));
                }
                watch.enters += 1;
                watch.accepting = Some(
                    folder
                        .map(|folder| folder.to_string_lossy().into_owned())
                        .unwrap_or(named),
                );
                ENTER
            }
            Some(row) => {
                if watch.arrows >= MAX_ARROWS {
                    let seqs = self.raise_trust(
                        agent_id,
                        watch,
                        &pane,
                        &named,
                        "the selection did not reach \"Yes, I trust this folder\"",
                    )?;
                    return Ok((true, seqs));
                }
                watch.arrows += 1;
                // A new selection has to be confirmed before Enter.
                watch.accepting = None;
                if row < prompt.yes_row {
                    DOWN
                } else {
                    UP
                }
            }
            None => {
                if self.elapsed_since(now, first_seen) >= STUCK_MS {
                    let seqs = self.raise_trust(
                        agent_id,
                        watch,
                        &pane,
                        &named,
                        "no option is marked as selected",
                    )?;
                    return Ok((true, seqs));
                }
                return Ok((true, Vec::new()));
            }
        };
        use std::io::Write;
        let written = pty
            .write
            .lock()
            .map_err(|_| std::io::Error::other("pty lock poisoned"))
            .and_then(|mut writer| {
                writer.write_all(key)?;
                writer.flush()
            });
        if let Err(error) = written {
            tracing::warn!(%error, pane = %watch.pane_id.0, "could not answer Claude Code's folder trust prompt");
        }
        watch.last_key = Some((now, prompt.selected));
        Ok((true, Vec::new()))
    }

    /// Leave the prompt to the user: "Claude Code is asking to trust <folder>".
    fn raise_trust(
        &mut self,
        agent_id: &AgentId,
        watch: &mut TrustWatch,
        pane: &Pane,
        folder: &str,
        why: &str,
    ) -> Result<Vec<u64>, DaemonError> {
        if watch.raised {
            return Ok(Vec::new());
        }
        watch.raised = true;
        watch.accepting = None;
        tracing::info!(pane = %pane.id.0, %folder, why, "Claude Code's folder trust prompt left to the user");
        let attempt = self.active_worker_pane(pane)?.and_then(|id| {
            self.journal
                .attempts()
                .ok()?
                .into_iter()
                .find(|a| a.id == id)
        });
        let item = AttentionItem {
            id: claude_trust_attention_id(&pane.id),
            label: format!("Claude Code is asking to trust {folder}"),
            run_id: Some(pane.run_id.clone()),
            kind: Some(ATTENTION_CLAUDE_TRUST.into()),
            stage_id: attempt.as_ref().map(|attempt| attempt.stage_id.clone()),
            attempt_id: attempt.map(|attempt| attempt.id),
            agent_id: Some(agent_id.clone()),
            ..Default::default()
        };
        Ok(vec![self
            .journal
            .append(&Event::AttentionUpserted { item })?])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// As Claude Code 2.1.283 drew it (docs/verification/sessions).
    const PROMPT: &str = " Accessing workspace:\n\n C:\\Users\\me\\AppData\\Local\\Temp\\wt\\sambl-plans\\52711\n 5503a\\session-1\n\n Quick safety check: Is this a project you created or one you trust? (Like your\n own code, a well-known open source project, or work from your team). If not,\n take a moment to review what's in this folder first.\n\n Claude Code'll be able to read, edit, and execute files here.\n\n Security guide\n\n \u{276F} No, exit\n   Yes, I trust this folder\n\n Enter to confirm \u{00B7} Esc to cancel";

    #[test]
    fn parses_the_prompt_its_selection_and_wrapped_folder() {
        let prompt = parse_prompt(PROMPT).expect("prompt");
        let lines: Vec<&str> = PROMPT.lines().collect();
        assert!(lines[prompt.yes_row].contains(YES));
        assert_eq!(
            prompt.selected,
            Some(prompt.yes_row - 1),
            "No is preselected"
        );
        assert!(prompt.complete);
        assert_eq!(
            prompt.folder.as_deref(),
            Some(r"C:\Users\me\AppData\Local\Temp\wt\sambl-plans\527115503a\session-1")
        );
        let yes = PROMPT
            .replace("\u{276F} No", "  No")
            .replace("  Yes, I", "\u{276F} Yes, I");
        let prompt = parse_prompt(&yes).unwrap();
        assert_eq!(prompt.selected, Some(prompt.yes_row));
    }

    /// As Claude Code 2.1.348 drew it in a session worktree (permission-briefs
    /// e2e, 2026-12-15): the repository line, a longer Yes and a lowercase
    /// footer.
    const PROMPT_2_1_348: &str = " Accessing workspace:\n\n C:\\Users\\me\\AppData\\Local\\Temp\\wt\\sambl-plans\\8d1d7c7ad0\\session-1\n\n Quick safety check: Is this a project you created or one you trust? (Like your\n own code, a well-known open source project, or work from your team). If not,\n take a moment to review what's in this folder first.\n\n Claude Code'll be able to read, edit, and execute files here. Trusting this\n folder loads .claude/settings.json. Files here can run code and change\n settings without asking.\n\n Security guide\n\n This folder is part of the repository at:\n \u{2502} C:/Users/me/AppData/Local/Temp/repo\n Saying yes trusts that whole repository, including anything added there\n later, and its settings can run commands.\n\n \u{276F} No, exit\n   Yes, I trust this folder and its repository\n\n enter to confirm \u{00B7} esc to cancel";

    #[test]
    fn the_2_1_348_prompt_with_its_lowercase_footer_is_complete() {
        let prompt = parse_prompt(PROMPT_2_1_348).expect("prompt");
        let lines: Vec<&str> = PROMPT_2_1_348.lines().collect();
        assert!(lines[prompt.yes_row].contains("Yes, I trust this folder and its repository"));
        assert_eq!(
            prompt.selected,
            Some(prompt.yes_row - 1),
            "No is preselected"
        );
        assert!(prompt.complete);
        assert_eq!(
            prompt.folder.as_deref(),
            Some(r"C:\Users\me\AppData\Local\Temp\wt\sambl-plans\8d1d7c7ad0\session-1")
        );
    }

    #[test]
    fn a_partly_drawn_prompt_is_incomplete_and_other_screens_are_none() {
        let cut = &PROMPT[..PROMPT.find("Enter to confirm").unwrap()];
        assert!(!parse_prompt(cut).unwrap().complete);
        assert!(parse_prompt(&PROMPT[..PROMPT.find("Yes, I").unwrap()]).is_none());
        assert!(parse_prompt("? for shortcuts\n> hello").is_none());
        // The question wraps differently on a narrow screen.
        let narrow = PROMPT.replace("you created or one", "you created or\n one");
        assert!(parse_prompt(&narrow).is_some());
    }

    #[test]
    fn the_folder_is_the_cwd_or_the_ancestor_the_prompt_names() {
        let cwd = if cfg!(windows) {
            r"C:\Work\Repo\sub dir"
        } else {
            "/work/repo/sub dir"
        };
        assert_eq!(trust_folder(cwd, None), Some(PathBuf::from(cwd)));
        // A wrap may drop the space inside a path.
        let shown = if cfg!(windows) {
            r"C:\Work\Repo\subdir"
        } else {
            "/work/repo/subdir"
        };
        assert_eq!(trust_folder(cwd, Some(shown)), Some(PathBuf::from(cwd)));
        let parent = if cfg!(windows) {
            r"C:\Work\Repo"
        } else {
            "/work/repo"
        };
        assert_eq!(trust_folder(cwd, Some(parent)), Some(PathBuf::from(parent)));
        let other = if cfg!(windows) { r"C:\Other" } else { "/other" };
        assert_eq!(trust_folder(cwd, Some(other)), None);
    }

    #[test]
    fn within_compares_whole_components() {
        let root = std::env::temp_dir().join("sambl-trust-within");
        assert!(within(&root, &root));
        assert!(within(&root.join("a").join("b"), &root));
        assert!(!within(
            &std::env::temp_dir().join("sambl-trust-withinx"),
            &root
        ));
        assert!(!within(&root.join("..").join("elsewhere"), &root));
        if cfg!(windows) {
            let upper = PathBuf::from(root.to_string_lossy().to_uppercase());
            assert!(within(&upper.join("a"), &root));
        }
    }
}
