//! Per-process audio capture, features and keyword spotting. See docs/ARCHITECTURE.md.
//!
//! Layout: `discovery` decides which process trees to capture, `capture` runs one WASAPI
//! stream per tree on its own thread, `mixer` puts every source on one timeline, and the
//! mixer thread here cuts that timeline into 100 ms chunks for the rings, features and the
//! keyword spotter.

pub mod capture;
pub mod discovery;
pub mod features;
pub mod kws;
pub mod mixer;
pub mod tokenizer;
mod win;

pub use win::process_cpu_seconds;

use anyhow::Context;
use capture::{Ctx, Kind, Source, WorkerStats};
use clipper_core::{
    clock::now_us,
    config::Phrase,
    ring::{Chunk, SpillRing},
    types::{AudioFeat, PhraseHit, Track},
};
use discovery::{Category, PlanInput, Target};
use parking_lot::Mutex;
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering},
};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
pub struct AudioConfig {
    pub game_pid: u32,
    pub record_mic: bool,
    /// Endpoint id of the microphone; empty follows the system default.
    pub mic_device: String,
    pub record_chat: bool,
    /// Lowercase executable names.
    pub chat_apps: Vec<String>,
    pub phrases: Vec<Phrase>,
    pub kws_dir: PathBuf,
    pub spill_dir: PathBuf,
}

/// How long after a chunk's end the mixer waits for late packets before cutting it. Capture
/// wake-ups happen every ~10 ms, so this trades a rare dropped packet for a short tail of
/// silence at the very end of a snapshot taken "now".
const MIX_LATENCY_US: i64 = 80_000;
const PROCS_REFRESH: Duration = Duration::from_secs(10);
const POLL_EVERY: Duration = Duration::from_secs(2);
/// A process that stops showing up is released after this long, so a game that pauses its
/// audio for a moment does not churn capture streams.
const RELEASE_AFTER: Duration = Duration::from_secs(10);
const FEATURE_WINDOW: usize = 12_000; // 250 ms at 48 kHz
const GAME_FALLBACK_AFTER_FAILURES: u32 = 3;

fn idx(track: Track) -> usize {
    match track {
        Track::Game => 0,
        Track::Chat => 1,
        Track::Mic => 2,
        Track::Other => 3,
    }
}

struct TrackShared {
    track: Track,
    sources: Mutex<Vec<Arc<Source>>>,
    ring: Mutex<SpillRing>,
    feat: Mutex<AudioFeat>,
}

struct Shared {
    tracks: [TrackShared; 4],
    t0_us: i64,
    /// First timeline frame the mixer has not consumed yet; new sources start here.
    mixed_frame: AtomicI64,
    problems: Mutex<BTreeMap<&'static str, String>>,
    hits: Arc<Mutex<Vec<PhraseHit>>>,
    muted: Arc<AtomicBool>,
    /// The phrase spotter. Swappable while capture runs, so changing phrases does not restart it.
    kws: Mutex<Option<Arc<kws::Kws>>>,
    /// Bumped by each `set_phrases`, so a slow load that was overtaken is dropped.
    kws_gen: AtomicU64,
}

/// Running capture of all tracks. Dropping it stops all threads.
/// A track that cannot be captured is silent, and reported by `problem`.
pub struct AudioRecorder {
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

/// The buffered audio of a stopped recorder, for the one that replaces it to carry on from.
pub struct History([SpillRing; 4]);

impl AudioRecorder {
    pub fn start(config: AudioConfig) -> anyhow::Result<Self> {
        Self::resume(config, None)
    }

    /// Like `start`, keeping what an earlier recorder buffered. A microphone or voice chat
    /// that is now switched off is forgotten too: off must not leave it in the next clip.
    pub fn resume(config: AudioConfig, history: Option<History>) -> anyhow::Result<Self> {
        let mut history = history.map(|h| h.0.map(Some)).unwrap_or_default();
        let mut make_ring = |t: Track| {
            let wanted = match t {
                Track::Mic => config.record_mic,
                Track::Chat => config.record_chat,
                Track::Game | Track::Other => true,
            };
            let old = history[idx(t)].take().filter(|_| wanted);
            let dir = config.spill_dir.join(format!("audio-{t:?}").to_lowercase());
            Mutex::new(old.unwrap_or_else(|| SpillRing::new(dir)))
        };
        let tracks = Track::ALL.map(|t| TrackShared {
            track: t,
            sources: Mutex::new(Vec::new()),
            ring: make_ring(t),
            feat: Mutex::new(AudioFeat {
                rms_db: -100.0,
                flux: 0.0,
                voice: 0.0,
            }),
        });
        let hits = Arc::new(Mutex::new(Vec::new()));
        let shared = Arc::new(Shared {
            tracks,
            t0_us: now_us(),
            mixed_frame: AtomicI64::new(0),
            problems: Mutex::new(BTreeMap::new()),
            hits: hits.clone(),
            muted: Arc::new(AtomicBool::new(false)),
            kws: Mutex::new(None),
            kws_gen: AtomicU64::new(0),
        });
        let stop = Arc::new(AtomicBool::new(false));

        if config.record_mic || config.record_chat {
            *shared.kws.lock() = kws::Kws::start(
                &config.kws_dir,
                config.phrases.clone(),
                hits,
                config.record_mic,
                config.record_chat,
            )
            .map(Arc::new);
        }

        let mut threads = Vec::new();
        {
            let (shared, stop) = (shared.clone(), stop.clone());
            threads.push(
                std::thread::Builder::new()
                    .name("clipper-mixer".into())
                    .spawn(move || mixer_loop(&shared, &stop))
                    .context("spawn mixer thread")?,
            );
        }
        {
            let (shared, stop) = (shared.clone(), stop.clone());
            threads.push(
                std::thread::Builder::new()
                    .name("clipper-audio-supervisor".into())
                    .spawn(move || supervisor_loop(&shared, &stop, &config))
                    .context("spawn supervisor thread")?,
            );
        }
        Ok(Self {
            shared,
            stop,
            threads,
        })
    }

    /// Stops capture, releasing the devices, and hands back what was buffered.
    pub fn stop(self) -> History {
        let shared = self.shared.clone();
        drop(self);
        History(std::array::from_fn(|i| {
            let empty = SpillRing::new(PathBuf::new());
            std::mem::replace(&mut *shared.tracks[i].ring.lock(), empty)
        }))
    }

    /// Features over the last 250 ms.
    pub fn features(&self, track: Track) -> AudioFeat {
        *self.shared.tracks[idx(track)].feat.lock()
    }

    /// Phrase hits since the last call.
    pub fn take_phrases(&self) -> Vec<PhraseHit> {
        std::mem::take(&mut *self.shared.hits.lock())
    }

    /// While muted every track records silence, the microphone included.
    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_retention(&self, us: i64) {
        for t in &self.shared.tracks {
            t.ring.lock().set_retention(us);
        }
    }

    /// s16le PCM at 48 kHz with `track.channels()`, exactly covering start..end, padded with silence.
    pub fn snapshot(&self, track: Track, start: i64, end: i64) -> anyhow::Result<Vec<u8>> {
        let chunks = self.shared.tracks[idx(track)]
            .ring
            .lock()
            .snapshot(start, end)
            .context("read audio ring")?;
        let parts: Vec<(i64, &[u8])> = chunks.iter().map(|c| (c.t, &c.data[..])).collect();
        mixer::assemble(&parts, usize::from(track.channels()), start, end)
            .map_err(anyhow::Error::msg)
    }

    /// Problems worth a warning. A missing microphone is not one: see `mic_missing`.
    pub fn problem(&self) -> Option<String> {
        let p = self.shared.problems.lock();
        let all: Vec<_> = p
            .iter()
            .filter(|(k, _)| **k != "mic")
            .map(|(_, v)| v.clone())
            .collect();
        (!all.is_empty()).then(|| all.join("; "))
    }

    /// The microphone is wanted but cannot be opened. Capture carries on without it.
    pub fn mic_missing(&self) -> bool {
        self.shared.problems.lock().contains_key("mic")
    }

    pub fn phrases_active(&self) -> bool {
        self.shared.kws.lock().is_some()
    }

    /// Switches to new phrases without touching capture. The model loads on its own thread
    /// while the old phrases keep working, so there is no gap in listening, and the audio
    /// buffer and recorder carry on untouched.
    pub fn set_phrases(&self, kws_dir: PathBuf, phrases: Vec<Phrase>, mic: bool, chat: bool) {
        let generation = self.shared.kws_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let (shared, stop) = (self.shared.clone(), self.stop.clone());
        let spawned = std::thread::Builder::new()
            .name("clipper-kws-load".into())
            .spawn(move || {
                let new = kws::Kws::start(&kws_dir, phrases, shared.hits.clone(), mic, chat)
                    .map(Arc::new);
                let old = {
                    let mut slot = shared.kws.lock();
                    if stop.load(Ordering::Relaxed)
                        || shared.kws_gen.load(Ordering::SeqCst) != generation
                    {
                        // Overtaken or stopped: `new` is dropped below, off the lock.
                        new
                    } else {
                        std::mem::replace(&mut *slot, new)
                    }
                };
                // Dropping a spotter joins its thread; not under the lock the mixer takes.
                drop(old);
            });
        if let Err(e) = spawned {
            tracing::warn!("could not start loading the new phrases: {e}");
        }
    }
}

impl Drop for AudioRecorder {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for h in self.threads.drain(..) {
            join_with_timeout(h, Duration::from_secs(3));
        }
        // The keyword thread stops when the last Arc (ours, now) goes.
        let old = self.shared.kws.lock().take();
        drop(old);
    }
}

/// Joins, but gives up on a thread stuck inside a driver call rather than hanging Drop.
pub(crate) fn join_with_timeout(h: JoinHandle<()>, limit: Duration) {
    let end = Instant::now() + limit;
    while !h.is_finished() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    if h.is_finished() {
        let _ = h.join();
    } else {
        tracing::warn!("audio thread did not stop within {limit:?}; detaching it");
    }
}

// ------------------------------------------------------------------ mixer thread

struct TrackMix {
    analyzer: features::Analyzer,
    window: VecDeque<f32>,
}

fn mixer_loop(shared: &Shared, stop: &AtomicBool) {
    let mut mix: Vec<TrackMix> = (0..4)
        .map(|_| TrackMix {
            analyzer: features::Analyzer::new(),
            window: VecDeque::from(vec![0.0; FEATURE_WINDOW]),
        })
        .collect();
    let mut next: i64 = 0;
    while !stop.load(Ordering::Relaxed) {
        let now = now_us();
        let ready = |n: i64| now >= shared.t0_us + (n + 1) * mixer::CHUNK_US + MIX_LATENCY_US;
        if ready(next + 300) {
            // Stalled for 30+ s (system sleep): resume near real time instead of grinding
            // through silence. The ring just has a gap, which snapshots pad.
            next = (now - shared.t0_us - MIX_LATENCY_US) / mixer::CHUNK_US - 20;
        }
        while ready(next) {
            let kws = shared.kws.lock().clone();
            for (i, tm) in mix.iter_mut().enumerate() {
                emit(shared, &shared.tracks[i], tm, next, kws.as_deref());
            }
            next += 1;
            shared
                .mixed_frame
                .store(next * mixer::CHUNK_FRAMES as i64, Ordering::Relaxed);
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn emit(shared: &Shared, ts: &TrackShared, tm: &mut TrackMix, n: i64, kws: Option<&kws::Kws>) {
    let ch = usize::from(ts.track.channels());
    let from = n * mixer::CHUNK_FRAMES as i64;
    let sources: Vec<Arc<Source>> = ts.sources.lock().clone();
    let parts: Vec<Vec<f32>> = sources
        .iter()
        .map(|s| s.buf.lock().take(from, mixer::CHUNK_FRAMES))
        .collect();
    sources.iter().for_each(|s| {
        if s.closed.load(Ordering::Relaxed) && s.buf.lock().buffered_frames() == 0 {
            ts.sources.lock().retain(|x| !Arc::ptr_eq(x, s));
        }
    });
    let (bytes, mixed) = mixer::mix_to_pcm(&parts, mixer::CHUNK_FRAMES * ch);
    let t = shared.t0_us + n * mixer::CHUNK_US;
    ts.ring.lock().push(Chunk {
        t,
        key: true,
        data: Arc::from(bytes),
    });

    let mono: Vec<f32> = if ch == 1 {
        mixed
    } else {
        mixed
            .chunks_exact(ch)
            .map(|f| f.iter().sum::<f32>() / ch as f32)
            .collect()
    };
    tm.window.extend(mono.iter().copied());
    while tm.window.len() > FEATURE_WINDOW {
        tm.window.pop_front();
    }
    let win = tm.window.make_contiguous();
    let feat = tm.analyzer.analyze(win);
    *ts.feat.lock() = feat;
    if let Some(k) = kws
        && matches!(ts.track, Track::Mic | Track::Chat)
    {
        k.feed(kws::Feed {
            track: ts.track,
            t,
            mono48: mono,
            voice: feat.voice,
        });
    }
}

// ------------------------------------------------------------------ supervisor thread

struct Worker {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<()>,
    stats: Arc<WorkerStats>,
    last_seen: Instant,
}

impl Worker {
    fn spawn(
        shared: &Arc<Shared>,
        track: Track,
        kind: Kind,
        device: String,
        source: Option<Arc<Source>>,
    ) -> Option<Self> {
        let ts = &shared.tracks[idx(track)];
        let source = source.unwrap_or_else(|| {
            let s = Source::new(
                usize::from(track.channels()),
                shared.mixed_frame.load(Ordering::Relaxed),
            );
            ts.sources.lock().push(s.clone());
            s
        });
        let stop = Arc::new(AtomicBool::new(false));
        let stats = Arc::new(WorkerStats::default());
        let ctx = Ctx {
            source: source.clone(),
            channels_out: usize::from(track.channels()),
            t0_us: shared.t0_us,
            stop: stop.clone(),
            stats: stats.clone(),
            muted: shared.muted.clone(),
            device,
        };
        let handle = std::thread::Builder::new()
            .name(format!("clipper-cap-{track:?}"))
            .spawn(move || capture::worker(kind, ctx))
            .ok()?;
        Some(Self {
            stop,
            handle,
            stats,
            last_seen: Instant::now(),
        })
    }

    fn stop(self) -> JoinHandle<()> {
        self.stop.store(true, Ordering::Relaxed);
        self.handle
    }
}

fn track_of(c: Category) -> Track {
    match c {
        Category::Game => Track::Game,
        Category::Chat => Track::Chat,
        Category::Other => Track::Other,
    }
}

fn set_problem(shared: &Shared, key: &'static str, msg: Option<String>) {
    let mut p = shared.problems.lock();
    match msg {
        Some(m) => {
            p.insert(key, m);
        }
        None => {
            p.remove(key);
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum GameMode {
    /// Per-process capture works, or there is no live game to capture (silence is correct).
    Normal,
    /// Capture keeps failing for a live game and system audio is allowed to stand in.
    SystemFallback,
    /// Capture keeps failing and the fallback would leak chat, so Game stays silent.
    Unavailable,
}

fn game_mode(game_alive: bool, failures: u32, record_chat: bool) -> GameMode {
    if !game_alive || failures < GAME_FALLBACK_AFTER_FAILURES {
        GameMode::Normal
    } else if record_chat {
        GameMode::SystemFallback
    } else {
        GameMode::Unavailable
    }
}

struct Supervisor<'a> {
    shared: &'a Arc<Shared>,
    config: &'a AudioConfig,
    self_pid: u32,
    workers: HashMap<Target, Worker>,
    retired: Vec<JoinHandle<()>>,
    mic: Option<Worker>,
    scanner: discovery::SessionScanner,
    procs: Vec<win::ProcEntry>,
    procs_at: Option<Instant>,
    /// System-wide loopback used as Game while per-process capture of the game is failing.
    fallback: Option<Worker>,
}

fn supervisor_loop(shared: &Arc<Shared>, stop: &AtomicBool, config: &AudioConfig) {
    let _ = wasapi::initialize_mta();
    let mut sup = Supervisor {
        shared,
        config,
        self_pid: std::process::id(),
        workers: HashMap::new(),
        retired: Vec::new(),
        mic: config
            .record_mic
            .then(|| {
                Worker::spawn(
                    shared,
                    Track::Mic,
                    Kind::Mic,
                    config.mic_device.clone(),
                    None,
                )
            })
            .flatten(),
        scanner: discovery::SessionScanner::new(),
        procs: Vec::new(),
        procs_at: None,
        fallback: None,
    };
    let mut next_poll = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if Instant::now() >= next_poll {
            next_poll = Instant::now() + POLL_EVERY;
            sup.poll();
            sup.retired.retain(|h| !h.is_finished());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // Ask everything to stop first so the joins overlap.
    let mut handles: Vec<JoinHandle<()>> = sup.workers.into_values().map(Worker::stop).collect();
    handles.extend(sup.mic.take().map(Worker::stop));
    handles.extend(sup.fallback.take().map(Worker::stop));
    handles.extend(sup.retired);
    for h in handles {
        join_with_timeout(h, Duration::from_secs(2));
    }
}

impl Supervisor<'_> {
    fn poll(&mut self) {
        let sessions = self.scanner.scan();
        // The process snapshot costs ~8 ms here, so reuse it unless a session belongs to a
        // pid it does not know or it is old.
        let unknown = sessions
            .iter()
            .any(|s| s.pid != 0 && !self.procs.iter().any(|p| p.pid == s.pid));
        if unknown || self.procs_at.is_none_or(|t| t.elapsed() >= PROCS_REFRESH) {
            self.procs = win::process_table();
            self.procs_at = Some(Instant::now());
        }
        let game_alive = self.procs.iter().any(|p| p.pid == self.config.game_pid);
        let plan = discovery::plan(
            &self.procs,
            &sessions,
            &PlanInput {
                game_pid: self.config.game_pid,
                self_pid: self.self_pid,
                chat_apps: &self.config.chat_apps,
                record_chat: self.config.record_chat,
            },
        );
        let now = Instant::now();
        // Desktop recording has no game process: all system audio is the game track.
        if self.config.game_pid == 0 && self.fallback.is_none() {
            let kind = Kind::SystemExcluding(self.self_pid);
            self.fallback = Worker::spawn(self.shared, Track::Game, kind, String::new(), None);
        }
        // Decide fallback first so this poll's spawning already respects it.
        self.check_game(game_alive);
        let in_fallback = self.fallback.is_some();
        for t in &plan {
            if in_fallback && t.category != Category::Game {
                continue; // the system capture already contains it; do not double it
            }
            if let Some(w) = self.workers.get_mut(t) {
                w.last_seen = now;
                continue;
            }
            let track = track_of(t.category);
            if let Some(w) = Worker::spawn(
                self.shared,
                track,
                Kind::ProcessTree(t.root),
                String::new(),
                None,
            ) {
                self.workers.insert(*t, w);
            }
        }
        // Release finished-with processes; the game is never released.
        let stale: Vec<Target> = self
            .workers
            .iter()
            .filter(|(t, w)| {
                t.category != Category::Game && (in_fallback || now - w.last_seen > RELEASE_AFTER)
            })
            .map(|(t, _)| *t)
            .collect();
        for t in stale {
            if let Some(w) = self.workers.remove(&t) {
                self.retired.push(w.stop());
            }
        }
        self.check_mic();
    }

    /// Per-process capture is preferred and keeps retrying by itself, so "working again" is
    /// simply its failure count dropping back to zero.
    ///
    /// When it keeps failing for a live game, all system audio except our own can stand in as
    /// Game, but only if chat recording is on: system audio contains the voice chat, and with
    /// `record_chat` off that must never reach a clip. While the fallback runs, Chat and Other
    /// captures are stopped so nothing is in the mix twice.
    ///
    /// A game that is not running (bad pid, or already exited) is not a capture failure: the
    /// session is ending, so Game just stays silent.
    fn check_game(&mut self, game_alive: bool) {
        let Some(key) = self
            .workers
            .keys()
            .find(|t| t.category == Category::Game)
            .copied()
        else {
            return;
        };
        let Some(w) = self.workers.get(&key) else {
            return;
        };
        let failures = w.stats.failures.load(Ordering::Relaxed);
        let err = w.stats.last_error.lock().clone().unwrap_or_default();
        let mode = game_mode(game_alive, failures, self.config.record_chat);
        if mode == GameMode::Normal {
            if let Some(f) = self.fallback.take() {
                tracing::info!("game process capture usable again; leaving system-audio fallback");
                self.retired.push(f.stop());
            }
            set_problem(self.shared, "game", None);
            return;
        }
        if mode == GameMode::Unavailable {
            set_problem(
                self.shared,
                "game",
                Some(format!(
                    "game audio unavailable: per-process capture failed ({err}); not using system audio because chat recording is off and it would capture chat"
                )),
            );
            return;
        }
        if self.fallback.is_none() {
            tracing::warn!("game process capture failing ({err}); using system audio");
            let kind = Kind::SystemExcluding(self.self_pid);
            self.fallback = Worker::spawn(self.shared, Track::Game, kind, String::new(), None);
            let doomed: Vec<Target> = self
                .workers
                .keys()
                .filter(|t| t.category != Category::Game)
                .copied()
                .collect();
            for t in doomed {
                if let Some(w) = self.workers.remove(&t) {
                    self.retired.push(w.stop());
                }
            }
        }
        let msg = if self.fallback.is_some() {
            format!(
                "game audio: per-process capture failed ({err}); recording all system audio except Clipper as Game, chat and other tracks are silent meanwhile"
            )
        } else {
            format!("game audio capture failed: {err}")
        };
        set_problem(self.shared, "game", Some(msg));
    }

    fn check_mic(&self) {
        let Some(m) = &self.mic else {
            return;
        };
        let msg = (m.stats.failures.load(Ordering::Relaxed) > 0).then(|| {
            format!(
                "microphone unavailable: {}",
                m.stats.last_error.lock().clone().unwrap_or_default()
            )
        });
        set_problem(self.shared, "mic", msg);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn game_mode_rules() {
        use GameMode::*;
        // Missing or exited game: never a failure, whatever the counter says.
        assert_eq!(game_mode(false, 99, true), Normal);
        assert_eq!(game_mode(false, 99, false), Normal);
        assert_eq!(game_mode(true, 2, true), Normal);
        assert_eq!(game_mode(true, 3, true), SystemFallback);
        // Chat recording off: never the system fallback, it would capture chat.
        assert_eq!(game_mode(true, 3, false), Unavailable);
        assert_eq!(game_mode(true, 0, false), Normal);
    }

    #[test]
    fn track_index_matches_all_order() {
        for (i, t) in Track::ALL.iter().enumerate() {
            assert_eq!(idx(*t), i);
        }
    }

    #[test]
    fn a_restart_keeps_the_buffer_except_for_what_was_switched_off() {
        let dir = std::env::temp_dir().join(format!("clipper-history-{}", std::process::id()));
        let config = |record_mic| AudioConfig {
            game_pid: 0,
            record_mic,
            mic_device: String::new(),
            record_chat: false,
            chat_apps: Vec::new(),
            phrases: Vec::new(),
            kws_dir: dir.join("no-model"),
            spill_dir: dir.clone(),
        };
        let first = AudioRecorder::start(config(true)).unwrap();
        // Well before the recorder's own timeline, so nothing else is on it.
        let t = now_us() - 10 * clipper_core::types::SECOND;
        let marker: Arc<[u8]> = Arc::from(vec![7u8; mixer::CHUNK_FRAMES * 4]);
        for track in [Track::Game, Track::Mic] {
            first.shared.tracks[idx(track)].ring.lock().push(Chunk {
                t,
                key: true,
                data: marker.clone(),
            });
        }
        let second = AudioRecorder::resume(config(false), Some(first.stop())).unwrap();
        let heard = |track| {
            let pcm = second.snapshot(track, t, t + mixer::CHUNK_US).unwrap();
            pcm.contains(&7)
        };
        assert!(heard(Track::Game));
        assert!(!heard(Track::Mic), "the microphone was switched off");
    }

    #[test]
    fn join_with_timeout_returns_for_stuck_threads() {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let h = std::thread::spawn(move || {
            let _ = rx.recv();
        });
        let t = Instant::now();
        join_with_timeout(h, Duration::from_millis(100));
        assert!(t.elapsed() < Duration::from_secs(1));
        drop(tx); // let the detached thread finish
    }
}
