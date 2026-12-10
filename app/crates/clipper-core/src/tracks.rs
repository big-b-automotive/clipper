//! Each audio track of a clip, copied out of the mp4 into a file of its own so the editor can
//! play them separately and mix them live. Everything here is a cache: it can be deleted at
//! any time and is rebuilt from the clip on demand.

use crate::{library::Clip, paths};
use anyhow::{Context, bail};
use std::{
    ffi::OsString,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::{Duration, SystemTime},
};

/// The tracks the editor mixes, in the order they follow the mix in the mp4. "Other" is left
/// out on purpose: the mix leaves it out too.
pub const NAMES: [&str; 3] = ["game", "chat", "mic"];

/// One extraction at a time: the editor asks for all tracks at once.
static LOCK: Mutex<()> = Mutex::new(());

/// Entries younger than this are never pruned, so one being written is left alone.
const MIN_AGE: Duration = Duration::from_secs(3600);

/// Names the clip file as it is now, so a trimmed or replaced clip gets fresh tracks.
fn stamp(video: &Path) -> Option<String> {
    let m = std::fs::metadata(video).ok()?;
    let t = m
        .modified()
        .ok()?
        .duration_since(SystemTime::UNIX_EPOCH)
        .ok()?;
    Some(format!("{}-{}", m.len(), t.as_nanos()))
}

fn root() -> PathBuf {
    paths::data_dir().join("tracks")
}

/// Folder holding the tracks of the clip as it is now.
pub fn dir(clip: &Clip) -> Option<PathBuf> {
    let video = clip.video();
    Some(
        root()
            .join(&clip.meta.game_id)
            .join(format!("{}-{}", clip.meta.id, stamp(&video)?)),
    )
}

pub fn file(dir: &Path, name: &str) -> PathBuf {
    dir.join(format!("{name}.m4a"))
}

pub fn extract_args(video: &Path, dir: &Path) -> Vec<OsString> {
    let s = |x: &str| OsString::from(x);
    let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-y", "-loglevel", "error", "-i"]
        .map(s)
        .to_vec();
    a.push(video.into());
    for (i, name) in NAMES.iter().enumerate() {
        // Stream 0 is the mix, so the tracks start at 1.
        a.extend(["-map".into(), format!("0:a:{}", i + 1).into()]);
        a.extend(["-vn", "-c", "copy", "-f", "mp4"].map(s));
        a.push(dir.join(format!("{name}.m4a.part")).into());
    }
    a
}

/// Makes sure the tracks of the clip as it is now exist, and returns their folder.
pub fn ensure(clip: &Clip, ffmpeg: &Path) -> anyhow::Result<PathBuf> {
    let _one_at_a_time = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let dir = dir(clip).context("clip file is not readable")?;
    if NAMES.iter().all(|n| file(&dir, n).is_file()) {
        return Ok(dir);
    }
    std::fs::create_dir_all(&dir).context("create tracks folder")?;
    let mut cmd = Command::new(ffmpeg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS
        cmd.creation_flags(0x0800_0000 | 0x0000_4000);
    }
    let out = cmd
        .args(extract_args(&clip.video(), &dir))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .context("run ffmpeg")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(3).collect();
        let _ = std::fs::remove_dir_all(&dir);
        bail!("ffmpeg failed ({}): {}", out.status, tail.join(" | "));
    }
    // Renamed into place, so a reader never sees half a file.
    for n in NAMES {
        let part = dir.join(format!("{n}.m4a.part"));
        std::fs::rename(&part, file(&dir, n)).with_context(|| format!("finalize {n}"))?;
    }
    Ok(dir)
}

/// Deletes tracks of clips that are gone or have changed since.
pub fn prune(clips: &[Clip]) {
    let keep: std::collections::HashSet<PathBuf> = clips.iter().filter_map(dir).collect();
    let Ok(games) = std::fs::read_dir(root()) else {
        return;
    };
    for game in games.flatten().map(|e| e.path()).filter(|p| p.is_dir()) {
        let Ok(entries) = std::fs::read_dir(&game) else {
            continue;
        };
        for e in entries.flatten().map(|e| e.path()) {
            let fresh = std::fs::metadata(&e)
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.elapsed().ok())
                .is_none_or(|age| age < MIN_AGE);
            if !keep.contains(&e) && !fresh {
                let _ = std::fs::remove_dir_all(&e);
            }
        }
        // Fails unless empty, which is the point.
        let _ = std::fs::remove_dir(&game);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_the_three_tracks_after_the_mix_by_stream_copy() {
        let a: Vec<String> = extract_args(Path::new("c.mp4"), Path::new("d"))
            .iter()
            .map(|s| s.to_string_lossy().into_owned())
            .collect();
        for (i, n) in NAMES.iter().enumerate() {
            let at = a
                .iter()
                .position(|x| x == &format!("0:a:{}", i + 1))
                .unwrap();
            assert_eq!(a[at - 1], "-map");
            assert!(
                a[at + 1..]
                    .iter()
                    .any(|x| x.ends_with(&format!("{n}.m4a.part")))
            );
        }
        assert!(!a.iter().any(|x| x == "0:a:4"));
        assert_eq!(a.iter().filter(|x| *x == "copy").count(), NAMES.len());
    }
}
