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
    /// Stable filename-safe id, always `folder_name(game_name)`. Names both game folders.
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
    /// Kept by the "keep everything" setting, not by the user. Says nothing about taste.
    #[serde(default)]
    pub auto_kept: bool,
}

const RESERVED: [&str; 4] = ["con", "prn", "aux", "nul"];
const MAX_FOLDER_CHARS: usize = 80;

/// `CON`, `NUL`, `COM1`...: names Windows treats as devices, with or without an extension.
pub fn is_reserved(stem: &str) -> bool {
    let s = stem.trim_end().to_ascii_lowercase();
    RESERVED.contains(&s.as_str())
        || ["com", "lpt"].iter().any(|p| {
            s.strip_prefix(p)
                .is_some_and(|n| matches!(n.as_bytes(), [b'0'..=b'9']))
        })
}

/// A game's name as a Windows folder name: characters Windows forbids and trademark signs
/// are dropped, whitespace is collapsed, edges lose spaces and dots, reserved device names
/// get a `_`, and it is capped at 80 characters. Never empty; Unicode letters are kept.
/// Idempotent, so a game id can be recomputed from itself.
pub fn folder_name(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .filter_map(|c| match c {
            c if c.is_whitespace() => Some(' '),
            c if c.is_control() => None,
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' | '\u{2122}' | '\u{ae}'
            | '\u{a9}' => None,
            c => Some(c),
        })
        .collect();
    let edge = |c: char| c == ' ' || c == '.';
    let joined = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut s: String = joined
        .trim_matches(edge)
        .chars()
        .take(MAX_FOLDER_CHARS)
        .collect();
    s = s.trim_matches(edge).to_string();
    // Windows decides on the part before the first dot, so `NUL.txt` is as reserved as `NUL`.
    if is_reserved(s.split('.').next().unwrap_or("")) {
        s.push('_');
    }
    if s.is_empty() { "Game".into() } else { s }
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

/// Another tidy running right now, in this or the other process. The lock is a file in
/// `meta_root`; one older than `STALE` belongs to a crashed run.
struct TidyLock(PathBuf);

const STALE: std::time::Duration = std::time::Duration::from_secs(120);

impl TidyLock {
    fn take(meta_root: &Path) -> Option<Self> {
        std::fs::create_dir_all(meta_root).ok()?;
        let path = meta_root.join(".tidy.lock");
        for _ in 0..2 {
            if std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path)
                .is_ok()
            {
                return Some(Self(path));
            }
            let stale = std::fs::metadata(&path)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_some_and(|age| age > STALE);
            if !stale {
                return None;
            }
            let _ = std::fs::remove_file(&path);
        }
        None
    }
}

impl Drop for TidyLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// A video that is gone except for the copy a pending trim undo keeps.
fn video_exists(root: &Path, game: &std::ffi::OsStr, stem: &str) -> bool {
    let dir = root.join(game);
    // Any error other than "not found" counts as present, so metadata is left alone.
    [format!("{stem}.mp4"), format!("{stem}.mp4.orig")]
        .iter()
        .any(|f| !matches!(dir.join(f).try_exists(), Ok(false)))
}

/// Moves metadata that older versions kept next to the videos into `meta_root`, drops
/// metadata whose video was deleted, and moves clips whose folder no longer matches
/// `folder_name(game_name)`. Returns the `(old_id, new_id)` pairs of the games it moved.
/// Does nothing if another tidy is running.
pub fn tidy(root: &Path, meta_root: &Path) -> Vec<(String, String)> {
    // A missing root may be an unplugged drive, which says nothing about its clips.
    if !root.is_dir() {
        return Vec::new();
    }
    let Some(_lock) = TidyLock::take(meta_root) else {
        return Vec::new();
    };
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
            if !video_exists(root, game, stem) {
                let _ = std::fs::remove_file(&file);
            }
        }
        // Fails unless empty, which is the point.
        let _ = std::fs::remove_dir(&meta_dir);
    }
    let mut moved: Vec<(String, String)> = Vec::new();
    for clip in scan(root, meta_root) {
        let want = folder_name(&clip.meta.game_name);
        if clip.meta.game_id == want || !migrate(root, meta_root, &clip, &want) {
            continue;
        }
        let pair = (clip.meta.game_id.clone(), want);
        if !moved.contains(&pair) {
            moved.push(pair);
        }
    }
    moved
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    name(a).is_some() && name(a) == name(b)
}

/// Gives the clip the folder and game id `want`. True if it now has them.
///
/// Order, and why a crash anywhere loses nothing: tidy drops a sidecar whose video is gone,
/// so a sidecar must never be the only thing left pointing at a moved video.
///  1. Write the new sidecar. The old sidecar and video still form a complete clip; a stray
///     new sidecar has no video yet and is simply dropped by the next tidy.
///  2. Move the video. This is the commit point: if it fails (in use) the new sidecar is
///     removed and the clip is exactly as before.
///  3. Refresh the new sidecar from the old one (it may have changed since step 1), then
///     delete the old one. A crash before the delete leaves an old sidecar without a video,
///     which tidy drops, while the new sidecar and video are already complete.
fn migrate(root: &Path, meta_root: &Path, clip: &Clip, want: &str) -> bool {
    let id = &clip.meta.id;
    let (new_dir, new_meta_dir) = (root.join(want), meta_root.join(want));
    // On a case-insensitive disk "hades" and "Hades" are one folder: only the id changes.
    if same_folder(&clip.dir, &new_dir) && same_folder(&clip.meta_dir, &new_meta_dir) {
        return crate::paths::read_json::<ClipMeta>(&clip.sidecar()).is_some_and(|mut m| {
            m.game_id = want.to_string();
            crate::paths::write_json(&clip.sidecar(), &m).is_ok()
        });
    }
    let new_video = new_dir.join(format!("{id}.mp4"));
    let new_jpg = new_dir.join(format!("{id}.jpg"));
    let new_sidecar = new_meta_dir.join(format!("{id}.json"));
    let busy = |p: &Path| !matches!(p.try_exists(), Ok(false));
    // A trim waiting for its undo owns the video's folder; try again later.
    let orig = clip.dir.join(format!("{id}.mp4.orig"));
    if [&orig, &new_video, &new_jpg, &new_sidecar]
        .iter()
        .any(|p| busy(p))
    {
        return false;
    }
    let mut meta = clip.meta.clone();
    meta.game_id = want.to_string();
    if std::fs::create_dir_all(&new_dir).is_err()
        || crate::paths::write_json(&new_sidecar, &meta).is_err()
    {
        let _ = std::fs::remove_file(&new_sidecar);
        let _ = std::fs::remove_dir(&new_dir);
        let _ = std::fs::remove_dir(&new_meta_dir);
        return false;
    }
    if std::fs::rename(clip.video(), &new_video).is_err() {
        let _ = std::fs::remove_file(&new_sidecar);
        let _ = std::fs::remove_dir(&new_dir);
        let _ = std::fs::remove_dir(&new_meta_dir);
        return false;
    }
    // Best effort: the thumbnail of a very old clip is not worth blocking on.
    let _ = std::fs::rename(clip.legacy_thumbnail(), &new_jpg);
    if let Some(mut latest) = crate::paths::read_json::<ClipMeta>(&clip.sidecar()) {
        latest.game_id = want.to_string();
        let _ = crate::paths::write_json(&new_sidecar, &latest);
    }
    let _ = std::fs::remove_file(clip.sidecar());
    // Fail unless empty, which is the point.
    let _ = std::fs::remove_dir(&clip.dir);
    let _ = std::fs::remove_dir(&clip.meta_dir);
    true
}

/// The body of the file's `moov` atom, read without touching the media data.
fn read_moov(video: &Path) -> Option<Vec<u8>> {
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
            return Some(moov);
        }
        pos = pos.checked_add(size)?;
    }
    None
}

/// The JPEG embedded as the mp4's cover. Reads only the file's index, not the video.
pub fn cover(video: &Path) -> Option<Vec<u8>> {
    let moov = read_moov(video)?;
    let meta = atom(atom(&moov, b"udta")?, b"meta")?;
    // `meta` starts with 4 version bytes, `data` with 8 bytes of type and locale.
    let covr = atom(atom(meta.get(4..)?, b"ilst")?, b"covr")?;
    let jpg = atom(covr, b"data")?.get(8..)?;
    jpg.starts_with(&[0xff, 0xd8]).then(|| jpg.to_vec())
}

/// What the file's index says about its length and tracks. A cover picture counts as a video
/// track, as it does for FFmpeg.
#[derive(Debug, PartialEq)]
pub struct Mp4Info {
    pub duration: f64,
    pub video: usize,
    pub audio: usize,
}

/// A quick look into an mp4, for checking that a file we made is whole. `None` if it cannot be
/// read as one. Never panics on damaged input.
pub fn probe(video: &Path) -> Option<Mp4Info> {
    probe_moov(&read_moov(video)?)
}

fn probe_moov(moov: &[u8]) -> Option<Mp4Info> {
    // `mvhd`: version and flags, then times (4 bytes each in v0, 8 in v1), timescale, duration.
    let mvhd = atom(moov, b"mvhd")?;
    let (scale, ticks) = match *mvhd.first()? {
        0 => (
            u32::from_be_bytes(mvhd.get(12..16)?.try_into().ok()?),
            u64::from(u32::from_be_bytes(mvhd.get(16..20)?.try_into().ok()?)),
        ),
        1 => (
            u32::from_be_bytes(mvhd.get(20..24)?.try_into().ok()?),
            u64::from_be_bytes(mvhd.get(24..32)?.try_into().ok()?),
        ),
        _ => return None,
    };
    if scale == 0 {
        return None;
    }
    let (mut video, mut audio) = (0, 0);
    for trak in atoms(moov, b"trak") {
        // `hdlr`: version and flags, 4 predefined bytes, then the handler type.
        let kind = atom(trak, b"mdia")
            .and_then(|m| atom(m, b"hdlr"))
            .and_then(|h| h.get(8..12));
        match kind {
            Some(b"vide") => video += 1,
            Some(b"soun") => audio += 1,
            _ => {}
        }
    }
    Some(Mp4Info {
        duration: ticks as f64 / f64::from(scale),
        video,
        audio,
    })
}

/// Bodies of every child atom called `name`. Stops at the first malformed size.
fn atoms<'a>(mut b: &'a [u8], name: &'a [u8; 4]) -> impl Iterator<Item = &'a [u8]> {
    std::iter::from_fn(move || {
        while b.len() >= 8 {
            let size = u32::from_be_bytes(b[..4].try_into().ok()?) as usize;
            if size < 8 || size > b.len() {
                b = &[];
                return None;
            }
            let (this, rest) = b.split_at(size);
            b = rest;
            if &this[4..8] == name {
                return Some(&this[8..]);
            }
        }
        None
    })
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
    let orig = clip.dir.join(format!("{}.mp4.orig", clip.meta.id));
    for path in [clip.sidecar(), clip.video(), clip.legacy_thumbnail(), orig] {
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
            auto_kept: false,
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

    fn tidy(root: &Path) -> Vec<(String, String)> {
        super::tidy(&root.join("clips"), &root.join("meta"))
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

    fn bx(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let mut v = (body.len() as u32 + 8).to_be_bytes().to_vec();
        v.extend_from_slice(name);
        v.extend_from_slice(body);
        v
    }

    fn mvhd(version: u8, scale: u32, ticks: u64) -> Vec<u8> {
        let mut b = vec![version, 0, 0, 0];
        if version == 0 {
            b.extend_from_slice(&[0; 8]);
            b.extend_from_slice(&scale.to_be_bytes());
            b.extend_from_slice(&(ticks as u32).to_be_bytes());
        } else {
            b.extend_from_slice(&[0; 16]);
            b.extend_from_slice(&scale.to_be_bytes());
            b.extend_from_slice(&ticks.to_be_bytes());
        }
        b.extend_from_slice(&[0; 80]);
        bx(b"mvhd", &b)
    }

    fn trak(kind: &[u8; 4]) -> Vec<u8> {
        let mut hdlr = vec![0; 8];
        hdlr.extend_from_slice(kind);
        hdlr.extend_from_slice(&[0; 13]);
        bx(
            b"trak",
            &[bx(b"tkhd", &[0; 84]), bx(b"mdia", &bx(b"hdlr", &hdlr))].concat(),
        )
    }

    fn mp4_with(moov_body: &[u8]) -> Vec<u8> {
        [
            bx(b"ftyp", b"isom"),
            bx(b"mdat", &[1; 40]),
            bx(b"moov", moov_body),
        ]
        .concat()
    }

    #[test]
    fn probe_reads_duration_and_track_kinds() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.mp4");
        // The moov after the media data, as a file without faststart has it.
        let v0 = [
            mvhd(0, 1000, 6500),
            trak(b"vide"),
            trak(b"soun"),
            trak(b"soun"),
            trak(b"vide"),
            trak(b"text"),
        ]
        .concat();
        fs::write(&p, mp4_with(&v0)).unwrap();
        let got = probe(&p).unwrap();
        assert_eq!((got.video, got.audio), (2, 2));
        assert!((got.duration - 6.5).abs() < 1e-9);
        // Version 1 carries 64-bit times: longer than u32 ticks can hold.
        let big = 5_000_000_000u64;
        fs::write(
            &p,
            mp4_with(&[mvhd(1, 48_000, big), trak(b"vide")].concat()),
        )
        .unwrap();
        let got = probe(&p).unwrap();
        assert!((got.duration - big as f64 / 48_000.0).abs() < 1e-6);
        assert_eq!((got.video, got.audio), (1, 0));
        // No tracks is still a readable file; callers decide what that means.
        fs::write(&p, mp4_with(&mvhd(0, 600, 0))).unwrap();
        assert_eq!(
            probe(&p),
            Some(Mp4Info {
                duration: 0.0,
                video: 0,
                audio: 0
            })
        );
    }

    #[test]
    fn probe_survives_junk() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("x.mp4");
        let good = mp4_with(&[mvhd(0, 1000, 6500), trak(b"vide"), trak(b"soun")].concat());
        // Every truncation, and every single byte flipped to extremes: never a panic.
        for n in 0..good.len() {
            fs::write(&p, &good[..n]).unwrap();
            let _ = probe(&p);
        }
        for i in 0..good.len() {
            for v in [0u8, 0xff, 0x80, 1] {
                let mut bad = good.clone();
                bad[i] = v;
                fs::write(&p, &bad).unwrap();
                let _ = probe(&p);
            }
        }
        // Unusable inputs say None rather than a made-up length.
        for bad in [
            mp4_with(&[mvhd(0, 0, 100), trak(b"vide")].concat()),
            mp4_with(&[mvhd(2, 1000, 100)].concat()),
            mp4_with(&trak(b"vide")),
            mp4_with(&mvhd(0, 1000, 100)[..20]),
            vec![0; 64],
            vec![],
        ] {
            fs::write(&p, &bad).unwrap();
            assert_eq!(probe(&p), None, "{bad:?}");
        }
        assert_eq!(probe(&d.path().join("none")), None);
        // A claimed size past the end, and a size smaller than a header.
        let mut huge = bx(b"moov", &mvhd(0, 1000, 5));
        huge[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        fs::write(&p, &huge).unwrap();
        assert_eq!(probe(&p), None);
        let mut tiny = bx(b"moov", &mvhd(0, 1000, 5));
        tiny[..4].copy_from_slice(&3u32.to_be_bytes());
        fs::write(&p, &tiny).unwrap();
        assert_eq!(probe(&p), None);
        // A track whose own size lies is skipped, not trusted.
        let mut liar = trak(b"vide");
        liar[..4].copy_from_slice(&u32::MAX.to_be_bytes());
        fs::write(&p, mp4_with(&[mvhd(0, 1000, 5), liar].concat())).unwrap();
        assert_eq!(probe(&p).map(|i| i.video), Some(0));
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

    fn named(id: &str, game_id: &str, name: &str) -> ClipMeta {
        ClipMeta {
            game_id: game_id.into(),
            game_name: name.into(),
            ..meta(id, 1, 0.5, Review::Kept)
        }
    }

    fn write_named(root: &Path, m: &ClipMeta, folder: &str) {
        let dir = root.join("clips").join(folder);
        let md = root.join("meta").join(folder);
        fs::create_dir_all(&dir).unwrap();
        fs::create_dir_all(&md).unwrap();
        fs::write(dir.join(format!("{}.mp4", m.id)), b"video").unwrap();
        fs::write(
            md.join(format!("{}.json", m.id)),
            serde_json::to_vec(m).unwrap(),
        )
        .unwrap();
    }

    #[test]
    fn folder_names_are_safe() {
        assert_eq!(folder_name("Yakuza Kiwami 2"), "Yakuza Kiwami 2");
        assert_eq!(
            folder_name("Hollow Knight: Silksong"),
            "Hollow Knight Silksong"
        );
        assert_eq!(folder_name("  Half-Life\u{ae} 2\u{2122}  "), "Half-Life 2");
        assert_eq!(folder_name("a<b>c\"d/e\\f|g?h*i"), "abcdefghi");
        assert_eq!(
            folder_name("two   spaces\tand\ntabs"),
            "two spaces and tabs"
        );
        assert_eq!(folder_name("\u{7}bell\u{0}"), "bell");
        assert_eq!(folder_name("...dots. . ."), "dots");
        assert_eq!(
            folder_name("Pok\u{e9}mon \u{30b2}\u{30fc}\u{30e0}"),
            "Pok\u{e9}mon \u{30b2}\u{30fc}\u{30e0}"
        );
        for empty in ["", "   ", "...", "<>:\"", "\u{2122}"] {
            assert_eq!(folder_name(empty), "Game", "{empty:?}");
        }
        for (reserved, safe) in [
            ("CON", "CON_"),
            ("nul", "nul_"),
            ("Com1", "Com1_"),
            ("LPT9", "LPT9_"),
            ("aux.txt", "aux.txt_"),
            ("NUL .x", "NUL .x_"),
        ] {
            assert_eq!(folder_name(reserved), safe);
        }
        // Not reserved.
        assert_eq!(folder_name("COM10"), "COM10");
        assert_eq!(folder_name("Console"), "Console");
        assert_eq!(folder_name("com0x"), "com0x");
    }

    #[test]
    fn folder_names_are_capped_on_a_char_boundary_and_idempotent() {
        let long = "\u{e9}".repeat(200);
        let n = folder_name(&long);
        assert_eq!(n.chars().count(), 80);
        let spaced = format!("{} tail", "a".repeat(79));
        assert_eq!(folder_name(&spaced), "a".repeat(79));
        for s in ["CON", "x. y", "Hades II", &long, "  ..a  b.. ", "NUL."] {
            let once = folder_name(s);
            assert_eq!(folder_name(&once), once, "{s:?}");
            assert!(!once.starts_with('.') && !once.ends_with(['.', ' ']));
        }
    }

    #[test]
    fn tidy_migrates_clips_to_their_game_name() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write_named(root, &named("a", "hl2", "Half-Life 2"), "hl2");
        write_named(root, &named("b", "hl2", "Half-Life 2"), "hl2");
        write_named(root, &named("c", "hl2", "Portal"), "hl2");
        write_named(root, &named("ok", "Hades", "Hades"), "Hades");
        fs::write(root.join("clips/hl2/a.jpg"), b"jpg").unwrap();
        let mut moved = tidy(root);
        moved.sort();
        assert_eq!(
            moved,
            [
                ("hl2".to_string(), "Half-Life 2".to_string()),
                ("hl2".to_string(), "Portal".to_string())
            ]
        );
        let clips = scan(root);
        assert_eq!(clips.len(), 4);
        for c in &clips {
            assert_eq!(c.meta.game_id, folder_name(&c.meta.game_name));
            assert!(c.dir.ends_with(&c.meta.game_id) && c.meta_dir.ends_with(&c.meta.game_id));
        }
        assert!(root.join("clips/Half-Life 2/a.jpg").exists());
        assert_eq!(
            scan(root)
                .iter()
                .find(|c| c.meta.id == "a")
                .unwrap()
                .meta
                .review,
            Review::Kept
        );
        // The old folders are gone because they are empty.
        assert!(!root.join("clips/hl2").exists() && !root.join("meta/hl2").exists());
        assert!(tidy(root).is_empty());
    }

    #[test]
    fn tidy_never_overwrites_and_leaves_busy_clips() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write_named(root, &named("a", "old", "New"), "old");
        // A different clip with the same id already sits at the target.
        write_named(root, &named("a", "New", "New"), "New");
        fs::write(root.join("clips/New/a.mp4"), b"other").unwrap();
        assert!(tidy(root).is_empty());
        assert_eq!(fs::read(root.join("clips/New/a.mp4")).unwrap(), b"other");
        assert!(root.join("clips/old/a.mp4").exists() && root.join("meta/old/a.json").exists());

        // The video is open without sharing: it cannot be moved, so nothing changes.
        use std::os::windows::fs::OpenOptionsExt;
        write_named(root, &named("b", "old", "Fresh"), "old");
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(root.join("clips/old/b.mp4"))
            .unwrap();
        assert!(tidy(root).is_empty());
        assert!(root.join("clips/old/b.mp4").exists() && root.join("meta/old/b.json").exists());
        assert!(!root.join("meta/Fresh/b.json").exists());
        let kept: ClipMeta = crate::paths::read_json(&root.join("meta/old/b.json")).unwrap();
        assert_eq!(kept.game_id, "old");
        drop(held);
        assert_eq!(tidy(root), [("old".to_string(), "Fresh".to_string())]);
    }

    #[test]
    fn tidy_survives_a_crash_between_any_two_steps() {
        let base = |d: &Path| {
            let mut m = named("a", "old", "New");
            m.title = Some("my title".into());
            write_named(d, &m, "old");
            m
        };
        let check = |d: &Path| {
            let clips = scan(d);
            assert_eq!(clips.len(), 1);
            assert_eq!(clips[0].meta.game_id, "New");
            assert_eq!(clips[0].meta.title.as_deref(), Some("my title"));
            assert_eq!(clips[0].meta.review, Review::Kept);
        };
        // Crash after step 1: only the new sidecar exists besides the intact old clip.
        let d = tempfile::tempdir().unwrap();
        let mut m = base(d.path());
        m.game_id = "New".into();
        crate::paths::write_json(&d.path().join("meta/New/a.json"), &m).unwrap();
        tidy(d.path());
        check(d.path());
        // Crash after step 2: the video moved, the old sidecar is still there.
        let d = tempfile::tempdir().unwrap();
        let m = base(d.path());
        let mut new = m.clone();
        new.game_id = "New".into();
        crate::paths::write_json(&d.path().join("meta/New/a.json"), &new).unwrap();
        fs::create_dir_all(d.path().join("clips/New")).unwrap();
        fs::rename(
            d.path().join("clips/old/a.mp4"),
            d.path().join("clips/New/a.mp4"),
        )
        .unwrap();
        tidy(d.path());
        check(d.path());
        assert!(!d.path().join("meta/old").exists());
    }

    #[test]
    fn tidy_treats_a_pending_trim_original_as_the_video() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write_clip(root, &meta("a", 1, 0.5, Review::Kept), 4);
        fs::rename(
            root.join("clips/game/a.mp4"),
            root.join("clips/game/a.mp4.orig"),
        )
        .unwrap();
        tidy(root);
        assert!(root.join("meta/game/a.json").exists());
        fs::remove_file(root.join("clips/game/a.mp4.orig")).unwrap();
        tidy(root);
        assert!(!root.join("meta/game/a.json").exists());
    }

    #[test]
    fn tidy_changes_only_the_id_when_the_folder_differs_by_case() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write_named(root, &named("a", "hades", "Hades"), "hades");
        assert_eq!(tidy(root), [("hades".to_string(), "Hades".to_string())]);
        assert_eq!(scan(root)[0].meta.game_id, "Hades");
        assert!(root.join("clips/hades/a.mp4").exists() || root.join("clips/Hades/a.mp4").exists());
    }

    #[test]
    fn a_running_tidy_blocks_another_and_a_stale_lock_does_not() {
        let d = tempfile::tempdir().unwrap();
        let root = d.path();
        write_named(root, &named("a", "old", "New"), "old");
        let lock = TidyLock::take(&root.join("meta")).unwrap();
        assert!(tidy(root).is_empty());
        assert!(root.join("clips/old/a.mp4").exists());
        drop(lock);
        // A crashed run's lock expires.
        let path = root.join("meta/.tidy.lock");
        fs::write(&path, b"").unwrap();
        let old = std::time::SystemTime::now() - 2 * STALE;
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(old)
            .unwrap();
        assert_eq!(tidy(root).len(), 1);
        assert!(!path.exists());
    }
}
