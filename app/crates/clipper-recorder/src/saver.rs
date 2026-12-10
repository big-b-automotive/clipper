//! Turns a snapshot of the rings into an mp4 (cover image inside) and its metadata, on its own thread at
//! below-normal priority. The job owns all its data, so the recorders can already be gone.

use anyhow::{Context, bail};
use clipper_core::{
    library::{self, Clip, ClipMeta, Review},
    paths,
    ring::Chunk,
    tracks,
    types::{ClipRequest, SAMPLE_RATE, Track, VIDEO_FPS},
};
use std::{
    ffi::OsString,
    io::Write,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
        mpsc,
    },
    thread::JoinHandle,
};
use windows::Win32::System::{
    SystemInformation::GetLocalTime,
    Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const BELOW_NORMAL_PRIORITY_CLASS: u32 = 0x0000_4000;

/// Audio tracks in file order after the mix.
pub const TRACK_ORDER: [Track; 4] = [Track::Game, Track::Chat, Track::Mic, Track::Other];
const TITLES: [&str; 5] = ["Mix", "Game", "Chat", "Mic", "Other"];

pub struct SaveJob {
    pub id: String,
    pub created_unix: u64,
    pub game_id: String,
    pub game_name: String,
    pub req: ClipRequest,
    pub video: Vec<Chunk>,
    /// Indexed like `TRACK_ORDER`. May be empty when audio is unavailable: silence is used.
    pub audio: [Vec<u8>; 4],
    /// Save as kept (the "keep everything" setting).
    pub auto_keep: bool,
}

pub type SaveResult = Result<ClipMeta, String>;

/// Audio range matching `frames` video frames starting at the first chunk.
pub fn audio_window(first_t: i64, frames: usize) -> (i64, i64) {
    (
        first_t,
        first_t + (frames as i64 * clipper_core::types::SECOND) / i64::from(VIDEO_FPS),
    )
}

pub struct Saver {
    tx: Option<mpsc::Sender<SaveJob>>,
    thread: Option<JoinHandle<()>>,
    pending: Arc<AtomicUsize>,
}

impl Saver {
    /// `ffmpeg` is resolved per job, so installing it later starts working without a restart.
    pub fn start(
        ffmpeg: impl Fn() -> Option<PathBuf> + Send + 'static,
        done: impl Fn(String, String, SaveResult) + Send + 'static,
    ) -> anyhow::Result<Self> {
        let (tx, rx) = mpsc::channel::<SaveJob>();
        let pending = Arc::new(AtomicUsize::new(0));
        let p = pending.clone();
        let thread = std::thread::Builder::new()
            .name("clipper-saver".into())
            .spawn(move || {
                // SAFETY: adjusts only this thread's priority.
                unsafe {
                    let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                }
                while let Ok(job) = rx.recv() {
                    let (game_id, id) = (job.game_id.clone(), job.id.clone());
                    let r = match ffmpeg() {
                        Some(f) => run_job(&f, job).map_err(|e| format!("{e:#}")),
                        None => Err("ffmpeg was not found".to_string()),
                    };
                    if let Err(e) = &r {
                        tracing::error!("save failed: {e}");
                    }
                    p.fetch_sub(1, Ordering::SeqCst);
                    done(game_id, id, r);
                }
            })
            .context("spawn saver")?;
        Ok(Self {
            tx: Some(tx),
            thread: Some(thread),
            pending,
        })
    }

    pub fn submit(&self, job: SaveJob) -> bool {
        self.pending.fetch_add(1, Ordering::SeqCst);
        let ok = self.tx.as_ref().is_some_and(|t| t.send(job).is_ok());
        if !ok {
            self.pending.fetch_sub(1, Ordering::SeqCst);
        }
        ok
    }
}

impl Drop for Saver {
    /// Lets queued saves finish: a clip the user asked for must not be lost on quit.
    fn drop(&mut self) {
        self.tx = None;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Removes the temp directory however the job ends.
struct TempDir(PathBuf);
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn local_id() -> String {
    // SAFETY: no arguments.
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}{:02}{:02}-{:02}{:02}{:02}-{:03}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

/// Sortable id, unique within this process and against the videos in `dir`.
pub fn unique_id(dir: &Path) -> String {
    static LAST: parking_lot::Mutex<String> = parking_lot::Mutex::new(String::new());
    loop {
        let id = local_id();
        {
            let mut last = LAST.lock();
            if *last != id && !dir.join(format!("{id}.mp4")).exists() {
                *last = id.clone();
                return id;
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Exactly `frames` samples per channel: zero-padded or truncated, empty means silence.
fn fit_pcm(mut pcm: Vec<u8>, bytes: usize) -> Vec<u8> {
    pcm.resize(bytes, 0);
    pcm
}

pub fn thumbnail_time(reasons: &[clipper_core::types::Reason], duration_s: f32) -> f32 {
    use clipper_core::types::Reason;
    let t = if reasons.contains(&Reason::Hotkey) {
        // A manual clip has no known peak, and the middle is the safest guess.
        duration_s * 0.5
    } else {
        // Auto clips start about 8 s before the first trigger.
        9.0
    };
    t.min((duration_s - 0.5).max(0.0)).max(0.0)
}

pub struct Inputs<'a> {
    pub video: &'a Path,
    /// In `TRACK_ORDER`.
    pub pcm: [&'a Path; 4],
    /// JPEG that becomes the file's cover, which is what Explorer and players show.
    pub cover: Option<&'a Path>,
    pub out: &'a Path,
}

pub fn mux_args(i: &Inputs) -> Vec<OsString> {
    let s = |x: &str| OsString::from(x);
    let mut a: Vec<OsString> = ["-hide_banner", "-nostdin", "-y", "-loglevel", "error"]
        .map(s)
        .to_vec();
    a.extend(
        ["-fflags", "+genpts", "-f", "h264", "-framerate", "60", "-i"]
            .map(s)
            .to_vec(),
    );
    a.push(i.video.into());
    for (t, p) in TRACK_ORDER.iter().zip(i.pcm) {
        a.extend(
            [
                "-f",
                "s16le",
                "-ar",
                &SAMPLE_RATE.to_string(),
                "-ac",
                &t.channels().to_string(),
                "-i",
            ]
            .map(s)
            .to_vec(),
        );
        a.push(p.into());
    }
    if let Some(c) = i.cover {
        a.push("-i".into());
        a.push(c.into());
    }
    // The mix is game + chat + mic only; Other (music, browsers) is deliberately not in it.
    // normalize=0 keeps levels as recorded, and the limiter stops the sum from clipping.
    let up = "aformat=sample_fmts=fltp:channel_layouts=stereo";
    let graph = format!(
        "[1:a]{up}[g];[2:a]{up}[c];[3:a]{up}[m];\
         [g][c][m]amix=inputs=3:normalize=0:duration=longest,\
         alimiter=limit=0.95:level=disabled[mix]"
    );
    a.extend(["-filter_complex".into(), graph.into()]);
    a.extend(["-map", "0:v:0", "-map", "[mix]"].map(s).to_vec());
    for n in 1..=4 {
        a.extend(["-map".into(), format!("{n}:a").into()]);
    }
    if i.cover.is_some() {
        a.extend(
            ["-map", "5:v", "-disposition:v:1", "attached_pic"]
                .map(s)
                .to_vec(),
        );
    }
    a.extend(
        ["-c:v", "copy", "-c:a", "aac", "-b:a", "160k"]
            .map(s)
            .to_vec(),
    );
    for (n, title) in TITLES.iter().enumerate() {
        a.extend([
            format!("-metadata:s:a:{n}").into(),
            format!("title={title}").into(),
            // The mp4 muxer drops per-stream `title`; handler_name is what players and
            // ffprobe actually show for an mp4 track.
            format!("-metadata:s:a:{n}").into(),
            format!("handler_name={title}").into(),
            format!("-disposition:a:{n}").into(),
            if n == 0 { "default" } else { "0" }.into(),
        ]);
    }
    a.extend(
        ["-r:v:0", "60", "-movflags", "+faststart", "-f", "mp4"]
            .map(s)
            .to_vec(),
    );
    a.push(i.out.into());
    a
}

fn ffmpeg_cmd(ffmpeg: &Path) -> Command {
    let mut c = Command::new(ffmpeg);
    c.creation_flags(CREATE_NO_WINDOW | BELOW_NORMAL_PRIORITY_CLASS)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    c
}

fn run_ffmpeg(ffmpeg: &Path, args: &[OsString]) -> anyhow::Result<()> {
    let out = ffmpeg_cmd(ffmpeg)
        .args(args)
        .output()
        .context("run ffmpeg")?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: Vec<&str> = err.lines().rev().take(4).collect();
        bail!("ffmpeg failed ({}): {}", out.status, tail.join(" | "));
    }
    Ok(())
}

fn write_all(path: &Path, parts: impl Iterator<Item = impl AsRef<[u8]>>) -> std::io::Result<()> {
    let mut f = std::io::BufWriter::with_capacity(1 << 20, std::fs::File::create(path)?);
    for p in parts {
        f.write_all(p.as_ref())?;
    }
    f.flush()
}

/// Decodes one keyframe into a small JPEG.
pub fn frame_jpeg(ffmpeg: &Path, key: &Chunk, out: &Path) -> anyhow::Result<()> {
    let raw = out.with_extension("h264");
    // Renamed into place, so a reader never sees half an image.
    let part = out.with_extension("part.jpg");
    std::fs::write(&raw, &key.data[..]).context("write frame")?;
    let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-y", "-loglevel", "error"]
        .map(OsString::from)
        .to_vec();
    args.extend(["-f".into(), "h264".into(), "-i".into(), raw.clone().into()]);
    args.extend(["-frames:v", "1", "-vf", "scale=640:-2", "-q:v", "3"].map(OsString::from));
    args.push(part.clone().into());
    let r = run_ffmpeg(ffmpeg, &args).and_then(|()| Ok(std::fs::rename(&part, out)?));
    let _ = std::fs::remove_file(&raw);
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// Moves a thumbnail from before covers existed into its mp4. Nothing is re-encoded, and the
/// original is only replaced by a finished file that has the cover.
pub fn embed_legacy_thumbnail(ffmpeg: &Path, clip: &Clip) -> anyhow::Result<()> {
    let (jpg, mp4) = (clip.legacy_thumbnail(), clip.video());
    if !jpg.is_file() {
        return Ok(());
    }
    if library::cover(&mp4).is_none() {
        let part = clip.dir.join(format!("{}.mp4.part", clip.meta.id));
        let mut args: Vec<OsString> = ["-hide_banner", "-nostdin", "-y", "-loglevel", "error"]
            .map(OsString::from)
            .to_vec();
        args.extend(["-i".into(), mp4.clone().into()]);
        args.extend(["-i".into(), jpg.clone().into()]);
        args.extend(
            [
                "-map",
                "0",
                "-map",
                "1:v",
                "-c",
                "copy",
                "-disposition:v:1",
                "attached_pic",
                "-movflags",
                "+faststart",
                "-f",
                "mp4",
            ]
            .map(OsString::from),
        );
        args.push(part.clone().into());
        let r = run_ffmpeg(ffmpeg, &args).and_then(|()| {
            if library::cover(&part).is_none() {
                bail!("the cover was not written");
            }
            Ok(std::fs::rename(&part, &mp4)?)
        });
        if let Err(e) = r {
            let _ = std::fs::remove_file(&part);
            return Err(e);
        }
    }
    Ok(std::fs::remove_file(&jpg)?)
}

fn run_job(ffmpeg: &Path, job: SaveJob) -> anyhow::Result<ClipMeta> {
    let first = job.video.first().context("no video in the buffer")?;
    let frames = job.video.len();
    let duration_s = frames as f32 / VIDEO_FPS as f32;

    let out_dir = paths::clips_dir().join(&job.game_id);
    std::fs::create_dir_all(&out_dir).context("create clip folder")?;
    let id = job.id;

    let tmp = TempDir(paths::spill_dir().join(format!("save-{id}")));
    std::fs::create_dir_all(&tmp.0).context("create temp folder")?;
    let vpath = tmp.0.join("video.h264");
    write_all(&vpath, job.video.iter().map(|c| &c.data[..])).context("write video")?;

    // The cover is cosmetic, so its failure degrades the clip instead of losing it.
    let at = first.t + (thumbnail_time(&job.req.reasons, duration_s) * 1e6) as i64;
    let key = job.video.iter().rfind(|c| c.key && c.t <= at);
    let jpg = tmp.0.join("cover.jpg");
    let cover = match frame_jpeg(ffmpeg, key.unwrap_or(first), &jpg) {
        Ok(()) => Some(jpg.as_path()),
        Err(e) => {
            tracing::warn!("thumbnail failed: {e:#}");
            None
        }
    };

    let samples = frames * (SAMPLE_RATE as usize / VIDEO_FPS as usize);
    let mut pcm_paths = Vec::new();
    for (t, data) in TRACK_ORDER.iter().zip(job.audio) {
        let p = tmp.0.join(format!("{t:?}.pcm").to_lowercase());
        let bytes = samples * usize::from(t.channels()) * 2;
        std::fs::write(&p, fit_pcm(data, bytes)).context("write audio")?;
        pcm_paths.push(p);
    }

    let part = out_dir.join(format!("{id}.mp4.part"));
    let mp4 = out_dir.join(format!("{id}.mp4"));
    let sidecar = paths::meta_dir()
        .join(&job.game_id)
        .join(format!("{id}.json"));

    let args = mux_args(&Inputs {
        video: &vpath,
        pcm: [&pcm_paths[0], &pcm_paths[1], &pcm_paths[2], &pcm_paths[3]],
        cover,
        out: &part,
    });
    let muxed = run_ffmpeg(ffmpeg, &args)
        .and_then(|()| std::fs::rename(&part, &mp4).context("finalize mp4"));
    if let Err(e) = muxed {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }

    let meta = ClipMeta {
        id: id.clone(),
        game_id: job.game_id,
        game_name: job.game_name,
        created_unix: job.created_unix,
        duration_s,
        score: job.req.score,
        reasons: job.req.reasons,
        review: if job.auto_keep {
            Review::Kept
        } else {
            Review::Unreviewed
        },
        title: None,
        auto_kept: job.auto_keep,
    };
    // Written last: its presence is what tells readers the clip is complete.
    if let Err(e) = paths::write_json(&sidecar, &meta) {
        let _ = std::fs::remove_file(&mp4);
        let _ = std::fs::remove_file(sidecar.with_extension("json.tmp"));
        return Err(e).context("write sidecar");
    }
    tracing::info!("saved clip {id} ({duration_s:.1}s)");
    // Warm the editor's per-track audio now rather than when the clip is opened. Failing is
    // harmless: the editor extracts them itself when it needs them.
    let clip = Clip {
        meta: meta.clone(),
        dir: out_dir.clone(),
        meta_dir: sidecar.parent().map(Path::to_path_buf).unwrap_or_default(),
        bytes: 0,
    };
    let ffmpeg = ffmpeg.to_path_buf();
    std::thread::spawn(move || {
        if let Err(e) = tracks::ensure(&clip, &ffmpeg) {
            tracing::warn!("could not extract the tracks of {}: {e:#}", clip.meta.id);
        }
    });
    Ok(meta)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipper_core::types::Reason;

    #[test]
    fn audio_window_is_exact_frames() {
        assert_eq!(audio_window(1000, 60), (1000, 1_000_000 + 1000));
        assert_eq!(audio_window(0, 1800).1, 30_000_000);
    }

    #[test]
    fn fit_pcm_pads_and_truncates() {
        assert_eq!(fit_pcm(vec![], 4), vec![0; 4]);
        assert_eq!(fit_pcm(vec![1, 2, 3, 4, 5, 6], 4), vec![1, 2, 3, 4]);
    }

    #[test]
    fn thumbnail_stays_inside_the_clip() {
        assert!((thumbnail_time(&[Reason::Hotkey], 30.0) - 15.0).abs() < 1e-3);
        assert!(thumbnail_time(&[Reason::Mic], 3.0) <= 2.5);
        assert!(thumbnail_time(&[Reason::Mic], 0.0) >= 0.0);
    }

    #[test]
    fn mux_args_have_five_audio_tracks_in_order() {
        let p = Path::new("x");
        let a: Vec<String> = mux_args(&Inputs {
            video: p,
            pcm: [p; 4],
            cover: None,
            out: Path::new("o.mp4"),
        })
        .iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();
        let joined = a.join(" ");
        assert!(joined.contains("-f h264 -framerate 60"));
        assert!(joined.contains("-c:v copy"));
        assert!(joined.contains("normalize=0"));
        assert!(joined.contains("+faststart"));
        let titles: Vec<&String> = a.iter().filter(|s| s.starts_with("title=")).collect();
        assert_eq!(
            titles,
            [
                "title=Mix",
                "title=Game",
                "title=Chat",
                "title=Mic",
                "title=Other"
            ]
        );
        assert_eq!(a.iter().filter(|s| *s == "-map").count(), 6);
    }

    #[test]
    fn cover_is_an_extra_attached_picture() {
        let p = Path::new("x");
        let a = mux_args(&Inputs {
            video: p,
            pcm: [p; 4],
            cover: Some(p),
            out: p,
        });
        let a: Vec<_> = a.iter().map(|s| s.to_string_lossy()).collect();
        assert!(
            a.join(" ")
                .contains("-map 5:v -disposition:v:1 attached_pic")
        );
        assert_eq!(a.iter().filter(|s| *s == "-i").count(), 6);
    }

    #[test]
    fn ids_are_unique_and_sortable() {
        let d = std::env::temp_dir();
        let a = unique_id(&d);
        let b = unique_id(&d);
        assert_ne!(a, b);
        assert_eq!(a.len(), "20261210-213005-123".len());
    }
}
