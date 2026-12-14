use crate::types::*;
use std::collections::{BTreeSet, VecDeque};

/// Multipliers learned for one game, each within 0.5-1.5.
#[derive(Clone, Copy, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Weights {
    pub mic: f32,
    pub chat: f32,
    pub game_audio: f32,
    pub visual: f32,
    pub phrase: f32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            mic: 1.0,
            chat: 1.0,
            game_audio: 1.0,
            visual: 1.0,
            phrase: 1.0,
        }
    }
}

/// Which things may start a clip. The hotkey is not one: it always works.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Triggers {
    pub mic: bool,
    pub chat: bool,
    pub game: bool,
    pub phrases: bool,
}

impl Default for Triggers {
    fn default() -> Self {
        Self {
            mic: true,
            chat: true,
            game: true,
            phrases: true,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Keep this many microseconds buffered (arming raises it, expiry restores 60 s).
    SetRetention(i64),
    /// A moment was confirmed; show the toast now. The matching `Save` follows.
    Detected { score: f32 },
    /// Cut this clip now. `end` is never in the future.
    Save(ClipRequest),
    /// Same, for a clip the user asked for: it is saved even when auto-clipping is off.
    SaveManual(ClipRequest),
}

/// Every threshold in one place: all of them are guesses until developer logs say otherwise.
struct Tuning {
    baseline: i64,
    /// Mic and chat only add a sample while someone is speaking, often a few seconds
    /// per minute, so their baseline needs a longer memory than `baseline` to hold
    /// enough speech to compare against.
    voice_baseline: i64,
    warmup: i64,
    /// Voiced frames needed before a voice baseline is trusted (5 s).
    min_voiced: usize,
    /// Frames needed before a game or video baseline is trusted (10 s).
    min_frames: usize,
    /// At or below this a track is treated as silent and kept out of baselines.
    silence_db: f32,
    /// Voice likelihood that makes a frame count as speech for baselines.
    voiced: f32,
    /// Voice likelihood ramp that gates mic and chat scores.
    voice_gate: (f32, f32),
    /// Minimum spread, so a steady signal does not turn tiny changes into huge z-scores.
    voice_floor_db: f32,
    game_floor_db: f32,
    flux_floor: f32,
    voice_z: (f32, f32),
    game_z: (f32, f32),
    flux_z: (f32, f32),
    /// Absolute loudness ramp used while the voice baseline is still too short.
    fallback_db: (f32, f32),
    /// Share of an audio score that comes from spectral flux.
    flux_share: f32,
    visual_floor: (f32, f32, f32),
    visual_z: (f32, f32),
    motion_z: (f32, f32),
    w_mic: f32,
    w_chat: f32,
    w_game: f32,
    w_visual: f32,
    /// Score of a chat "clip that", before the learned phrase weight.
    phrase_score: f32,
    strong: f32,
    moderate: f32,
    /// Threshold factor is `sens_hi - sens_slope * sensitivity`.
    sens_hi: f32,
    sens_slope: f32,
    pair_window: i64,
    base_retention: i64,
    armed_retention: i64,
    armed_for: i64,
    armed_lead: i64,
    armed_max: i64,
    before: i64,
    after: i64,
    hindsight: i64,
    min_len: i64,
    max_len: i64,
    /// Margin so a forced save still fits max length once `after` is added.
    force_slack: i64,
    cooldown: i64,
    manual_len: i64,
    /// Recorded after a manual trigger, so the moment is not cut off.
    manual_tail: i64,
    /// Shorter than this is not worth a file.
    min_useful: i64,
    black_luma: f32,
    still: f32,
    still_for: i64,
}

impl Default for Tuning {
    fn default() -> Self {
        Self {
            baseline: 120 * SECOND,
            voice_baseline: 20 * 60 * SECOND,
            warmup: 20 * SECOND,
            min_voiced: 20,
            min_frames: 40,
            silence_db: -80.0,
            voiced: 0.5,
            voice_gate: (0.3, 0.6),
            voice_floor_db: 4.0,
            game_floor_db: 3.0,
            flux_floor: 0.1,
            voice_z: (1.5, 4.5),
            game_z: (2.5, 6.0),
            flux_z: (1.0, 4.0),
            // Normal speech sits around -17 dB, so this must not start below it.
            fallback_db: (-20.0, -4.0),
            flux_share: 0.2,
            // Flash, cut, motion. A quiet baseline has almost no spread, so these decide
            // what counts as unusual: ordinary cuts reach 0.7 and ordinary motion 0.35.
            visual_floor: (0.1, 0.15, 0.08),
            visual_z: (3.0, 7.0),
            motion_z: (4.0, 10.0),
            w_mic: 1.0,
            w_chat: 0.9,
            w_game: 0.8,
            // Many games' best moments look ordinary (Minecraft), so visual is weak
            // corroboration: it only reaches a moderate threshold (0.45 * k) at high
            // sensitivity, or once learned weights raise it for a game where it matters.
            w_visual: 0.35,
            phrase_score: 0.6,
            strong: 0.75,
            moderate: 0.45,
            sens_hi: 1.3,
            sens_slope: 0.6,
            pair_window: 4 * SECOND,
            base_retention: 60 * SECOND,
            armed_retention: 180 * SECOND,
            armed_for: 90 * SECOND,
            armed_lead: 2 * SECOND,
            armed_max: 180 * SECOND,
            before: 8 * SECOND,
            after: 5 * SECOND,
            hindsight: 10 * SECOND,
            min_len: 15 * SECOND,
            max_len: 45 * SECOND,
            force_slack: 2 * SECOND,
            cooldown: 5 * SECOND,
            manual_len: 30 * SECOND,
            manual_tail: 8 * SECOND,
            min_useful: 2 * SECOND,
            black_luma: 0.05,
            still: 0.002,
            still_for: 3 * SECOND,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Mic,
    Chat,
    Game,
    Visual,
    Phrase,
}

const KINDS: [Kind; 5] = [
    Kind::Mic,
    Kind::Chat,
    Kind::Game,
    Kind::Visual,
    Kind::Phrase,
];

impl Kind {
    fn reason(self) -> Reason {
        match self {
            Kind::Mic => Reason::Mic,
            Kind::Chat => Reason::Chat,
            Kind::Game => Reason::GameAudio,
            Kind::Visual => Reason::Visual,
            Kind::Phrase => Reason::Phrase,
        }
    }
    fn is_audio(self) -> bool {
        self != Kind::Visual
    }
    fn slot(self) -> usize {
        self as usize
    }
}

/// Rolling samples of one signal.
#[derive(Default)]
struct Stat {
    v: VecDeque<(i64, f32)>,
}

impl Stat {
    fn push(&mut self, t: i64, x: f32, window: i64) {
        self.v.push_back((t, x));
        while self.v.front().is_some_and(|&(o, _)| o < t - window) {
            self.v.pop_front();
        }
    }
    fn len(&self) -> usize {
        self.v.len()
    }
    /// Median and median absolute deviation.
    fn robust(&self) -> Option<(f32, f32)> {
        if self.v.is_empty() {
            return None;
        }
        let mut xs: Vec<f32> = self.v.iter().map(|p| p.1).collect();
        let med = median(&mut xs);
        let mut dev: Vec<f32> = xs.iter().map(|x| (x - med).abs()).collect();
        Some((med, median(&mut dev)))
    }
    /// Distance from the median in spreads, never dividing by less than `floor`.
    fn z(&self, x: f32, floor: f32) -> f32 {
        self.robust()
            .map_or(0.0, |(m, mad)| (x - m) / (1.4826 * mad).max(floor))
    }
}

fn median(xs: &mut [f32]) -> f32 {
    xs.sort_by(f32::total_cmp);
    let n = xs.len();
    if n % 2 == 1 {
        xs[n / 2]
    } else {
        (xs[n / 2 - 1] + xs[n / 2]) / 2.0
    }
}

fn ramp(x: f32, (lo, hi): (f32, f32)) -> f32 {
    ((x - lo) / (hi - lo)).clamp(0.0, 1.0)
}

/// Frames come from hardware feeds; one NaN must not poison a baseline.
fn fin(x: f32, default: f32) -> f32 {
    if x.is_finite() { x } else { default }
}

#[derive(Default)]
struct Chan {
    loud: Stat,
    flux: Stat,
}

#[derive(Clone, Copy)]
struct Sig {
    value: f32,
    /// False while the baseline is too short: such a signal is at most moderate.
    strong_ok: bool,
}

const NO_SIG: Sig = Sig {
    value: 0.0,
    strong_ok: false,
};

struct Pending {
    first: i64,
    last: i64,
    score: f32,
    reasons: BTreeSet<Reason>,
    /// Set when a heads-up was active: the clip then starts at the phrase.
    armed_start: Option<i64>,
    /// The user asked for this clip: its fixed start and end.
    manual: Option<(i64, i64)>,
}

struct Armed {
    phrase_t: i64,
    until: i64,
}

/// See docs/DETECTION.md. Pure: time comes only from its inputs.
pub struct Detector {
    tu: Tuning,
    sensitivity: f32,
    weights: Weights,
    triggers: Triggers,
    now: i64,
    first_t: Option<i64>,
    mic: Chan,
    chat: Chan,
    game: Chan,
    motion: Stat,
    flash: Stat,
    cut: Stat,
    still_since: Option<i64>,
    /// Focused, past warm-up and not vetoed on the latest frame.
    open: bool,
    /// Latest moderate event per kind.
    events: [Option<(i64, f32)>; 5],
    pending: Option<Pending>,
    armed: Option<Armed>,
    retention: i64,
    /// Oldest instant the ring can hold after arming raised retention.
    floor: i64,
    prev_end: i64,
}

fn clamp_weights(w: Weights) -> Weights {
    let c = |x: f32| fin(x, 1.0).clamp(0.5, 1.5);
    Weights {
        mic: c(w.mic),
        chat: c(w.chat),
        game_audio: c(w.game_audio),
        visual: c(w.visual),
        phrase: c(w.phrase),
    }
}

impl Detector {
    pub fn new(sensitivity: f32, weights: Weights) -> Self {
        let tu = Tuning::default();
        Self {
            retention: tu.base_retention,
            tu,
            sensitivity: fin(sensitivity, 0.5).clamp(0.0, 1.0),
            weights: clamp_weights(weights),
            triggers: Triggers::default(),
            now: i64::MIN,
            first_t: None,
            mic: Chan::default(),
            chat: Chan::default(),
            game: Chan::default(),
            motion: Stat::default(),
            flash: Stat::default(),
            cut: Stat::default(),
            still_since: None,
            open: false,
            events: [None; 5],
            pending: None,
            armed: None,
            floor: i64::MIN,
            prev_end: i64::MIN,
        }
    }

    /// Apply changed settings without losing state.
    pub fn configure(&mut self, sensitivity: f32, weights: Weights) {
        self.sensitivity = fin(sensitivity, 0.5).clamp(0.0, 1.0);
        self.weights = clamp_weights(weights);
    }

    /// Apply the trigger switches without losing state.
    pub fn set_triggers(&mut self, triggers: Triggers) {
        self.triggers = triggers;
        if !triggers.phrases {
            self.armed = None;
            self.events[Kind::Phrase.slot()] = None;
        }
    }

    /// Whether this signal may start a clip on its own account. Visual change never does so
    /// alone, so it needs no switch.
    fn wants(&self, k: Kind) -> bool {
        match k {
            Kind::Mic => self.triggers.mic,
            Kind::Chat => self.triggers.chat,
            Kind::Game => self.triggers.game,
            Kind::Phrase => self.triggers.phrases,
            Kind::Visual => true,
        }
    }

    pub fn push_frame(&mut self, f: &FeatureFrame) -> Vec<Action> {
        let mut out = Vec::new();
        let t = f.t;
        self.now = self.now.max(t);
        let first = *self.first_t.get_or_insert(t);
        self.tick();
        self.resolve_due(&mut out);

        if !f.focused {
            self.open = false;
            self.housekeeping(&mut out);
            return out;
        }

        let v = &f.video;
        let black = fin(v.luma, 0.5) < self.tu.black_luma;
        let still = fin(v.motion, 1.0) < self.tu.still
            && fin(v.cut, 1.0) < self.tu.still
            && fin(v.flash, 1.0) < self.tu.still;
        self.still_since = if still {
            Some(self.still_since.unwrap_or(t))
        } else {
            None
        };
        let frozen = self.still_since.is_some_and(|s| t - s >= self.tu.still_for);
        let vetoed = black || frozen;

        let sigs = [
            (
                Kind::Mic,
                self.score_voice(&self.mic, &f.mic, self.tu.w_mic, self.weights.mic),
            ),
            (
                Kind::Chat,
                self.score_voice(&self.chat, &f.chat, self.tu.w_chat, self.weights.chat),
            ),
            (Kind::Game, self.score_game(&f.game)),
            (
                Kind::Visual,
                Sig {
                    value: if black { 0.0 } else { self.score_visual(v) },
                    strong_ok: false,
                },
            ),
        ];
        // Scored against the baseline as it was, then added to it.
        self.update_baselines(f, black);

        self.open = t - first >= self.tu.warmup && !vetoed;
        if t - first >= self.tu.warmup {
            let (strong_thr, mod_thr) = self.thresholds();
            let mut strong: Vec<(Kind, f32)> = sigs
                .iter()
                .filter(|(k, s)| k.is_audio() && s.strong_ok && s.value >= strong_thr)
                .map(|(k, s)| (*k, s.value))
                .collect();
            if vetoed {
                // Laughing at a loading screen is still a moment.
                strong.retain(|(k, _)| *k == Kind::Mic);
                if let Some(hit) = self.decide(&[], &strong) {
                    self.trigger(t, hit, &mut out);
                }
            } else {
                let mut fresh = Vec::new();
                for (k, s) in &sigs {
                    if s.value >= mod_thr {
                        self.events[k.slot()] = Some((t, s.value));
                        fresh.push(*k);
                    }
                }
                if let Some(hit) = self.decide(&fresh, &strong) {
                    self.trigger(t, hit, &mut out);
                }
            }
        }
        self.housekeeping(&mut out);
        out
    }

    pub fn push_phrase(&mut self, hit: &PhraseHit) -> Vec<Action> {
        let mut out = Vec::new();
        self.now = self.now.max(hit.t);
        self.tick();
        self.resolve_due(&mut out);
        match (hit.role, hit.track) {
            _ if !self.triggers.phrases => {}
            (PhraseRole::HeadsUp, Track::Mic | Track::Chat) => {
                if self.retention != self.tu.armed_retention {
                    // The ring only holds about 60 s now, so reach-back is limited to that.
                    if self.retention == self.tu.base_retention {
                        self.floor = self.now - self.tu.base_retention;
                    }
                    self.retention = self.tu.armed_retention;
                    out.push(Action::SetRetention(self.retention));
                }
                self.armed = Some(Armed {
                    phrase_t: hit.t,
                    until: hit.t + self.tu.armed_for,
                });
            }
            (PhraseRole::ClipIt, Track::Mic) => {
                self.manual(hit.t, Reason::Phrase, &mut out);
            }
            (PhraseRole::ClipIt, Track::Chat) => {
                let score = (self.tu.phrase_score * self.weights.phrase).min(1.0);
                if self.open && score >= self.thresholds().1 {
                    self.events[Kind::Phrase.slot()] = Some((hit.t, score));
                    if let Some(h) = self.decide(&[Kind::Phrase], &[]) {
                        self.trigger(hit.t, h, &mut out);
                    }
                }
            }
            _ => {}
        }
        self.housekeeping(&mut out);
        out
    }

    /// A clip has been announced but not cut yet.
    pub fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// The save hotkey: clips the last 30 s plus a short tail.
    pub fn push_hotkey(&mut self, t: i64) -> Vec<Action> {
        let mut out = Vec::new();
        self.now = self.now.max(t);
        self.tick();
        self.resolve_due(&mut out);
        self.manual(t, Reason::Hotkey, &mut out);
        self.housekeeping(&mut out);
        out
    }

    /// Session is ending or pausing: resolve anything pending.
    pub fn flush(&mut self, t: i64) -> Vec<Action> {
        let mut out = Vec::new();
        self.now = self.now.max(t);
        self.finalize(t, &mut out);
        // Whatever the phrase announced is gone with the session.
        self.armed = None;
        self.open = false;
        self.housekeeping(&mut out);
        out
    }

    fn thresholds(&self) -> (f32, f32) {
        let k = self.tu.sens_hi - self.tu.sens_slope * self.sensitivity;
        (self.tu.strong * k, self.tu.moderate * k)
    }

    fn score_voice(&self, ch: &Chan, f: &AudioFeat, base: f32, learned: f32) -> Sig {
        let tu = &self.tu;
        let (rms, flux, voice) = (fin(f.rms_db, -100.0), fin(f.flux, 0.0), fin(f.voice, 0.0));
        let gate = ramp(voice, tu.voice_gate);
        if rms <= tu.silence_db || gate <= 0.0 {
            return NO_SIG;
        }
        let reliable = ch.loud.len() >= tu.min_voiced;
        let (loud, fl) = if reliable {
            (
                ramp(ch.loud.z(rms, tu.voice_floor_db), tu.voice_z),
                ramp(ch.flux.z(flux, tu.flux_floor), tu.flux_z),
            )
        } else {
            // Mic and chat are silent most of the time; with no speech history,
            // judge by absolute loudness and never call it strong.
            (ramp(rms, tu.fallback_db), 0.0)
        };
        Sig {
            value: audio_value(gate * loud, fl, tu.flux_share, base * learned),
            strong_ok: reliable,
        }
    }

    fn score_game(&self, f: &AudioFeat) -> Sig {
        let tu = &self.tu;
        let (rms, flux) = (fin(f.rms_db, -100.0), fin(f.flux, 0.0));
        // Unlike a quiet mic, loud game audio at the start is the norm, so no fallback.
        if rms <= tu.silence_db || self.game.loud.len() < tu.min_frames {
            return NO_SIG;
        }
        let loud = ramp(self.game.loud.z(rms, tu.game_floor_db), tu.game_z);
        let fl = ramp(self.game.flux.z(flux, tu.flux_floor), tu.flux_z);
        Sig {
            value: audio_value(loud, fl, tu.flux_share, tu.w_game * self.weights.game_audio),
            strong_ok: true,
        }
    }

    fn score_visual(&self, v: &VideoFeat) -> f32 {
        let tu = &self.tu;
        if self.motion.len() < tu.min_frames {
            return 0.0;
        }
        let s = ramp(
            self.flash.z(fin(v.flash, 0.0), tu.visual_floor.0),
            tu.visual_z,
        )
        .max(ramp(
            self.cut.z(fin(v.cut, 0.0), tu.visual_floor.1),
            tu.visual_z,
        ))
        .max(ramp(
            self.motion.z(fin(v.motion, 0.0), tu.visual_floor.2),
            tu.motion_z,
        ));
        (s * tu.w_visual * self.weights.visual).min(1.0)
    }

    fn update_baselines(&mut self, f: &FeatureFrame, black: bool) {
        let (t, w) = (f.t, self.tu.baseline);
        let vw = self.tu.voice_baseline;
        let (silence, voiced) = (self.tu.silence_db, self.tu.voiced);
        for (ch, a) in [(&mut self.mic, &f.mic), (&mut self.chat, &f.chat)] {
            let (rms, voice) = (fin(a.rms_db, -100.0), fin(a.voice, 0.0));
            // Silence and non-speech would drag the median to the floor.
            if rms > silence && voice >= voiced {
                ch.loud.push(t, rms, vw);
                ch.flux.push(t, fin(a.flux, 0.0), vw);
            }
        }
        let rms = fin(f.game.rms_db, -100.0);
        if rms > silence {
            self.game.loud.push(t, rms, w);
            self.game.flux.push(t, fin(f.game.flux, 0.0), w);
        }
        // Fades to black would teach the baseline that stillness is normal.
        if !black {
            self.motion.push(t, fin(f.video.motion, 0.0), w);
            self.flash.push(t, fin(f.video.flash, 0.0), w);
            self.cut.push(t, fin(f.video.cut, 0.0), w);
        }
    }

    /// Strong audio, or two different moderate signals close together; with a
    /// heads-up active, one moderate audio signal is enough.
    fn decide(&self, fresh: &[Kind], strong: &[(Kind, f32)]) -> Option<(f32, BTreeSet<Reason>)> {
        // A spoken phrase asks for the sound that backs it up, whatever is switched off.
        let asked = self.armed.is_some()
            || self.events[Kind::Phrase.slot()]
                .is_some_and(|(t, _)| self.now - t <= self.tu.pair_window);
        let counts = |k: Kind| asked || self.wants(k);
        let strong: Vec<(Kind, f32)> = strong.iter().copied().filter(|s| counts(s.0)).collect();
        if !strong.is_empty() {
            let score = strong.iter().map(|s| s.1).fold(0.0, f32::max);
            return Some((score, strong.iter().map(|s| s.0.reason()).collect()));
        }
        let fresh: Vec<Kind> = fresh.iter().copied().filter(|&k| counts(k)).collect();
        if fresh.is_empty() {
            return None;
        }
        let recent: Vec<(Kind, f32)> = KINDS
            .iter()
            .filter(|k| counts(**k))
            .filter_map(|k| {
                self.events[k.slot()]
                    .filter(|(t, _)| self.now - t <= self.tu.pair_window)
                    .map(|(_, s)| (*k, s))
            })
            .collect();
        if recent.len() >= 2 {
            let best = recent.iter().map(|r| r.1).fold(0.0, f32::max);
            let score = (best + 0.1 * (recent.len() - 1) as f32).min(1.0);
            return Some((score, recent.iter().map(|r| r.0.reason()).collect()));
        }
        if self.armed.is_some() {
            let audio: Vec<Kind> = fresh.iter().copied().filter(|k| k.is_audio()).collect();
            if !audio.is_empty() {
                let score = audio
                    .iter()
                    .filter_map(|k| self.events[k.slot()].map(|e| e.1))
                    .fold(0.0, f32::max);
                return Some((score, audio.iter().map(|k| k.reason()).collect()));
            }
        }
        None
    }

    fn trigger(
        &mut self,
        t: i64,
        (score, reasons): (f32, BTreeSet<Reason>),
        out: &mut Vec<Action>,
    ) {
        match &mut self.pending {
            Some(p) => {
                p.last = p.last.max(t);
                p.score = p.score.max(score);
                p.reasons.extend(reasons);
            }
            None => {
                if t < self.prev_end.saturating_add(self.tu.cooldown) {
                    return;
                }
                out.push(Action::Detected { score });
                self.pending = Some(Pending {
                    first: t,
                    last: t,
                    score,
                    reasons,
                    armed_start: None,
                    manual: None,
                });
            }
        }
        // A heads-up is for one moment; the clip it produces starts at the phrase.
        if let (Some(a), Some(p)) = (self.armed.take(), &mut self.pending) {
            let start = a.phrase_t - self.tu.armed_lead;
            p.armed_start = Some(p.armed_start.map_or(start, |s| s.min(start)));
        }
    }

    /// Hotkey and spoken "clip that": the last 30 s and a tail, absorbing any pending clip.
    /// The cut happens once the tail is over, or at `flush` if the session ends first.
    fn manual(&mut self, t: i64, reason: Reason, out: &mut Vec<Action>) {
        let tu = &self.tu;
        let mut start = t - tu.manual_len;
        let mut max_len = tu.max_len;
        if let Some(p) = &self.pending {
            start = start.min(match p.manual {
                Some((s, _)) => s,
                None => p.armed_start.unwrap_or(p.first - tu.before),
            });
            if p.armed_start.is_some() {
                max_len = tu.armed_max;
            }
        }
        start = start.max(self.avail_start(t));
        if t - start < tu.min_useful {
            return;
        }
        let until = t + tu.manual_tail;
        start = start.max(until - max_len);
        let p = self.pending.get_or_insert_with(|| Pending {
            first: t,
            last: t,
            score: 1.0,
            reasons: BTreeSet::new(),
            armed_start: None,
            manual: None,
        });
        p.last = p.last.max(t);
        p.score = 1.0;
        p.reasons.insert(reason);
        p.manual = Some((start, until));
        out.push(Action::Detected { score: 1.0 });
    }

    fn resolve_due(&mut self, out: &mut Vec<Action>) {
        let Some(p) = &self.pending else { return };
        if let Some((_, until)) = p.manual {
            if self.now >= until {
                self.finalize(self.now, out);
            }
            return;
        }
        let (anchor, max_len) = self.anchor_and_max(p);
        // Without this, continuous excitement would keep extending the clip forever.
        let forced = p.last - anchor >= max_len - self.tu.after - self.tu.force_slack;
        if self.now >= p.last + self.tu.hindsight || forced {
            self.finalize(self.now, out);
        }
    }

    fn anchor_and_max(&self, p: &Pending) -> (i64, i64) {
        match p.armed_start {
            Some(s) => (s, self.tu.armed_max),
            None => (p.first - self.tu.before, self.tu.max_len),
        }
    }

    fn finalize(&mut self, now: i64, out: &mut Vec<Action>) {
        let Some(p) = self.pending.take() else { return };
        if let Some((start, until)) = p.manual {
            let end = until.min(now);
            let start = start.max(self.avail_start(now));
            self.prev_end = self.prev_end.max(end);
            if end > start {
                out.push(Action::SaveManual(ClipRequest {
                    start,
                    end,
                    score: p.score,
                    reasons: p.reasons.into_iter().collect(),
                }));
            }
            return;
        }
        let (anchor, max_len) = self.anchor_and_max(&p);
        let tu = &self.tu;
        let mut end = (p.last + tu.after).min(now);
        // Never before what the ring still holds, never over a clip already saved.
        let lower = self.avail_start(now).max(self.prev_end);
        let mut start = anchor.max(lower);
        if end - start < tu.min_len {
            start = (end - tu.min_len).max(lower);
        }
        if end - start < tu.min_len {
            end = (start + tu.min_len).min(now);
        }
        if end - start > max_len {
            start = end - max_len;
        }
        if end - start < tu.min_useful {
            return;
        }
        self.prev_end = self.prev_end.max(end);
        out.push(Action::Save(ClipRequest {
            start,
            end,
            score: p.score,
            reasons: p.reasons.into_iter().collect(),
        }));
    }

    fn avail_start(&self, now: i64) -> i64 {
        // No frame yet means nothing has been buffered.
        let Some(first) = self.first_t else {
            return now;
        };
        (now - self.retention).max(self.floor).max(first)
    }

    fn tick(&mut self) {
        if self.armed.as_ref().is_some_and(|a| self.now >= a.until) {
            self.armed = None;
        }
    }

    /// Retention returns to normal only once nothing can still need the long buffer.
    fn housekeeping(&mut self, out: &mut Vec<Action>) {
        if self.armed.is_none()
            && self.pending.is_none()
            && self.retention != self.tu.base_retention
        {
            self.retention = self.tu.base_retention;
            out.push(Action::SetRetention(self.retention));
        }
    }
}

fn audio_value(loud: f32, flux: f32, flux_share: f32, weight: f32) -> f32 {
    (loud * (1.0 - flux_share + flux_share * flux) * weight).min(1.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const STEP: i64 = SECOND / 4;

    /// Synthetic session: 250 ms frames with a talking mic (every 4th frame voiced),
    /// a steady game and lively video.
    struct Sim {
        det: Detector,
        i: i64,
        log: Vec<(i64, Action)>,
    }

    impl Sim {
        fn new() -> Self {
            Self::with(Detector::new(0.5, Weights::default()))
        }
        fn with(det: Detector) -> Self {
            Self {
                det,
                i: 0,
                log: Vec::new(),
            }
        }
        fn t(&self) -> i64 {
            self.i * STEP
        }
        fn base(&self) -> FeatureFrame {
            let i = self.i;
            let mut f = FeatureFrame {
                t: self.t(),
                focused: true,
                ..Default::default()
            };
            f.game = AudioFeat {
                rms_db: -20.0 + (i % 3) as f32 - 1.0,
                flux: 0.1,
                voice: 0.0,
            };
            f.mic = if i % 4 == 0 {
                AudioFeat {
                    rms_db: -35.0 + (i % 5) as f32,
                    flux: 0.1,
                    voice: 0.9,
                }
            } else {
                AudioFeat {
                    rms_db: -100.0,
                    flux: 0.0,
                    voice: 0.0,
                }
            };
            f.chat = AudioFeat {
                rms_db: -100.0,
                flux: 0.0,
                voice: 0.0,
            };
            f.video = VideoFeat {
                luma: 0.5,
                motion: 0.05 + 0.01 * (i % 4) as f32,
                flash: 0.0,
                cut: 0.0,
            };
            f
        }
        fn step(&mut self, edit: impl FnOnce(&mut FeatureFrame)) {
            let mut f = self.base();
            edit(&mut f);
            for a in self.det.push_frame(&f) {
                self.log.push((f.t, a));
            }
            self.i += 1;
        }
        fn run(&mut self, secs: i64) {
            for _ in 0..secs * 4 {
                self.step(|_| {});
            }
        }
        fn push(&mut self, actions: Vec<Action>) {
            let t = self.t();
            self.log.extend(actions.into_iter().map(|a| (t, a)));
        }
        fn saves(&self) -> Vec<&ClipRequest> {
            self.log
                .iter()
                .filter_map(|(_, a)| {
                    if let Action::Save(c) = a {
                        Some(c)
                    } else {
                        None
                    }
                })
                .collect()
        }
        fn detected(&self) -> usize {
            self.log
                .iter()
                .filter(|(_, a)| matches!(a, Action::Detected { .. }))
                .count()
        }
    }

    fn scream(f: &mut FeatureFrame) {
        f.mic = AudioFeat {
            rms_db: -5.0,
            flux: 0.8,
            voice: 0.9,
        };
    }
    /// Between moderate and strong against the baseline from `Sim::base`.
    fn moderate_mic(f: &mut FeatureFrame) {
        f.mic = AudioFeat {
            rms_db: -19.0,
            flux: 0.1,
            voice: 0.9,
        };
    }
    fn moderate_game(f: &mut FeatureFrame) {
        f.game.rms_db = -2.0;
    }
    fn phrase(t: i64, role: PhraseRole, track: Track) -> PhraseHit {
        PhraseHit {
            t,
            track,
            role,
            phrase: "x".into(),
        }
    }

    const PHRASES_ONLY: Triggers = Triggers {
        mic: false,
        chat: false,
        game: false,
        phrases: true,
    };

    #[test]
    fn switched_off_signals_do_not_clip_but_phrases_still_do() {
        let mut s = Sim::new();
        s.det.set_triggers(PHRASES_ONLY);
        s.run(60);
        s.step(scream);
        s.step(|f| {
            scream(f);
            moderate_game(f);
        });
        s.run(20);
        assert_eq!(s.detected(), 0, "{:?}", s.log);

        // After a heads-up, the same moment does count.
        let actions = s
            .det
            .push_phrase(&phrase(s.t(), PhraseRole::HeadsUp, Track::Mic));
        s.push(actions);
        s.run(2);
        s.step(scream);
        s.run(20);
        assert_eq!((s.detected(), s.saves().len()), (1, 1), "{:?}", s.log);

        // And a spoken "clip that" clips without any.
        let actions = s
            .det
            .push_phrase(&phrase(s.t(), PhraseRole::ClipIt, Track::Mic));
        s.push(actions);
        assert_eq!(s.detected(), 2);
    }

    #[test]
    fn a_friends_clip_it_is_backed_up_by_a_switched_off_signal() {
        let mut s = Sim::new();
        s.det.set_triggers(PHRASES_ONLY);
        s.run(60);
        let actions = s
            .det
            .push_phrase(&phrase(s.t(), PhraseRole::ClipIt, Track::Chat));
        s.push(actions);
        s.step(moderate_game);
        s.run(20);
        assert_eq!(s.detected(), 1, "{:?}", s.log);
    }

    #[test]
    fn with_phrases_off_nothing_spoken_counts() {
        let mut s = Sim::new();
        s.det.set_triggers(Triggers {
            phrases: false,
            ..Triggers::default()
        });
        s.run(60);
        for role in [PhraseRole::ClipIt, PhraseRole::HeadsUp] {
            let actions = s.det.push_phrase(&phrase(s.t(), role, Track::Mic));
            assert!(actions.is_empty(), "{actions:?}");
        }
        s.step(scream);
        s.run(20);
        assert_eq!(s.detected(), 1, "the other triggers still work");
    }

    #[test]
    fn constant_loud_game_never_triggers() {
        let mut s = Sim::new();
        for _ in 0..600 * 4 {
            s.step(|f| {
                f.game = AudioFeat {
                    rms_db: -4.0 + (f.t % 3) as f32 * 0.1,
                    flux: 0.2,
                    voice: 0.0,
                }
            });
        }
        assert!(s.log.is_empty(), "{:?}", s.log);
    }

    #[test]
    fn mic_scream_after_voiced_baseline_triggers() {
        let mut s = Sim::new();
        s.run(60);
        let t0 = s.t();
        s.step(scream);
        s.step(scream);
        s.run(15);
        assert_eq!(s.detected(), 1);
        let saves = s.saves();
        assert_eq!(saves.len(), 1);
        let c = saves[0];
        assert_eq!(c.reasons, vec![Reason::Mic]);
        assert_eq!(c.end, t0 + STEP + 5 * SECOND);
        // 8 s before would make 13.25 s, so it is padded back to the 15 s minimum.
        assert_eq!(c.start, c.end - 15 * SECOND);
        // Save arrives only once hindsight has elapsed.
        let save_t = s
            .log
            .iter()
            .find(|(_, a)| matches!(a, Action::Save(_)))
            .map(|e| e.0);
        assert!(save_t.is_some_and(|t| t >= t0 + 10 * SECOND && c.end <= t));
    }

    #[test]
    fn nothing_triggers_during_warmup() {
        let mut s = Sim::new();
        s.run(5);
        s.step(scream);
        s.run(20);
        assert_eq!(s.detected(), 0);
    }

    #[test]
    fn shout_after_total_silence_is_at_most_moderate() {
        let mut s = Sim::new();
        for _ in 0..60 * 4 {
            s.step(|f| {
                f.mic = AudioFeat {
                    rms_db: -100.0,
                    flux: 0.0,
                    voice: 0.0,
                }
            });
        }
        s.step(scream);
        s.run(15);
        assert!(s.log.is_empty(), "{:?}", s.log);
        // But it still counts as one moderate signal alongside another.
        s.step(|f| {
            scream(f);
            moderate_game(f);
        });
        s.run(15);
        assert_eq!(s.detected(), 1);
    }

    #[test]
    fn silence_does_not_make_small_changes_huge() {
        let mut s = Sim::new();
        // Mic mostly silent for minutes, then ordinary speech a bit louder than usual.
        s.run(100);
        s.step(|f| {
            f.mic = AudioFeat {
                rms_db: -28.0,
                flux: 0.12,
                voice: 0.9,
            }
        });
        s.run(15);
        assert!(s.log.is_empty(), "{:?}", s.log);
    }

    #[test]
    fn steady_voice_with_tiny_spread_does_not_amplify_small_rises() {
        let mut s = Sim::new();
        for _ in 0..60 * 4 {
            s.step(|f| {
                f.mic = AudioFeat {
                    rms_db: -30.0,
                    flux: 0.1,
                    voice: 0.9,
                }
            });
        }
        s.step(|f| {
            f.mic = AudioFeat {
                rms_db: -25.0,
                flux: 0.1,
                voice: 0.9,
            }
        });
        s.run(15);
        assert!(s.log.is_empty(), "{:?}", s.log);
    }

    #[test]
    fn rare_speaker_talking_normally_is_not_excitement() {
        let mut s = Sim::new();
        // Four seconds of speech around -16 dB every two minutes, for ten minutes: too
        // little speech inside any 120 s window to be a baseline on its own.
        for minute in 0..5 {
            for sec in 0..120 {
                for q in 0..4 {
                    let talking = sec < 4;
                    s.step(|f| {
                        f.mic = if talking {
                            AudioFeat {
                                rms_db: -16.0 + ((q + minute) % 3) as f32,
                                flux: 0.1,
                                voice: 0.9,
                            }
                        } else {
                            AudioFeat {
                                rms_db: -100.0,
                                flux: 0.0,
                                voice: 0.0,
                            }
                        }
                    });
                }
            }
        }
        // A bit louder than usual, together with a moderate game sound.
        s.step(|f| {
            f.mic = AudioFeat {
                rms_db: -12.0,
                flux: 0.1,
                voice: 0.9,
            };
            moderate_game(f);
        });
        s.run(15);
        assert!(s.log.is_empty(), "{:?}", s.log);
    }

    #[test]
    fn non_voice_mic_noise_is_ignored() {
        let mut s = Sim::new();
        s.run(60);
        s.step(|f| {
            f.mic = AudioFeat {
                rms_db: -5.0,
                flux: 0.9,
                voice: 0.05,
            }
        });
        s.run(15);
        assert!(s.log.is_empty());
    }

    #[test]
    fn visual_alone_never_triggers() {
        let mut s = Sim::new();
        s.run(60);
        for _ in 0..20 {
            s.step(|f| {
                f.video = VideoFeat {
                    luma: 0.9,
                    motion: 0.9,
                    flash: 1.0,
                    cut: 1.0,
                }
            });
            s.run(1);
        }
        s.run(15);
        assert!(s.log.is_empty(), "{:?}", s.log);
    }

    #[test]
    fn visual_plus_moderate_audio_triggers() {
        // Visual is weak: it only counts as a moderate signal once learned weights
        // raise it for a game where it matters.
        let w = Weights {
            visual: 1.5,
            ..Weights::default()
        };
        let mut s = Sim::with(Detector::new(0.5, w));
        s.run(60);
        s.step(|f| {
            moderate_game(f);
            f.video.flash = 1.0;
        });
        s.run(15);
        assert_eq!(s.detected(), 1);
        assert!(s.saves()[0].reasons.contains(&Reason::Visual));
    }

    #[test]
    fn visual_with_default_weight_does_not_pair_with_moderate_audio() {
        let mut s = Sim::new();
        s.run(60);
        s.step(|f| {
            moderate_game(f);
            f.video.flash = 1.0;
        });
        s.run(15);
        assert_eq!(s.detected(), 0);
    }

    #[test]
    fn two_moderates_far_apart_do_not_trigger_but_close_ones_do() {
        let mut s = Sim::new();
        s.run(60);
        s.step(moderate_mic);
        s.run(6);
        s.step(moderate_game);
        s.run(15);
        assert_eq!(s.detected(), 0);
        s.step(moderate_mic);
        s.run(2);
        s.step(moderate_game);
        s.run(15);
        assert_eq!(s.detected(), 1);
    }

    #[test]
    fn black_screen_vetoes_pairs_but_not_a_strong_mic() {
        let mut s = Sim::new();
        s.run(60);
        s.step(|f| {
            moderate_mic(f);
            f.video.luma = 0.0;
        });
        s.step(|f| {
            moderate_game(f);
            f.video.luma = 0.0;
        });
        s.run(15);
        assert_eq!(s.detected(), 0);
        // Strong game audio on a black screen is vetoed too.
        s.step(|f| {
            f.game.rms_db = 0.0;
            f.game.flux = 1.0;
            f.video.luma = 0.0;
        });
        s.run(15);
        assert_eq!(s.detected(), 0);
        s.step(|f| {
            scream(f);
            f.video.luma = 0.0;
        });
        s.run(15);
        assert_eq!(s.detected(), 1);
    }

    #[test]
    fn frozen_video_vetoes() {
        let mut s = Sim::new();
        s.run(60);
        for _ in 0..4 * 6 {
            s.step(|f| {
                f.video = VideoFeat {
                    luma: 0.5,
                    ..Default::default()
                }
            });
        }
        s.step(|f| {
            moderate_mic(f);
            f.video = VideoFeat {
                luma: 0.5,
                ..Default::default()
            };
        });
        s.step(|f| {
            moderate_game(f);
            f.video = VideoFeat {
                luma: 0.5,
                ..Default::default()
            };
        });
        s.run(15);
        assert_eq!(s.detected(), 0);
    }

    #[test]
    fn unfocused_frames_do_not_trigger_or_feed_baselines() {
        let mut s = Sim::new();
        s.run(60);
        s.step(|f| {
            f.focused = false;
            scream(f);
        });
        s.run(15);
        assert_eq!(s.detected(), 0);
        // A long unfocused stretch of loud voice must not have become the baseline.
        for _ in 0..120 * 4 {
            s.step(|f| {
                f.focused = false;
                f.mic = AudioFeat {
                    rms_db: -5.0,
                    flux: 0.8,
                    voice: 0.9,
                };
            });
        }
        s.run(30);
        s.step(scream);
        s.run(15);
        assert_eq!(s.detected(), 1);
    }

    #[test]
    fn heads_up_plus_one_moderate_starts_at_phrase() {
        let mut s = Sim::new();
        s.run(60);
        let phrase_t = s.t();
        let a = s
            .det
            .push_phrase(&phrase(phrase_t, PhraseRole::HeadsUp, Track::Mic));
        assert_eq!(a, vec![Action::SetRetention(180 * SECOND)]);
        s.run(30);
        s.step(moderate_mic);
        let trigger_t = s.t() - STEP;
        s.run(15);
        assert_eq!(s.detected(), 1);
        let c = s.saves()[0].clone();
        assert_eq!(c.start, phrase_t - 2 * SECOND);
        assert_eq!(c.end, trigger_t + 5 * SECOND);
        assert!(c.end - c.start > 30 * SECOND);
        // Retention returns once the clip is out.
        assert!(matches!(s.log.last(), Some((_, Action::SetRetention(r))) if *r == 60 * SECOND));
    }

    #[test]
    fn one_moderate_alone_does_not_trigger() {
        let mut s = Sim::new();
        s.run(60);
        s.step(moderate_mic);
        s.run(15);
        assert!(s.log.is_empty(), "{:?}", s.log);
    }

    #[test]
    fn heads_up_alone_saves_nothing_and_expires() {
        let mut s = Sim::new();
        s.run(60);
        let t = s.t();
        let a = s
            .det
            .push_phrase(&phrase(t, PhraseRole::HeadsUp, Track::Chat));
        s.push(a);
        s.run(89);
        assert_eq!(s.log.len(), 1);
        s.run(2);
        assert_eq!(s.log.len(), 2);
        assert_eq!(s.log[1].1, Action::SetRetention(60 * SECOND));
        assert!(s.saves().is_empty());
        // After expiry one moderate is no longer enough.
        s.step(moderate_mic);
        s.run(15);
        assert_eq!(s.detected(), 0);
    }

    #[test]
    fn armed_clip_may_exceed_45s_but_never_180s() {
        let mut s = Sim::new();
        s.run(200);
        let phrase_t = s.t();
        let a = s
            .det
            .push_phrase(&phrase(phrase_t, PhraseRole::HeadsUp, Track::Mic));
        s.push(a);
        s.run(85);
        s.step(moderate_mic);
        s.run(15);
        let c = s.saves()[0].clone();
        assert_eq!(c.start, phrase_t - 2 * SECOND);
        let len = c.end - c.start;
        assert!(len > 45 * SECOND && len <= 180 * SECOND, "{len}");
    }

    #[test]
    fn armed_start_never_precedes_what_the_ring_holds() {
        let mut s = Sim::new();
        s.run(30);
        // The phrase is spoken now, but a very old phrase time would reach before the session.
        let t = s.t();
        let a = s
            .det
            .push_phrase(&phrase(t - 25 * SECOND, PhraseRole::HeadsUp, Track::Mic));
        s.push(a);
        s.run(10);
        s.step(moderate_mic);
        s.run(15);
        assert!(s.saves()[0].start >= 0);
    }

    #[test]
    fn nearby_triggers_merge_into_one_clip() {
        let mut s = Sim::new();
        s.run(60);
        let t0 = s.t();
        s.step(scream);
        s.run(6);
        s.step(scream);
        let t1 = s.t() - STEP;
        s.run(20);
        assert_eq!(s.detected(), 1);
        let saves = s.saves();
        assert_eq!(saves.len(), 1);
        assert_eq!(saves[0].start, t0 - 8 * SECOND);
        assert_eq!(saves[0].end, t1 + 5 * SECOND);
    }

    #[test]
    fn flush_clamps_end_to_now() {
        let mut s = Sim::new();
        s.run(60);
        s.step(scream);
        s.run(2);
        let t = s.t();
        let a = s.det.flush(t);
        s.push(a);
        let saves = s.saves();
        assert_eq!(saves.len(), 1);
        assert_eq!(saves[0].end, t);
        assert!(saves[0].end - saves[0].start >= 15 * SECOND);
        // Nothing left pending.
        assert!(s.det.flush(t + 30 * SECOND).is_empty());
    }

    #[test]
    fn continuous_triggering_is_forced_out_by_max_length() {
        let mut s = Sim::new();
        s.run(60);
        let t0 = s.t();
        for _ in 0..80 {
            s.step(scream);
            s.run(1);
        }
        s.run(20);
        let first_save = s
            .log
            .iter()
            .find(|(_, a)| matches!(a, Action::Save(_)))
            .map(|e| e.0);
        assert!(
            first_save.is_some_and(|t| t - t0 < 40 * SECOND),
            "{first_save:?}"
        );
        let saves = s.saves();
        assert!(saves.len() >= 2);
        for c in &saves {
            assert!(c.end - c.start <= 45 * SECOND);
        }
        for w in saves.windows(2) {
            assert!(w[1].start >= w[0].end, "overlap {:?} {:?}", w[0], w[1]);
        }
    }

    #[test]
    fn auto_clip_after_a_saved_clip_never_overlaps() {
        let mut s = Sim::new();
        s.run(60);
        s.step(scream);
        s.run(11);
        // The first clip is saved; trigger again right away.
        let first_end = s.saves()[0].end;
        s.run(1);
        s.step(scream);
        s.run(20);
        let saves = s.saves();
        assert_eq!(saves.len(), 2);
        assert!(saves[1].start >= first_end);
    }

    fn manual_saves(s: &Sim) -> Vec<ClipRequest> {
        s.log
            .iter()
            .filter_map(|(_, a)| match a {
                Action::SaveManual(c) => Some(c.clone()),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn hotkey_saves_last_30s_and_a_tail() {
        let mut s = Sim::new();
        s.run(60);
        let t = s.t();
        let a = s.det.push_hotkey(t);
        assert_eq!(a, vec![Action::Detected { score: 1.0 }]);
        s.push(a);
        s.run(7);
        assert!(manual_saves(&s).is_empty() && s.det.has_pending());
        s.run(3);
        assert_eq!(
            manual_saves(&s),
            vec![ClipRequest {
                start: t - 30 * SECOND,
                end: t + 8 * SECOND,
                score: 1.0,
                reasons: vec![Reason::Hotkey]
            }]
        );
        assert!(!s.det.has_pending());
    }

    #[test]
    fn ending_the_session_mid_tail_keeps_what_there_is() {
        let mut s = Sim::new();
        s.run(60);
        let t = s.t();
        s.det.push_hotkey(t);
        let a = s.det.flush(t + 2 * SECOND);
        let Some(Action::SaveManual(c)) = a.first() else {
            panic!("{a:?}")
        };
        assert_eq!((c.start, c.end), (t - 30 * SECOND, t + 2 * SECOND));
        // Closed in the very same instant still saves the past.
        let mut s = Sim::new();
        s.run(60);
        let t = s.t();
        s.det.push_hotkey(t);
        assert!(matches!(s.det.flush(t)[0], Action::SaveManual(_)));
    }

    #[test]
    fn second_press_during_the_tail_extends_the_same_clip() {
        let mut s = Sim::new();
        s.run(90);
        let t = s.t();
        s.det.push_hotkey(t);
        s.run(5);
        let t2 = s.t();
        s.det.push_hotkey(t2);
        s.run(20);
        let m = manual_saves(&s);
        assert_eq!(m.len(), 1);
        assert_eq!((m[0].start, m[0].end), (t - 30 * SECOND, t2 + 8 * SECOND));
    }

    #[test]
    fn hotkey_folds_pending_auto_clip() {
        let mut s = Sim::new();
        s.run(60);
        s.step(scream);
        s.run(4);
        let t = s.t();
        let a = s.det.push_hotkey(t);
        s.push(a);
        // An auto trigger during the tail joins the clip instead of making another.
        s.step(scream);
        s.run(30);
        assert!(s.saves().is_empty());
        let saves = manual_saves(&s);
        assert_eq!(saves.len(), 1, "{saves:?}");
        assert_eq!(saves[0].end, t + 8 * SECOND);
        assert_eq!(saves[0].reasons, vec![Reason::Hotkey, Reason::Mic]);
    }

    #[test]
    fn hotkey_early_in_session_cannot_reach_before_it() {
        let mut s = Sim::new();
        s.run(10);
        s.det.push_hotkey(s.t());
        s.run(10);
        assert_eq!(manual_saves(&s)[0].start, 0);
        // Nothing buffered at all: no clip.
        let mut fresh = Detector::new(0.5, Weights::default());
        assert!(fresh.push_hotkey(5).is_empty());
    }

    #[test]
    fn clip_it_from_mic_acts_as_hotkey_with_phrase_reason() {
        let mut s = Sim::new();
        s.run(60);
        let t = s.t();
        s.det
            .push_phrase(&phrase(t, PhraseRole::ClipIt, Track::Mic));
        s.run(10);
        let c = &manual_saves(&s)[0];
        assert_eq!((c.start, c.end), (t - 30 * SECOND, t + 8 * SECOND));
        assert_eq!(c.reasons, vec![Reason::Phrase]);
    }

    #[test]
    fn clip_it_from_chat_is_one_moderate_signal() {
        let mut s = Sim::new();
        s.run(60);
        let t = s.t();
        let a = s
            .det
            .push_phrase(&phrase(t, PhraseRole::ClipIt, Track::Chat));
        assert!(a.is_empty());
        s.run(1);
        s.step(moderate_mic);
        s.run(15);
        assert_eq!(s.detected(), 1);
        let reasons = &s.saves()[0].reasons;
        assert!(reasons.contains(&Reason::Phrase) && reasons.contains(&Reason::Mic));
    }

    #[test]
    fn sensitivity_scales_thresholds() {
        let run = |sens: f32| {
            let mut s = Sim::with(Detector::new(sens, Weights::default()));
            s.run(60);
            s.step(moderate_mic);
            s.step(moderate_game);
            s.run(15);
            s.detected()
        };
        assert_eq!(run(1.0), 1);
        assert_eq!(run(0.0), 0);
    }

    #[test]
    fn learned_weights_scale_signals() {
        let w = Weights {
            mic: 0.5,
            game_audio: 0.5,
            ..Weights::default()
        };
        let mut s = Sim::with(Detector::new(0.5, w));
        s.run(60);
        s.step(scream);
        s.run(15);
        assert_eq!(s.detected(), 0);
        s.det.configure(0.5, Weights::default());
        s.step(scream);
        s.run(15);
        assert_eq!(s.detected(), 1);
    }

    #[test]
    fn nan_input_is_harmless() {
        let mut s = Sim::new();
        s.run(60);
        s.step(|f| {
            f.mic.rms_db = f32::NAN;
            f.game.flux = f32::INFINITY;
            f.video.luma = f32::NAN;
        });
        s.run(15);
        assert!(s.log.is_empty(), "{:?}", s.log);
    }

    #[test]
    fn deterministic() {
        let go = || {
            let mut s = Sim::new();
            s.run(60);
            s.step(scream);
            s.run(30);
            s.log
        };
        assert_eq!(go(), go());
    }
}
