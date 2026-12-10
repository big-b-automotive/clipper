use crate::{config::Config, types::Reason};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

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
    pub dir: PathBuf,
    pub bytes: u64,
}

impl Clip {
    pub fn video(&self) -> PathBuf {
        self.dir.join(format!("{}.mp4", self.meta.id))
    }
    pub fn thumbnail(&self) -> PathBuf {
        self.dir.join(format!("{}.jpg", self.meta.id))
    }
    pub fn sidecar(&self) -> PathBuf {
        self.dir.join(format!("{}.json", self.meta.id))
    }
}

/// All complete clips under `root`, newest first. Skips anything malformed.
pub fn scan(root: &Path) -> Vec<Clip> {
    let mut clips = Vec::new();
    let Ok(games) = std::fs::read_dir(root) else {
        return clips;
    };
    for game in games.flatten() {
        let dir = game.path();
        let Ok(files) = std::fs::read_dir(&dir) else {
            continue;
        };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Some(clip) = load(&dir, &path) {
                clips.push(clip);
            }
        }
    }
    clips.sort_by(|a, b| (b.meta.created_unix, &b.meta.id).cmp(&(a.meta.created_unix, &a.meta.id)));
    clips
}

fn load(dir: &Path, sidecar: &Path) -> Option<Clip> {
    let meta: ClipMeta = crate::paths::read_json(sidecar)?;
    // A sidecar whose name disagrees with its id would make `Clip` paths point elsewhere.
    if sidecar.file_stem()?.to_str()? != meta.id {
        return None;
    }
    let clip = Clip {
        meta,
        dir: dir.to_path_buf(),
        bytes: 0,
    };
    let video = std::fs::metadata(clip.video()).ok()?;
    let size = |p: PathBuf| std::fs::metadata(p).map_or(0, |m| m.len());
    let bytes = video.len() + size(clip.thumbnail()) + size(clip.sidecar());
    Some(Clip { bytes, ..clip })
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
    for path in [clip.sidecar(), clip.video(), clip.thumbnail()] {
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
        let dir = root.join(&m.game_id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(format!("{}.mp4", m.id)), vec![0u8; size]).unwrap();
        fs::write(
            dir.join(format!("{}.json", m.id)),
            serde_json::to_vec(m).unwrap(),
        )
        .unwrap();
    }

    fn fake(id: &str, created: u64, score: f32, review: Review, bytes: u64) -> Clip {
        Clip {
            meta: meta(id, created, score, review),
            dir: PathBuf::from("x"),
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
        let g = root.join("game");
        fs::write(
            g.join("c.json"),
            serde_json::to_vec(&meta("c", 1, 0.0, Review::Kept)).unwrap(),
        )
        .unwrap();
        fs::write(g.join("d.json"), b"{not json").unwrap();
        fs::write(g.join("e.mp4"), b"x").unwrap();
        fs::write(
            g.join("f.json"),
            serde_json::to_vec(&meta("zzz", 1, 0.0, Review::Kept)).unwrap(),
        )
        .unwrap();
        fs::write(root.join("stray.json"), b"{}").unwrap();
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
        fs::write(clip.thumbnail(), b"jpg").unwrap();
        remove(&clip).unwrap();
        assert!(!clip.video().exists() && !clip.sidecar().exists() && !clip.thumbnail().exists());
        remove(&clip).unwrap();
    }
}
