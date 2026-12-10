use crate::{config::Config, types::Reason};
use serde::{Deserialize, Serialize};
use std::{
    fs::File,
    io::{Read, Seek, SeekFrom},
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Review {
    #[default]
    Unreviewed,
    Kept,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ClipMeta {
    /// Sortable and filename-safe, e.g. `20261210-213005-123`.
    pub id: String,
    /// Stable filename-safe id: the sanitized executable stem, lowercase.
    pub game_id: String,
    pub game_name: String,
    pub created_unix: u64,
    pub duration_s: f32,
    pub score: f32,
    pub reasons: Vec<Reason>,
    #[serde(default)]
    pub review: Review,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Clip {
    pub meta: ClipMeta,
    /// Folder of the video.
    pub dir: PathBuf,
    /// Folder of the metadata.
    pub meta_dir: PathBuf,
    pub bytes: u64,
}

impl Clip {
    pub fn video(&self) -> PathBuf {
        self.dir.join(format!("{}.mp4", self.meta.id))
    }
    pub fn sidecar(&self) -> PathBuf {
        self.meta_dir.join(format!("{}.json", self.meta.id))
    }
    /// Separate thumbnail of a clip from before covers were embedded in the mp4.
    pub fn legacy_thumbnail(&self) -> PathBuf {
        self.dir.join(format!("{}.jpg", self.meta.id))
    }
}

fn subdirs(root: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect()
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect()
}

/// All complete clips, newest first: metadata under `meta_root` whose video exists under
/// `root`. Skips anything malformed.
pub fn scan(root: &Path, meta_root: &Path) -> Vec<Clip> {
    let mut clips = Vec::new();
    for meta_dir in subdirs(meta_root) {
        let Some(game) = meta_dir.file_name() else {
            continue;
        };
        let dir = root.join(game);
        for file in json_files(&meta_dir) {
            if let Some(clip) = load(&dir, &meta_dir, &file) {
                clips.push(clip);
            }
        }
    }
    clips.sort_by(|a, b| (b.meta.created_unix, &b.meta.id).cmp(&(a.meta.created_unix, &a.meta.id)));
    clips
}

fn load(dir: &Path, meta_dir: &Path, sidecar: &Path) -> Option<Clip> {
    let meta: ClipMeta = crate::paths::read_json(sidecar)?;
    // A sidecar whose name disagrees with its id would make `Clip` paths point elsewhere.
    if sidecar.file_stem()?.to_str()? != meta.id {
        return None;
    }
    let clip = Clip {
        meta,
        dir: dir.to_path_buf(),
        meta_dir: meta_dir.to_path_buf(),
        bytes: 0,
    };
    let video = std::fs::metadata(clip.video()).ok()?;
    Some(Clip {
        bytes: video.len(),
        ..clip
    })
}

/// Moves metadata that older versions kept next to the videos into `meta_root`, then drops
/// metadata whose video was deleted.
pub fn tidy(root: &Path, meta_root: &Path) {
    // A missing root may be an unplugged drive, which says nothing about its clips.
    if !root.is_dir() {
        return;
    }
    for dir in subdirs(root) {
        let Some(game) = dir.file_name() else {
            continue;
        };
        for file in json_files(&dir) {
            // Only files that really are ours: the folder is the user's.
            let Some(clip) = load(&dir, &dir, &file) else {
                continue;
            };
            let target = meta_root.join(game).join(format!("{}.json", clip.meta.id));
            if target.exists() || crate::paths::write_json(&target, &clip.meta).is_ok() {
                let _ = std::fs::remove_file(&file);
            }
        }
    }
    for meta_dir in subdirs(meta_root) {
        let Some(game) = meta_dir.file_name() else {
            continue;
        };
        for file in json_files(&meta_dir) {
            let Some(stem) = file.file_stem().and_then(|s| s.to_str()) else {
                continue;
            };
            let video = root.join(game).join(format!("{stem}.mp4"));
            // Any error other than "not found" leaves the metadata alone.
            if matches!(video.try_exists(), Ok(false)) {
                let _ = std::fs::remove_file(&file);
            }
        }
        // Fails unless empty, which is the point.
        let _ = std::fs::remove_dir(&meta_dir);
    }
}

/// The JPEG embedded as the mp4's cover. Reads only the file's index, not the video.
pub fn cover(video: &Path) -> Option<Vec<u8>> {
    let mut f = File::open(video).ok()?;
    let end = f.metadata().ok()?.len();
    let mut pos = 0;
    while pos + 8 <= end {
        f.seek(SeekFrom::Start(pos)).ok()?;
        let mut h = [0u8; 16];
        f.read_exact(&mut h[..8]).ok()?;
        let mut size = u64::from(u32::from_be_bytes(h[..4].try_into().ok()?));
        let mut head = 8;
        if size == 1 {
            f.read_exact(&mut h[8..]).ok()?;
            size = u64::from_be_bytes(h[8..].try_into().ok()?);
            head = 16;
        }
        if size < head {
            return None;
        }
        if &h[4..8] == b"moov" {
            if size > 64 << 20 {
                return None;
            }
            let mut moov = vec![0; (size - head) as usize];
            f.read_exact(&mut moov).ok()?;
            let meta = atom(atom(&moov, b"udta")?, b"meta")?;
            // `meta` starts with 4 version bytes, `data` with 8 bytes of type and locale.
            let covr = atom(atom(meta.get(4..)?, b"ilst")?, b"covr")?;
            let jpg = atom(covr, b"data")?.get(8..)?;
            return jpg.starts_with(&[0xff, 0xd8]).then(|| jpg.to_vec());
        }
        pos = pos.checked_add(size)?;
    }
    None
}

/// Body of the first child atom called `name`.
fn atom<'a>(mut b: &'a [u8], name: &[u8; 4]) -> Option<&'a [u8]> {
    while b.len() >= 8 {
        let size = u32::from_be_bytes(b[..4].try_into().ok()?) as usize;
        if size < 8 || size > b.len() {
            return None;
        }
        if &b[4..8] == name {
            return Some(&b[8..size]);
        }
        b = &b[size..];
    }
    None
}

const DAY_S: u64 = 86_400;

/// Unreviewed clips to remove under the expiry and size rules. Pure; never returns kept clips.
/// A non-positive `expire_days` or `library_cap_gb` disables that rule rather than deleting everything.
pub fn plan_cleanup(clips: &[Clip], config: &Config, now_unix: u64) -> Vec<Clip> {
    let unreviewed = |c: &&Clip| c.meta.review == Review::Unreviewed;
    let mut remove: Vec<Clip> = Vec::new();
    let mut total: u64 = clips.iter().map(|c| c.bytes).sum();

    let mut rest: Vec<&Clip> = Vec::new();
    for c in clips.iter().filter(unreviewed) {
        let age = now_unix.saturating_sub(c.meta.created_unix);
        if config.expire_days > 0 && age >= u64::from(config.expire_days) * DAY_S {
            total = total.saturating_sub(c.bytes);
            remove.push(c.clone());
        } else {
            rest.push(c);
        }
    }

    if config.library_cap_gb > 0.0 {
        let cap = (f64::from(config.library_cap_gb) * (1u64 << 30) as f64) as u64;
        // Lowest score first; older first among equals.
        rest.sort_by(|a, b| {
            a.meta
                .score
                .total_cmp(&b.meta.score)
                .then(a.meta.created_unix.cmp(&b.meta.created_unix))
        });
        for c in rest {
            if total <= cap {
                break;
            }
            total = total.saturating_sub(c.bytes);
            remove.push(c.clone());
        }
    }
    remove
}

/// Permanently remove a clip's files. Cleanup only; user deletes go to the Recycle Bin.
pub fn remove(clip: &Clip) -> std::io::Result<()> {
    // Sidecar first: its absence marks the clip incomplete for readers mid-removal.
    let mut first_err = None;
    for path in [clip.sidecar(), clip.video(), clip.legacy_thumbnail()] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                first_err.get_or_insert(e);
            }
        }
    }
    first_err.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn meta(id: &str, created: u64, score: f32, review: Review) -> ClipMeta {
        ClipMeta {
            id: id.into(),
            game_id: "game".into(),
            game_name: "Game".into(),
            created_unix: created,
            duration_s: 20.0,
            score,
            reasons: vec![Reason::Mic],
            review,
            title: None,
        }
    }

    fn write_clip(root: &Path, m: &ClipMeta, size: usize) {
        let dir = root.join("clips").join(&m.game_id);
        let meta = root.join("meta").join(&m.game_id);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&meta).unwrap();
        fs::write(dir.join(format!("{}.mp4", m.id)), vec![0u8; size]).unwrap();
        fs::write(
            meta.join(format!("{}.json", m.id)),
            serde_json::to_vec(m).unwrap(),
        )
        .unwrap();
    }

    fn scan(root: &Path) -> Vec<Clip> {
        super::scan(&root.join("clips"), &root.join("meta"))
    }

    fn tidy(root: &Path) {
        super::tidy(&root.join("clips"), &root.join("meta"));
    }

    #[test]
    fn tidy_drops_metadata_of_deleted_videos_only() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write_clip(root, &meta("a", 1, 0.5, Review::Unreviewed), 4);
        write_clip(root, &meta("b", 1, 0.5, Review::Kept), 4);
        fs::remove_file(root.join("clips/game/a.mp4")).unwrap();
        tidy(root);
        assert!(!root.join("meta/game/a.json").exists());
        assert!(root.join("meta/game/b.json").exists());
        // The whole library gone (unplugged drive) must not wipe metadata.
        fs::rename(root.join("clips"), root.join("away")).unwrap();
        tidy(root);
        assert!(root.join("meta/game/b.json").exists());
        fs::rename(root.join("away"), root.join("clips")).unwrap();
        // The game's folder deleted: its metadata folder goes too.
        fs::remove_dir_all(root.join("clips/game")).unwrap();
        tidy(root);
        assert!(!root.join("meta/game").exists());
    }

    #[test]
    fn tidy_moves_old_sidecars_and_leaves_foreign_files() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write_clip(root, &meta("a", 1, 0.5, Review::Kept), 4);
        fs::rename(
            root.join("meta/game/a.json"),
            root.join("clips/game/a.json"),
        )
        .unwrap();
        fs::write(root.join("clips/game/notes.json"), b"{}").unwrap();
        assert!(scan(root).is_empty());
        tidy(root);
        assert_eq!(scan(root)[0].meta.review, Review::Kept);
        assert!(!root.join("clips/game/a.json").exists());
        assert!(root.join("clips/game/notes.json").exists());
    }

    #[test]
    fn cover_survives_junk() {
        fn bx(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
            let mut v = (body.len() as u32 + 8).to_be_bytes().to_vec();
            v.extend_from_slice(name);
            v.extend_from_slice(body);
            v
        }
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.mp4");
        let jpg = [0xff, 0xd8, 1, 2];
        let data = bx(b"data", &[&[0; 8][..], &jpg].concat());
        let ilst = bx(b"ilst", &[bx(b"name", b"x"), bx(b"covr", &data)].concat());
        let meta = bx(b"meta", &[&[0; 4][..], &ilst].concat());
        let file = [bx(b"ftyp", b"isom"), bx(b"moov", &bx(b"udta", &meta))].concat();
        fs::write(&p, &file).unwrap();
        assert_eq!(cover(&p).as_deref(), Some(&jpg[..]));
        for n in 0..file.len() {
            fs::write(&p, &file[..n]).unwrap();
            assert_eq!(cover(&p), None);
        }
        fs::write(&p, [0; 64]).unwrap();
        assert_eq!(cover(&p), None);
        assert_eq!(cover(&d.path().join("none")), None);
    }

    fn fake(id: &str, created: u64, score: f32, review: Review, bytes: u64) -> Clip {
        Clip {
            meta: meta(id, created, score, review),
            dir: PathBuf::from("x"),
            meta_dir: PathBuf::from("x"),
            bytes,
        }
    }

    #[test]
    fn scan_skips_incomplete_and_malformed() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        write_clip(root, &meta("a", 100, 0.5, Review::Unreviewed), 10);
        write_clip(root, &meta("b", 200, 0.5, Review::Kept), 10);
        // Sidecar without video, garbage sidecar, mismatched id, stray file.
        let g = root.join("meta/game");
        fs::write(
            g.join("c.json"),
            serde_json::to_vec(&meta("c", 1, 0.0, Review::Kept)).unwrap(),
        )
        .unwrap();
        fs::write(g.join("d.json"), b"{not json").unwrap();
        fs::write(root.join("clips/game/e.mp4"), b"x").unwrap();
        fs::write(
            g.join("f.json"),
            serde_json::to_vec(&meta("zzz", 1, 0.0, Review::Kept)).unwrap(),
        )
        .unwrap();
        fs::write(root.join("meta/stray.json"), b"{}").unwrap();
        let clips = scan(root);
        let ids: Vec<_> = clips.iter().map(|c| c.meta.id.as_str()).collect();
        assert_eq!(ids, ["b", "a"]);
        assert!(clips[0].bytes >= 10);
        assert!(scan(&root.join("missing")).is_empty());
    }

    #[test]
    fn cleanup_expires_only_unreviewed() {
        let day = DAY_S;
        let clips = [
            fake("old", 0, 0.9, Review::Unreviewed, 1),
            fake("old_kept", 0, 0.1, Review::Kept, 1),
            fake("new", 9 * day, 0.1, Review::Unreviewed, 1),
        ];
        let cfg = Config::default(); // 7 days
        let plan = plan_cleanup(&clips, &cfg, 10 * day);
        let ids: Vec<_> = plan.iter().map(|c| c.meta.id.as_str()).collect();
        assert_eq!(ids, ["old"]);
    }

    #[test]
    fn cleanup_cap_removes_lowest_score_and_never_kept() {
        let gb = 1u64 << 30;
        let clips = [
            fake("kept", 1, 0.0, Review::Kept, 6 * gb),
            fake("low", 1, 0.2, Review::Unreviewed, 3 * gb),
            fake("high", 1, 0.9, Review::Unreviewed, 3 * gb),
            fake("mid", 1, 0.5, Review::Unreviewed, 3 * gb),
        ];
        let cfg = Config::default(); // 10 GB, total 15
        let plan = plan_cleanup(&clips, &cfg, 2);
        let ids: Vec<_> = plan.iter().map(|c| c.meta.id.as_str()).collect();
        assert_eq!(ids, ["low", "mid"]);

        // Even when kept clips alone exceed the cap, they stay.
        let only_kept = [fake("k", 1, 0.0, Review::Kept, 20 * gb)];
        assert!(plan_cleanup(&only_kept, &cfg, 2).is_empty());
    }

    #[test]
    fn cleanup_counts_expired_before_cap() {
        let gb = 1u64 << 30;
        let day = DAY_S;
        let clips = [
            fake("expired", 0, 0.9, Review::Unreviewed, 8 * gb),
            fake("fresh", 20 * day, 0.1, Review::Unreviewed, 4 * gb),
        ];
        let plan = plan_cleanup(&clips, &Config::default(), 20 * day);
        let ids: Vec<_> = plan.iter().map(|c| c.meta.id.as_str()).collect();
        assert_eq!(ids, ["expired"]);
    }

    #[test]
    fn remove_deletes_files_and_tolerates_missing() {
        let dir = tempfile::tempdir().unwrap();
        let m = meta("a", 1, 0.5, Review::Unreviewed);
        write_clip(dir.path(), &m, 4);
        let clip = scan(dir.path()).remove(0);
        fs::write(clip.legacy_thumbnail(), b"jpg").unwrap();
        remove(&clip).unwrap();
        assert!(
            !clip.video().exists() && !clip.sidecar().exists() && !clip.legacy_thumbnail().exists()
        );
        remove(&clip).unwrap();
    }
}
