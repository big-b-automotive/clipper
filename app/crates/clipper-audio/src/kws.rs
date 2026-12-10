//! Keyword spotting on mic and chat, in its own below-normal-priority thread.
//!
//! The thread only ever receives audio that the voice-likelihood gate lets through (plus a
//! pre-roll and a hangover), so a quiet or music-only session costs nothing here.
//! Everything except the sherpa calls is pure and unit tested. The sherpa part is
//! covered by the ignored `real_model` test, which needs a model.

use crate::tokenizer::{Vocab, keyword_line};
use clipper_core::{
    config::Phrase,
    types::{PhraseHit, SECOND, Track},
};
use parking_lot::Mutex;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
    mpsc::{Receiver, SyncSender, sync_channel},
};
use std::time::Duration;

pub const KWS_RATE: i32 = 16_000;
pub const VOICE_THRESHOLD: f32 = 0.3;
const PREROLL_CHUNKS: usize = 5; // 0.5 s
const HANGOVER_CHUNKS: usize = 10; // 1 s
/// Boost for paths matching a phrase, and the confidence a match needs.
const KEYWORD_SCORE: f32 = 1.0;
const KEYWORD_THRESHOLD: f32 = 0.25;
/// How far decoding typically trails the end of a phrase (model chunk plus look-ahead).
const DECODE_LAG_S: f64 = 0.5;
const DEFAULT_SPAN_S: f64 = 0.8;
const DEDUPE_US: i64 = 3 * SECOND;
const MAX_PENDING_HITS: usize = 256;

// ---------------------------------------------------------------- model discovery

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelFiles {
    pub encoder: PathBuf,
    pub decoder: PathBuf,
    pub joiner: PathBuf,
    pub tokens: PathBuf,
}

/// Picks `<kind>*.onnx`, preferring a name containing `int8`. `None` if any part is missing.
pub fn find_model(dir: &Path) -> Option<ModelFiles> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && std::fs::metadata(p).map(|m| m.len() > 0).unwrap_or(false))
        .collect();
    let pick = |kind: &str| -> Option<PathBuf> {
        let mut cands: Vec<&PathBuf> = entries
            .iter()
            .filter(|p| {
                let n = p
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_lowercase();
                n.starts_with(kind) && n.ends_with(".onnx")
            })
            .collect();
        // int8 first, then a stable order so the choice does not depend on directory order.
        cands.sort_by_key(|p| {
            let n = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("")
                .to_lowercase();
            (!n.contains("int8"), n)
        });
        cands.first().map(|p| (*p).clone())
    };
    let tokens = entries
        .iter()
        .find(|p| p.file_name().and_then(|n| n.to_str()) == Some("tokens.txt"))?
        .clone();
    Some(ModelFiles {
        encoder: pick("encoder")?,
        decoder: pick("decoder")?,
        joiner: pick("joiner")?,
        tokens,
    })
}

/// Cheap sanity check before the files reach sherpa-onnx.
///
/// Remaining risk: sherpa-onnx reports some malformed models by terminating the process
/// instead of returning an error, and that cannot be caught from Rust. This only filters out
/// the common damage (truncated downloads, wrong files, empty or HTML error pages).
pub fn validate_model(files: &ModelFiles, tokens_txt: &str) -> bool {
    const MIN_ONNX_BYTES: u64 = 4 * 1024;
    let onnx_ok = |p: &Path| {
        let Ok(meta) = std::fs::metadata(p) else {
            return false;
        };
        if meta.len() < MIN_ONNX_BYTES {
            return false;
        }
        // A serialized ONNX ModelProto starts with field 1 (ir_version): tag byte 0x08.
        let mut first = [0u8; 1];
        std::fs::File::open(p)
            .and_then(|mut f| std::io::Read::read_exact(&mut f, &mut first))
            .is_ok()
            && first[0] == 0x08
    };
    if ![&files.encoder, &files.decoder, &files.joiner]
        .into_iter()
        .all(|p| onnx_ok(p))
    {
        return false;
    }
    let mut lines = tokens_txt.lines();
    let has_blank = lines
        .next()
        .is_some_and(|l| l.trim_end().starts_with("<blk> "));
    has_blank && Vocab::parse(tokens_txt).len() >= 10
}

/// Keyword lines for the phrases we can tokenize; the index in the result is the label.
pub fn build_keywords(vocab: &Vocab, phrases: &[Phrase]) -> (String, Vec<usize>) {
    let mut lines = String::new();
    let mut used = Vec::new();
    for (i, p) in phrases.iter().enumerate() {
        match vocab.tokenize(&p.text) {
            Some(pieces) => {
                lines.push_str(&keyword_line(&pieces, &format!("k{i}")));
                lines.push('\n');
                used.push(i);
            }
            None => tracing::warn!("keyword phrase {:?} cannot be tokenized, skipped", p.text),
        }
    }
    (lines, used)
}

// ---------------------------------------------------------------- resampler

/// 48 kHz to 16 kHz: windowed-sinc low-pass with decimation by 3, stateful across calls.
pub struct Resampler3 {
    taps: Vec<f32>,
    pending: Vec<f32>,
}

impl Default for Resampler3 {
    fn default() -> Self {
        Self::new()
    }
}

impl Resampler3 {
    pub fn new() -> Self {
        const N: usize = 63;
        // Cutoff a little under the output Nyquist (8 kHz) to keep aliasing out of the band
        // the model cares about.
        let fc = 7_200.0f32 / 48_000.0;
        let mid = (N / 2) as f32;
        let mut taps: Vec<f32> = (0..N)
            .map(|i| {
                let x = i as f32 - mid;
                let sinc = if x == 0.0 {
                    2.0 * fc
                } else {
                    (2.0 * std::f32::consts::PI * fc * x).sin() / (std::f32::consts::PI * x)
                };
                let w = 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / (N - 1) as f32).cos();
                sinc * w
            })
            .collect();
        let sum: f32 = taps.iter().sum();
        taps.iter_mut().for_each(|t| *t /= sum);
        Self {
            taps,
            pending: Vec::new(),
        }
    }

    pub fn process(&mut self, input: &[f32]) -> Vec<f32> {
        self.pending.extend_from_slice(input);
        let n = self.taps.len();
        let mut out = Vec::with_capacity(input.len() / 3 + 1);
        let mut pos = 0;
        while pos + n <= self.pending.len() {
            let acc: f32 = self.pending[pos..pos + n]
                .iter()
                .zip(&self.taps)
                .map(|(a, b)| a * b)
                .sum();
            out.push(acc);
            pos += 3;
        }
        self.pending.drain(..pos);
        out
    }
}

// ---------------------------------------------------------------- gate

#[derive(Debug, PartialEq)]
pub enum GateOut<T> {
    Idle,
    /// Gate opened: pre-roll followed by the current chunk.
    Open(Vec<T>),
    Feed(T),
    /// Hangover expired; the stream should be finished.
    Close,
}

/// Opens on voice, keeps a pre-roll while closed, and stays open for a hangover after voice.
pub struct Gate<T> {
    preroll: VecDeque<T>,
    preroll_n: usize,
    hang_n: usize,
    open: bool,
    quiet: usize,
}

impl<T> Gate<T> {
    pub fn new(preroll_n: usize, hang_n: usize) -> Self {
        Self {
            preroll: VecDeque::new(),
            preroll_n,
            hang_n,
            open: false,
            quiet: 0,
        }
    }

    pub fn push(&mut self, chunk: T, voiced: bool) -> GateOut<T> {
        if self.open {
            if voiced {
                self.quiet = 0;
                return GateOut::Feed(chunk);
            }
            self.quiet += 1;
            if self.quiet > self.hang_n {
                self.open = false;
                self.stash(chunk);
                return GateOut::Close;
            }
            return GateOut::Feed(chunk);
        }
        if voiced {
            self.open = true;
            self.quiet = 0;
            let mut v: Vec<T> = self.preroll.drain(..).collect();
            v.push(chunk);
            return GateOut::Open(v);
        }
        self.stash(chunk);
        GateOut::Idle
    }

    fn stash(&mut self, chunk: T) {
        self.preroll.push_back(chunk);
        while self.preroll.len() > self.preroll_n {
            self.preroll.pop_front();
        }
    }
}

// ---------------------------------------------------------------- dedupe

#[derive(Default)]
pub struct Dedupe {
    last: HashMap<(Track, usize), i64>,
}

impl Dedupe {
    /// True if this hit is new (not a repeat of the same phrase on the same track < 3 s ago).
    pub fn accept(&mut self, track: Track, phrase: usize, t: i64) -> bool {
        match self.last.get(&(track, phrase)) {
            Some(&prev) if (t - prev).abs() < DEDUPE_US => false,
            _ => {
                self.last.insert((track, phrase), t);
                true
            }
        }
    }
}

// ---------------------------------------------------------------- thread

pub struct Feed {
    pub track: Track,
    /// Timeline time of the first sample.
    pub t: i64,
    /// Mono, 48 kHz.
    pub mono48: Vec<f32>,
    pub voice: f32,
}

pub struct Kws {
    tx: SyncSender<Feed>,
    stop: Arc<AtomicBool>,
    handle: Option<std::thread::JoinHandle<()>>,
}

struct Chunk16 {
    t: i64,
    samples: Vec<f32>,
}

/// What the spotting loop needs from a keyword engine; sherpa in production, a fake in tests.
trait Engine {
    type Stream;
    fn new_stream(&self) -> Self::Stream;
    fn accept(&self, s: &Self::Stream, samples: &[f32]);
    /// No more audio will come: flush look-ahead.
    fn finish(&self, s: &Self::Stream);
    /// Decodes whatever is ready; returns `(label, phrase start in seconds since the stream
    /// began)` for each detection.
    fn poll(&self, s: &Self::Stream, fed_s: f64) -> Vec<(String, f64)>;
}

struct Sherpa(sherpa_onnx::KeywordSpotter);

impl Engine for Sherpa {
    type Stream = sherpa_onnx::OnlineStream;

    fn new_stream(&self) -> Self::Stream {
        self.0.create_stream()
    }

    fn accept(&self, s: &Self::Stream, samples: &[f32]) {
        s.accept_waveform(KWS_RATE, samples);
    }

    fn finish(&self, s: &Self::Stream) {
        // Trailing silence so a phrase at the very end of the gate still fires.
        s.accept_waveform(KWS_RATE, &vec![0.0; KWS_RATE as usize / 2]);
        s.input_finished();
    }

    fn poll(&self, s: &Self::Stream, fed_s: f64) -> Vec<(String, f64)> {
        let mut found = Vec::new();
        while self.0.is_ready(s) {
            self.0.decode(s);
            if let Some(r) = self.0.get_result(s)
                && !r.keyword.is_empty()
            {
                let start = hit_start_seconds(&r.timestamps, fed_s);
                found.push((r.keyword, start));
                self.0.reset(s);
            }
        }
        found
    }
}

struct Active<S> {
    stream: S,
    base_t: i64,
    fed: usize,
}

struct TrackState<S> {
    resampler: Resampler3,
    gate: Gate<Chunk16>,
    active: Option<Active<S>>,
}

/// All per-track state of the spotter thread; `process` is its whole behaviour.
struct Spotting<E: Engine> {
    engine: E,
    phrases: Vec<Phrase>,
    states: HashMap<Track, TrackState<E::Stream>>,
    dedupe: Dedupe,
}

impl<E: Engine> Spotting<E> {
    fn new(engine: E, phrases: Vec<Phrase>) -> Self {
        Self {
            engine,
            phrases,
            states: HashMap::new(),
            dedupe: Dedupe::default(),
        }
    }

    fn process(&mut self, feed: Feed) -> Vec<PhraseHit> {
        let engine = &self.engine;
        let st = self.states.entry(feed.track).or_insert_with(|| TrackState {
            resampler: Resampler3::new(),
            gate: Gate::new(PREROLL_CHUNKS, HANGOVER_CHUNKS),
            active: None,
        });
        let chunk = Chunk16 {
            t: feed.t,
            samples: st.resampler.process(&feed.mono48),
        };
        let out = st.gate.push(chunk, feed.voice >= VOICE_THRESHOLD);
        let mut found: Vec<(String, i64)> = Vec::new();
        let feed_chunk = |st: &mut TrackState<E::Stream>, c: &Chunk16, found: &mut Vec<_>| {
            let Some(a) = st.active.as_mut() else {
                return;
            };
            engine.accept(&a.stream, &c.samples);
            a.fed += c.samples.len();
            let fed_s = a.fed as f64 / f64::from(KWS_RATE);
            for (label, start_s) in engine.poll(&a.stream, fed_s) {
                found.push((label, a.base_t + (start_s * 1e6) as i64));
            }
        };
        // A panic inside the engine must not take the recorder down; drop the stream, go on.
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match out {
            GateOut::Idle => {}
            GateOut::Open(chunks) => {
                let base_t = chunks.first().map_or(feed.t, |c| c.t);
                st.active = Some(Active {
                    stream: engine.new_stream(),
                    base_t,
                    fed: 0,
                });
                for c in &chunks {
                    feed_chunk(st, c, &mut found);
                }
            }
            GateOut::Feed(c) => feed_chunk(st, &c, &mut found),
            GateOut::Close => {
                if let Some(a) = st.active.take() {
                    engine.finish(&a.stream);
                    let fed_s = a.fed as f64 / f64::from(KWS_RATE);
                    for (label, start_s) in engine.poll(&a.stream, fed_s) {
                        found.push((label, a.base_t + (start_s * 1e6) as i64));
                    }
                }
            }
        }));
        if res.is_err() {
            st.active = None;
        }
        let mut hits = Vec::new();
        for (label, t) in found {
            let Some(idx) = parse_label(&label, &self.phrases) else {
                continue;
            };
            if !self.dedupe.accept(feed.track, idx, t) {
                continue;
            }
            let p = &self.phrases[idx];
            hits.push(PhraseHit {
                t,
                track: feed.track,
                role: p.role,
                phrase: p.text.clone(),
            });
        }
        hits
    }
}

impl Kws {
    /// `None` (feature off, not an error) if the model is missing, no phrase can be
    /// tokenized, or sherpa rejects the model.
    pub fn start(
        kws_dir: &Path,
        phrases: Vec<Phrase>,
        hits: Arc<Mutex<Vec<PhraseHit>>>,
        want_mic: bool,
        want_chat: bool,
    ) -> Option<Self> {
        if phrases.is_empty() || !(want_mic || want_chat) {
            return None;
        }
        let files = find_model(kws_dir)?;
        let tokens_txt = std::fs::read_to_string(&files.tokens).ok()?;
        if !validate_model(&files, &tokens_txt) {
            tracing::warn!(
                "keyword model in {} looks invalid; keyword spotting off",
                kws_dir.display()
            );
            return None;
        }
        let vocab = Vocab::parse(&tokens_txt);
        let (keywords, used) = build_keywords(&vocab, &phrases);
        if used.is_empty() {
            return None;
        }
        let spotter = create_spotter(&files, &keywords)?;
        let (tx, rx) = sync_channel::<Feed>(64);
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = stop.clone();
        let handle = std::thread::Builder::new()
            .name("clipper-kws".into())
            .spawn(move || {
                crate::win::lower_current_thread_priority();
                run(spotter, rx, stop2, phrases, hits);
            })
            .ok()?;
        Some(Self {
            tx,
            stop,
            handle: Some(handle),
        })
    }

    /// Never blocks: if the spotter falls behind, audio is dropped rather than queued.
    pub fn feed(&self, f: Feed) {
        let _ = self.tx.try_send(f);
    }
}

impl Drop for Kws {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.handle.take() {
            crate::join_with_timeout(h, Duration::from_secs(3));
        }
    }
}

fn create_spotter(files: &ModelFiles, keywords: &str) -> Option<sherpa_onnx::KeywordSpotter> {
    create_spotter_with(files, keywords, KEYWORD_SCORE, KEYWORD_THRESHOLD)
}

fn create_spotter_with(
    files: &ModelFiles,
    keywords: &str,
    score: f32,
    threshold: f32,
) -> Option<sherpa_onnx::KeywordSpotter> {
    let mut cfg = sherpa_onnx::KeywordSpotterConfig::default();
    let s = |p: &Path| Some(p.to_string_lossy().into_owned());
    cfg.model_config.transducer.encoder = s(&files.encoder);
    cfg.model_config.transducer.decoder = s(&files.decoder);
    cfg.model_config.transducer.joiner = s(&files.joiner);
    cfg.model_config.tokens = s(&files.tokens);
    cfg.model_config.num_threads = 1;
    cfg.keywords_buf = Some(keywords.to_string());
    cfg.keywords_score = score;
    cfg.keywords_threshold = threshold;
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        sherpa_onnx::KeywordSpotter::create(&cfg)
    }))
    .ok()
    .flatten()
}

fn run(
    spotter: sherpa_onnx::KeywordSpotter,
    rx: Receiver<Feed>,
    stop: Arc<AtomicBool>,
    phrases: Vec<Phrase>,
    hits: Arc<Mutex<Vec<PhraseHit>>>,
) {
    let mut spotting = Spotting::new(Sherpa(spotter), phrases);
    while !stop.load(Ordering::Relaxed) {
        let feed = match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(f) => f,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        let new = spotting.process(feed);
        if !new.is_empty() {
            let mut h = hits.lock();
            let room = MAX_PENDING_HITS.saturating_sub(h.len());
            h.extend(new.into_iter().take(room));
        }
    }
}

/// Start of the phrase in seconds since the stream began, estimated back from "now".
/// The model's timestamps restart after every hit, so only their span can be trusted.
pub fn hit_start_seconds(timestamps: &[f32], fed_s: f64) -> f64 {
    let span = match (timestamps.first(), timestamps.last()) {
        (Some(a), Some(b)) if b > a => f64::from(b - a),
        _ => DEFAULT_SPAN_S,
    };
    (fed_s - span - DECODE_LAG_S).clamp(0.0, fed_s.max(0.0))
}

/// Labels are `k<index>`, possibly with a leading `@`.
pub fn parse_label(label: &str, phrases: &[Phrase]) -> Option<usize> {
    let l = label.trim().trim_start_matches('@');
    let idx: usize = l.strip_prefix('k')?.parse().ok()?;
    (idx < phrases.len()).then_some(idx)
}

#[cfg(test)]
mod tests {
    use super::*;
    use clipper_core::types::PhraseRole;

    #[test]
    fn missing_or_partial_model_dir_is_none() {
        let d = tempfile::tempdir().unwrap();
        assert!(find_model(d.path()).is_none());
        assert!(find_model(&d.path().join("nope")).is_none());
        std::fs::write(d.path().join("encoder.onnx"), b"x").unwrap();
        std::fs::write(d.path().join("tokens.txt"), b"a 1").unwrap();
        assert!(find_model(d.path()).is_none());
    }

    #[test]
    fn prefers_int8_and_requires_all_parts() {
        let d = tempfile::tempdir().unwrap();
        for n in [
            "encoder-epoch-12.onnx",
            "encoder-epoch-12.int8.onnx",
            "decoder-epoch-12.onnx",
            "joiner-epoch-12.onnx",
            "joiner-epoch-12.int8.onnx",
            "tokens.txt",
            "bpe.model",
        ] {
            std::fs::write(d.path().join(n), b"x").unwrap();
        }
        let m = find_model(d.path()).unwrap();
        assert!(m.encoder.to_string_lossy().contains("int8"));
        assert!(m.joiner.to_string_lossy().contains("int8"));
        assert!(!m.decoder.to_string_lossy().contains("int8"));
        // An empty file does not count.
        std::fs::write(d.path().join("tokens.txt"), b"").unwrap();
        assert!(find_model(d.path()).is_none());
    }

    #[test]
    fn validate_model_rejects_damaged_files() {
        let d = tempfile::tempdir().unwrap();
        let onnx = |name: &str, bytes: &[u8]| {
            let p = d.path().join(name);
            std::fs::write(&p, bytes).unwrap();
            p
        };
        let good: Vec<u8> = std::iter::once(0x08)
            .chain(std::iter::repeat_n(1u8, 8000))
            .collect();
        let tokens = d.path().join("tokens.txt");
        let mut files = ModelFiles {
            encoder: onnx("encoder.onnx", &good),
            decoder: onnx("decoder.onnx", &good),
            joiner: onnx("joiner.onnx", &good),
            tokens,
        };
        let toks: String = std::iter::once("<blk> 0\n".to_string())
            .chain((1..30).map(|i| format!("\u{2581}T{i} {i}\n")))
            .collect();
        assert!(validate_model(&files, &toks));
        // Tokens: no <blk>, or almost no pieces.
        assert!(!validate_model(&files, &toks.replace("<blk>", "<x>")));
        assert!(!validate_model(&files, "<blk> 0\n\u{2581}A 1\n"));
        assert!(!validate_model(&files, "<html>404</html>"));
        // Model files: tiny, wrong header, missing.
        files.joiner = onnx("joiner.onnx", &good[..100]);
        assert!(!validate_model(&files, &toks));
        files.joiner = onnx("joiner.onnx", &vec![b'<'; 8000]);
        assert!(!validate_model(&files, &toks));
        files.joiner = d.path().join("missing.onnx");
        assert!(!validate_model(&files, &toks));
    }

    #[test]
    fn start_with_garbage_model_is_off_without_calling_sherpa() {
        let d = tempfile::tempdir().unwrap();
        for n in ["encoder.onnx", "decoder.onnx", "joiner.onnx"] {
            std::fs::write(d.path().join(n), b"not a model").unwrap();
        }
        std::fs::write(d.path().join("tokens.txt"), "<blk> 0\n").unwrap();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let phrases = vec![Phrase {
            text: "clip that".into(),
            role: PhraseRole::ClipIt,
        }];
        assert!(Kws::start(d.path(), phrases, hits, true, true).is_none());
    }

    #[test]
    fn keywords_skip_untokenizable_phrases() {
        let v = Vocab::parse("\u{2581}CLIP 1\n\u{2581}THAT 2\n");
        let phrases = vec![
            Phrase {
                text: "clip that".into(),
                role: PhraseRole::ClipIt,
            },
            Phrase {
                text: "zebra".into(),
                role: PhraseRole::HeadsUp,
            },
        ];
        let (lines, used) = build_keywords(&v, &phrases);
        assert_eq!(used, vec![0]);
        assert_eq!(lines, "\u{2581}CLIP \u{2581}THAT @k0\n");
        assert_eq!(parse_label("k0", &phrases), Some(0));
        assert_eq!(parse_label("@k1", &phrases), Some(1));
        assert_eq!(parse_label("k7", &phrases), None);
        assert_eq!(parse_label("clip", &phrases), None);
    }

    #[test]
    fn resampler_keeps_inband_and_removes_aliases() {
        let mut r = Resampler3::new();
        let tone = |f: f32, n: usize| -> Vec<f32> {
            (0..n)
                .map(|i| 0.5 * (2.0 * std::f32::consts::PI * f * i as f32 / 48_000.0).sin())
                .collect()
        };
        let rms = |v: &[f32]| (v.iter().map(|x| x * x).sum::<f32>() / v.len() as f32).sqrt();
        let out = r.process(&tone(1000.0, 48_000));
        assert!((out.len() as i32 - 16_000).abs() <= 21, "{}", out.len());
        assert!((rms(&out[200..]) - 0.3535).abs() < 0.02);
        // 10 kHz would alias to 6 kHz at 16 kHz if it were not filtered out.
        let mut r = Resampler3::new();
        let out = r.process(&tone(10_000.0, 48_000));
        assert!(rms(&out[200..]) < 0.02, "{}", rms(&out[200..]));
    }

    #[test]
    fn resampler_is_chunk_size_independent() {
        let x: Vec<f32> = (0..9600)
            .map(|i| ((i * 37) % 101) as f32 / 101.0 - 0.5)
            .collect();
        let whole = Resampler3::new().process(&x);
        let mut r = Resampler3::new();
        let mut parts = Vec::new();
        for c in x.chunks(1234) {
            parts.extend(r.process(c));
        }
        assert_eq!(whole, parts);
    }

    #[test]
    fn gate_preroll_hangover_and_close() {
        let mut g: Gate<u32> = Gate::new(3, 2);
        for i in 0..6 {
            assert_eq!(g.push(i, false), GateOut::Idle);
        }
        // Voice at 6: pre-roll is the last 3 quiet chunks, then the chunk itself.
        assert_eq!(g.push(6, true), GateOut::Open(vec![3, 4, 5, 6]));
        assert_eq!(g.push(7, true), GateOut::Feed(7));
        // Hangover of 2 quiet chunks is still fed, the third closes.
        assert_eq!(g.push(8, false), GateOut::Feed(8));
        assert_eq!(g.push(9, false), GateOut::Feed(9));
        assert_eq!(g.push(10, false), GateOut::Close);
        assert_eq!(g.push(11, false), GateOut::Idle);
        // Reopens with the chunks since closing as pre-roll.
        assert_eq!(g.push(12, true), GateOut::Open(vec![10, 11, 12]));
    }

    #[test]
    fn voice_during_hangover_resets_it() {
        let mut g: Gate<u32> = Gate::new(1, 2);
        let _ = g.push(0, true);
        assert_eq!(g.push(1, false), GateOut::Feed(1));
        assert_eq!(g.push(2, true), GateOut::Feed(2));
        assert_eq!(g.push(3, false), GateOut::Feed(3));
        assert_eq!(g.push(4, false), GateOut::Feed(4));
        assert_eq!(g.push(5, false), GateOut::Close);
    }

    #[test]
    fn dedupe_window() {
        let mut d = Dedupe::default();
        assert!(d.accept(Track::Mic, 0, 10 * SECOND));
        assert!(!d.accept(Track::Mic, 0, 12 * SECOND));
        assert!(d.accept(Track::Mic, 1, 12 * SECOND), "other phrase");
        assert!(d.accept(Track::Chat, 0, 12 * SECOND), "other track");
        assert!(d.accept(Track::Mic, 0, 13 * SECOND + 1));
    }

    #[test]
    fn hit_start_counts_back_from_now() {
        let close = |a: f64, b: f64| assert!((a - b).abs() < 1e-3, "{a} vs {b}");
        // Timestamps relative to an earlier reset must not matter, only their span.
        close(hit_start_seconds(&[0.5, 1.5], 40.0), 38.5);
        close(hit_start_seconds(&[38.0, 39.0], 40.0), 38.5);
        close(
            hit_start_seconds(&[], 10.0),
            10.0 - DEFAULT_SPAN_S - DECODE_LAG_S,
        );
        close(hit_start_seconds(&[], 0.4), 0.0);
    }

    #[test]
    fn start_without_model_is_off_and_quiet() {
        let d = tempfile::tempdir().unwrap();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let phrases = vec![Phrase {
            text: "clip that".into(),
            role: PhraseRole::ClipIt,
        }];
        assert!(Kws::start(d.path(), phrases, hits, true, true).is_none());
    }

    /// Reports "k0" once it has been fed `trigger_s` seconds, claiming the phrase began at
    /// `start_s`. Records how much audio each stream got.
    struct Fake {
        trigger_s: f64,
        start_s: f64,
        fed: std::cell::RefCell<Vec<usize>>,
    }

    impl Engine for Fake {
        type Stream = usize;
        fn new_stream(&self) -> usize {
            self.fed.borrow_mut().push(0);
            self.fed.borrow().len() - 1
        }
        fn accept(&self, s: &usize, samples: &[f32]) {
            self.fed.borrow_mut()[*s] += samples.len();
        }
        fn finish(&self, _s: &usize) {}
        fn poll(&self, s: &usize, fed_s: f64) -> Vec<(String, f64)> {
            let fed = self.fed.borrow()[*s] as f64 / 16_000.0;
            if fed >= self.trigger_s && fed_s >= self.trigger_s && fed < self.trigger_s + 0.15 {
                vec![("k0".into(), self.start_s)]
            } else {
                vec![]
            }
        }
    }

    fn feed(track: Track, n: i64, voice: f32) -> Feed {
        Feed {
            track,
            t: 100 * n * 1000,
            mono48: vec![0.1; 4800],
            voice,
        }
    }

    fn phrase() -> Vec<Phrase> {
        vec![Phrase {
            text: "clip that".into(),
            role: PhraseRole::ClipIt,
        }]
    }

    #[test]
    fn spotting_gates_audio_and_times_the_hit_from_the_stream_start() {
        let fake = Fake {
            trigger_s: 1.0,
            start_s: 0.6,
            fed: Default::default(),
        };
        let mut sp = Spotting::new(fake, phrase());
        // 20 unvoiced chunks: nothing is fed to any stream.
        for n in 0..20 {
            assert!(sp.process(feed(Track::Mic, n, 0.0)).is_empty());
        }
        assert!(sp.engine.fed.borrow().is_empty());
        // Voice from chunk 20: the stream starts with 0.5 s pre-roll, at chunk 15.
        let mut hits = Vec::new();
        for n in 20..32 {
            hits.extend(sp.process(feed(Track::Mic, n, 0.9)));
        }
        assert_eq!(hits.len(), 1, "{hits:?}");
        assert_eq!(hits[0].track, Track::Mic);
        assert_eq!(hits[0].phrase, "clip that");
        assert_eq!(hits[0].role, PhraseRole::ClipIt);
        // Stream began at chunk 15 (1.5 s), phrase started 0.6 s into it.
        let expect = 1_500_000 + 600_000;
        assert!(
            (hits[0].t - expect).abs() < 1000,
            "{} vs {expect}",
            hits[0].t
        );
    }

    #[test]
    fn spotting_hangover_closes_stream_and_repeats_are_deduped() {
        let fake = Fake {
            trigger_s: 0.3,
            start_s: 0.1,
            fed: Default::default(),
        };
        let mut sp = Spotting::new(fake, phrase());
        let mut hits = Vec::new();
        for n in 0..6 {
            hits.extend(sp.process(feed(Track::Chat, n, 0.9)));
        }
        let first_stream_len = sp.engine.fed.borrow()[0];
        // 1 s hangover is still fed, then the gate closes and nothing more reaches the engine.
        for n in 6..20 {
            hits.extend(sp.process(feed(Track::Chat, n, 0.0)));
        }
        let fed = sp.engine.fed.borrow()[0];
        assert!(
            fed >= first_stream_len + 16_000 * 9 / 10 && fed <= first_stream_len + 16_000 * 12 / 10,
            "{fed}"
        );
        assert_eq!(hits.len(), 1);
        // The same phrase about 1.5 s later on a new stream is within 3 s: dropped.
        let mut again = Vec::new();
        for n in 20..26 {
            again.extend(sp.process(feed(Track::Chat, n, 0.9)));
        }
        assert!(again.is_empty(), "{again:?}");
        assert_eq!(sp.engine.fed.borrow().len(), 2);
    }

    #[test]
    fn spotting_streams_are_per_track() {
        let fake = Fake {
            trigger_s: 0.3,
            start_s: 0.0,
            fed: Default::default(),
        };
        let mut sp = Spotting::new(fake, phrase());
        let mut hits = Vec::new();
        for n in 0..6 {
            hits.extend(sp.process(feed(Track::Mic, n, 0.9)));
            hits.extend(sp.process(feed(Track::Chat, n, 0.9)));
        }
        let tracks: Vec<Track> = hits.iter().map(|h| h.track).collect();
        assert!(
            tracks.contains(&Track::Mic) && tracks.contains(&Track::Chat),
            "{tracks:?}"
        );
        assert_eq!(sp.engine.fed.borrow().len(), 2);
    }

    /// Manual check against a real model, through the same features, gate and resampler as
    /// live audio. `CLIPPER_KWS_DIR`: model. `CLIPPER_KWS_PCM`: folder of 48 kHz mono s16le
    /// files; names starting `p_` should hit, others should not.
    #[test]
    #[ignore = "needs a model and recordings"]
    fn real_model() {
        let dir = PathBuf::from(std::env::var("CLIPPER_KWS_DIR").unwrap());
        let files = find_model(&dir).unwrap();
        let tokens = std::fs::read_to_string(&files.tokens).unwrap();
        assert!(validate_model(&files, &tokens));
        let phrases = clipper_core::config::Config::default().phrases;
        let (keywords, _) = build_keywords(&Vocab::parse(&tokens), &phrases);
        println!("{keywords}");
        let mut pcm: Vec<PathBuf> = std::fs::read_dir(std::env::var("CLIPPER_KWS_PCM").unwrap())
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        pcm.sort();
        for score in [KEYWORD_SCORE] {
            for threshold in [0.1, 0.25] {
                let mut busy = std::time::Duration::ZERO;
                let (mut hit, mut want, mut wrong, mut secs) = (0, 0, 0, 0.0);
                let mut notes = Vec::new();
                for path in &pcm {
                    let name = path.file_stem().unwrap().to_string_lossy().into_owned();
                    let spotter = create_spotter_with(&files, &keywords, score, threshold).unwrap();
                    let mut sp = Spotting::new(Sherpa(spotter), phrases.clone());
                    let mono: Vec<f32> = std::fs::read(path)
                        .unwrap()
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|b| f32::from(i16::from_le_bytes(*b)) / 32768.0)
                        .collect();
                    secs += mono.len() as f32 / 48_000.0;
                    let mut an = crate::features::Analyzer::new();
                    let mut hits = Vec::new();
                    let began = std::time::Instant::now();
                    for (n, c) in mono.chunks(4800).enumerate() {
                        let end = n * 4800 + c.len();
                        let voice = an.analyze(&mono[end.saturating_sub(12_000)..end]).voice;
                        hits.extend(sp.process(Feed {
                            track: Track::Mic,
                            t: n as i64 * 100_000,
                            mono48: c.to_vec(),
                            voice,
                        }));
                    }
                    busy += began.elapsed();
                    let got: Vec<String> = hits
                        .iter()
                        .map(|h| format!("{}@{:.1}", h.phrase, h.t as f64 / 1e6))
                        .collect();
                    if name.starts_with("p_") {
                        want += 1;
                        hit += usize::from(!hits.is_empty());
                    } else {
                        wrong += hits.len();
                    }
                    notes.push(format!("{name}: {got:?}"));
                }
                println!(
                    "score {score} thr {threshold}: {hit}/{want} caught, {wrong} false, {:.1}x realtime",
                    secs / busy.as_secs_f32()
                );
                if threshold == KEYWORD_THRESHOLD {
                    println!("{}", notes.join("\n"));
                }
            }
        }
    }
}
