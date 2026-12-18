//! The worker thread: game detection, session lifecycle, the 250 ms detection loop, saving,
//! status, config reload and library cleanup. It is the only owner of recording state.

use crate::{
    detect::{self, Lists},
    icons, names,
    saver::{self, SaveJob, Saver, TRACK_ORDER, audio_window},
    shared::{
        Event, Hotkeys, IconState, Shared, ToastKind, ToastReq, TrayInfo, WM_HOTKEYS_CHANGED,
        WM_SHOW_TOAST, WM_TRAY_UPDATE, WM_WORKER_DONE,
    },
    sound, winutil,
};
use clipper_audio::{AudioConfig, AudioRecorder, History};
use clipper_core::{
    clock::now_us,
    config::{CaptureWhat, Config, Phrase, RecordWhen},
    detector::{Action, Detector},
    devlog::{DevLog, Entry},
    learning::Learned,
    library::{self, Clip},
    paths,
    status::{PendingClip, Status},
    types::{AudioFeat, ClipRequest, FeatureFrame, PhraseRole, Track, VideoFeat},
};
use clipper_video::{Target, VideoConfig, VideoRecorder};
use clipper_win::screens;
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{Receiver, RecvTimeoutError},
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const TICK: Duration = Duration::from_millis(250);
const POLL: Duration = Duration::from_secs(1);
const STATUS_EVERY: Duration = Duration::from_secs(2);
const CLEANUP_EVERY: Duration = Duration::from_secs(3600);
/// Below this there is no room to save a clip, which takes a couple of hundred MB of scratch
/// and output, so nothing is recorded and the user is told.
const MIN_FREE: u64 = 500 << 20;
const VIDEO_BITRATE: u32 = 15_000_000;
const SILENT: AudioFeat = AudioFeat {
    rms_db: -100.0,
    flux: 0.0,
    voice: 0.0,
};

#[derive(Clone, Debug, Default)]
pub struct Opts {
    /// Treat this window as the focused game regardless of focus (testing).
    pub record_hwnd: Option<isize>,
    pub test_save_after: Option<Duration>,
    pub exit_after: Option<Duration>,
    /// Overrides `MIN_FREE`.
    pub min_free: Option<u64>,
}

pub fn hotkeys_for(cfg: &Config) -> Hotkeys {
    Hotkeys {
        save: cfg.save_hotkey,
        mark: cfg.developer_mode.then_some(cfg.mark_hotkey),
    }
}

/// Settings that require restarting audio capture when they change.
#[derive(Clone, PartialEq)]
struct AudioKey {
    mic: bool,
    mic_device: String,
    chat: bool,
    chat_apps: Vec<String>,
    phrases: Vec<Phrase>,
}

impl AudioKey {
    /// True if capture itself must restart; a change of phrases alone does not need it.
    fn needs_restart(&self, other: &Self) -> bool {
        (self.mic, &self.mic_device, self.chat, &self.chat_apps)
            != (other.mic, &other.mic_device, other.chat, &other.chat_apps)
    }

    fn of(c: &Config) -> Self {
        Self {
            mic: c.record_mic,
            mic_device: c.mic_device.clone(),
            chat: c.record_chat,
            chat_apps: c.chat_apps.clone(),
            phrases: c.phrases.clone(),
        }
    }
}

/// Exponential backoff for restarting a failed recorder.
struct Retry {
    at: Option<Instant>,
    backoff: Duration,
}

impl Retry {
    fn new() -> Self {
        Self {
            at: None,
            backoff: Duration::from_secs(2),
        }
    }
    fn fail(&mut self, ran_for: Duration) {
        // A recorder that ran a while before failing gets a fresh, short backoff.
        if ran_for > Duration::from_secs(30) {
            self.backoff = Duration::from_secs(2);
        }
        self.at = Some(Instant::now() + self.backoff);
        self.backoff = (self.backoff * 2).min(Duration::from_secs(30));
    }
    fn due(&self) -> bool {
        self.at.is_some_and(|t| Instant::now() >= t)
    }
}

struct Rec {
    video: Option<VideoRecorder>,
    audio: Option<AudioRecorder>,
    detector: Detector,
    devlog: Option<DevLog>,
    retention: i64,
    hwnd: isize,
    what: CaptureWhat,
    /// Nothing is captured or heard right now, but the recording carries on.
    away: bool,
    video_started: Instant,
    audio_started: Instant,
    video_retry: Retry,
    audio_retry: Retry,
    video_err: Option<String>,
    audio_err: Option<String>,
    audio_key: AudioKey,
    next_tick: Instant,
}

struct Session {
    pid: u32,
    /// Lowercase executable file name, for the ignore list.
    exe: String,
    /// `None` for the desktop session, which has no process.
    proc: Option<winutil::Process>,
    hwnd: isize,
    name: String,
    id: String,
    submitted: u32,
    finished: u32,
    ended: bool,
    rec: Option<Rec>,
    /// Process whose audio is the game track. Differs from `pid` only for the desktop
    /// session, where it is the game found by detection (0 when there is none).
    audio_pid: u32,
    /// Keeps the desktop session's game from being mistaken for a new one after it exits.
    game_proc: Option<winutil::Process>,
    /// Saves whose video is already snapshotted but whose audio waits for the mixer to catch up.
    deferred: Vec<Deferred>,
    /// The clip that was announced but is not cut yet.
    upcoming: Option<PendingClip>,
}

struct Deferred {
    due: Instant,
    job: SaveJob,
    window: (i64, i64),
}

/// The audio mixer cuts chunks ~180 ms behind real time, so audio for "now" is read this much later.
const AUDIO_SETTLE: Duration = Duration::from_millis(250);

/// Everything sessions need from the rest of the worker.
struct Ctx {
    shared: Arc<Shared>,
    cfg: Config,
    learned: Learned,
    saver: Saver,
    save_problem: Option<String>,
    /// Clips on their way to disk.
    saving: Vec<PendingClip>,
    /// Write the status file now rather than at the next interval.
    status_dirty: bool,
    own_pid: u32,
}

const SCREEN_GONE: &str = "the screen chosen to record is not connected";

/// The display "desktop" capture records. A chosen screen that is unplugged gives 0, which
/// records nothing: another screen may hold what the choice was meant to keep out.
fn screen_target(hwnd: isize, chosen: &str) -> Target {
    Target::Monitor(if chosen.is_empty() {
        winutil::monitor_of(hwnd)
    } else {
        screens::list()
            .iter()
            .find(|s| s.id == chosen)
            .map_or(0, |s| s.handle)
    })
}

fn start_video(hwnd: isize, what: CaptureWhat, screen: &str) -> anyhow::Result<VideoRecorder> {
    let target = match what {
        CaptureWhat::Window => Target::Window(hwnd),
        CaptureWhat::Desktop => screen_target(hwnd, screen),
    };
    anyhow::ensure!(target != Target::Monitor(0), SCREEN_GONE);
    VideoRecorder::start(VideoConfig {
        target,
        bitrate: VIDEO_BITRATE,
        spill_dir: paths::spill_dir().join("video"),
    })
}

fn start_audio(pid: u32, cfg: &Config, history: Option<History>) -> anyhow::Result<AudioRecorder> {
    let config = AudioConfig {
        game_pid: pid,
        record_mic: cfg.record_mic,
        mic_device: cfg.mic_device.clone(),
        record_chat: cfg.record_chat,
        chat_apps: cfg.chat_apps.clone(),
        phrases: cfg.phrases.clone(),
        kws_dir: paths::kws_model_dir(),
        spill_dir: paths::spill_dir(),
    };
    AudioRecorder::resume(config, history)
}

impl Session {
    fn notify(&self, ctx: &Ctx) {
        if ctx.cfg.toast {
            *ctx.shared.toast.lock() = Some(ToastReq {
                kind: ToastKind::Saved,
                game: self.name.clone(),
                hwnd: self.hwnd,
            });
            ctx.shared.post(WM_SHOW_TOAST);
        }
        if ctx.cfg.sound {
            sound::play_chime();
        }
    }

    /// Fresh recorders and a fresh detector: nothing from before the pause is kept.
    fn resume(&mut self, ctx: &Ctx, hwnd: isize) {
        let weights = ctx.learned.weights(&self.id);
        let mut devlog = None;
        if ctx.cfg.developer_mode {
            match DevLog::create(&self.id, ctx.cfg.sensitivity) {
                Ok((l, p)) => {
                    tracing::info!("developer log: {}", p.display());
                    devlog = Some(l);
                }
                Err(e) => tracing::warn!("developer log unavailable: {e}"),
            }
        }
        let mut detector = Detector::new(ctx.cfg.sensitivity, weights);
        detector.set_triggers(ctx.cfg.triggers());
        let mut rec = Rec {
            video: None,
            audio: None,
            detector,
            devlog,
            retention: clipper_core::ring::RAM_US,
            hwnd,
            what: ctx.cfg.capture(),
            away: false,
            video_started: Instant::now(),
            audio_started: Instant::now(),
            video_retry: Retry::new(),
            audio_retry: Retry::new(),
            video_err: None,
            audio_err: None,
            audio_key: AudioKey::of(&ctx.cfg),
            next_tick: Instant::now() + TICK,
        };
        Self::start_audio_into(&mut rec, self.audio_pid, &ctx.cfg);
        Self::start_video_into(&mut rec, &ctx.cfg.capture_screen);
        tracing::info!("recording {} (pid {})", self.name, self.pid);
        self.rec = Some(rec);
    }

    fn start_video_into(rec: &mut Rec, screen: &str) {
        match start_video(rec.hwnd, rec.what, screen) {
            Ok(v) => {
                v.set_retention(rec.retention);
                rec.video = Some(v);
                rec.video_err = None;
                rec.video_retry.at = None;
            }
            Err(e) => {
                tracing::warn!("video start failed: {e:#}");
                rec.video_err = Some(format!("{e:#}"));
                rec.video_retry.fail(Duration::ZERO);
            }
        }
        rec.video_started = Instant::now();
    }

    /// Starts audio capture, or restarts it without losing what is already buffered.
    fn start_audio_into(rec: &mut Rec, pid: u32, cfg: &Config) {
        // Stopping first frees the old capture before the new one opens.
        let history = rec.audio.take().map(AudioRecorder::stop);
        match start_audio(pid, cfg, history) {
            Ok(a) => {
                a.set_retention(rec.retention);
                a.set_muted(rec.away);
                rec.audio = Some(a);
                rec.audio_err = None;
                rec.audio_retry.at = None;
            }
            Err(e) => {
                // Video keeps recording; an audio-less clip beats no clip.
                tracing::warn!("audio start failed: {e:#}");
                rec.audio_err = Some(format!("{e:#}"));
                rec.audio_retry.fail(Duration::ZERO);
            }
        }
        rec.audio_started = Instant::now();
    }

    /// Goes dark (black picture, silent audio) or comes back, without losing the buffer.
    fn set_away(&mut self, ctx: &mut Ctx, away: bool) {
        let Some(rec) = self.rec.as_mut() else { return };
        if rec.away == away {
            return;
        }
        rec.away = away;
        if let Some(v) = &rec.video {
            v.set_away(away);
        }
        if let Some(a) = &rec.audio {
            a.set_muted(away);
        }
        ctx.status_dirty = true;
        tracing::info!("{} {}", self.name, if away { "is away" } else { "is back" });
    }

    /// Points the game audio track at another process, keeping everything else running.
    fn set_audio_pid(&mut self, ctx: &Ctx, pid: u32, proc: Option<winutil::Process>) {
        self.audio_pid = pid;
        self.game_proc = proc;
        if let Some(rec) = self.rec.as_mut() {
            Self::start_audio_into(rec, pid, &ctx.cfg);
        }
    }

    /// Stops capturing. Pending moments are resolved and snapshotted first, because the
    /// rings die with the recorders.
    fn pause(&mut self, ctx: &mut Ctx) {
        let Some(rec) = self.rec.as_mut() else { return };
        let actions = rec.detector.flush(now_us());
        self.handle_actions(ctx, actions, false, false);
        // Privacy teardown must not wait for the mixer: take the audio that exists now.
        self.flush_deferred(ctx, true);
        self.upcoming = None;
        ctx.status_dirty = true;
        // Dropping the recorders is what actually stops screen and microphone capture.
        self.rec = None;
        tracing::info!("paused {}", self.name);
    }

    fn handle_actions(&mut self, ctx: &mut Ctx, actions: Vec<Action>, manual: bool, defer: bool) {
        let mut retention = None;
        for a in actions {
            match a {
                // Applied after the batch: a shrink listed before a Save must not eat the
                // start of that clip, so every Save is snapshotted first.
                Action::SetRetention(us) => retention = Some(us),
                Action::Detected { .. } => {
                    if manual || ctx.cfg.auto_clip {
                        self.notify(ctx);
                        self.announce(ctx);
                    }
                }
                Action::Save(req) => {
                    if manual || ctx.cfg.auto_clip {
                        self.save(ctx, req, defer);
                    }
                }
                Action::SaveManual(req) => self.save(ctx, req, defer),
            }
        }
        // The moment came to nothing, for example because it was too short.
        if self.upcoming.is_some() && !self.rec.as_ref().is_some_and(|r| r.detector.has_pending()) {
            self.upcoming = None;
            ctx.status_dirty = true;
        }
        if let (Some(us), Some(rec)) = (retention, self.rec.as_mut()) {
            rec.retention = us;
            if let Some(v) = &rec.video {
                v.set_retention(us);
            }
            if let Some(a) = &rec.audio {
                a.set_retention(us);
            }
        }
    }

    fn new_clip(&self) -> PendingClip {
        PendingClip {
            id: saver::unique_id(&paths::clips_dir().join(&self.id)),
            game_id: self.id.clone(),
            game_name: self.name.clone(),
            created_unix: unix_now(),
            saving: false,
        }
    }

    /// Lets the library show the clip right away, with the frame on screen as its picture.
    fn announce(&mut self, ctx: &mut Ctx) {
        if self.upcoming.is_some() {
            return;
        }
        let clip = self.new_clip();
        let t = now_us();
        let frame = self
            .rec
            .as_ref()
            .and_then(|r| r.video.as_ref())
            .and_then(|v| v.snapshot(t - 1, t).ok())
            .and_then(|c| c.into_iter().find(|c| c.key));
        if let Some(frame) = frame {
            let out = pending_thumbnail(&clip.id);
            // Best effort: without it the library shows a placeholder.
            let _ = std::thread::Builder::new()
                .name("clipper-preview".into())
                .spawn(move || {
                    let _ = std::fs::create_dir_all(paths::pending_dir());
                    if let Some(ffmpeg) = find_ffmpeg()
                        && let Err(e) = saver::frame_jpeg(&ffmpeg, &frame, &out)
                    {
                        tracing::warn!("preview failed: {e:#}");
                    }
                });
        }
        self.upcoming = Some(clip);
        ctx.status_dirty = true;
    }

    fn save(&mut self, ctx: &mut Ctx, req: ClipRequest, defer: bool) {
        let mut clip = self.upcoming.take().unwrap_or_else(|| self.new_clip());
        clip.saving = true;
        ctx.status_dirty = true;
        let Some(rec) = self.rec.as_mut() else { return };
        if let Some(l) = rec.devlog.as_mut() {
            l.write(&Entry::Clip(req.clone()));
        }
        let Some(video) = rec.video.as_ref() else {
            tracing::warn!("clip requested but video is not recording");
            ctx.save_problem = Some("A clip was missed because video capture is down".into());
            return;
        };
        let chunks = match video.snapshot(req.start, req.end) {
            Ok(c) if !c.is_empty() => c,
            Ok(_) => {
                ctx.save_problem = Some("A clip was missed: the video buffer was empty".into());
                return;
            }
            Err(e) => {
                tracing::error!("video snapshot failed: {e:#}");
                ctx.save_problem = Some(format!("A clip could not be read from the buffer: {e:#}"));
                return;
            }
        };
        // The clip really starts at the first chunk (a keyframe at or before the request), and
        // audio must cover exactly the same span to stay in sync.
        let (a0, a1) = audio_window(chunks[0].t, chunks.len());
        let job = SaveJob {
            id: clip.id.clone(),
            created_unix: clip.created_unix,
            game_id: self.id.clone(),
            game_name: self.name.clone(),
            req,
            video: chunks,
            audio: Default::default(),
        };
        // Counted now so a session that ends meanwhile still waits for this clip.
        self.submitted += 1;
        ctx.saving.push(clip);
        self.deferred.push(Deferred {
            due: Instant::now() + AUDIO_SETTLE,
            job,
            window: (a0, a1),
        });
        if !defer {
            self.flush_deferred(ctx, true);
        }
    }

    /// Reads the audio for deferred saves (all of them when `force`) and queues them.
    fn flush_deferred(&mut self, ctx: &mut Ctx, force: bool) {
        let now = Instant::now();
        let (ready, wait): (Vec<_>, Vec<_>) = std::mem::take(&mut self.deferred)
            .into_iter()
            .partition(|d| force || now >= d.due);
        self.deferred = wait;
        for mut d in ready {
            if let Some(a) = self.rec.as_ref().and_then(|r| r.audio.as_ref()) {
                for (slot, t) in d.job.audio.iter_mut().zip(TRACK_ORDER) {
                    match a.snapshot(t, d.window.0, d.window.1) {
                        Ok(pcm) => *slot = pcm,
                        Err(e) => tracing::warn!("audio {t:?} snapshot failed: {e:#}"),
                    }
                }
            }
            let id = d.job.id.clone();
            if !ctx.saver.submit(d.job) {
                ctx.saving.retain(|c| c.id != id);
                self.submitted = self.submitted.saturating_sub(1);
            }
        }
    }

    fn tick(&mut self, ctx: &mut Ctx) {
        let pid = self.pid;
        let audio_pid = self.audio_pid;
        let Some(rec) = self.rec.as_mut() else { return };
        rec.next_tick = Instant::now() + TICK;
        self.flush_deferred(ctx, false);
        let Some(rec) = self.rec.as_mut() else { return };

        // The game may have minimized or recreated its window: follow it to the new one, and
        // the recording shows black until it is usable again.
        if rec.what == CaptureWhat::Window && pid != 0 && !winutil::window_usable(rec.hwnd) {
            let found = winutil::foreground()
                .filter(|f| winutil::window_pid(*f) == pid)
                .or_else(|| winutil::main_window(pid));
            if let Some(h) = found
                && h != rec.hwnd
                && winutil::window_usable(h)
            {
                rec.hwnd = h;
                if let Some(v) = &rec.video {
                    v.set_target(Target::Window(h));
                }
            }
        }

        // Follow the chosen screen: the setting may change, and so may its handle.
        if rec.what == CaptureWhat::Desktop
            && let Some(v) = &rec.video
        {
            v.set_target(screen_target(rec.hwnd, &ctx.cfg.capture_screen));
        }

        if rec.video.as_ref().is_some_and(|v| v.failed().is_some()) {
            let err = rec.video.as_ref().and_then(|v| v.failed());
            tracing::warn!("video failed: {err:?}");
            // The buffer dies with this recorder, so cut anything announced while it exists.
            // This is how a clip survives its game closing.
            let actions = rec.detector.flush(now_us());
            self.handle_actions(ctx, actions, false, false);
            self.flush_deferred(ctx, true);
            let Some(rec) = self.rec.as_mut() else { return };
            rec.video = None;
            rec.video_err = err;
            rec.video_retry.fail(rec.video_started.elapsed());
        }
        let Some(rec) = self.rec.as_mut() else { return };
        if rec.video.is_none() && rec.video_retry.due() {
            // The game may have recreated its window.
            if pid != 0
                && let Some(fg) = winutil::foreground()
                && winutil::window_pid(fg) == pid
            {
                rec.hwnd = fg;
            }
            Self::start_video_into(rec, &ctx.cfg.capture_screen);
        }
        if rec.audio.is_none() && rec.audio_retry.due() {
            Self::start_audio_into(rec, audio_pid, &ctx.cfg);
        }

        let t = now_us();
        let mut batches: Vec<(Vec<Action>, bool)> = Vec::new();
        if let Some(a) = &rec.audio {
            for hit in a.take_phrases() {
                if let Some(l) = rec.devlog.as_mut() {
                    l.write(&Entry::Phrase(hit.clone()));
                }
                // A spoken "clip that" is as deliberate as the hotkey, so it survives auto_clip=false.
                let manual = hit.role == PhraseRole::ClipIt && hit.track == Track::Mic;
                batches.push((rec.detector.push_phrase(&hit), manual));
            }
        }
        let feat = |tr| rec.audio.as_ref().map_or(SILENT, |a| a.features(tr));
        let frame = FeatureFrame {
            t,
            focused: true,
            game: feat(Track::Game),
            chat: feat(Track::Chat),
            mic: feat(Track::Mic),
            video: rec
                .video
                .as_ref()
                .map_or(VideoFeat::default(), |v| v.features()),
        };
        if let Some(l) = rec.devlog.as_mut() {
            l.write(&Entry::Frame(frame));
        }
        batches.push((rec.detector.push_frame(&frame), false));
        for (actions, manual) in batches {
            self.handle_actions(ctx, actions, manual, true);
        }
    }

    fn hotkey_save(&mut self, ctx: &mut Ctx) {
        let Some(rec) = self.rec.as_mut() else { return };
        let t = now_us();
        if let Some(l) = rec.devlog.as_mut() {
            l.write(&Entry::Hotkey { t });
        }
        let actions = rec.detector.push_hotkey(t);
        self.handle_actions(ctx, actions, true, true);
    }
}

/// Finds ffmpeg next to us first (a bundled copy), then on PATH.
pub fn find_ffmpeg() -> Option<PathBuf> {
    // Tests pick the ffmpeg under test; never in a real build.
    #[cfg(test)]
    if let Some(p) = std::env::var_os("CLIPPER_TEST_FFMPEG").map(PathBuf::from) {
        return Some(p);
    }
    let own = winutil::own_dir().map(|d| d.join("ffmpeg.exe"));
    if let Some(p) = own
        && p.is_file()
    {
        return Some(p);
    }
    find_in_path("ffmpeg.exe", std::env::var_os("PATH").as_deref())
}

pub fn find_in_path(name: &str, path: Option<&std::ffi::OsStr>) -> Option<PathBuf> {
    std::env::split_paths(path?)
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// The least free space among the drives a save writes to.
fn free_space() -> Option<u64> {
    // Clips are assembled in the temp folder, which may be on another drive.
    [paths::clips_dir(), paths::spill_dir()]
        .iter()
        .filter_map(|p| winutil::free_bytes(p))
        .min()
}

/// `free` when it is too little to record. Once short, half as much again is needed to resume,
/// so recording does not flap while temporary files come and go.
fn disk_shortage(free: Option<u64>, min: u64, was_short: bool) -> Option<u64> {
    let need = if was_short {
        min.saturating_add(min / 2)
    } else {
        min
    };
    free.filter(|&f| f < need)
}

fn game_name(hwnd: isize, path: &Path) -> String {
    let exe = path
        .file_name()
        .map_or_else(String::new, |f| f.to_string_lossy().to_lowercase());
    let title = winutil::window_title(hwnd);
    names::resolve(
        &names::Probe {
            exe: &exe,
            path,
            title: &title,
            program_data: std::env::var_os("ProgramData").map(PathBuf::from),
        },
        || winutil::display_name(path),
    )
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn pending_thumbnail(id: &str) -> PathBuf {
    paths::pending_dir().join(format!("{id}.jpg"))
}

/// Automatic removal goes to the Recycle Bin, so a size limit set too low loses nothing.
fn recycle(clip: &Clip) -> anyhow::Result<()> {
    let orig = clip.dir.join(format!("{}.mp4.orig", clip.meta.id));
    let files: Vec<PathBuf> = [clip.video(), clip.legacy_thumbnail(), orig]
        .into_iter()
        .filter(|p| p.exists())
        .collect();
    trash::delete_all(&files)?;
    std::fs::remove_file(clip.sidecar())?;
    Ok(())
}

/// Scan, plan and remove on a short-lived low-priority thread, one at a time.
fn spawn_cleanup(cfg: Config) {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::SeqCst) {
        return;
    }
    let spawned = std::thread::Builder::new()
        .name("clipper-cleanup".into())
        .spawn(move || {
            let (root, meta) = (paths::clips_dir(), paths::meta_dir());
            let moved = library::tidy(&root, &meta);
            if !moved.is_empty() {
                let mut learned = Learned::load();
                for (old, new) in &moved {
                    learned.rename(old, new);
                }
                if let Err(e) = learned.save() {
                    tracing::warn!("could not move learned weights: {e:#}");
                }
            }
            let clips = library::scan(&root, &meta);
            if let Some(ffmpeg) = find_ffmpeg() {
                for c in &clips {
                    if let Err(e) = saver::embed_legacy_thumbnail(&ffmpeg, c) {
                        tracing::warn!("could not embed the thumbnail of {}: {e:#}", c.meta.id);
                    }
                }
            }
            clipper_core::tracks::prune(&clips);
            for c in library::plan_cleanup(&clips, &cfg, unix_now()) {
                match recycle(&c) {
                    Ok(()) => tracing::info!("cleanup removed {}", c.meta.id),
                    Err(e) => tracing::warn!("cleanup could not remove {}: {e}", c.meta.id),
                }
            }
            RUNNING.store(false, Ordering::SeqCst);
        });
    if spawned.is_err() {
        RUNNING.store(false, Ordering::SeqCst);
    }
}

struct Worker {
    ctx: Ctx,
    rx: Receiver<Event>,
    opts: Opts,
    sessions: Vec<Session>,
    /// Pid of the session that keeps recording while another window is in front.
    active_pid: Option<u32>,
    /// The (when, what) the sessions were started under.
    mode: (RecordWhen, CaptureWhat),
    user_paused: bool,
    /// Free bytes while there are too few to record; see `disk_shortage`.
    disk_full: Option<u64>,
    started: Instant,
    test_save_done: bool,
    cfg_stamp: (Option<SystemTime>, Option<SystemTime>),
    last_poll: Instant,
    last_cfg: Instant,
    last_status: Option<Instant>,
    last_cleanup: Instant,
    last_tray: Option<(String, IconState)>,
    hotkeys_on: bool,
    ffmpeg_ok: bool,
    last_ffmpeg_check: Instant,
    modules: HashMap<u32, (Instant, Option<Vec<String>>)>,
}

pub fn run(shared: Arc<Shared>, rx: Receiver<Event>, opts: Opts) {
    let cfg = Config::load();
    let tx = shared.tx.clone();
    let saver = Saver::start(find_ffmpeg, move |game, id, r| {
        let _ = tx.send(Event::SaveDone(game, id, r));
    });
    let saver = match saver {
        Ok(s) => s,
        Err(e) => {
            tracing::error!("cannot start saver: {e:#}");
            shared.post(WM_WORKER_DONE);
            return;
        }
    };
    let now = Instant::now();
    let w_cfg = cfg.clone();
    let mut w = Worker {
        ctx: Ctx {
            shared: shared.clone(),
            learned: Learned::load(),
            cfg,
            saver,
            save_problem: None,
            saving: Vec::new(),
            status_dirty: false,
            own_pid: std::process::id(),
        },
        rx,
        opts,
        sessions: Vec::new(),
        active_pid: None,
        mode: (w_cfg.record_when, w_cfg.capture()),
        user_paused: false,
        disk_full: None,
        started: now,
        test_save_done: false,
        cfg_stamp: (mtime(&paths::config_file()), mtime(&paths::learned_file())),
        last_poll: now - POLL,
        last_cfg: now,
        last_status: None,
        last_cleanup: now,
        last_tray: None,
        hotkeys_on: false,
        ffmpeg_ok: find_ffmpeg().is_some(),
        last_ffmpeg_check: now,
        modules: HashMap::new(),
    };
    // Previews of clips that were being saved when the last run died.
    let _ = std::fs::remove_dir_all(paths::pending_dir());
    spawn_cleanup(w.ctx.cfg.clone());
    w.main_loop();
    w.shutdown();
    // Dropping waits for queued saves, so the UI only quits once nothing is half-written.
    drop(w);
    shared.post(WM_WORKER_DONE);
}

impl Worker {
    fn recording(&self) -> bool {
        self.sessions
            .iter()
            .any(|s| s.rec.as_ref().is_some_and(|r| !r.away))
    }

    fn main_loop(&mut self) {
        loop {
            let now = Instant::now();
            let next = self
                .sessions
                .iter()
                .filter_map(|s| s.rec.as_ref().map(|r| r.next_tick))
                .min()
                .map_or(POLL, |t| t.saturating_duration_since(now));
            // The short wait is only used while recording; idle wakes once a second.
            let wait = next.min(POLL).max(Duration::from_millis(5));
            match self.rx.recv_timeout(wait) {
                Ok(ev) => {
                    if self.on_event(ev) {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
            while let Ok(ev) = self.rx.try_recv() {
                if self.on_event(ev) {
                    return;
                }
            }
            if self.step() {
                return;
            }
        }
    }

    /// Returns true to quit.
    fn on_event(&mut self, ev: Event) -> bool {
        match ev {
            Event::Quit => return true,
            Event::SaveHotkey => {
                // Nothing recording means nothing to save: a no-op by design.
                if !self.user_paused {
                    for s in &mut self.sessions {
                        if s.rec.is_some() {
                            s.hotkey_save(&mut self.ctx);
                        }
                    }
                }
            }
            Event::MarkHotkey => {
                if self.ctx.cfg.developer_mode {
                    for s in &mut self.sessions {
                        if let Some(l) = s.rec.as_mut().and_then(|r| r.devlog.as_mut()) {
                            l.write(&Entry::Mark { t: now_us() });
                            if self.ctx.cfg.sound {
                                sound::play_tick();
                            }
                        }
                    }
                }
            }
            Event::TogglePause => {
                self.user_paused = !self.user_paused;
                self.ctx
                    .shared
                    .paused
                    .store(self.user_paused, Ordering::SeqCst);
                tracing::info!("user paused: {}", self.user_paused);
                if self.user_paused {
                    for s in &mut self.sessions {
                        s.pause(&mut self.ctx);
                    }
                }
                self.last_status = None;
            }
            Event::SaveDone(game, id, r) => {
                self.ctx.saving.retain(|c| c.id != id);
                let _ = std::fs::remove_file(pending_thumbnail(&id));
                let found = self
                    .sessions
                    .iter_mut()
                    .find(|s| s.id == game && s.finished < s.submitted);
                if let Some(s) = found {
                    s.finished += 1;
                }
                match r {
                    Ok(_) => {
                        self.ctx.save_problem = None;
                        spawn_cleanup(self.ctx.cfg.clone());
                    }
                    Err(e) => {
                        let short: String = e.chars().take(160).collect();
                        self.ctx.save_problem = Some(format!("A clip could not be saved: {short}"));
                    }
                }
                self.last_status = None;
            }
        }
        false
    }

    fn step(&mut self) -> bool {
        let now = Instant::now();
        if self
            .opts
            .exit_after
            .is_some_and(|d| self.started.elapsed() >= d)
        {
            return true;
        }
        if !self.test_save_done
            && self
                .opts
                .test_save_after
                .is_some_and(|d| self.started.elapsed() >= d)
        {
            self.test_save_done = true;
            return self.on_event(Event::SaveHotkey);
        }
        if now.duration_since(self.last_cfg) >= Duration::from_millis(250) {
            self.last_cfg = now;
            self.reload_config();
        }
        if now.duration_since(self.last_cleanup) >= CLEANUP_EVERY {
            self.last_cleanup = now;
            spawn_cleanup(self.ctx.cfg.clone());
        }
        if !self.ffmpeg_ok && now.duration_since(self.last_ffmpeg_check) >= Duration::from_secs(10)
        {
            self.last_ffmpeg_check = now;
            self.ffmpeg_ok = find_ffmpeg().is_some();
        }
        // While recording, focus is checked on every wake so that losing focus stops capture
        // within a quarter second; idle it is once a second.
        if self.recording() || now.duration_since(self.last_poll) >= POLL {
            self.last_poll = now;
            self.update_sessions();
        }
        for s in &mut self.sessions {
            if s.rec.as_ref().is_some_and(|r| now >= r.next_tick) {
                s.tick(&mut self.ctx);
            }
        }
        // Global hotkeys swallow the keys from every other app, so they exist only while recording.
        let rec = self.recording();
        if rec != self.hotkeys_on {
            self.hotkeys_on = rec;
            self.ctx.shared.hotkeys_active.store(rec, Ordering::SeqCst);
            self.ctx.shared.post(WM_HOTKEYS_CHANGED);
        }
        if std::mem::take(&mut self.ctx.status_dirty) {
            self.last_status = None;
        }
        if self
            .last_status
            .is_none_or(|t| now.duration_since(t) >= STATUS_EVERY)
        {
            self.last_status = Some(now);
            self.write_outputs();
        }
        false
    }

    fn focus_hwnd(&self) -> Option<isize> {
        match self.opts.record_hwnd {
            Some(h) => winutil::window_exists(h).then_some(h),
            None => winutil::foreground(),
        }
    }

    fn module_list(&mut self, pid: u32) -> Option<Vec<String>> {
        let now = Instant::now();
        self.modules
            .retain(|_, (t, _)| now.duration_since(*t) < Duration::from_secs(30));
        self.modules
            .entry(pid)
            .or_insert_with(|| (now, winutil::module_names(pid)))
            .1
            .clone()
    }

    fn detect(&mut self, hwnd: isize) -> Option<Session> {
        let pid = winutil::window_pid(hwnd);
        if pid == 0 || pid == self.ctx.own_pid {
            return None;
        }
        let forced = self.opts.record_hwnd == Some(hwnd);
        let path = winutil::image_path(pid)?;
        // Even the test override must respect the ignore list.
        let exe_name = path.file_name()?.to_string_lossy().to_lowercase();
        if self.ctx.cfg.record_when != RecordWhen::Always
            && detect::listed(&self.ctx.cfg.ignored, &exe_name)
        {
            return None;
        }
        if !forced {
            let mut f = winutil::facts(hwnd, false)?;
            let cfg = &self.ctx.cfg;
            let lists = Lists {
                games: &cfg.games,
                ignored: &cfg.ignored,
                own_pid: self.ctx.own_pid,
                record_all: cfg.record_when == RecordWhen::Always,
            };
            if detect::wants_modules(&lists, &f) {
                f.modules = self.module_list(pid);
            }
            let cfg = &self.ctx.cfg;
            let lists = Lists {
                games: &cfg.games,
                ignored: &cfg.ignored,
                own_pid: self.ctx.own_pid,
                record_all: cfg.record_when == RecordWhen::Always,
            };
            if !detect::is_game(&lists, &f) {
                return None;
            }
        }
        let proc = Some(winutil::Process::open(pid)?);
        let stem = path.file_stem()?.to_string_lossy().into_owned();
        let exe = path.file_name()?.to_string_lossy().to_lowercase();
        let name = game_name(hwnd, &path);
        let id = library::folder_name(&name);
        tracing::info!("game detected: {name} ({stem}, pid {pid}) -> {id}");
        icons::cache(id.clone(), exe.clone(), path.clone());
        Some(Session {
            pid,
            exe,
            proc,
            hwnd,
            name,
            id,
            submitted: 0,
            finished: 0,
            ended: false,
            rec: None,
            audio_pid: pid,
            game_proc: None,
            deferred: Vec::new(),
            upcoming: None,
        })
    }

    /// A running program from the user's "Treat as games" list, in front or not.
    fn find_listed_game(&mut self) -> Option<Session> {
        for h in winutil::usable_windows() {
            let pid = winutil::window_pid(h);
            if pid == 0 || self.sessions.iter().any(|s| !s.ended && s.pid == pid) {
                continue;
            }
            let Some(path) = winutil::image_path(pid) else {
                continue;
            };
            let Some(exe) = path.file_name().map(|n| n.to_string_lossy().to_lowercase()) else {
                continue;
            };
            if !detect::listed(&self.ctx.cfg.games, &exe) {
                continue;
            }
            if let Some(s) = self.detect(h) {
                return Some(s);
            }
        }
        None
    }

    /// Whether the window is a game by the usual rules, ignoring "record everything".
    fn real_game(&mut self, hwnd: isize) -> Option<u32> {
        let pid = winutil::window_pid(hwnd);
        if pid == 0 || pid == self.ctx.own_pid {
            return None;
        }
        let path = winutil::image_path(pid)?;
        let exe = path.file_name()?.to_string_lossy().to_lowercase();
        if detect::listed(&self.ctx.cfg.ignored, &exe) {
            return None;
        }
        let mut f = winutil::facts(hwnd, false)?;
        fn lists(c: &Config, own_pid: u32) -> Lists<'_> {
            Lists {
                games: &c.games,
                ignored: &c.ignored,
                own_pid,
                record_all: false,
            }
        }
        let own_pid = self.ctx.own_pid;
        if detect::wants_modules(&lists(&self.ctx.cfg, own_pid), &f) {
            f.modules = self.module_list(pid);
        }
        detect::is_game(&lists(&self.ctx.cfg, own_pid), &f).then_some(pid)
    }

    fn desktop_session(hwnd: isize) -> Session {
        let name = "Desktop".to_string();
        Session {
            pid: 0,
            exe: String::new(),
            proc: None,
            hwnd,
            id: library::folder_name(&name),
            name,
            submitted: 0,
            finished: 0,
            ended: false,
            rec: None,
            audio_pid: 0,
            game_proc: None,
            deferred: Vec::new(),
            upcoming: None,
        }
    }

    /// Tells the user on screen that `game` is not being clipped. Shown even with the "clip
    /// saved" pop-up switched off: this one says there will be none.
    fn warn_disk_full(&self, free: u64, game: String, hwnd: isize) {
        *self.ctx.shared.toast.lock() = Some(ToastReq {
            kind: ToastKind::LowDisk(free),
            game,
            hwnd,
        });
        self.ctx.shared.post(WM_SHOW_TOAST);
    }

    fn update_sessions(&mut self) {
        let free = free_space();
        let min = self.opts.min_free.unwrap_or(MIN_FREE);
        let full = disk_shortage(free, min, self.disk_full.is_some());
        let ran_out = full.is_some() && self.disk_full.is_none();
        if full.is_some() != self.disk_full.is_some() {
            tracing::warn!("disk full: {} (free: {free:?} bytes)", full.is_some());
            self.ctx.status_dirty = true;
        }
        self.disk_full = full;
        let (when, what) = (self.ctx.cfg.record_when, self.ctx.cfg.capture());
        let desktop_all = when == RecordWhen::Always && what == CaptureWhat::Desktop;
        // A different mode means different recorders: end everything and start over.
        let mode_changed = self.mode != (when, what);
        self.mode = (when, what);
        for s in &mut self.sessions {
            if !s.ended && (mode_changed || (s.pid == 0) != desktop_all) {
                s.pause(&mut self.ctx);
                s.ended = true;
            }
        }
        for s in &mut self.sessions {
            // Ending (not just pausing) the session means a later focus cannot resume it by pid.
            if !s.ended
                && detect::session_blocked(
                    &self.ctx.cfg.ignored,
                    when == RecordWhen::Always,
                    &s.exe,
                )
            {
                tracing::info!("{} is now ignored; stopping", s.name);
                s.pause(&mut self.ctx);
                s.ended = true;
            }
            if !s.ended && s.proc.as_ref().is_some_and(|p| p.exited()) {
                tracing::info!("{} exited", s.name);
                s.pause(&mut self.ctx);
                s.ended = true;
            }
        }
        let fg = self.focus_hwnd();
        let fg_pid = fg.map_or(0, winutil::window_pid);
        let mut focused = if desktop_all {
            self.sessions.iter().position(|s| !s.ended && s.pid == 0)
        } else {
            self.sessions
                .iter()
                .position(|s| !s.ended && s.pid == fg_pid)
        };
        let mut new = None;
        if focused.is_none() && !self.user_paused {
            if desktop_all {
                new = Some(Self::desktop_session(fg.unwrap_or(0)));
            } else if let Some(h) = fg {
                new = self.detect(h);
            }
        }
        // "When a game is running" must not wait for the game to be in front: a game the user
        // listed is recorded as soon as it has a window.
        if new.is_none()
            && focused.is_none()
            && when == RecordWhen::GameRunning
            && !self.user_paused
            && !self.ctx.cfg.games.is_empty()
        {
            new = self.find_listed_game();
        }
        let detected = new.is_some();
        if let Some(s) = new {
            if let Some(free) = full {
                self.warn_disk_full(free, s.name.clone(), s.hwnd);
            }
            self.sessions.push(s);
            self.ctx.status_dirty = true;
            focused = Some(self.sessions.len() - 1);
        }
        // The game stays the active session behind whatever else is in front.
        if focused.is_none() && when != RecordWhen::Always {
            focused = self
                .active_pid
                .and_then(|p| self.sessions.iter().position(|s| !s.ended && s.pid == p));
        }
        if let Some(i) = focused {
            self.active_pid = Some(self.sessions[i].pid);
            // The disk filled while a game was already running.
            if ran_out
                && !detected
                && let Some(free) = full
            {
                let s = &self.sessions[i];
                self.warn_disk_full(free, s.name.clone(), s.hwnd);
            }
        }
        // The desktop is recorded whole, but a game on it still gets its own audio track so it
        // can be mixed and judged separately from everything else.
        if desktop_all && let Some(i) = focused {
            let gone = self.sessions[i]
                .game_proc
                .as_ref()
                .is_some_and(|p| p.exited());
            if gone {
                self.sessions[i].set_audio_pid(&self.ctx, 0, None);
            }
            if let Some(h) = fg
                && fg_pid != 0
                && fg_pid != self.sessions[i].audio_pid
                && let Some(pid) = self.real_game(h)
            {
                let proc = winutil::Process::open(pid);
                self.sessions[i].set_audio_pid(&self.ctx, pid, proc);
                // Recording the desktop, this is the moment a game is detected.
                if let Some(free) = full
                    && let Some(path) = winutil::image_path(pid)
                {
                    self.warn_disk_full(free, game_name(h, &path), h);
                }
            }
        }
        for (i, s) in self.sessions.iter_mut().enumerate() {
            let want = focused == Some(i) && !self.user_paused && !s.ended && full.is_none();
            if want {
                if let Some(h) = fg
                    && (s.pid == 0 || fg_pid == s.pid)
                {
                    s.hwnd = h;
                }
                if s.rec.is_none() {
                    s.resume(&self.ctx, s.hwnd);
                }
                // Only "when a game is focused" goes dark on tabbing out; the others keep
                // recording whatever the game window offers.
                let away = when == RecordWhen::GameFocused && s.pid != 0 && fg_pid != s.pid;
                s.set_away(&mut self.ctx, away);
            } else {
                s.pause(&mut self.ctx);
            }
        }
        // A finished session is kept until its last save is done.
        let mut i = 0;
        while i < self.sessions.len() {
            let s = &self.sessions[i];
            if s.ended && s.finished >= s.submitted {
                self.sessions.remove(i);
            } else {
                i += 1;
            }
        }
    }

    fn reload_config(&mut self) {
        let stamp = (mtime(&paths::config_file()), mtime(&paths::learned_file()));
        if stamp == self.cfg_stamp {
            return;
        }
        let cfg_changed = stamp.0 != self.cfg_stamp.0;
        let learned_changed = stamp.1 != self.cfg_stamp.1;
        self.cfg_stamp = stamp;
        if learned_changed {
            self.ctx.learned = Learned::load();
        }
        let fresh = if cfg_changed {
            Config::load()
        } else {
            self.ctx.cfg.clone()
        };
        let old = std::mem::replace(&mut self.ctx.cfg, fresh);
        let new = self.ctx.cfg.clone();
        tracing::info!("config reloaded");
        if hotkeys_for(&old) != hotkeys_for(&new) {
            *self.ctx.shared.hotkeys.lock() = hotkeys_for(&new);
            self.ctx.shared.post(WM_HOTKEYS_CHANGED);
        }
        let key = AudioKey::of(&new);
        for s in &mut self.sessions {
            let weights = self.ctx.learned.weights(&s.id);
            let pid = s.audio_pid;
            let Some(rec) = s.rec.as_mut() else { continue };
            rec.detector.configure(new.sensitivity, weights);
            rec.detector.set_triggers(new.triggers());
            if rec.audio_key != key {
                let restart = rec.audio_key.needs_restart(&key);
                rec.audio_key = key.clone();
                match &rec.audio {
                    // Phrases only: swap the spotter, capture and its buffer are not touched.
                    Some(a) if !restart => a.set_phrases(
                        paths::kws_model_dir(),
                        new.phrases.clone(),
                        new.record_mic,
                        new.record_chat,
                    ),
                    _ => Session::start_audio_into(rec, pid, &new),
                }
            }
            if new.developer_mode && rec.devlog.is_none() {
                rec.devlog = DevLog::create(&s.id, new.sensitivity).ok().map(|(l, _)| l);
            } else if !new.developer_mode {
                rec.devlog = None;
            }
        }
        if old.library_cap_gb != new.library_cap_gb {
            spawn_cleanup(new);
        }
        self.last_status = None;
    }

    fn problems(&self) -> Option<String> {
        let mut p: Vec<String> = Vec::new();
        if !self.ffmpeg_ok {
            p.push("FFmpeg was not found. Install it or add it to PATH to save clips".into());
        }
        if let Some(h) = self.ctx.shared.hotkey_problem.lock().clone() {
            p.push(h);
        }
        if let Some(s) = &self.ctx.save_problem {
            p.push(s.clone());
        }
        let chosen = &self.ctx.cfg.capture_screen;
        let desktop = self
            .sessions
            .iter()
            .filter_map(|s| s.rec.as_ref())
            .any(|r| r.what == CaptureWhat::Desktop && r.video.is_some());
        if desktop && !chosen.is_empty() && !screens::list().iter().any(|s| &s.id == chosen) {
            p.push("The screen chosen to record is not connected, so the picture is black".into());
        }
        if self.disk_full.is_some() {
            p.push("Not clipping: not enough disk space".into());
        }
        for r in self.sessions.iter().filter_map(|s| s.rec.as_ref()) {
            if r.video.is_none()
                && let Some(e) = &r.video_err
            {
                p.push(format!("Video capture problem: {e}"));
            }
            match (&r.audio, &r.audio_err) {
                (Some(a), _) => p.extend(a.problem()),
                (None, Some(e)) => p.push(format!("Audio capture problem: {e}")),
                _ => {}
            }
        }
        (!p.is_empty()).then(|| p.join("; "))
    }

    fn write_outputs(&mut self) {
        let active = self.sessions.iter().find(|s| s.rec.is_some());
        let background = match active {
            None if self.disk_full.is_none() => self.sessions.iter().rfind(|s| !s.ended),
            _ => None,
        }
        .map(|s| (s.name.clone(), s.id.clone()));
        let pending = self
            .sessions
            .iter()
            .filter_map(|s| s.upcoming.clone())
            .chain(self.ctx.saving.iter().cloned())
            .collect();
        let status = Status {
            background: background.as_ref().map(|b| b.0.clone()),
            background_id: background.map(|b| b.1),
            recording_id: active.map(|s| s.id.clone()),
            pending,
            updated_unix: unix_now(),
            recording: active.map(|s| s.name.clone()),
            paused: self.user_paused,
            problem: self.problems(),
            phrases_active: active
                .and_then(|s| s.rec.as_ref())
                .and_then(|r| r.audio.as_ref())
                .is_some_and(|a| a.phrases_active()),
            mic_missing: active
                .and_then(|s| s.rec.as_ref())
                .and_then(|r| r.audio.as_ref())
                .is_some_and(|a| a.mic_missing()),
        };
        if let Err(e) = paths::write_json(&paths::status_file(), &status) {
            tracing::warn!("status write failed: {e:#}");
        }
        let (tip, icon) = match (&status.recording, self.user_paused) {
            (_, true) => ("Clipper - paused".to_string(), IconState::Paused),
            _ if self.disk_full.is_some() => (
                "Clipper - not clipping, not enough disk space".to_string(),
                IconState::Paused,
            ),
            (Some(g), _) => (format!("Clipper - recording {g}"), IconState::Recording),
            _ if status.background.is_some() => (
                format!(
                    "Clipper - {} is in the background",
                    status.background.as_deref().unwrap_or_default()
                ),
                IconState::Idle,
            ),
            _ => ("Clipper - waiting for a game".to_string(), IconState::Idle),
        };
        if self.last_tray.as_ref() != Some(&(tip.clone(), icon)) {
            *self.ctx.shared.tray.lock() = TrayInfo {
                tip: tip.clone(),
                icon,
            };
            self.last_tray = Some((tip, icon));
            self.ctx.shared.post(WM_TRAY_UPDATE);
        }
    }

    fn shutdown(&mut self) {
        // Tells a starting window not to trust this recorder while it saves what is pending.
        crate::quit::mark_quitting();
        // Pending moments are saved on the way out; dropping Ctx then waits for the saver.
        for s in &mut self.sessions {
            s.pause(&mut self.ctx);
        }
        self.ctx.shared.tray.lock().tip = "Clipper".into();
        let _ = paths::write_json(
            &paths::status_file(),
            &Status {
                updated_unix: 0,
                ..Status::default()
            },
        );
    }
}

#[cfg(test)]
mod disk_tests {
    use super::disk_shortage;

    #[test]
    fn a_full_disk_stops_recording_until_there_is_clearly_room_again() {
        assert_eq!(disk_shortage(Some(99), 100, false), Some(99));
        assert_eq!(disk_shortage(Some(100), 100, false), None);
        assert_eq!(disk_shortage(Some(149), 100, true), Some(149));
        assert_eq!(disk_shortage(Some(150), 100, true), None);
        // Unknown free space never stops a recording.
        assert_eq!(disk_shortage(None, 100, true), None);
    }
}

#[cfg(test)]
mod audio_key_tests {
    use super::*;

    #[test]
    fn only_a_change_of_phrases_keeps_capture_running() {
        let base = Config::default();
        let key = |f: &dyn Fn(&mut Config)| {
            let mut c = base.clone();
            f(&mut c);
            AudioKey::of(&c)
        };
        let old = AudioKey::of(&base);
        let phrases = key(&|c| c.phrases.clear());
        assert!(old != phrases && !old.needs_restart(&phrases));
        assert!(old.needs_restart(&key(&|c| c.record_mic = false)));
        assert!(old.needs_restart(&key(&|c| c.chat_apps.push("x.exe".into()))));
    }
}
