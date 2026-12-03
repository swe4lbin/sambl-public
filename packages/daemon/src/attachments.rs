//! Files pasted or dropped on a pane (`POST /panes/<pane>/attachments`,
//! see `http`): the UI uploads what the agent cannot open from where it is
//! (an image on the clipboard, a file from another machine) and types the
//! saved path into the pane. Files go to `attachments/` in the pane's
//! scratch folder (`SAMBL_SCRATCH_DIR`), which Sambl removes when the pane
//! ends; never anywhere else. A name keeps the original file name,
//! sanitized and de-duplicated (`shot.png`, `shot (1).png`); a name with a
//! path in it is refused. Each file is capped at
//! `GlobalSettings::attachment_max_mb`. Nothing is journaled: the file is
//! the pane's scratch, and the log line names the pane, file and size.

use crate::{Daemon, SessionRole};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

/// Folder under a pane's scratch folder holding its attachments.
pub(crate) const ATTACHMENTS_DIR: &str = "attachments";

/// Request header with the file's name, percent-encoded UTF-8 (or the
/// `name` query parameter).
pub(crate) const NAME_HEADER: &str = "X-Sambl-File-Name";

/// Longest saved name, in characters, extension included.
const MAX_NAME_CHARS: usize = 120;

/// The pane ID in an attachment upload path, still percent-encoded.
pub(crate) fn route(path: &str) -> Option<&str> {
    let pane = path.strip_prefix("/panes/")?.strip_suffix("/attachments")?;
    (!pane.is_empty() && !pane.contains('/')).then_some(pane)
}

/// Why an upload was refused: an HTTP status and the message for the UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Refusal {
    pub status: u16,
    pub message: String,
}

impl Refusal {
    pub(crate) fn new(status: u16, message: impl Into<String>) -> Self {
        Self {
            status,
            message: message.into(),
        }
    }
}

/// A saved attachment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Saved {
    /// Absolute path on this machine.
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
}

/// The file name to save `raw` under. Characters Windows forbids become
/// `_`, reserved device names get a `_` prefix, trailing dots and spaces
/// go, and long names are shortened keeping the extension. A name that
/// names a folder (`a/b`, `..\x`, `C:x`) is refused. An empty name becomes
/// `attachment`, with an extension from `content_type` for images.
pub(crate) fn safe_name(raw: &str, content_type: Option<&str>) -> Result<String, Refusal> {
    let raw = raw.trim();
    if raw.contains(['/', '\\', ':']) || raw == "." || raw == ".." {
        return Err(Refusal::new(
            400,
            format!("refused the file name {raw:?}: it names a folder"),
        ));
    }
    let mut name: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*') {
                '_'
            } else {
                c
            }
        })
        .collect();
    while name.ends_with(['.', ' ']) {
        name.pop();
    }
    let name_start = name.trim_start_matches(['.', ' ']);
    if name_start.is_empty() {
        name = format!("attachment{}", extension_for(content_type));
    }
    let (stem, _) = split_ext(&name);
    let device = stem.trim_end().to_ascii_uppercase();
    let reserved = matches!(device.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((device.starts_with("COM") || device.starts_with("LPT"))
            && device.len() == 4
            && device.as_bytes()[3].is_ascii_digit());
    if reserved {
        name = format!("_{name}");
    }
    if name.chars().count() > MAX_NAME_CHARS {
        let (stem, ext) = split_ext(&name);
        let ext: String = ext.chars().take(16).collect();
        let keep = MAX_NAME_CHARS - ext.chars().count();
        name = stem
            .chars()
            .take(keep)
            .collect::<String>()
            .trim_end()
            .to_owned()
            + &ext;
    }
    Ok(name)
}

/// `name` split before its extension's dot (`a.tar.gz` → `a.tar`, `.gz`).
fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    }
}

fn extension_for(content_type: Option<&str>) -> &'static str {
    let mime = content_type
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "image/png" => ".png",
        "image/jpeg" => ".jpg",
        "image/gif" => ".gif",
        "image/webp" => ".webp",
        "image/bmp" => ".bmp",
        "application/pdf" => ".pdf",
        "text/plain" => ".txt",
        _ => "",
    }
}

/// Create `name` in `dir`, or `stem (1).ext`, `stem (2).ext`, ... when it
/// is taken. Never replaces a file.
pub(crate) fn create_unique(dir: &Path, name: &str) -> io::Result<(PathBuf, String, File)> {
    let (stem, ext) = split_ext(name);
    for n in 0..10_000u32 {
        let candidate = if n == 0 {
            name.to_owned()
        } else {
            format!("{stem} ({n}){ext}")
        };
        let path = dir.join(&candidate);
        match OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(file) => return Ok((path, candidate, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "too many files with this name",
    ))
}

/// Where an upload for a pane goes, as the daemon decided under its lock.
#[derive(Debug, Clone)]
pub(crate) struct Target {
    pub dir: PathBuf,
    pub max_bytes: u64,
}

impl Daemon {
    /// The attachments folder of an open pane (created, with the pane's
    /// scratch folder if that is missing) and the size cap. Unknown or
    /// closed panes are refused.
    pub(crate) fn attachment_target(&self, pane_id: &str) -> Result<Target, Refusal> {
        let panes = self.journal.panes().unwrap_or_default();
        let Some(pane) = panes.into_iter().find(|pane| pane.id.0 == pane_id) else {
            return Err(Refusal::new(
                404,
                format!("no open pane {pane_id}: it was closed, or never existed"),
            ));
        };
        let settings = self.journal.global_settings().unwrap_or_default();
        let max_bytes = settings.attachment_max_bytes();
        if max_bytes == 0 {
            return Err(Refusal::new(
                403,
                "attachments are turned off (attachment_max_mb is 0)",
            ));
        }
        let scratch = self
            .prepare_scratch(&pane.id, SessionRole::Agent, &pane.run_id, None)
            .ok_or_else(|| Refusal::new(500, "the pane's scratch folder could not be created"))?;
        let dir = scratch.join(ATTACHMENTS_DIR);
        std::fs::create_dir_all(&dir).map_err(|error| {
            Refusal::new(500, format!("could not create {}: {error}", dir.display()))
        })?;
        let dir = std::path::absolute(&dir).unwrap_or(dir);
        Ok(Target { dir, max_bytes })
    }
}

/// Save `len` bytes from `body` as `name` in `target`. Called outside the
/// daemon lock. A body larger than the cap is refused before anything is
/// read or written; a body that ends early leaves no file behind.
pub(crate) fn save(
    target: &Target,
    raw_name: &str,
    content_type: Option<&str>,
    len: u64,
    body: &mut impl Read,
) -> Result<Saved, Refusal> {
    if len > target.max_bytes {
        return Err(too_big(raw_name, len, target.max_bytes));
    }
    let name = safe_name(raw_name, content_type)?;
    let (path, name, mut file) = create_unique(&target.dir, &name)
        .map_err(|error| Refusal::new(500, format!("could not save {name}: {error}")))?;
    let copied = io::copy(&mut body.take(len), &mut file).and_then(|copied| {
        file.flush()?;
        Ok(copied)
    });
    drop(file);
    match copied {
        Ok(copied) if copied == len => {
            tracing::info!(name = %name, bytes = len, dir = %target.dir.display(), "attachment saved");
            Ok(Saved {
                path,
                name,
                bytes: len,
            })
        }
        Ok(copied) => {
            let _ = std::fs::remove_file(&path);
            Err(Refusal::new(
                400,
                format!("the upload of {name} ended after {copied} of {len} bytes"),
            ))
        }
        Err(error) => {
            let _ = std::fs::remove_file(&path);
            Err(Refusal::new(500, format!("could not save {name}: {error}")))
        }
    }
}

/// The refusal for a file over the cap, in the UI's words.
pub(crate) fn too_big(name: &str, len: u64, max: u64) -> Refusal {
    let mb = |bytes: u64| (bytes as f64 / (1u64 << 20) as f64 * 10.0).round() / 10.0;
    let what = if name.trim().is_empty() {
        "the file".to_owned()
    } else {
        name.trim().to_owned()
    };
    Refusal::new(
        413,
        format!(
            "{what} is too big to attach: {} MB, the limit is {} MB (attachment_max_mb)",
            mb(len),
            mb(max)
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fresh_dir(name: &str) -> PathBuf {
        let dir = sambl_test_fakes::scratch_dir().join(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn route_takes_the_pane_from_the_path() {
        assert_eq!(route("/panes/pane-1/attachments"), Some("pane-1"));
        assert_eq!(route("/panes//attachments"), None);
        assert_eq!(route("/panes/a/b/attachments"), None);
        assert_eq!(route("/panes/pane-1"), None);
    }

    #[test]
    fn names_are_sanitized_and_paths_refused() {
        let ok = |raw: &str| safe_name(raw, None).unwrap();
        assert_eq!(ok("shot.png"), "shot.png");
        assert_eq!(ok("Rapport 2026 är klar.pdf"), "Rapport 2026 är klar.pdf");
        assert_eq!(ok("a<b>c|d?e*f\"g.txt"), "a_b_c_d_e_f_g.txt");
        assert_eq!(ok("tab\there.txt"), "tab_here.txt");
        assert_eq!(ok("trailing. . "), "trailing");
        assert_eq!(ok("CON.txt"), "_CON.txt");
        assert_eq!(ok("lpt1"), "_lpt1");
        assert_eq!(ok("COMMA.txt"), "COMMA.txt");
        assert_eq!(safe_name("", Some("image/png")).unwrap(), "attachment.png");
        assert_eq!(safe_name("...", None).unwrap(), "attachment");
        let long = format!("{}.png", "x".repeat(300));
        let short = ok(&long);
        assert_eq!(short.chars().count(), MAX_NAME_CHARS);
        assert!(short.ends_with("x.png"), "{short}");
        for trick in [
            "../evil.txt",
            "..\\evil.txt",
            "sub/x.png",
            "C:evil",
            "C:\\Windows\\x",
            "..",
            ".",
            "\\\\server\\share\\x",
        ] {
            let refusal = safe_name(trick, None).unwrap_err();
            assert_eq!(refusal.status, 400, "{trick}");
        }
    }

    #[test]
    fn taken_names_get_a_number() {
        let dir = fresh_dir("unique");
        let first = create_unique(&dir, "shot.png").unwrap();
        let second = create_unique(&dir, "shot.png").unwrap();
        let third = create_unique(&dir, "shot.png").unwrap();
        let bare = create_unique(&dir, "notes").unwrap();
        let bare2 = create_unique(&dir, "notes").unwrap();
        assert_eq!(first.1, "shot.png");
        assert_eq!(second.1, "shot (1).png");
        assert_eq!(third.1, "shot (2).png");
        assert_eq!(bare.1, "notes");
        assert_eq!(bare2.1, "notes (1)");
    }

    #[test]
    fn save_writes_the_body_and_refuses_what_does_not_fit() {
        let dir = fresh_dir("save");
        let target = Target {
            dir: dir.clone(),
            max_bytes: 8,
        };
        let saved = save(&target, "a.txt", None, 5, &mut &b"hello"[..]).unwrap();
        assert_eq!(std::fs::read(&saved.path).unwrap(), b"hello");
        assert_eq!(saved.bytes, 5);
        let refusal = save(&target, "big.bin", None, 9, &mut &b"123456789"[..]).unwrap_err();
        assert_eq!(refusal.status, 413);
        assert!(!dir.join("big.bin").exists());
        // A body that ends early leaves nothing behind.
        let refusal = save(&target, "cut.bin", None, 6, &mut &b"abc"[..]).unwrap_err();
        assert_eq!(refusal.status, 400, "{refusal:?}");
        assert!(!dir.join("cut.bin").exists());
    }
}
