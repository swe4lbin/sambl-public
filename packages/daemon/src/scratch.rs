//! Scratch folders (docs/daemon-ops.md, "Scratch"): every agent pane gets
//! one under `<worktree root>/sambl-scratch/<instance>/<pane>`, exported as
//! `SAMBL_SCRATCH_DIR` (subagents inherit it), with a marker naming its
//! owner. The janitor, part of every worktree sweep (on startup, after
//! worker completions, hourly), removes those whose owner ended: the pane
//! was closed, its plan archived, its session landed or discarded, or its
//! worker attempt settled more than [`WORKER_GRACE`] ago with no agent
//! running. A sleeping pane keeps its folder, since it can still resume.
//!
//! Under `%TEMP%` it removes only folders named `sambl-*` whose marker
//! says a test or e2e script made them, whose process is gone, and that
//! are older than [`TEMP_MIN_AGE`]. Unmarked `%TEMP%\sambl-*` folders from
//! before markers existed are only reported. Every removal goes through
//! [`sambl_natives::scratch::remove_owned`].

use crate::{Daemon, SessionRole};
use sambl_natives::scratch::{self as ns, Marker, Proof, Removal};
use sambl_wire::*;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Folder under a worktree root holding each daemon's scratch root.
pub(crate) const SCRATCH_DIR: &str = "sambl-scratch";

/// How long a worker's scratch folder outlives its settled attempt.
pub(crate) const WORKER_GRACE: Duration = Duration::from_secs(2 * 60 * 60);

/// A `%TEMP%` test folder is removed only once it is this old.
pub(crate) const TEMP_MIN_AGE: Duration = Duration::from_secs(24 * 60 * 60);

/// The shared root of unit-test daemons' worktrees under `%TEMP%`: each
/// test process has a marked folder of its own below it.
pub(crate) const TEST_WORKTREE_ROOT: &str = "sambl-test-worktree-root";

/// File name of the removal log, next to the scratch roots.
const LOG_FILE: &str = "removals.log";

/// A pane ID as a folder name.
pub(crate) fn owner_dir(owner: &str) -> String {
    owner
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Whether a scratch folder's owner still needs it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Verdict {
    Keep(String),
    Ended(String),
}

/// The journal state owners are judged by, taken under the daemon lock.
#[derive(Debug, Clone, Default)]
pub(crate) struct Owners {
    pub panes: Vec<Pane>,
    pub runs: Vec<Run>,
    pub attempts: Vec<StageAttempt>,
    /// Panes with a running agent process.
    pub live_panes: HashSet<String>,
}

fn epoch_ms(value: Option<&str>) -> Option<u64> {
    value?.trim().parse().ok()
}

impl Owners {
    pub(crate) fn verdict(&self, marker: &Marker, now_ms: u64) -> Verdict {
        let Some(pane) = self.panes.iter().find(|pane| pane.id.0 == marker.owner) else {
            return Verdict::Ended("pane closed".into());
        };
        // A pane outside any recorded plan lives as long as the pane.
        let run = self.runs.iter().find(|run| run.id == pane.run_id);
        if run.is_some_and(|run| run.archived) {
            return Verdict::Ended("plan archived".into());
        }
        if let Some(session) = run.and_then(|run| run.session.as_ref()) {
            match session.state {
                SessionState::Landed => return Verdict::Ended("session landed".into()),
                SessionState::Discarded => return Verdict::Ended("session discarded".into()),
                _ => {}
            }
        }
        if self.live_panes.contains(&pane.id.0) {
            return Verdict::Keep("agent running".into());
        }
        if let Some(attempt) = marker
            .attempt_id
            .as_deref()
            .and_then(|id| self.attempts.iter().find(|attempt| attempt.id == id))
        {
            let settled = matches!(
                attempt.status,
                AttemptStatus::Succeeded | AttemptStatus::Failed | AttemptStatus::Cancelled
            );
            if settled {
                let finished = epoch_ms(attempt.finished_at.as_deref()).unwrap_or(0);
                let grace = WORKER_GRACE.as_millis() as u64;
                if now_ms.saturating_sub(finished) >= grace {
                    return Verdict::Ended(format!("attempt {} settled", attempt.id));
                }
                return Verdict::Keep(format!(
                    "attempt {} settled; kept {} h for a follow-up",
                    attempt.id,
                    WORKER_GRACE.as_secs() / 3600
                ));
            }
        }
        if pane.sleeping.is_some() {
            Verdict::Keep("pane sleeping; it can still resume".into())
        } else {
            Verdict::Keep("pane open".into())
        }
    }
}

/// One janitor round (see the module docs), judged against the journal
/// state it was taken with. [`ScratchSweep::run`] works without the lock.
#[derive(Debug, Clone)]
pub struct ScratchSweep {
    /// This daemon's scratch root.
    pub(crate) root: PathBuf,
    pub(crate) owners: Owners,
    /// When the state was taken: a folder created later belongs to a pane
    /// the state does not know yet and is left alone.
    pub(crate) taken_ms: u64,
    /// `%TEMP%`, searched for test folders; `None` under test.
    pub(crate) temp: Option<PathBuf>,
    /// Workspace roots and plan checkouts: never removed.
    pub(crate) protected: Vec<PathBuf>,
}

/// What a janitor round found.
#[derive(Debug, Clone, Default)]
pub(crate) struct Survey {
    pub entries: Vec<ScratchEntry>,
    /// Unmarked `%TEMP%\sambl-*` folders: only reported.
    pub legacy: Vec<PathBuf>,
}

impl ScratchSweep {
    pub(crate) fn log_file(&self) -> PathBuf {
        self.root
            .parent()
            .map_or_else(|| self.root.join(LOG_FILE), |parent| parent.join(LOG_FILE))
    }

    pub(crate) fn allowed_roots(&self) -> Vec<PathBuf> {
        let mut roots = vec![self.root.clone()];
        roots.extend(self.temp.clone());
        roots
    }

    /// Every scratch folder and whether the janitor would remove it, read
    /// only (markers and folder names; nothing is measured).
    pub(crate) fn survey(&self) -> Survey {
        let mut survey = Survey::default();
        let now = ns::now_ms();
        for dir in subdirs(&self.root) {
            survey.entries.push(self.managed_entry(&dir, now));
        }
        if let Some(temp) = &self.temp {
            survey_temp(temp, now, &mut survey);
        }
        survey
    }

    fn managed_entry(&self, dir: &Path, now: u64) -> ScratchEntry {
        let path = dir.to_string_lossy().into_owned();
        let name = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let Some(marker) = Marker::read(dir) else {
            return ScratchEntry {
                path,
                owner: name,
                kind: "unmarked".into(),
                reason: format!("no {} marker; never removed automatically", ns::MARKER),
                ..Default::default()
            };
        };
        let (removable, reason) = if owner_dir(&marker.owner) != name {
            (false, "marker names another owner; kept".into())
        } else if marker.created_ms >= self.taken_ms {
            (false, "created after this check".into())
        } else {
            match self.owners.verdict(&marker, now) {
                Verdict::Keep(why) => (false, why),
                Verdict::Ended(why) => (true, why),
            }
        };
        entry_of(path, &marker, removable, reason, false)
    }

    /// Remove every removable folder; returns what went.
    pub(crate) fn run(&self) -> Vec<ns::Removed> {
        let survey = self.survey();
        let log = self.log_file();
        let mut removed = Vec::new();
        for entry in survey.entries.iter().filter(|entry| entry.removable) {
            let roots = if entry.temp {
                self.temp.iter().cloned().collect::<Vec<_>>()
            } else {
                vec![self.root.clone()]
            };
            let reason = format!("scratch janitor: {}", entry.reason);
            match ns::remove_owned(
                Path::new(&entry.path),
                &Removal {
                    allowed_roots: &roots,
                    protected: &self.protected,
                    proof: Proof::Marker {
                        owner: Some(&entry.owner),
                    },
                    reason: &reason,
                    log_file: Some(&log),
                },
            ) {
                Ok(done) => removed.push(done),
                Err(error) => {
                    tracing::warn!(path = %entry.path, %error, "scratch folder not removed")
                }
            }
        }
        if !survey.legacy.is_empty() {
            tracing::debug!(
                count = survey.legacy.len(),
                "unmarked sambl folders in the temp folder: reported only"
            );
        }
        removed
    }

    /// Link-safe sizes of this daemon's scratch folders.
    pub(crate) fn measure(&self) -> HashMap<PathBuf, u64> {
        subdirs(&self.root)
            .into_iter()
            .map(|dir| {
                let bytes = ns::tree_size_link_safe(&dir);
                (dir, bytes)
            })
            .collect()
    }
}

fn entry_of(
    path: String,
    marker: &Marker,
    removable: bool,
    reason: String,
    temp: bool,
) -> ScratchEntry {
    ScratchEntry {
        path,
        owner: marker.owner.clone(),
        kind: marker.kind.clone(),
        run_id: marker.run_id.clone().map(RunId),
        attempt_id: marker.attempt_id.clone(),
        created_at: Some(marker.created_ms.to_string()),
        bytes: None,
        removable,
        reason,
        temp,
    }
}

/// Real (not linked) folders directly in `dir`.
fn subdirs(dir: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            std::fs::symlink_metadata(entry.path())
                .is_ok_and(|meta| meta.is_dir() && !ns::is_link(&meta))
        })
        .map(|entry| entry.path())
        .collect();
    dirs.sort();
    dirs
}

/// The `%TEMP%` part of a survey: `sambl-*` folders, and the per-process
/// folders in the shared unit-test worktree root.
pub(crate) fn survey_temp(temp: &Path, now: u64, survey: &mut Survey) {
    for dir in subdirs(temp) {
        let Some(name) = dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
        else {
            continue;
        };
        if !name.starts_with(ns::TEMP_PREFIX) {
            continue;
        }
        if name == TEST_WORKTREE_ROOT {
            for inner in subdirs(&dir) {
                temp_entry(&inner, now, survey);
            }
            continue;
        }
        temp_entry(&dir, now, survey);
    }
}

fn temp_entry(dir: &Path, now: u64, survey: &mut Survey) {
    let Some(marker) = Marker::read(dir) else {
        survey.legacy.push(dir.to_path_buf());
        return;
    };
    let path = dir.to_string_lossy().into_owned();
    let (removable, reason) = temp_verdict(&marker, now, |pid| {
        pid != 0 && sambl_natives::kill::is_running(pid)
    });
    survey
        .entries
        .push(entry_of(path, &marker, removable, reason, true));
}

/// Whether a `%TEMP%` folder with `marker` goes: a test marker, its process
/// gone (`running`), and at least [`TEMP_MIN_AGE`] old.
pub(crate) fn temp_verdict(
    marker: &Marker,
    now: u64,
    running: impl Fn(u32) -> bool,
) -> (bool, String) {
    if !marker.is_test() {
        return (false, format!("kind {} is not a test folder", marker.kind));
    }
    if running(marker.pid) {
        return (false, format!("test process {} still running", marker.pid));
    }
    if marker.age(now) < TEMP_MIN_AGE {
        return (
            false,
            format!(
                "test process gone; removed once {} h old",
                TEMP_MIN_AGE.as_secs() / 3600
            ),
        );
    }
    (true, format!("test process {} gone", marker.pid))
}

impl Daemon {
    /// This daemon's scratch root.
    pub(crate) fn scratch_root(&self) -> PathBuf {
        self.worktree_root.join(SCRATCH_DIR).join(&self.instance_id)
    }

    /// The scratch folder of a pane about to start, created (with its
    /// marker) if missing; a resumed pane gets its old one back. `None` if
    /// it can't be created, which never blocks a launch.
    pub(crate) fn prepare_scratch(
        &self,
        pane_id: &PaneId,
        role: SessionRole,
        run_id: &RunId,
        attempt_id: Option<&str>,
    ) -> Option<PathBuf> {
        let dir = self.scratch_root().join(owner_dir(&pane_id.0));
        if Marker::read(&dir).is_some_and(|marker| marker.owner == pane_id.0) {
            return Some(dir);
        }
        let mut marker = Marker::new(pane_id.0.clone(), role.as_str());
        marker.run_id = Some(run_id.0.clone());
        marker.attempt_id = attempt_id.filter(|id| !id.is_empty()).map(str::to_owned);
        match marker.write(&dir) {
            Ok(()) => Some(dir),
            Err(error) => {
                tracing::warn!(dir = %dir.display(), %error, "scratch folder not created");
                None
            }
        }
    }

    /// The journal state scratch owners are judged by.
    pub(crate) fn scratch_owners(&self) -> Owners {
        let agents = self.journal.agents().unwrap_or_default();
        let live_panes = agents
            .into_iter()
            .filter(|agent| self.ptys.contains_key(&agent.id.0))
            .map(|agent| agent.pane_id.0)
            .collect();
        Owners {
            panes: self.journal.panes().unwrap_or_default(),
            runs: self.journal.runs().unwrap_or_default(),
            attempts: self.journal.attempts().unwrap_or_default(),
            live_panes,
        }
    }

    /// `%TEMP%` for the janitor: never under test, where the folders of
    /// other test processes are not this daemon's to judge.
    fn scratch_temp(&self) -> Option<PathBuf> {
        self.scratch_temp_override
            .clone()
            .or_else(|| (!cfg!(test) && !crate::test_mode::active()).then(std::env::temp_dir))
    }

    /// A janitor round over the current journal state; `temp` forces the
    /// `%TEMP%` part (a read-only listing under test).
    pub(crate) fn scratch_sweep(&self, temp: bool) -> ScratchSweep {
        let owners = self.scratch_owners();
        let mut protected: Vec<PathBuf> = Vec::new();
        for run in &owners.runs {
            if !run.root.trim().is_empty() {
                protected.push(PathBuf::from(&run.root));
            }
            protected.extend(
                run.branches
                    .iter()
                    .map(|plan| PathBuf::from(&plan.worktree)),
            );
        }
        let temp = self
            .scratch_temp()
            .or_else(|| temp.then(std::env::temp_dir));
        ScratchSweep {
            root: self.scratch_root(),
            owners,
            taken_ms: ns::now_ms(),
            temp,
            protected,
        }
    }

    /// `ScratchList`: every scratch folder, with the sizes measured so far.
    pub(crate) fn scratch_list(&mut self, temp: bool) -> ScratchListing {
        let sweep = self.scratch_sweep(temp);
        let survey = sweep.survey();
        let measured = if self.serving {
            None
        } else {
            Some(sweep.measure())
        };
        let entries = survey
            .entries
            .into_iter()
            .map(|mut entry| {
                if !entry.temp {
                    let path = PathBuf::from(&entry.path);
                    entry.bytes = match &measured {
                        Some(sizes) => sizes.get(&path).copied(),
                        None => self.sizes.scratch.get(&path).copied(),
                    };
                }
                entry
            })
            .collect();
        ScratchListing {
            root: sweep.root.to_string_lossy().into_owned(),
            entries,
            allowed_roots: sweep
                .allowed_roots()
                .iter()
                .map(|root| root.to_string_lossy().into_owned())
                .collect(),
            protected: sweep
                .protected
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
            log_file: sweep.log_file().to_string_lossy().into_owned(),
            legacy: survey
                .legacy
                .iter()
                .map(|path| path.to_string_lossy().into_owned())
                .collect(),
        }
    }

    /// The largest scratch folders, for the low-disk item.
    pub(crate) fn scratch_worktree_entries(&self) -> Vec<WorktreeEntry> {
        let mut entries: Vec<WorktreeEntry> = self
            .sizes
            .scratch
            .iter()
            .filter(|(path, _)| path.exists())
            .map(|(path, bytes)| {
                let marker = Marker::read(path);
                let reason = match &marker {
                    Some(marker) => format!(
                        "scratch folder of {} ({}); removed when its owner ends",
                        marker.owner, marker.kind
                    ),
                    None => "scratch folder without a marker".into(),
                };
                WorktreeEntry {
                    path: path.to_string_lossy().into_owned(),
                    run_id: marker.and_then(|marker| marker.run_id).map(RunId),
                    reason,
                    bytes: Some(*bytes),
                    ..Default::default()
                }
            })
            .collect();
        entries.sort_by_key(|entry| std::cmp::Reverse(entry.bytes));
        entries
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(id: &str, run: &str) -> Pane {
        Pane {
            id: PaneId(id.into()),
            run_id: RunId(run.into()),
            title: id.into(),
            restart: None,
            sleeping: None,
            trust_accepted: None,
            usage_limit: None,
            account_move: None,
        }
    }

    fn run(id: &str) -> Run {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": id, "status": "running",
            "pipeline": { "stages": [] }
        }))
        .expect("a run")
    }

    fn attempt(id: &str, status: AttemptStatus, finished: Option<u64>) -> StageAttempt {
        StageAttempt {
            briefed_knowledge: Vec::new(),
            start_commits: Vec::new(),
            cloud: None,
            handover: None,
            brief_sections: None,
            id: id.into(),
            run_id: RunId("run-1".into()),
            stage_id: StageId("stage-1".into()),
            number: 1,
            status,
            agent_id: None,
            started_at: None,
            finished_at: finished.map(|ms| ms.to_string()),
            heartbeat_at: None,
            exit_reason: None,
            stalled_since: None,
            worktree: None,
            setup: Vec::new(),
            test_level: None,
        }
    }

    fn marker(owner: &str, attempt: Option<&str>) -> Marker {
        let mut marker = Marker::new(owner, "worker");
        marker.attempt_id = attempt.map(str::to_owned);
        marker
    }

    #[test]
    fn scratch_owner_verdicts_follow_pane_run_and_attempt() {
        let now = 10 * WORKER_GRACE.as_millis() as u64;
        let mut owners = Owners {
            panes: vec![pane("pane-a", "run-1")],
            runs: vec![run("run-1")],
            ..Default::default()
        };
        assert_eq!(
            owners.verdict(&marker("pane-gone", None), now),
            Verdict::Ended("pane closed".into())
        );
        assert!(matches!(
            owners.verdict(&marker("pane-a", None), now),
            Verdict::Keep(_)
        ));
        // Settled long ago: ended, unless its agent still runs.
        owners.attempts = vec![attempt("attempt-1", AttemptStatus::Succeeded, Some(0))];
        assert!(matches!(
            owners.verdict(&marker("pane-a", Some("attempt-1")), now),
            Verdict::Ended(_)
        ));
        owners.live_panes.insert("pane-a".into());
        assert!(matches!(
            owners.verdict(&marker("pane-a", Some("attempt-1")), now),
            Verdict::Keep(_)
        ));
        owners.live_panes.clear();
        // Settled within the grace period, or still running: kept.
        owners.attempts = vec![attempt(
            "attempt-1",
            AttemptStatus::Failed,
            Some(now - 1000),
        )];
        assert!(matches!(
            owners.verdict(&marker("pane-a", Some("attempt-1")), now),
            Verdict::Keep(_)
        ));
        owners.attempts = vec![attempt("attempt-1", AttemptStatus::Running, None)];
        assert!(matches!(
            owners.verdict(&marker("pane-a", Some("attempt-1")), now),
            Verdict::Keep(_)
        ));
        // A sleeping pane keeps its folder.
        owners.panes[0].sleeping = Some(PaneSleep {
            reason: SleepReason::Idle,
            at: "0".into(),
            screen: String::new(),
            cannot_resume: None,
        });
        assert_eq!(
            owners.verdict(&marker("pane-a", None), now),
            Verdict::Keep("pane sleeping; it can still resume".into())
        );
        // Archived plan, landed or discarded session: ended.
        owners.runs[0].archived = true;
        assert_eq!(
            owners.verdict(&marker("pane-a", None), now),
            Verdict::Ended("plan archived".into())
        );
        owners.runs[0].archived = false;
        owners.runs[0].session = Some(SessionInfo {
            mode: SessionMode::default(),
            agent_cli: None,
            cwd: String::new(),
            state: SessionState::Discarded,
        });
        assert_eq!(
            owners.verdict(&marker("pane-a", None), now),
            Verdict::Ended("session discarded".into())
        );
    }

    #[test]
    fn scratch_temp_verdict_needs_test_marker_dead_pid_and_age() {
        let day = TEMP_MIN_AGE.as_millis() as u64;
        let mut marker = Marker::new("sambl-wt-x-1", "test");
        marker.created_ms = 0;
        assert!(temp_verdict(&marker, 2 * day, |_| false).0);
        assert!(!temp_verdict(&marker, 2 * day, |_| true).0);
        assert!(!temp_verdict(&marker, day / 2, |_| false).0);
        marker.kind = "worker".into();
        assert!(!temp_verdict(&marker, 2 * day, |_| false).0);
    }

    #[test]
    fn scratch_janitor_removes_only_ended_marked_folders() {
        let base = ns::TempGuard::unique("scratch-janitor");
        let root = base.join("sambl-scratch").join("inst");
        let ended = root.join("pane-gone");
        let open = root.join("pane-a");
        let bare = root.join("bare");
        let foreign = root.join("pane-b");
        Marker::new("pane-gone", "worker").write(&ended).unwrap();
        Marker::new("pane-a", "worker").write(&open).unwrap();
        Marker::new("pane-other", "worker").write(&foreign).unwrap();
        std::fs::create_dir_all(&bare).unwrap();
        std::fs::write(ended.join("big.bin"), vec![0u8; 1024]).unwrap();
        let temp = base.join("temp");
        let old_test = temp.join("sambl-wt-old-1");
        let young_test = temp.join("sambl-wt-young-1");
        let legacy = temp.join("sambl-inv-77187");
        let other = temp.join("not-sambl");
        let mut old = Marker::new("sambl-wt-old-1", "test-repo");
        old.created_ms = 0;
        old.pid = 0;
        old.write(&old_test).unwrap();
        std::fs::create_dir_all(old_test.join(".git")).unwrap();
        Marker::new("sambl-wt-young-1", "test")
            .write(&young_test)
            .unwrap();
        std::fs::create_dir_all(&legacy).unwrap();
        Marker::new("x", "test").write(&other).unwrap();
        let shared = temp.join(TEST_WORKTREE_ROOT).join("4242");
        let mut shared_marker = Marker::new("4242", "test");
        shared_marker.created_ms = 0;
        shared_marker.pid = 0;
        shared_marker.write(&shared).unwrap();
        std::thread::sleep(Duration::from_millis(5));
        let sweep = ScratchSweep {
            root: root.clone(),
            owners: Owners {
                panes: vec![pane("pane-a", "run-1")],
                runs: vec![run("run-1")],
                ..Default::default()
            },
            taken_ms: ns::now_ms(),
            temp: Some(temp.clone()),
            protected: Vec::new(),
        };
        let survey = sweep.survey();
        assert_eq!(survey.legacy, vec![legacy.clone()]);
        let removed = sweep.run();
        let gone: Vec<&PathBuf> = removed.iter().map(|done| &done.path).collect();
        assert_eq!(gone.len(), 3, "{gone:?}");
        assert!(!ended.exists() && !old_test.exists() && !shared.exists());
        assert!(open.exists() && bare.exists() && foreign.exists());
        assert!(young_test.exists() && legacy.exists() && other.exists());
        let log = std::fs::read_to_string(sweep.log_file()).unwrap();
        assert!(log.contains("pane-gone"), "{log}");
    }

    #[test]
    fn scratch_janitor_spares_folders_created_after_the_state_was_taken() {
        let base = ns::TempGuard::unique("scratch-fresh");
        let root = base.join("root");
        let sweep = ScratchSweep {
            root: root.clone(),
            owners: Owners::default(),
            taken_ms: ns::now_ms(),
            temp: None,
            protected: Vec::new(),
        };
        std::thread::sleep(Duration::from_millis(5));
        let fresh = root.join("pane-new");
        Marker::new("pane-new", "worker").write(&fresh).unwrap();
        assert!(sweep.run().is_empty());
        assert!(fresh.exists());
    }
}
