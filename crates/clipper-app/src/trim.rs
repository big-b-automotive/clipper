//! Permanent trim of a clip's own file, with a short undo.
//!
//! The clip is re-encoded into `<id>.mp4.part`, verified, then swapped in: the original
//! becomes `<id>.mp4.orig` and stays there for `UNDO_WINDOW`, after which it goes to the
//! Recycle Bin. At no point are both the original and the new file missing, so a crash or a
//! refused rename never loses the clip.

use crate::{
    clips::ClipKey,
    export::{self, Encoder, Job, RunError, Trim, fmt_secs, run_ffmpeg},
};
use anyhow::{Context, Result, bail};
use clipper_core::library::{self, Clip};
use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub const UNDO_WINDOW: Duration = Duration::from_secs(10);
/// The webview may be streaming the file; Windows refuses to rename it until it lets go.
const RENAME_RETRY: Duration = Duration::from_secs(2);

pub fn orig_path(clip: &Clip) -> PathBuf {
    clip.dir.join(format!("{}.mp4.orig", clip.meta.id))
}

pub fn part_path(clip: &Clip) -> PathBuf {
    clip.dir.join(format!("{}.mp4.part", clip.meta.id))
}

/// What a trim leaves behind until the undo window closes.
#[derive(Clone, Debug)]
pub struct Entry {
    /// The clip as it was before the trim, so its folder and old duration are known.
    pub clip: Clip,
    deadline: Instant,
    committing: bool,
}

impl Entry {
    pub fn new(clip: Clip, now: Instant) -> Self {
        Self {
            clip,
            deadline: now + UNDO_WINDOW,
            committing: false,
        }
    }
    pub fn old_duration(&self) -> f32 {
        self.clip.meta.duration_s
    }
    pub fn orig(&self) -> PathBuf {
        orig_path(&self.clip)
    }
}

/// Which clips are being trimmed, and which can still be un-trimmed.
#[derive(Default)]
pub struct Trims {
    busy: HashSet<ClipKey>,
    undo: HashMap<ClipKey, Entry>,
}

impl Trims {
    /// Claims the clip. Returns the earlier trim's undo entry, whose original the caller must
    /// dispose of before a new one can take its place.
    pub fn begin(&mut self, key: &ClipKey) -> Result<Option<Entry>, String> {
        if self.busy.contains(key) {
            return Err("This clip is already being trimmed.".into());
        }
        if self.undo.get(key).is_some_and(|e| e.committing) {
            return Err("The last trim is still finishing. Try again in a moment.".into());
        }
        self.busy.insert(key.clone());
        Ok(self.undo.remove(key))
    }

    pub fn is_busy(&self, key: &ClipKey) -> bool {
        self.busy.contains(key)
    }

    pub fn end(&mut self, key: &ClipKey) {
        self.busy.remove(key);
    }

    pub fn arm(&mut self, key: ClipKey, entry: Entry) {
        self.undo.insert(key, entry);
    }

    /// The entry, if it can still be undone.
    pub fn take_undo(&mut self, key: &ClipKey, now: Instant) -> Option<Entry> {
        match self.undo.get(key) {
            Some(e) if !e.committing && now < e.deadline => self.undo.remove(key),
            _ => None,
        }
    }

    /// Entries stay (marked) until `done`, so an undo cannot race the Recycle Bin move.
    pub fn take_due(&mut self, now: Instant) -> Vec<Entry> {
        self.take(|e| e.deadline <= now)
    }

    pub fn take_all(&mut self) -> Vec<Entry> {
        self.take(|_| true)
    }

    fn take(&mut self, due: impl Fn(&Entry) -> bool) -> Vec<Entry> {
        let mut out = Vec::new();
        for e in self.undo.values_mut() {
            if !e.committing && due(e) {
                e.committing = true;
                out.push(e.clone());
            }
        }
        out
    }

    pub fn done(&mut self, key: &ClipKey) {
        self.undo.remove(key);
    }

    /// The clip is being deleted: its original goes with it.
    pub fn forget(&mut self, key: &ClipKey) {
        self.undo.remove(key);
    }
}

/// Visually lossless re-encode of `[start, end]`. Keeps every audio track with its title and
/// default flag, 60 fps constant rate, `+faststart`, and the cover as a second video stream.
/// The cover is a separate input: seeking the main input would drop its single packet.
pub fn trim_args(
    input: &Path,
    cover: Option<&Path>,
    output: &Path,
    trim: Trim,
    enc: Encoder,
) -> Vec<String> {
    let s = |x: &str| x.to_string();
    let mut a: Vec<String> = [
        "-hide_banner",
        "-nostdin",
        "-y",
        "-progress",
        "pipe:1",
        "-nostats",
        // Input-side seek plus re-encode is frame accurate.
        "-ss",
    ]
    .map(String::from)
    .to_vec();
    a.push(fmt_secs(trim.start));
    a.extend(["-i".into(), input.display().to_string()]);
    if let Some(c) = cover {
        a.extend(["-i".into(), c.display().to_string()]);
    }
    a.extend(["-t".into(), fmt_secs(trim.len())]);
    a.extend(["-map", "0:v:0", "-map", "0:a"].map(s));
    if cover.is_some() {
        a.extend(["-map", "1:v"].map(s));
    }
    match enc {
        Encoder::Nvenc => a.extend(
            [
                "-c:v:0",
                "h264_nvenc",
                "-preset:v:0",
                "p5",
                "-tune:v:0",
                "hq",
                "-rc:v:0",
                "vbr",
                "-cq:v:0",
                "16",
                "-b:v:0",
                "0",
            ]
            .map(s),
        ),
        Encoder::X264 => {
            a.extend(["-c:v:0", "libx264", "-preset:v:0", "fast", "-crf:v:0", "15"].map(s))
        }
    }
    a.extend(
        [
            "-pix_fmt:v:0",
            "yuv420p",
            "-r:v:0",
            "60",
            "-fps_mode:v:0",
            "cfr",
            "-g:v:0",
            "60",
        ]
        .map(s),
    );
    if cover.is_some() {
        a.extend(["-c:v:1", "copy", "-disposition:v:1", "attached_pic"].map(s));
    }
    // Per-stream titles and dispositions are copied from the input by FFmpeg's defaults.
    a.extend(["-c:a", "aac", "-b:a", "192k"].map(s));
    // `.part` says nothing about the format.
    a.extend(["-movflags", "+faststart", "-f", "mp4"].map(s));
    a.push(output.display().to_string());
    a
}

/// What ffprobe says about a file.
#[derive(Debug, PartialEq)]
pub struct Probed {
    pub duration: f64,
    pub video: usize,
    pub audio: usize,
}

fn ffprobe_path(ffmpeg: &Path) -> PathBuf {
    let sibling = ffmpeg.with_file_name("ffprobe.exe");
    if sibling.is_file() {
        sibling
    } else {
        PathBuf::from("ffprobe")
    }
}

pub fn parse_probe(json: &[u8]) -> Option<Probed> {
    let v: serde_json::Value = serde_json::from_slice(json).ok()?;
    let count = |t: &str| {
        v["streams"]
            .as_array()
            .map_or(0, |a| a.iter().filter(|s| s["codec_type"] == t).count())
    };
    Some(Probed {
        duration: v["format"]["duration"].as_str()?.parse().ok()?,
        video: count("video"),
        audio: count("audio"),
    })
}

/// `None` when ffprobe is missing or cannot read the file.
pub fn probe(ffmpeg: &Path, file: &Path) -> Option<Probed> {
    use std::os::windows::process::CommandExt;
    let out = Command::new(ffprobe_path(ffmpeg))
        .args([
            "-v",
            "error",
            "-show_entries",
            "stream=codec_type:format=duration",
            "-of",
            "json",
        ])
        .arg(file)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .creation_flags(0x0800_0000)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| parse_probe(&out.stdout))
        .flatten()
}

/// Is `got` believable for a trim of `want` seconds that kept `before`'s tracks?
pub fn plausible(got: &Probed, want: f64, before: Option<&Probed>) -> Result<()> {
    if got.video == 0 {
        bail!("the trimmed file has no video");
    }
    if (got.duration - want).abs() > (want * 0.1).max(0.5) {
        bail!(
            "the trimmed file is {:.1} s long, not {want:.1} s",
            got.duration
        );
    }
    if let Some(b) = before
        && (got.audio != b.audio || got.video < b.video.min(1))
    {
        bail!("the trimmed file lost some tracks");
    }
    Ok(())
}

/// Writes `<id>.mp4.part` and verifies it. Returns its length in seconds. The caller removes
/// the part on error.
pub fn encode(job: &Job, ffmpeg: &Path, clip: &Clip, trim: Trim) -> Result<f64, RunError> {
    let fail = |e: anyhow::Error| RunError::Failed(format!("{e:#}"));
    let (video, part) = (clip.video(), part_path(clip));
    let _ = std::fs::remove_file(&part);
    let before = probe(ffmpeg, &video);
    // The cover goes through a temp file next to the other scratch files.
    let scratch = clipper_core::paths::spill_dir().join(format!("trim-{}", clip.meta.id));
    let cover = library::cover(&video).and_then(|jpg| {
        std::fs::create_dir_all(&scratch).ok()?;
        let p = scratch.join("cover.jpg");
        std::fs::write(&p, jpg).ok()?;
        Some(p)
    });
    let run = |enc| {
        let args = trim_args(&video, cover.as_deref(), &part, trim, enc);
        run_ffmpeg(job, ffmpeg, &args, trim.len(), &|_| {})
    };
    let mut res = run(Encoder::Nvenc);
    if matches!(res, Err(RunError::Failed(_))) {
        // No NVIDIA encoder, or it refused: software is slower but always there.
        res = run(Encoder::X264);
    }
    let _ = std::fs::remove_dir_all(&scratch);
    res?;
    if std::fs::metadata(&part).map_or(0, |m| m.len()) == 0 {
        return Err(fail(anyhow::anyhow!("FFmpeg wrote nothing")));
    }
    if cover.is_some() && library::cover(&part).is_none() {
        return Err(fail(anyhow::anyhow!("the cover picture was lost")));
    }
    match probe(ffmpeg, &part) {
        Some(got) => {
            plausible(&got, trim.len(), before.as_ref()).map_err(fail)?;
            Ok(got.duration)
        }
        // Without ffprobe the file is only known to be non-empty.
        None => Ok(trim.len()),
    }
}

/// Rename that waits for a reader to let go. Gives up at once on anything but a sharing error.
pub fn rename_retry(from: &Path, to: &Path) -> std::io::Result<()> {
    let start = Instant::now();
    loop {
        match std::fs::rename(from, to) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err(e),
            Err(e) if start.elapsed() >= RENAME_RETRY => return Err(e),
            Err(_) => std::thread::sleep(Duration::from_millis(50)),
        }
    }
}

/// original -> `.orig`, part -> mp4. On any failure the original is back and the part gone.
pub fn swap_in(video: &Path, part: &Path, orig: &Path) -> Result<()> {
    // An older original still waiting would be overwritten by the rename below.
    if orig.exists() {
        let _ = std::fs::remove_file(part);
        bail!("the previous original has not been cleared yet");
    }
    if let Err(e) = rename_retry(video, orig) {
        let _ = std::fs::remove_file(part);
        return Err(e).context("the clip is in use; try again in a moment");
    }
    if let Err(e) = rename_retry(part, video) {
        // Put the original back; the missing video is the only thing to undo.
        if let Err(e2) = rename_retry(orig, video) {
            tracing::error!(
                "could not restore {}: {e2}; the original is at {}",
                video.display(),
                orig.display()
            );
        }
        let _ = std::fs::remove_file(part);
        return Err(e).context("could not put the trimmed clip in place");
    }
    Ok(())
}

/// Puts the original back over the trimmed file.
pub fn restore(video: &Path, orig: &Path) -> std::io::Result<()> {
    rename_retry(orig, video)
}

/// Recycle Bin, or nothing if it is already gone.
pub fn dispose(orig: &Path) -> bool {
    if !orig.exists() {
        return true;
    }
    match trash::delete(orig) {
        Ok(()) => true,
        Err(e) => {
            tracing::warn!("could not recycle {}: {e}", orig.display());
            false
        }
    }
}

/// Startup: originals left by a previous run. A missing mp4 means the swap was cut short, so
/// the original goes back; otherwise it is stale and goes to the Recycle Bin. Must run before
/// `library::tidy` could drop a sidecar whose video is missing. Also clears old parts.
pub fn recover(root: &Path) {
    for dir in std::fs::read_dir(root).into_iter().flatten().flatten() {
        let dir = dir.path();
        for f in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let path = f.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if let Some(stem) = name.strip_suffix(".mp4.orig") {
                let video = dir.join(format!("{stem}.mp4"));
                match video.try_exists() {
                    Ok(false) => match std::fs::rename(&path, &video) {
                        Ok(()) => tracing::info!("restored {}", video.display()),
                        Err(e) => tracing::warn!("could not restore {}: {e}", video.display()),
                    },
                    Ok(true) => {
                        dispose(&path);
                    }
                    Err(_) => {}
                }
            } else if let Some(stem) = name.strip_suffix(".mp4.part") {
                // Only a trim's part sits beside its finished mp4; give a running save time.
                let old = f
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.elapsed().ok())
                    .is_some_and(|a| a > Duration::from_secs(3600));
                if old && dir.join(format!("{stem}.mp4")).is_file() {
                    let _ = std::fs::remove_file(&path);
                }
            }
        }
    }
}

/// Why the user cannot trim this range, in words for the UI.
pub fn check_range(start: f64, end: f64, full: f64) -> Result<Trim, String> {
    let trim = Trim::new(start, end, full).map_err(|e| format!("{e:#}"))?;
    if trim.is_whole() {
        return Err("Move a handle first: the whole clip is selected.".into());
    }
    Ok(trim)
}

pub fn ffmpeg() -> PathBuf {
    export::ffmpeg_path()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::clips::test_util::*;
    use clipper_core::library::Review;
    use std::fs;

    fn has(a: &[String], pair: [&str; 2]) -> bool {
        a.windows(2).any(|w| w[0] == pair[0] && w[1] == pair[1])
    }

    fn t(s: f64, e: f64) -> Trim {
        Trim::new(s, e, 30.0).unwrap()
    }

    #[test]
    fn args_keep_every_track_and_the_cover() {
        let a = trim_args(
            Path::new("in.mp4"),
            Some(Path::new("c.jpg")),
            Path::new("out.mp4.part"),
            t(2.5, 10.0),
            Encoder::Nvenc,
        );
        assert!(has(&a, ["-ss", "2.500"]) && has(&a, ["-t", "7.500"]));
        let ss = a.iter().position(|x| x == "-ss").unwrap();
        let i = a.iter().position(|x| x == "-i").unwrap();
        assert!(ss < i, "input-side seek");
        assert!(has(&a, ["-map", "0:v:0"]) && has(&a, ["-map", "0:a"]) && has(&a, ["-map", "1:v"]));
        assert!(has(&a, ["-c:v:0", "h264_nvenc"]) && has(&a, ["-cq:v:0", "16"]));
        assert!(has(&a, ["-r:v:0", "60"]) && has(&a, ["-fps_mode:v:0", "cfr"]));
        assert!(has(&a, ["-c:v:1", "copy"]) && has(&a, ["-disposition:v:1", "attached_pic"]));
        assert!(has(&a, ["-movflags", "+faststart"]) && has(&a, ["-f", "mp4"]));
        assert_eq!(a.last().unwrap(), "out.mp4.part");
        // Never the mix filter or a track selection: all audio is mapped as is.
        assert!(!a.iter().any(|x| x.contains("amix")));
    }

    #[test]
    fn args_without_a_cover_and_with_software_video() {
        let a = trim_args(
            Path::new("in.mp4"),
            None,
            Path::new("o"),
            t(1.0, 5.0),
            Encoder::X264,
        );
        assert!(has(&a, ["-c:v:0", "libx264"]) && has(&a, ["-crf:v:0", "15"]));
        assert!(!a.contains(&"1:v".to_string()) && !a.iter().any(|x| x.contains("attached_pic")));
        assert_eq!(a.iter().filter(|x| *x == "-i").count(), 1);
    }

    #[test]
    fn ranges_are_checked() {
        assert!(check_range(1.0, 5.0, 30.0).is_ok());
        assert!(check_range(0.0, 30.0, 30.0).is_err(), "whole clip");
        assert!(
            check_range(0.01, 29.99, 30.0).is_err(),
            "whole within tolerance"
        );
        assert!(check_range(5.0, 5.1, 30.0).is_err(), "too short");
        assert!(check_range(f64::NAN, 5.0, 30.0).is_err());
    }

    #[test]
    fn probe_json_and_plausibility() {
        let j = br#"{"streams":[{"codec_type":"video"},{"codec_type":"audio"},{"codec_type":"audio"}],"format":{"duration":"7.5"}}"#;
        let p = parse_probe(j).unwrap();
        assert_eq!(
            p,
            Probed {
                duration: 7.5,
                video: 1,
                audio: 2
            }
        );
        assert!(parse_probe(b"junk").is_none());
        let before = Probed {
            duration: 30.0,
            video: 2,
            audio: 2,
        };
        assert!(plausible(&p, 7.5, Some(&before)).is_ok());
        assert!(plausible(&p, 20.0, None).is_err(), "wrong length");
        let fewer = Probed { audio: 1, ..p };
        assert!(
            plausible(&fewer, 7.5, Some(&before)).is_err(),
            "lost a track"
        );
        let none = Probed {
            video: 0,
            duration: 7.5,
            audio: 2,
        };
        assert!(plausible(&none, 7.5, None).is_err());
    }

    fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let d = tempfile::tempdir().unwrap();
        let (v, p, o) = (
            d.path().join("a.mp4"),
            d.path().join("a.mp4.part"),
            d.path().join("a.mp4.orig"),
        );
        fs::write(&v, b"original").unwrap();
        (d, v, p, o)
    }

    #[test]
    fn swap_keeps_the_original_until_undone() {
        let (_d, v, p, o) = setup();
        fs::write(&p, b"trimmed").unwrap();
        swap_in(&v, &p, &o).unwrap();
        assert_eq!(fs::read(&v).unwrap(), b"trimmed");
        assert_eq!(fs::read(&o).unwrap(), b"original");
        assert!(!p.exists());
        restore(&v, &o).unwrap();
        assert_eq!(fs::read(&v).unwrap(), b"original");
        assert!(!o.exists());
    }

    #[test]
    fn a_failed_swap_loses_nothing() {
        let (_d, v, p, o) = setup();
        // No part to move in: the original must come back.
        assert!(swap_in(&v, &p, &o).is_err());
        assert_eq!(fs::read(&v).unwrap(), b"original");
        assert!(!o.exists());
        // An older original is never overwritten.
        fs::write(&p, b"trimmed").unwrap();
        fs::write(&o, b"older").unwrap();
        assert!(swap_in(&v, &p, &o).is_err());
        assert_eq!(fs::read(&v).unwrap(), b"original");
        assert_eq!(fs::read(&o).unwrap(), b"older");
        assert!(!p.exists());
    }

    #[test]
    fn a_swap_waits_for_a_reader_to_let_go() {
        use std::os::windows::fs::OpenOptionsExt;
        let (_d, v, p, o) = setup();
        fs::write(&p, b"trimmed").unwrap();
        // A reader without delete sharing blocks the rename, as a streaming webview could.
        let held = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&v)
            .unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(400));
            drop(held);
        });
        swap_in(&v, &p, &o).unwrap();
        release.join().unwrap();
        assert_eq!(fs::read(&v).unwrap(), b"trimmed");
    }

    #[test]
    fn recovery_restores_a_missing_clip_and_leaves_others() {
        let d = tempfile::tempdir().unwrap();
        let g = d.path().join("Game");
        fs::create_dir_all(&g).unwrap();
        // Cut short between the two renames: only the original exists.
        fs::write(g.join("a.mp4.orig"), b"original").unwrap();
        fs::write(g.join("a.mp4.part"), b"half").unwrap();
        recover(d.path());
        assert_eq!(fs::read(g.join("a.mp4")).unwrap(), b"original");
        assert!(!g.join("a.mp4.orig").exists());
        // A fresh part may belong to a running save: not touched.
        assert!(g.join("a.mp4.part").exists());
        recover(&d.path().join("missing"));
    }

    #[test]
    fn undo_window_commit_and_second_trim_rules() {
        let t0 = Instant::now();
        let clip = |id: &str| {
            let m = meta("g", id, 1, Review::Kept);
            Clip {
                meta: m,
                dir: PathBuf::from("x"),
                meta_dir: PathBuf::from("x"),
                bytes: 1,
            }
        };
        let key: ClipKey = ("g".into(), "a".into());
        let mut tr = Trims::default();
        assert!(tr.begin(&key).unwrap().is_none());
        assert!(tr.begin(&key).is_err(), "overlapping trims are refused");
        tr.end(&key);
        tr.arm(key.clone(), Entry::new(clip("a"), t0));
        // Undo works inside the window only.
        assert!(tr.take_undo(&key, t0 + Duration::from_secs(11)).is_none());
        tr.arm(key.clone(), Entry::new(clip("a"), t0));
        assert!(tr.take_due(t0 + Duration::from_secs(5)).is_empty());
        let due = tr.take_due(t0 + UNDO_WINDOW);
        assert_eq!(due.len(), 1);
        // Committing: no undo, no new trim until it is done.
        assert!(tr.take_undo(&key, t0).is_none());
        assert!(tr.begin(&key).is_err());
        tr.done(&key);
        assert!(tr.begin(&key).unwrap().is_none());
        tr.end(&key);
        // A second trim gets the first one's entry to dispose of.
        tr.arm(key.clone(), Entry::new(clip("a"), t0));
        assert!(tr.begin(&key).unwrap().is_some());
        assert!(tr.take_all().is_empty());
    }

    // ---- real FFmpeg (skipped when ffmpeg/ffprobe are not installed)

    /// A console program without a console window: dozens of them pop up otherwise.
    fn hidden(name: &str) -> Command {
        use std::os::windows::process::CommandExt;
        let mut c = Command::new(name);
        c.creation_flags(0x0800_0000);
        c
    }

    fn tool(name: &str) -> bool {
        hidden(name)
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }

    /// 6 s, 5 titled audio tracks (first default) and a cover, like a recorded clip.
    fn sample(dir: &Path) -> PathBuf {
        let jpg = dir.join("cover.jpg");
        let ok = hidden("ffmpeg")
            .args(["-y", "-loglevel", "error", "-f", "lavfi", "-i"])
            .arg("testsrc2=size=640x360:rate=1")
            .args(["-frames:v", "1"])
            .arg(&jpg)
            .status()
            .unwrap()
            .success();
        assert!(ok);
        let out = dir.join("src.mp4");
        let mut c = hidden("ffmpeg");
        c.args([
            "-y",
            "-loglevel",
            "error",
            "-f",
            "lavfi",
            "-i",
            "testsrc2=size=1280x720:rate=60",
        ]);
        for f in [660, 220, 330, 440, 550] {
            c.args([
                "-f",
                "lavfi",
                "-i",
                &format!("sine=frequency={f}:sample_rate=48000"),
            ]);
        }
        c.arg("-i").arg(&jpg);
        c.args(["-t", "6", "-map", "0:v"]);
        for a in 1..=5 {
            c.args(["-map", &format!("{a}:a")]);
        }
        c.args(["-map", "6:v", "-disposition:v:1", "attached_pic"]);
        c.args([
            "-c:v:1",
            "copy",
            "-c:v:0",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "60",
            "-c:a",
            "aac",
            "-ac",
            "2",
        ]);
        for (n, title) in ["Mix", "Game", "Chat", "Mic", "Other"].iter().enumerate() {
            c.args([
                format!("-metadata:s:a:{n}").as_str(),
                format!("handler_name={title}").as_str(),
                format!("-disposition:a:{n}").as_str(),
                if n == 0 { "default" } else { "0" },
            ]);
        }
        c.args(["-r:v:0", "60", "-movflags", "+faststart"])
            .arg(&out);
        assert!(c.status().unwrap().success());
        out
    }

    fn streams(path: &Path) -> serde_json::Value {
        let out = hidden("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type,codec_name,avg_frame_rate:stream_tags=handler_name:stream_disposition=default,attached_pic:format=duration",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .unwrap();
        serde_json::from_slice(&out.stdout).unwrap()
    }

    #[test]
    fn real_trim_keeps_five_tracks_and_the_cover() {
        if !tool("ffmpeg") || !tool("ffprobe") {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let src = sample(d.path());
        assert!(
            library::cover(&src).is_some(),
            "the sample must have a cover"
        );
        let clip = Clip {
            meta: meta("g", "src", 1, Review::Kept),
            dir: d.path().to_path_buf(),
            meta_dir: d.path().to_path_buf(),
            bytes: 1,
        };
        assert_eq!(clip.video(), src);
        let trim = Trim::new(1.0, 4.5, 6.0).unwrap();
        let got = encode(&Job::default(), Path::new("ffmpeg"), &clip, trim)
            .unwrap_or_else(|e| panic!("{e:?}"));
        assert!((got - 3.5).abs() < 0.15, "{got}");
        let (video, part, orig) = (clip.video(), part_path(&clip), orig_path(&clip));
        swap_in(&video, &part, &orig).unwrap();

        let v = streams(&video);
        let all = v["streams"].as_array().unwrap();
        let audio: Vec<_> = all.iter().filter(|s| s["codec_type"] == "audio").collect();
        let titles: Vec<_> = audio
            .iter()
            .map(|s| s["tags"]["handler_name"].as_str().unwrap_or(""))
            .collect();
        assert_eq!(titles, ["Mix", "Game", "Chat", "Mic", "Other"]);
        let defaults: Vec<_> = audio
            .iter()
            .map(|s| s["disposition"]["default"].as_i64().unwrap())
            .collect();
        assert_eq!(defaults, [1, 0, 0, 0, 0]);
        let vids: Vec<_> = all.iter().filter(|s| s["codec_type"] == "video").collect();
        assert_eq!(vids.len(), 2);
        assert_eq!(vids[0]["codec_name"], "h264");
        assert_eq!(vids[0]["avg_frame_rate"], "60/1");
        assert_eq!(vids[1]["disposition"]["attached_pic"], 1);
        assert!(library::cover(&video).is_some(), "the cover survived");
        let dur: f64 = v["format"]["duration"].as_str().unwrap().parse().unwrap();
        assert!((dur - 3.5).abs() < 0.15, "{dur}");
        // The original is still there, intact, until the undo window closes.
        assert!(probe(Path::new("ffmpeg"), &orig).is_some_and(|p| (p.duration - 6.0).abs() < 0.2));
        restore(&video, &orig).unwrap();
        assert!(probe(Path::new("ffmpeg"), &video).is_some_and(|p| (p.duration - 6.0).abs() < 0.2));
    }
}
