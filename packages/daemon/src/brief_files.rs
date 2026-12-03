//! Brief images (`BriefBlock::Image`) the daemon keeps, and the route that
//! serves them (`GET /briefs/<brief id>/images/<n>`, see `http`).
//!
//! - Agents attach screenshots from their scratch folders (`sambl brief ask
//!   --attach shot.png` sends a `file://` URI), which Sambl removes when the
//!   pane ends. So when a brief is created, each image block naming a local
//!   image file (a `file://` URI or an absolute path with an image
//!   extension, at most `attachment_max_mb`) is copied to
//!   `<data dir>/brief-files/<brief id>/<block index>.<ext>` and its artifact
//!   becomes the copy's `file://` URI before the brief is journaled. A
//!   missing, oversized or non-image file leaves the block as it was.
//! - Over HTTP the copy runs outside the daemon lock, into a staging folder
//!   (`staged-...`) that `create_brief` renames to the brief's id; anything
//!   else that creates briefs copies under the lock.
//! - The route serves block `n` of a brief only when it is an image with a
//!   `file://` artifact, an image extension and an existing file, typed by
//!   extension and never sniffed; SVG gets a CSP without scripts.

use crate::Daemon;
use sambl_wire::BriefBlock;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Folder under the data dir with the kept images, one folder per brief.
pub(crate) const DIR: &str = "brief-files";
/// Image extensions kept and served (lowercase).
pub(crate) const IMAGE_EXTENSIONS: [&str; 6] = ["png", "jpg", "jpeg", "gif", "webp", "svg"];
/// Name prefix of a folder images are staged in before their brief exists.
const STAGING_PREFIX: &str = "staged-";
/// Largest image the route serves.
pub(crate) const MAX_SERVED_BYTES: u64 = 64 << 20;

/// `%XX` escapes decoded; `+` stays (paths, not query strings).
pub(crate) fn percent_decode_path(text: &str) -> String {
    let bytes = text.as_bytes();
    let hex = |b: u8| (b as char).to_digit(16);
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes.get(i..i + 3) {
            Some([b'%', h, l]) if hex(*h).is_some() && hex(*l).is_some() => {
                out.push((hex(*h).unwrap_or(0) * 16 + hex(*l).unwrap_or(0)) as u8);
                i += 3;
            }
            _ => {
                out.push(bytes[i]);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Whether `text` starts with a drive (`C:`).
fn has_drive(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// The path of a `file://` URI, unescaped only when the literal path does
/// not exist (the CLI sends paths unescaped: `file:///C:/a b/shot.png`).
/// `None` for other text.
pub(crate) fn file_uri_path(uri: &str) -> Option<PathBuf> {
    let uri = uri.trim();
    let rest = uri
        .get(..7)
        .filter(|scheme| scheme.eq_ignore_ascii_case("file://"))
        .map(|_| &uri[7..])?;
    let rest = rest.split(['?', '#']).next().unwrap_or("");
    let rest = rest
        .strip_prefix("localhost/")
        .map_or(rest.to_owned(), |r| format!("/{r}"));
    let to_path = |text: &str| -> Option<PathBuf> {
        let path = match text.strip_prefix('/') {
            Some(after) if has_drive(after) => after.to_owned(),
            Some(_) => text.to_owned(),
            // `file://server/share/x`: a UNC path.
            None if !text.is_empty() => format!("//{text}"),
            None => return None,
        };
        let path = PathBuf::from(path);
        path.is_absolute().then_some(path)
    };
    let literal = to_path(&rest)?;
    if rest.contains('%') && !literal.exists() {
        return to_path(&percent_decode_path(&rest)).or(Some(literal));
    }
    Some(literal)
}

/// A local file an image artifact names: a `file://` URI or an absolute
/// path.
pub(crate) fn local_path(artifact: &str) -> Option<PathBuf> {
    file_uri_path(artifact).or_else(|| {
        let path = PathBuf::from(artifact.trim());
        path.is_absolute().then_some(path)
    })
}

/// `path`'s extension when it is an image one (lowercase).
pub(crate) fn image_extension(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    IMAGE_EXTENSIONS.iter().copied().find(|known| *known == ext)
}

/// The `Content-Type` of an image extension.
pub(crate) fn content_type(ext: &str) -> &'static str {
    match ext {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

/// The extra response headers of a served image.
pub(crate) fn response_headers(ext: &str) -> String {
    let mut headers = String::from(
        "X-Content-Type-Options: nosniff\r\nCache-Control: private, max-age=300\r\nReferrer-Policy: no-referrer\r\n",
    );
    if ext == "svg" {
        headers
            .push_str("Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'\r\n");
    }
    headers
}

/// The `file://` URI of an absolute path, the way the CLI writes them
/// (`file:///C:/dir/shot.png`).
pub(crate) fn file_uri(path: &Path) -> String {
    let text = path.to_string_lossy().replace('\\', "/");
    format!("file:///{}", text.trim_start_matches('/'))
}

/// The brief id and block index of `/briefs/<id>/images/<n>`.
pub(crate) fn route(path: &str) -> Option<(String, usize)> {
    let rest = path.strip_prefix("/briefs/")?;
    let (id, n) = rest.split_once("/images/")?;
    let id = percent_decode_path(id);
    let valid = !id.is_empty() && !id.contains(['/', '\\']);
    let n = n.parse::<usize>().ok()?;
    valid.then_some((id, n))
}

/// A local image an image block names that is not kept yet (not under
/// `root`): its path and extension.
fn keepable(block: &BriefBlock, root: &Path) -> Option<(PathBuf, &'static str)> {
    let BriefBlock::Image { artifact, .. } = block else {
        return None;
    };
    let path = local_path(artifact)?;
    let ext = image_extension(&path)?;
    (!path.starts_with(root)).then_some((path, ext))
}

/// Whether any block names a local image to keep (no file system access).
pub(crate) fn has_keepable(blocks: &[BriefBlock], root: &Path) -> bool {
    blocks.iter().any(|block| keepable(block, root).is_some())
}

/// Copy each image block's local image (not under `root` already) into
/// `dir` as `<block index>.<ext>` and point the block at the copy. Files
/// that are missing, not files, unreadable or over `max_bytes`
/// stay as they were. Returns how many were copied.
pub(crate) fn keep_images(
    blocks: &mut [BriefBlock],
    dir: &Path,
    max_bytes: u64,
    root: &Path,
) -> usize {
    let mut copied = 0;
    for (index, block) in blocks.iter_mut().enumerate() {
        let Some((source, ext)) = keepable(block, root) else {
            continue;
        };
        let size = match std::fs::metadata(&source) {
            Ok(meta) if meta.is_file() => meta.len(),
            _ => continue,
        };
        if size > max_bytes {
            tracing::info!(file = %source.display(), size, max_bytes, "brief image over attachment_max_mb: not kept");
            continue;
        }
        let dest = dir.join(format!("{index}.{ext}"));
        let kept = std::fs::create_dir_all(dir).and_then(|()| std::fs::copy(&source, &dest));
        match kept {
            Ok(_) => {
                if let BriefBlock::Image { artifact, .. } = block {
                    *artifact = file_uri(&dest);
                }
                copied += 1;
            }
            Err(error) => {
                tracing::warn!(%error, file = %source.display(), "keeping a brief image failed");
            }
        }
    }
    copied
}

/// Images staged outside the daemon lock for a brief about to be created.
#[derive(Debug, Clone)]
pub(crate) struct Staging {
    /// The staging folder (`<root>/staged-...`).
    pub dir: PathBuf,
    /// The kept images' root (`<data dir>/brief-files`).
    pub root: PathBuf,
    pub max_bytes: u64,
}

impl Staging {
    /// Copy the blocks' images into the staging folder (outside the lock).
    pub(crate) fn run(&self, blocks: &mut [BriefBlock]) -> usize {
        keep_images(blocks, &self.dir, self.max_bytes, &self.root)
    }

    /// Remove what is left of the staging folder (its brief was refused).
    pub(crate) fn discard(&self) {
        if self.dir.exists() {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// A fresh staging folder name: this process, the time, a counter.
fn staging_name() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    format!(
        "{STAGING_PREFIX}{}-{}-{}",
        std::process::id(),
        Daemon::now_millis(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// Point blocks kept in a staging folder under `root` at `dir`, renaming
/// the staging folder to `dir` (cheap: one folder on one volume). When the
/// rename fails they keep pointing at the staging folder, which still
/// holds them.
fn adopt_staged(blocks: &mut [BriefBlock], root: &Path, dir: &Path) {
    let staged_dir = |block: &BriefBlock| -> Option<PathBuf> {
        let BriefBlock::Image { artifact, .. } = block else {
            return None;
        };
        let parent = file_uri_path(artifact)?.parent()?.to_path_buf();
        let staged = parent.parent() == Some(root)
            && parent
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with(STAGING_PREFIX));
        staged.then_some(parent)
    };
    let Some(staging) = blocks.iter().find_map(staged_dir) else {
        return;
    };
    if dir.exists() || std::fs::rename(&staging, dir).is_err() {
        tracing::warn!(staging = %staging.display(), "brief images stay in their staging folder");
        return;
    }
    for block in blocks.iter_mut() {
        if staged_dir(block).as_deref() != Some(staging.as_path()) {
            continue;
        }
        if let BriefBlock::Image { artifact, .. } = block {
            if let Some(name) =
                file_uri_path(artifact).and_then(|p| p.file_name().map(|n| n.to_owned()))
            {
                *artifact = file_uri(&dir.join(name));
            }
        }
    }
}

impl Daemon {
    /// Where kept brief images go: `<data dir>/brief-files`, or a folder of
    /// this test process / temp dir for an in-memory journal (like check
    /// logs). Absolute.
    pub(crate) fn brief_files_root(&self) -> PathBuf {
        let root = match &self.data_dir {
            Some(dir) => dir.join(DIR),
            None if cfg!(test) || crate::test_mode::active() => self
                .worktree_root
                .join("sambl-brief-files")
                .join(&self.instance_id),
            None => std::env::temp_dir()
                .join("sambl-brief-files")
                .join(&self.instance_id),
        };
        std::path::absolute(&root).unwrap_or(root)
    }

    /// The images cap; 0 = attachments (and kept images) are off.
    fn brief_image_max_bytes(&self) -> u64 {
        self.journal
            .global_settings()
            .map(|settings| settings.attachment_max_bytes())
            .unwrap_or(0)
    }

    /// For a `BriefCreate` over HTTP: where its images are copied outside
    /// the lock, when it has any to keep.
    pub(crate) fn brief_images_staging(&self, blocks: &[BriefBlock]) -> Option<Staging> {
        let root = self.brief_files_root();
        if !has_keepable(blocks, &root) {
            return None;
        }
        let max_bytes = self.brief_image_max_bytes();
        (max_bytes > 0).then(|| Staging {
            dir: root.join(staging_name()),
            root,
            max_bytes,
        })
    }

    /// Keep brief `id`'s images (see the module docs): adopt those staged
    /// outside the lock, copy the rest.
    pub(crate) fn keep_brief_images(&self, id: &str, blocks: &mut [BriefBlock]) {
        if !blocks
            .iter()
            .any(|block| matches!(block, BriefBlock::Image { .. }))
        {
            return;
        }
        let root = self.brief_files_root();
        let dir = root.join(id);
        adopt_staged(blocks, &root, &dir);
        let max_bytes = self.brief_image_max_bytes();
        if max_bytes > 0 && has_keepable(blocks, &root) {
            keep_images(blocks, &dir, max_bytes, &root);
        }
    }

    /// The file `GET /briefs/<id>/images/<n>` serves, and its extension:
    /// block `n` of brief `id` when it is an image whose `file://` artifact
    /// names an existing file with an image extension that Sambl kept
    /// (under [`Daemon::brief_files_root`]). An image that was never copied
    /// (missing, too big) is not served: a brief may name any path, and the
    /// route must not show any image on the PC, or a network share, to a
    /// paired phone.
    pub(crate) fn brief_image_file(&self, id: &str, n: usize) -> Option<(PathBuf, &'static str)> {
        let brief = self.journal.brief(id).ok()??;
        let BriefBlock::Image { artifact, .. } = brief.blocks.get(n)? else {
            return None;
        };
        let path = file_uri_path(artifact)?;
        let ext = image_extension(&path)?;
        let root = std::fs::canonicalize(self.brief_files_root()).ok()?;
        let real = std::fs::canonicalize(&path).ok()?;
        (real.starts_with(&root) && real.is_file()).then_some((path, ext))
    }
}

/// Read an image to serve (outside the lock); `None` when it is gone or
/// over [`MAX_SERVED_BYTES`].
pub(crate) fn read_image(path: &Path) -> Option<Vec<u8>> {
    let meta = std::fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SERVED_BYTES {
        return None;
    }
    std::fs::read(path).ok()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn file_uris_and_absolute_paths_name_local_files() {
        if cfg!(windows) {
            assert_eq!(
                local_path("file:///C:/Users/me/shot.png"),
                Some(PathBuf::from("C:/Users/me/shot.png"))
            );
            assert_eq!(
                local_path("FILE:///C:/a b/shot.png"),
                Some(PathBuf::from("C:/a b/shot.png"))
            );
            assert_eq!(
                local_path("file:///C:/missing%20dir/x.png"),
                Some(PathBuf::from("C:/missing dir/x.png"))
            );
            assert_eq!(
                local_path(r"C:\shots\a.png"),
                Some(PathBuf::from(r"C:\shots\a.png"))
            );
            assert_eq!(
                local_path("file://server/share/a.png"),
                Some(PathBuf::from("//server/share/a.png"))
            );
        }
        assert_eq!(local_path("https://example.com/a.png"), None);
        assert_eq!(local_path("artifact-12"), None);
        assert_eq!(local_path("shots/a.png"), None);
        assert_eq!(local_path("data:image/png;base64,AAAA"), None);
    }

    #[test]
    fn routes_name_a_brief_and_a_block() {
        assert_eq!(
            route("/briefs/brief-12/images/0"),
            Some(("brief-12".into(), 0))
        );
        assert_eq!(
            route("/briefs/brief-12/images/3"),
            Some(("brief-12".into(), 3))
        );
        assert_eq!(route("/briefs/brief-12/images/x"), None);
        assert_eq!(route("/briefs//images/0"), None);
        assert_eq!(route("/briefs/a%2Fb/images/0"), None);
        assert_eq!(route("/briefs/brief-1/image/0"), None);
    }

    use sambl_natives::scratch::TempGuard;
    use sambl_wire::{BriefTarget, Command};

    /// A daemon keeping its state in `dir/data`, with a plan rooted at `dir`
    /// and images capped at 1 MiB.
    pub(crate) fn daemon_with_plan(dir: &Path) -> (Daemon, sambl_wire::RunId) {
        let mut daemon = Daemon::in_memory().unwrap();
        daemon.data_dir = Some(dir.join("data"));
        daemon
            .execute(Command::RunCreate {
                by: None,
                name: "images".into(),
                root: dir.to_string_lossy().into_owned(),
                base_branches: Vec::new(),
                parent: None,
                waits: Vec::new(),
                workspace_name: None,
                testing: Default::default(),
            })
            .unwrap();
        let mut settings = daemon.journal.global_settings().unwrap();
        settings.attachment_max_mb = Some(1);
        daemon.execute(Command::SettingsSet { settings }).unwrap();
        let run = daemon.snapshot().unwrap().runs[0].id.clone();
        (daemon, run)
    }

    pub(crate) fn image(artifact: String) -> BriefBlock {
        BriefBlock::Image {
            artifact,
            alt: Some("shot".into()),
        }
    }

    /// Create a brief with `blocks`; returns its id.
    pub(crate) fn create(
        daemon: &mut Daemon,
        run: &sambl_wire::RunId,
        blocks: Vec<BriefBlock>,
    ) -> String {
        daemon
            .execute(Command::BriefCreate {
                run_id: run.clone(),
                from: "agent-1".into(),
                attempt_id: None,
                stage_id: None,
                to: Some(BriefTarget::User),
                urgency: Default::default(),
                title: "Look at this".into(),
                blocks,
                answer_spec: None,
                default_answer: None,
                timeout_secs: None,
                needs_desk: false,
                brief_kind: None,
                permission: None,
            })
            .unwrap();
        daemon.journal.briefs().unwrap().pop().unwrap().id
    }

    fn artifact(daemon: &Daemon, id: &str, n: usize) -> String {
        match &daemon.journal.brief(id).unwrap().unwrap().blocks[n] {
            BriefBlock::Image { artifact, .. } => artifact.clone(),
            other => panic!("block {n} is no image: {other:?}"),
        }
    }

    #[test]
    fn creating_a_brief_copies_its_local_images_and_leaves_the_rest() {
        let dir = TempGuard::new("brief-files-keep");
        let (mut daemon, run) = daemon_with_plan(&dir);
        let shot = dir.join("shot.png");
        std::fs::write(&shot, b"png bytes").unwrap();
        let big = dir.join("big.png");
        std::fs::write(&big, vec![7u8; (1 << 20) + 1]).unwrap();
        let notes = dir.join("notes.txt");
        std::fs::write(&notes, "text").unwrap();
        let blocks = vec![
            image(file_uri(&shot)),
            image(file_uri(&dir.join("missing.png"))),
            image(file_uri(&big)),
            image(file_uri(&notes)),
            image("https://example.com/a.png".into()),
            image(shot.to_string_lossy().into_owned()),
        ];
        let originals: Vec<String> = blocks
            .iter()
            .map(|block| match block {
                BriefBlock::Image { artifact, .. } => artifact.clone(),
                _ => unreachable!(),
            })
            .collect();
        let id = create(&mut daemon, &run, blocks);
        // The screenshot's scratch folder goes away with its pane.
        std::fs::remove_file(&shot).unwrap();

        let kept_dir = dir.join("data").join(DIR).join(&id);
        let kept = std::path::absolute(kept_dir.join("0.png")).unwrap();
        assert_eq!(artifact(&daemon, &id, 0), file_uri(&kept));
        assert_eq!(std::fs::read(&kept).unwrap(), b"png bytes");
        // A bare absolute path is kept the same way, under its own index.
        let kept5 = std::path::absolute(kept_dir.join("5.png")).unwrap();
        assert_eq!(artifact(&daemon, &id, 5), file_uri(&kept5));
        // Missing, over the cap, not an image, not local: unchanged.
        for (n, original) in originals.iter().enumerate().take(5).skip(1) {
            assert_eq!(artifact(&daemon, &id, n), *original, "block {n}");
        }
        assert!(!kept_dir.join("2.png").exists());
        // The route's lookup serves the copy and nothing else.
        assert_eq!(
            daemon.brief_image_file(&id, 0),
            Some((file_uri_path(&artifact(&daemon, &id, 0)).unwrap(), "png"))
        );
        assert_eq!(daemon.brief_image_file(&id, 1), None);
        // It exists but was never kept (over the cap): a brief may name any
        // image on the PC, which the route must not show.
        assert!(big.is_file());
        assert_eq!(daemon.brief_image_file(&id, 2), None);
        assert_eq!(daemon.brief_image_file(&id, 3), None);
        assert_eq!(daemon.brief_image_file(&id, 4), None);
        assert_eq!(daemon.brief_image_file(&id, 9), None);
        assert_eq!(daemon.brief_image_file("brief-nope", 0), None);
    }

    #[test]
    fn images_staged_outside_the_lock_move_to_their_brief() {
        let dir = TempGuard::new("brief-files-staged");
        let (mut daemon, run) = daemon_with_plan(&dir);
        let shot = dir.join("shot.webp");
        std::fs::write(&shot, b"webp").unwrap();
        let mut blocks = vec![
            BriefBlock::Markdown { text: "see".into() },
            image(file_uri(&shot)),
        ];
        let staging = daemon
            .brief_images_staging(&blocks)
            .expect("an image to keep");
        assert_eq!(staging.run(&mut blocks), 1);
        assert!(staging.dir.join("1.webp").is_file());
        let id = create(&mut daemon, &run, blocks);
        let kept =
            std::path::absolute(dir.join("data").join(DIR).join(&id).join("1.webp")).unwrap();
        assert_eq!(artifact(&daemon, &id, 1), file_uri(&kept));
        assert_eq!(std::fs::read(&kept).unwrap(), b"webp");
        assert!(
            !staging.dir.exists(),
            "the staging folder became the brief's"
        );
        // Nothing to keep: no staging.
        assert!(daemon
            .brief_images_staging(&[image("https://example.com/a.png".into())])
            .is_none());
    }

    #[test]
    fn extensions_and_types() {
        assert_eq!(image_extension(Path::new("a/B.PNG")), Some("png"));
        assert_eq!(image_extension(Path::new("a/b.svg")), Some("svg"));
        assert_eq!(image_extension(Path::new("a/b.html")), None);
        assert_eq!(image_extension(Path::new("a/b")), None);
        assert_eq!(content_type("jpeg"), "image/jpeg");
        assert!(response_headers("svg").contains("Content-Security-Policy: default-src 'none'"));
        assert!(!response_headers("png").contains("Content-Security-Policy"));
        assert!(response_headers("png").contains("X-Content-Type-Options: nosniff"));
    }
}
