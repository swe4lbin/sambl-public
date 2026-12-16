//! Files sent with a chat message (`POST /app/attachments?run=<run>`, see
//! `http`): the phone app uploads a photo, screenshot or file, gets its
//! absolute path on this machine back and puts that path in the
//! `message-send` body, so the recipient can open it. The recipient may be
//! asleep or not started yet (the Coordinator, a plan orchestrator), so
//! there is no pane to upload into ([`crate::attachments`] saves into a
//! pane's scratch folder, which goes with the pane): these files go to
//! `<data dir>/chat-files/<run>/` instead and stay [`KEEP`] after their
//! upload, whatever happens to the run's panes.
//!
//! Any paired device may upload: the file only becomes something an agent
//! sees through a chat message, which a paired device may send without
//! "Allow terminal input". Names and the size cap are the pane uploads'
//! (`attachments::safe_name`, `GlobalSettings::attachment_max_mb`).
//! `GET /app/attachments/<run folder>/<name>` serves an image back, so a
//! chat bubble shows it; other files are not served.

use crate::attachments::{Refusal, Target};
use crate::Daemon;
use sambl_wire::RunId;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// Folder under the data dir with the chat files, one folder per run.
pub(crate) const DIR: &str = "chat-files";
/// The upload route (`POST`, `run=` names the conversation's run).
pub(crate) const UPLOAD_PATH: &str = "/app/attachments";
/// How long an uploaded file is kept.
pub(crate) const KEEP: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// The run folder and file name of `GET /app/attachments/<folder>/<name>`,
/// decoded; `None` for anything else, or a component that names a folder.
pub(crate) fn file_route(path: &str) -> Option<(String, String)> {
    let rest = path.strip_prefix(UPLOAD_PATH)?.strip_prefix('/')?;
    let (folder, name) = rest.split_once('/')?;
    let folder = crate::http::percent_decode(folder);
    let name = crate::http::percent_decode(name);
    let plain = |part: &str| {
        !part.is_empty() && part != "." && part != ".." && !part.contains(['/', '\\', ':'])
    };
    (plain(&folder) && plain(&name)).then_some((folder, name))
}

/// The URL path `GET` serves a saved file under.
pub(crate) fn file_url(folder: &str, name: &str) -> String {
    let encode = |part: &str| {
        part.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    format!("{UPLOAD_PATH}/{}/{}", encode(folder), encode(name))
}

/// Removes files under `root` last changed before `now - keep`, and run
/// folders left empty, except the run folders in `spared` (kept plans'
/// folders, [`Daemon::kept_chat_folders`]). Errors are skipped: a file in
/// use stays for the next round.
pub(crate) fn prune(
    root: &Path,
    now: SystemTime,
    keep: Duration,
    spared: &HashSet<String>,
) -> usize {
    let Some(cutoff) = now.checked_sub(keep) else {
        return 0;
    };
    let mut removed = 0;
    let Ok(folders) = std::fs::read_dir(root) else {
        return 0;
    };
    for folder in folders.flatten() {
        let dir = folder.path();
        if !dir.is_dir() || spared.contains(&*folder.file_name().to_string_lossy()) {
            continue;
        }
        let Ok(files) = std::fs::read_dir(&dir) else {
            continue;
        };
        for file in files.flatten() {
            let old = file
                .metadata()
                .ok()
                .filter(|meta| meta.is_file())
                .and_then(|meta| meta.modified().ok())
                .is_some_and(|at| at < cutoff);
            if old && std::fs::remove_file(file.path()).is_ok() {
                removed += 1;
            }
        }
        // Only succeeds when empty.
        let _ = std::fs::remove_dir(&dir);
    }
    if removed > 0 {
        tracing::info!(removed, root = %root.display(), "old chat files removed");
    }
    removed
}

impl Daemon {
    /// Where chat files go: `<data dir>/chat-files`, or a folder of this
    /// test process / temp dir for an in-memory journal (like brief files).
    /// Absolute.
    pub(crate) fn chat_files_root(&self) -> PathBuf {
        let root = match &self.data_dir {
            Some(dir) => dir.join(DIR),
            None if cfg!(test) || crate::test_mode::active() => self
                .worktree_root
                .join("sambl-chat-files")
                .join(&self.instance_id),
            None => std::env::temp_dir()
                .join("sambl-chat-files")
                .join(&self.instance_id),
        };
        std::path::absolute(&root).unwrap_or(root)
    }

    /// The folder a file for a chat in `run` goes to (created) and the size
    /// cap. `run` is a plan's or session's run or a role's (a Coordinator's
    /// chat, which has no Run record); anything else is refused. The caller
    /// prunes old files ([`prune`]) outside the daemon lock.
    pub(crate) fn chat_file_target(&self, run: &str) -> Result<(Target, String), Refusal> {
        let run = run.trim();
        let known = !run.is_empty()
            && crate::role_panes::is_conversation(&self.journal, &RunId(run.to_owned()))
                .unwrap_or(false);
        if !known {
            return Err(Refusal::new(
                404,
                format!("no conversation {run:?} to attach a file to"),
            ));
        }
        let max_bytes = self
            .journal
            .global_settings()
            .unwrap_or_default()
            .attachment_max_bytes();
        if max_bytes == 0 {
            return Err(Refusal::new(
                403,
                "attachments are turned off (attachment_max_mb is 0)",
            ));
        }
        let root = self.chat_files_root();
        let folder = crate::scratch::owner_dir(run);
        let dir = root.join(&folder);
        std::fs::create_dir_all(&dir).map_err(|error| {
            Refusal::new(500, format!("could not create {}: {error}", dir.display()))
        })?;
        Ok((Target { dir, max_bytes }, folder))
    }

    /// The chat file folders of kept plans (`Run::kept`): [`prune`] spares
    /// them.
    pub(crate) fn kept_chat_folders(&self) -> HashSet<String> {
        self.journal
            .runs()
            .unwrap_or_default()
            .iter()
            .filter(|run| run.kept)
            .map(|run| crate::scratch::owner_dir(&run.id.0))
            .collect()
    }

    /// Where a chat file that is an image would be: its path and extension
    /// (`brief_files::read_image` reads it outside the lock).
    pub(crate) fn chat_image_file(&self, folder: &str, name: &str) -> Option<(PathBuf, String)> {
        let ext = Path::new(name).extension()?.to_str()?.to_ascii_lowercase();
        if !crate::brief_files::IMAGE_EXTENSIONS.contains(&ext.as_str()) {
            return None;
        }
        let path = self.chat_files_root().join(folder).join(name);
        Some((path, ext))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_file_routes_take_plain_parts_only() {
        assert_eq!(
            file_route("/app/attachments/run-1/shot%20(1).png"),
            Some(("run-1".into(), "shot (1).png".into()))
        );
        assert_eq!(file_route("/app/attachments"), None);
        assert_eq!(file_route("/app/attachments/run-1"), None);
        assert_eq!(file_route("/app/attachments/run-1/a/b.png"), None);
        assert_eq!(file_route("/app/attachments/..%2Fx/b.png"), None);
        assert_eq!(file_route("/app/attachments/run-1/..%5Cb.png"), None);
        assert_eq!(file_route("/app/attachments/../b.png"), None);
        assert_eq!(file_route("/app/attachments/run-1/C%3Ab.png"), None);
        assert_eq!(
            file_url("run-1", "räkning 1.png"),
            "/app/attachments/run-1/r%C3%A4kning%201.png"
        );
        let url = file_url("run-1", "räkning 1.png");
        assert_eq!(
            file_route(&url),
            Some(("run-1".into(), "räkning 1.png".into()))
        );
    }

    #[test]
    fn chat_files_prune_removes_old_files_and_empty_folders() {
        let root = sambl_test_fakes::scratch_dir().join("chat-files-prune");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("run-a")).unwrap();
        std::fs::create_dir_all(root.join("run-b")).unwrap();
        std::fs::write(root.join("run-a").join("old.png"), b"x").unwrap();
        std::fs::write(root.join("run-b").join("new.png"), b"x").unwrap();
        let none = HashSet::new();
        // Nothing is old yet.
        assert_eq!(prune(&root, SystemTime::now(), KEEP, &none), 0);
        // A month on, both are; a kept plan's folder is spared.
        let later = SystemTime::now() + KEEP + Duration::from_secs(60);
        let kept: HashSet<String> = ["run-b".to_string()].into();
        assert_eq!(prune(&root, later, KEEP, &kept), 1);
        assert!(!root.join("run-a").exists());
        assert!(root.join("run-b").join("new.png").exists());
        assert_eq!(prune(&root, later, KEEP, &none), 1);
        assert!(!root.join("run-b").exists());
        assert!(root.exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
