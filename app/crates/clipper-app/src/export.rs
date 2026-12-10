//! Trim/mute/size export through FFmpeg. Argument building is pure (and tested);
//! running is a thin wrapper that streams progress and supports cancel.
//!
//! Clip audio layout (docs/PRODUCT.md): stream 0 = mix, 1 = game, 2 = chat, 3 = mic, 4 = other.

use anyhow::{Context, Result, bail};
use serde::Deserialize;
use std::{
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime},
};

/// Discord's free limit is 20 MB; we do not know whether that is MB or MiB, so stay under both.
pub const DISCORD_LIMIT: u64 = 19_500_000;
/// Aim well below the limit: rate control overshoots and the container adds overhead.
const DISCORD_TARGET: f64 = 18_000_000.0;
const AUDIO_BPS: f64 = 96_000.0;
const MIN_VIDEO_BPS: f64 = 120_000.0;
/// Below this, 1080p looks like mush; 720p spends the same bits on fewer pixels.
const SCALE_BELOW_BPS: f64 = 2_500_000.0;
const FPS30_BELOW_BPS: f64 = 1_200_000.0;
const MAX_ATTEMPTS: u32 = 4;
/// Whole-clip detection tolerance, in seconds.
const UNTOUCHED_EPS: f64 = 0.05;

#[derive(Deserialize, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Muted {
    #[serde(default)]
    pub game: bool,
    #[serde(default)]
    pub chat: bool,
    #[serde(default)]
    pub mic: bool,
}

#[derive(Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Original,
    Discord,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Trim {
    pub start: f64,
    pub end: f64,
    pub full_duration: f64,
}

impl Trim {
    /// Clamp to the clip; fails if nothing is left to export.
    pub fn new(start: f64, end: f64, full_duration: f64) -> Result<Self> {
        if !start.is_finite() || !end.is_finite() || !full_duration.is_finite() {
            bail!("invalid trim range");
        }
        let start = start.clamp(0.0, full_duration);
        let end = end.clamp(0.0, full_duration);
        if end - start < 0.2 {
            bail!("the selected range is too short");
        }
        Ok(Self {
            start,
            end,
            full_duration,
        })
    }
    pub fn len(&self) -> f64 {
        self.end - self.start
    }
    pub fn is_whole(&self) -> bool {
        self.start <= UNTOUCHED_EPS && self.end >= self.full_duration - UNTOUCHED_EPS
    }
}

#[derive(Debug, PartialEq, Eq)]
enum AudioSel {
    Mix,
    Streams(Vec<u8>),
    None,
}

fn audio_sel(m: Muted) -> AudioSel {
    if m == Muted::default() {
        return AudioSel::Mix;
    }
    let mut v = Vec::new();
    // Stream indices: 1 game, 2 chat, 3 mic. Track 4 (other) is never included.
    for (muted, idx) in [(m.game, 1u8), (m.chat, 2), (m.mic, 3)] {
        if !muted {
            v.push(idx);
        }
    }
    if v.is_empty() {
        AudioSel::None
    } else {
        AudioSel::Streams(v)
    }
}

pub(crate) fn fmt_secs(s: f64) -> String {
    format!("{s:.3}")
}

fn base_args(input: &Path, trim: Trim, copy: bool) -> Vec<String> {
    let mut a: Vec<String> = [
        "-hide_banner",
        "-nostdin",
        "-y",
        "-progress",
        "pipe:1",
        "-nostats",
    ]
    .map(String::from)
    .to_vec();
    if !copy {
        // Input-side seek + re-encode is frame accurate: FFmpeg decodes from the prior keyframe and drops frames.
        a.extend(["-ss".into(), fmt_secs(trim.start)]);
    }
    a.extend(["-i".into(), input.display().to_string()]);
    if !copy {
        a.extend(["-t".into(), fmt_secs(trim.len())]);
    }
    a
}

/// Adds `-map`/filter arguments for audio. `Mix` maps stream 0 untouched.
fn audio_args(sel: &AudioSel, a: &mut Vec<String>) {
    match sel {
        AudioSel::Mix => a.extend(["-map".into(), "0:a:0".into()]),
        AudioSel::None => a.push("-an".into()),
        AudioSel::Streams(v) if v.len() == 1 => {
            a.extend([
                "-map".into(),
                format!("0:a:{}", v[0]),
                "-ac".into(),
                "2".into(),
            ]);
        }
        AudioSel::Streams(v) => {
            let mut g = String::new();
            for (i, idx) in v.iter().enumerate() {
                // Mono chat/mic and stereo game must share a layout before amix.
                g.push_str(&format!(
                    "[0:a:{idx}]aformat=sample_rates=48000:channel_layouts=stereo[s{i}];"
                ));
            }
            for i in 0..v.len() {
                g.push_str(&format!("[s{i}]"));
            }
            // normalize=0 keeps each track at its own level; the limiter only guards against clipping.
            g.push_str(&format!(
                "amix=inputs={}:normalize=0:duration=longest,alimiter=limit=0.97[aout]",
                v.len()
            ));
            a.extend(["-filter_complex".into(), g, "-map".into(), "[aout]".into()]);
        }
    }
}

fn audio_codec(sel: &AudioSel, a: &mut Vec<String>, bitrate: &str) {
    if *sel != AudioSel::None {
        a.extend(["-c:a".into(), "aac".into(), "-b:a".into(), bitrate.into()]);
    }
}

pub fn original_args(input: &Path, output: &Path, trim: Trim, muted: Muted) -> Vec<String> {
    let sel = audio_sel(muted);
    // Nothing changes: remux only, which is instant and lossless.
    let untouched = trim.is_whole() && sel == AudioSel::Mix;
    let mut a = base_args(input, trim, untouched);
    a.extend(["-map".into(), "0:v:0".into()]);
    audio_args(&sel, &mut a);
    if untouched {
        a.extend(["-c".into(), "copy".into()]);
    } else {
        a.extend(
            [
                "-c:v", "libx264", "-preset", "fast", "-crf", "15", "-pix_fmt", "yuv420p",
            ]
            .map(String::from),
        );
        audio_codec(&sel, &mut a, "192k");
    }
    a.extend([
        "-movflags".into(),
        "+faststart".into(),
        output.display().to_string(),
    ]);
    a
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DiscordParams {
    pub video_bps: u64,
    pub scale_720: bool,
    pub fps_30: bool,
}

/// `attempt` 0 is the first try; each retry lowers the bitrate by `shrink` (multiplicative).
pub fn discord_params(duration_s: f64, shrink: f64) -> DiscordParams {
    let total_bps = DISCORD_TARGET * 8.0 / duration_s.max(1.0);
    let video = ((total_bps - AUDIO_BPS) * shrink).max(MIN_VIDEO_BPS);
    DiscordParams {
        video_bps: video as u64,
        scale_720: video < SCALE_BELOW_BPS,
        fps_30: video < FPS30_BELOW_BPS,
    }
}

/// After an overshoot, scale the bitrate by how far off we were, plus a margin.
pub fn next_shrink(prev_shrink: f64, size: u64) -> f64 {
    let ratio = (DISCORD_TARGET * 0.97) / size.max(1) as f64;
    (prev_shrink * ratio.min(0.95)).max(0.05)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encoder {
    Nvenc,
    X264,
}

pub fn discord_args(
    input: &Path,
    output: &Path,
    trim: Trim,
    muted: Muted,
    p: DiscordParams,
    enc: Encoder,
) -> Vec<String> {
    let sel = audio_sel(muted);
    let mut a = base_args(input, trim, false);
    a.extend(["-map".into(), "0:v:0".into()]);
    audio_args(&sel, &mut a);
    let mut vf = Vec::new();
    if p.scale_720 {
        // Never upscale: only shrink sources taller than 720.
        vf.push("scale=-2:'min(720,ih)'".to_string());
    }
    if !vf.is_empty() {
        a.extend(["-vf".into(), vf.join(",")]);
    }
    if p.fps_30 {
        a.extend(["-r".into(), "30".into()]);
    }
    let b = p.video_bps;
    let kb = |x: u64| format!("{}k", x / 1000);
    match enc {
        Encoder::Nvenc => a.extend(
            [
                "-c:v",
                "h264_nvenc",
                "-preset",
                "p5",
                "-rc",
                "vbr",
                "-b:v",
                &kb(b),
                "-maxrate",
                &kb(b + b / 20),
                "-bufsize",
                &kb(b * 2),
            ]
            .map(String::from),
        ),
        Encoder::X264 => a.extend(
            [
                "-c:v",
                "libx264",
                "-preset",
                "medium",
                "-b:v",
                &kb(b),
                "-maxrate",
                &kb(b),
                "-bufsize",
                &kb(b * 2),
            ]
            .map(String::from),
        ),
    }
    a.extend(["-pix_fmt".into(), "yuv420p".into()]);
    audio_codec(&sel, &mut a, "96k");
    a.extend([
        "-movflags".into(),
        "+faststart".into(),
        output.display().to_string(),
    ]);
    a
}

pub fn safe_filename(s: &str) -> String {
    let cleaned: String = s
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || " ._-()".contains(c) {
                c
            } else {
                '_'
            }
        })
        .collect();
    let cleaned = cleaned.trim().trim_matches('.').trim().to_string();
    let cleaned: String = cleaned.chars().take(60).collect();
    if cleaned.is_empty() {
        "clip".into()
    } else {
        cleaned
    }
}

pub fn exports_root() -> PathBuf {
    clipper_core::paths::spill_dir().join("exports")
}

/// Remove export folders older than `max_age`. Errors are ignored: this is housekeeping.
pub fn cleanup_old(root: &Path, max_age: Duration, now: SystemTime) {
    let Ok(rd) = std::fs::read_dir(root) else {
        return;
    };
    for e in rd.flatten() {
        let old = e
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| now.duration_since(t).ok())
            .is_some_and(|age| age >= max_age);
        if old {
            let p = e.path();
            let _ = if p.is_dir() {
                std::fs::remove_dir_all(&p)
            } else {
                std::fs::remove_file(&p)
            };
        }
    }
}

pub fn ffmpeg_path() -> PathBuf {
    // Tests pick the ffmpeg under test; never in a real build.
    #[cfg(test)]
    if let Some(p) = std::env::var_os("CLIPPER_TEST_FFMPEG") {
        return PathBuf::from(p);
    }
    // Prefer a copy shipped beside the app; otherwise rely on PATH like the recorder does.
    if let Some(p) = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("ffmpeg.exe")))
        .filter(|p| p.is_file())
    {
        return p;
    }
    PathBuf::from("ffmpeg")
}

/// Shared between the worker thread and the cancel command.
#[derive(Default)]
pub struct Job {
    cancelled: AtomicBool,
    child: Mutex<Option<Child>>,
}

impl Job {
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
        if let Ok(mut g) = self.child.lock()
            && let Some(c) = g.as_mut()
        {
            let _ = c.kill();
        }
    }
    pub(crate) fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::SeqCst)
    }
}

#[derive(Debug)]
pub enum RunError {
    Cancelled,
    Failed(String),
}

pub(crate) fn run_ffmpeg(
    job: &Job,
    ffmpeg: &Path,
    args: &[String],
    total_s: f64,
    on_pct: &dyn Fn(f64),
) -> Result<(), RunError> {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    if job.is_cancelled() {
        return Err(RunError::Cancelled);
    }
    let mut child = Command::new(ffmpeg)
        .args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map_err(|e| {
            RunError::Failed(format!(
                "Could not start FFmpeg ({e}). Is it installed and on PATH?"
            ))
        })?;
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    if let Ok(mut g) = job.child.lock() {
        *g = Some(child);
    }
    // A cancel that landed between the check above and storing the child would be lost.
    if job.is_cancelled() {
        job.cancel();
    }
    // Drain stderr on its own thread or a full pipe would stall FFmpeg.
    let tail = std::thread::spawn(move || {
        let mut lines: Vec<String> = Vec::new();
        if let Some(e) = stderr {
            for l in BufReader::new(e).lines().map_while(|l| l.ok()) {
                lines.push(l);
                if lines.len() > 12 {
                    lines.remove(0);
                }
            }
        }
        lines.join("\n")
    });
    if let Some(out) = stdout {
        for line in BufReader::new(out).lines().map_while(|l| l.ok()) {
            if let Some(v) = line.strip_prefix("out_time_us=")
                && let Ok(us) = v.trim().parse::<i64>()
            {
                on_pct((us as f64 / 1e6 / total_s.max(0.1)).clamp(0.0, 1.0));
            }
        }
    }
    let status = job
        .child
        .lock()
        .ok()
        .and_then(|mut g| g.take())
        .map(|mut c| c.wait());
    let tail = tail.join().unwrap_or_default();
    if job.is_cancelled() {
        return Err(RunError::Cancelled);
    }
    match status {
        Some(Ok(s)) if s.success() => Ok(()),
        _ => Err(RunError::Failed(last_error_line(&tail))),
    }
}

fn last_error_line(tail: &str) -> String {
    tail.lines()
        .rev()
        .find(|l| !l.trim().is_empty())
        .map_or_else(
            || "FFmpeg failed".to_string(),
            |l| format!("FFmpeg: {}", l.trim()),
        )
}

pub struct Finished {
    pub path: PathBuf,
    pub bytes: u64,
}

pub struct Request<'a> {
    pub input: &'a Path,
    pub out_dir: &'a Path,
    pub file_stem: &'a str,
    pub trim: Trim,
    pub muted: Muted,
    pub mode: Mode,
}

/// `on_event(pct, note)`; `note` is a short status such as a retry message.
pub fn run(
    job: &Job,
    ffmpeg: &Path,
    r: &Request,
    on_event: &dyn Fn(f64, Option<&str>),
) -> Result<Finished, RunError> {
    let fail = |e: anyhow::Error| RunError::Failed(format!("{e:#}"));
    std::fs::create_dir_all(r.out_dir)
        .context("could not create the export folder")
        .map_err(fail)?;
    let len = r.trim.len();
    match r.mode {
        Mode::Original => {
            let out = r.out_dir.join(format!("{}.mp4", r.file_stem));
            let args = original_args(r.input, &out, r.trim, r.muted);
            run_ffmpeg(job, ffmpeg, &args, len, &|p| on_event(p, None))?;
            finish(out)
        }
        Mode::Discord => {
            let out = r.out_dir.join(format!("{} (discord).mp4", r.file_stem));
            let mut shrink = 1.0;
            let mut enc = Encoder::Nvenc;
            for attempt in 0..MAX_ATTEMPTS {
                let p = discord_params(len, shrink);
                let note = (attempt > 0).then_some("Still too big, trying a smaller size");
                on_event(0.0, note);
                let mut res = run_ffmpeg(
                    job,
                    ffmpeg,
                    &discord_args(r.input, &out, r.trim, r.muted, p, enc),
                    len,
                    &|x| on_event(x, note),
                );
                if matches!(res, Err(RunError::Failed(_))) && enc == Encoder::Nvenc {
                    // No NVIDIA encoder (or it refused the settings): software is slower but always there.
                    enc = Encoder::X264;
                    on_event(0.0, Some("Using the software encoder"));
                    res = run_ffmpeg(
                        job,
                        ffmpeg,
                        &discord_args(r.input, &out, r.trim, r.muted, p, enc),
                        len,
                        &|x| on_event(x, Some("Using the software encoder")),
                    );
                }
                res?;
                let size = std::fs::metadata(&out).map_or(u64::MAX, |m| m.len());
                if size <= DISCORD_LIMIT {
                    return Ok(Finished {
                        path: out,
                        bytes: size,
                    });
                }
                shrink = next_shrink(shrink, size);
            }
            let _ = std::fs::remove_file(&out);
            Err(RunError::Failed(
                "Could not get this clip under 20 MB. Try a shorter range.".into(),
            ))
        }
    }
}

fn finish(path: PathBuf) -> Result<Finished, RunError> {
    let bytes = std::fs::metadata(&path)
        .map_err(|e| RunError::Failed(format!("export produced no file: {e}")))?
        .len();
    Ok(Finished { path, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(s: f64, e: f64) -> Trim {
        Trim::new(s, e, 30.0).unwrap()
    }
    fn has(a: &[String], pair: [&str; 2]) -> bool {
        a.windows(2).any(|w| w[0] == pair[0] && w[1] == pair[1])
    }
    const IN: &str = "in.mp4";
    const OUT: &str = "out.mp4";

    #[test]
    fn trim_validation() {
        assert!(Trim::new(5.0, 5.1, 30.0).is_err());
        assert!(Trim::new(f64::NAN, 5.0, 30.0).is_err());
        assert!(t(-3.0, 99.0).is_whole());
        assert!(!t(1.0, 30.0).is_whole());
    }

    #[test]
    fn untouched_is_a_stream_copy_of_the_mix() {
        let a = original_args(
            Path::new(IN),
            Path::new(OUT),
            t(0.0, 30.0),
            Muted::default(),
        );
        assert!(has(&a, ["-c", "copy"]) && has(&a, ["-map", "0:a:0"]));
        assert!(!a.contains(&"-ss".to_string()));
        assert!(has(&a, ["-movflags", "+faststart"]));
    }

    #[test]
    fn trimmed_is_reencoded_and_frame_accurate() {
        let a = original_args(
            Path::new(IN),
            Path::new(OUT),
            t(2.5, 10.0),
            Muted::default(),
        );
        assert!(has(&a, ["-ss", "2.500"]) && has(&a, ["-t", "7.500"]));
        assert!(has(&a, ["-c:v", "libx264"]) && has(&a, ["-crf", "15"]));
        // -ss must come before -i for input seeking.
        let ss = a.iter().position(|x| x == "-ss").unwrap();
        let i = a.iter().position(|x| x == "-i").unwrap();
        assert!(ss < i);
        assert!(has(&a, ["-map", "0:a:0"]));
    }

    #[test]
    fn muting_selects_tracks_and_never_includes_other() {
        let m = Muted {
            game: true,
            ..Muted::default()
        };
        let a = original_args(Path::new(IN), Path::new(OUT), t(0.0, 30.0), m);
        let g = a.iter().find(|x| x.contains("amix")).unwrap();
        assert!(g.contains("[0:a:2]") && g.contains("[0:a:3]") && !g.contains("[0:a:1]"));
        assert!(g.contains("amix=inputs=2:normalize=0"));
        assert!(!a.iter().any(|x| x.contains("0:a:4")));
        assert!(
            has(&a, ["-c:v", "libx264"]),
            "muting forces a re-encode path"
        );

        let one = Muted {
            game: true,
            chat: true,
            mic: false,
        };
        let a = original_args(Path::new(IN), Path::new(OUT), t(0.0, 30.0), one);
        assert!(has(&a, ["-map", "0:a:3"]) && !a.iter().any(|x| x.contains("amix")));

        let all = Muted {
            game: true,
            chat: true,
            mic: true,
        };
        let a = original_args(Path::new(IN), Path::new(OUT), t(0.0, 30.0), all);
        assert!(a.contains(&"-an".to_string()));
    }

    #[test]
    fn discord_bitrate_scales_with_length() {
        let short = discord_params(15.0, 1.0);
        // 20 MB spread over a minute and a half leaves too little for 1080p.
        let long = discord_params(90.0, 1.0);
        assert!(short.video_bps > long.video_bps);
        assert!(!short.scale_720 && long.scale_720);
        // The planned size stays under the limit with margin.
        let planned = (long.video_bps as f64 + AUDIO_BPS) * 90.0 / 8.0;
        assert!(planned < DISCORD_LIMIT as f64 * 0.95);
        assert!(discord_params(90.0, 0.5).video_bps < long.video_bps);
        assert!(discord_params(10_000.0, 1.0).video_bps >= MIN_VIDEO_BPS as u64);
    }

    #[test]
    fn retry_always_shrinks() {
        let s = next_shrink(1.0, 20_000_000);
        assert!(s < 0.9 && s > 0.1);
        assert!(next_shrink(s, 19_600_000) < s);
        assert!(next_shrink(1.0, 0) <= 0.95);
    }

    #[test]
    fn discord_args_have_encoder_and_scale() {
        let p = discord_params(90.0, 1.0);
        let n = discord_args(
            Path::new(IN),
            Path::new(OUT),
            t(0.0, 30.0),
            Muted::default(),
            p,
            Encoder::Nvenc,
        );
        assert!(has(&n, ["-c:v", "h264_nvenc"]) && n.iter().any(|x| x.starts_with("scale=")));
        let x = discord_args(
            Path::new(IN),
            Path::new(OUT),
            t(0.0, 30.0),
            Muted::default(),
            p,
            Encoder::X264,
        );
        assert!(has(&x, ["-c:v", "libx264"]) && has(&x, ["-c:a", "aac"]));
        assert!(has(&x, ["-movflags", "+faststart"]));
    }

    #[test]
    fn filenames_are_safe() {
        assert_eq!(safe_filename("a/b:c*?"), "a_b_c__");
        assert_eq!(safe_filename("..."), "clip");
        assert_eq!(safe_filename("Ace (1v3)"), "Ace (1v3)");
    }

    #[test]
    fn cleanup_removes_only_old_entries() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("job1")).unwrap();
        std::fs::write(d.path().join("job1").join("x.mp4"), b"x").unwrap();
        let now = SystemTime::now();
        cleanup_old(d.path(), Duration::from_secs(86_400), now);
        assert!(d.path().join("job1").exists());
        cleanup_old(
            d.path(),
            Duration::from_secs(86_400),
            now + Duration::from_secs(2 * 86_400),
        );
        assert!(!d.path().join("job1").exists());
    }

    // ---- real FFmpeg round trips (skipped when ffmpeg/ffprobe are not installed)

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

    fn probe(path: &Path) -> (usize, usize, f64) {
        let out = hidden("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "stream=codec_type:format=duration",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout)
            .unwrap_or_else(|e| panic!("ffprobe on {}: {e}; {:?}", path.display(), out));
        let count = |t: &str| {
            v["streams"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|s| s["codec_type"] == t)
                .count()
        };
        let dur = v["format"]["duration"].as_str().unwrap().parse().unwrap();
        (count("video"), count("audio"), dur)
    }

    fn sample(dir: &Path) -> PathBuf {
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
        c.args(["-t", "6", "-map", "0:v"]);
        for a in 1..=5 {
            c.args(["-map", &format!("{a}:a")]);
        }
        c.args([
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-g",
            "60",
            "-c:a",
            "aac",
            "-ac",
            "2",
        ])
        .arg(&out);
        assert!(c.status().unwrap().success());
        out
    }

    #[test]
    fn real_exports_trim_mute_and_fit_discord() {
        if !tool("ffmpeg") || !tool("ffprobe") {
            return;
        }
        let d = tempfile::tempdir().unwrap();
        let src = sample(d.path());
        let run_mode = |mode, trim: Trim, muted, name: &str| {
            let job = Job::default();
            let out_dir = d.path().join(name);
            let req = Request {
                input: &src,
                out_dir: &out_dir,
                file_stem: name,
                trim,
                muted,
                mode,
            };
            run(&job, &ffmpeg_path(), &req, &|_, _| {}).unwrap_or_else(|e| panic!("{e:?}"))
        };
        // Whole clip: remux, keeps the video and a single (mix) audio stream.
        let whole = run_mode(Mode::Original, t6(0.0, 6.0), Muted::default(), "whole");
        let (v, a, dur) = probe(&whole.path);
        assert_eq!((v, a), (1, 1));
        assert!((dur - 6.0).abs() < 0.3, "{dur}");
        // Trim + mute: frame-accurate length, one mixed audio track.
        let m = Muted {
            game: true,
            ..Muted::default()
        };
        let cut = run_mode(Mode::Original, t6(1.0, 3.5), m, "cut");
        let (v, a, dur) = probe(&cut.path);
        assert_eq!((v, a), (1, 1));
        assert!((dur - 2.5).abs() < 0.1, "{dur}");
        // Discord mode stays under the limit.
        let dc = run_mode(Mode::Discord, t6(0.0, 6.0), Muted::default(), "dc");
        assert!(dc.bytes <= DISCORD_LIMIT, "{}", dc.bytes);
        assert_eq!(probe(&dc.path).1, 1);
    }

    fn t6(s: f64, e: f64) -> Trim {
        Trim::new(s, e, 6.0).unwrap()
    }

    #[test]
    fn cancel_before_start_is_reported() {
        let job = Job::default();
        job.cancel();
        let r = run_ffmpeg(&job, &ffmpeg_path(), &[], 1.0, &|_| {});
        assert!(matches!(r, Err(RunError::Cancelled)));
    }
}
