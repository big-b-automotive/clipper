//! Pure audio feature extraction: loudness, spectral flux and voice likelihood.
//!
//! Input is a mono 48 kHz window (normally the last 250 ms). Everything here is deliberately
//! cheap: one 1024-point FFT per 512 samples plus a short autocorrelation, so four tracks
//! cost a small fraction of a percent of one core.

use clipper_core::types::AudioFeat;
use realfft::{RealFftPlanner, RealToComplex, num_complex::Complex};
use std::sync::Arc;

pub const RATE: f32 = 48_000.0;
const N: usize = 1024;
const HOP: usize = 512;
const BINS: usize = N / 2 + 1;
const BIN_HZ: f32 = RATE / N as f32;

/// Below this level the window counts as silence: voice is 0 and flux is ignored.
const GATE_LOW_DB: f32 = -60.0;
const GATE_HIGH_DB: f32 = -50.0;
/// Power that counts as "nothing" when taking logs, about -90 dBFS.
const POWER_FLOOR: f32 = 1e-9;
/// Flux this high (mean positive log-power rise per band) maps to ~63 %.
const FLUX_SCALE: f32 = 2.5;
const BANDS: usize = 24;

pub fn rms_db(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return -100.0;
    }
    let sum: f64 = samples.iter().map(|&s| f64::from(s) * f64::from(s)).sum();
    let rms = (sum / samples.len() as f64).sqrt();
    if rms <= 1e-5 {
        -100.0
    } else {
        ((20.0 * rms.log10()) as f32).max(-100.0)
    }
}

pub struct Analyzer {
    fft: Arc<dyn RealToComplex<f32>>,
    window: Vec<f32>,
    frame: Vec<f32>,
    spectrum: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// Start bin (inclusive) of each flux band; the last entry is the end bin.
    band_edges: Vec<usize>,
    decimated: Vec<f32>,
}

impl Default for Analyzer {
    fn default() -> Self {
        Self::new()
    }
}

impl Analyzer {
    pub fn new() -> Self {
        let fft = RealFftPlanner::<f32>::new().plan_fft_forward(N);
        let window = (0..N)
            .map(|i| 0.5 - 0.5 * (2.0 * std::f32::consts::PI * i as f32 / N as f32).cos())
            .collect();
        let scratch = fft.make_scratch_vec();
        Self {
            fft,
            window,
            frame: vec![0.0; N],
            spectrum: vec![Complex::new(0.0, 0.0); BINS],
            scratch,
            band_edges: band_edges(),
            decimated: Vec::new(),
        }
    }

    pub fn analyze(&mut self, mono: &[f32]) -> AudioFeat {
        let db = rms_db(mono);
        if db < GATE_LOW_DB {
            // Silence: skip the FFTs entirely, which is the common case when nothing plays.
            return AudioFeat {
                rms_db: db,
                flux: 0.0,
                voice: 0.0,
            };
        }
        let gate = ((db - GATE_LOW_DB) / (GATE_HIGH_DB - GATE_LOW_DB)).clamp(0.0, 1.0);

        let mut power_sum = vec![0.0f32; BINS];
        let mut prev_bands: Option<[f32; BANDS]> = None;
        let mut max_flux = 0.0f32;
        let frames = if mono.len() >= N {
            (mono.len() - N) / HOP + 1
        } else {
            1
        };
        for f in 0..frames {
            let start = f * HOP;
            for i in 0..N {
                let s = mono.get(start + i).copied().unwrap_or(0.0);
                self.frame[i] = s * self.window[i];
            }
            if self
                .fft
                .process_with_scratch(&mut self.frame, &mut self.spectrum, &mut self.scratch)
                .is_err()
            {
                continue;
            }
            // Scaled so a full-scale sine reads power 1 at its peak bin (Hann gain 0.5).
            let norm = 4.0 / N as f32;
            let mut bands = [0.0f32; BANDS];
            for (k, c) in self.spectrum.iter().enumerate() {
                let p = c.norm_sqr() * norm * norm;
                power_sum[k] += p;
            }
            for (b, band) in bands.iter_mut().enumerate() {
                let (lo, hi) = (self.band_edges[b], self.band_edges[b + 1]);
                let mean = self.spectrum[lo..hi]
                    .iter()
                    .map(|c| c.norm_sqr() * norm * norm)
                    .sum::<f32>()
                    / (hi - lo) as f32;
                *band = (1.0 + mean / POWER_FLOOR).ln();
            }
            if let Some(prev) = prev_bands {
                let rise: f32 = bands
                    .iter()
                    .zip(prev.iter())
                    .map(|(a, b)| (a - b).max(0.0))
                    .sum::<f32>()
                    / BANDS as f32;
                max_flux = max_flux.max(rise);
            }
            prev_bands = Some(bands);
        }
        let flux = (1.0 - (-max_flux / FLUX_SCALE).exp()).clamp(0.0, 1.0) * gate_for_flux(db);

        let voice = gate * self.voice_score(&power_sum, mono);
        AudioFeat {
            rms_db: db,
            flux,
            voice: voice.clamp(0.0, 1.0),
        }
    }

    fn voice_score(&mut self, power: &[f32], mono: &[f32]) -> f32 {
        let bin = |hz: f32| ((hz / BIN_HZ).round() as usize).min(BINS - 1);
        let band_energy = |lo: f32, hi: f32| power[bin(lo)..=bin(hi)].iter().sum::<f32>();
        // The classic band is 300-3400 Hz, but a male fundamental sits near 100-130 Hz and
        // would count against the voice, so the band starts lower.
        let speech = band_energy(100.0, 4000.0);
        let total = band_energy(50.0, 16000.0);
        if total <= 0.0 {
            return 0.0;
        }
        let ratio = speech / total;
        let ratio_score = ((ratio - 0.3) / 0.4).clamp(0.0, 1.0);

        // A single sustained tone (game beeps, ringing) sits in a few bins; voice spreads
        // over its harmonics.
        let (lo, hi) = (bin(100.0), bin(4000.0));
        let mut peak = 0.0f32;
        for k in lo..=hi {
            let a = k.saturating_sub(2).max(lo);
            let b = (k + 2).min(hi);
            peak = peak.max(power[a..=b].iter().sum::<f32>());
        }
        let purity = if speech > 0.0 { peak / speech } else { 0.0 };
        let tonal_penalty = ((purity - 0.6) / 0.3).clamp(0.0, 1.0);

        let periodicity = self.periodicity(mono);
        let periodicity_score = ((periodicity - 0.35) / 0.4).clamp(0.0, 1.0);

        ratio_score * periodicity_score * (1.0 - tonal_penalty)
    }

    /// Best normalized autocorrelation over the pitch range 70-400 Hz, on an 8 kHz copy
    /// (a box average is a crude low-pass, which is fine: only the period matters).
    fn periodicity(&mut self, mono: &[f32]) -> f32 {
        self.decimated.clear();
        self.decimated.extend(
            mono.as_chunks::<6>()
                .0
                .iter()
                .map(|c| c.iter().sum::<f32>() / 6.0),
        );
        let x = &self.decimated;
        const MIN_LAG: usize = 20; // 400 Hz
        const MAX_LAG: usize = 114; // 70 Hz
        let seg = 1000usize; // 125 ms per segment so pitch can move between segments
        let mut best = 0.0f32;
        let mut start = 0;
        while start + seg + MAX_LAG <= x.len() {
            let a = &x[start..start + seg];
            let e0: f32 = a.iter().map(|v| v * v).sum();
            if e0 > 1e-9 {
                for lag in MIN_LAG..=MAX_LAG {
                    let b = &x[start + lag..start + lag + seg];
                    let (mut dot, mut e1) = (0.0f32, 0.0f32);
                    for (p, q) in a.iter().zip(b) {
                        dot += p * q;
                        e1 += q * q;
                    }
                    let r = dot / (e0 * e1).sqrt().max(1e-9);
                    best = best.max(r);
                }
            }
            start += seg;
        }
        best
    }
}

/// Flux of a barely audible window is mostly noise floor; fade it in with level.
fn gate_for_flux(db: f32) -> f32 {
    ((db + 75.0) / 15.0).clamp(0.0, 1.0)
}

fn band_edges() -> Vec<usize> {
    // Log-spaced from ~140 Hz to ~16 kHz, merged so every band has at least one bin.
    let (lo, hi) = (3usize, BINS - 1);
    let mut edges = vec![lo];
    for b in 1..=BANDS {
        let e =
            (lo as f32 * ((hi as f32 / lo as f32).powf(b as f32 / BANDS as f32))).round() as usize;
        let prev = *edges.last().unwrap_or(&lo);
        edges.push(e.max(prev + 1).min(hi + 1));
    }
    // If merging pushed past the top, clamp while keeping strictly increasing starts.
    let n = edges.len();
    edges[n - 1] = hi + 1;
    for i in (0..n - 1).rev() {
        if edges[i] >= edges[i + 1] {
            edges[i] = edges[i + 1] - 1;
        }
    }
    edges
}

#[cfg(test)]
mod tests {
    use super::*;

    const LEN: usize = 12_000;

    fn sine(freq: f32, amp: f32, len: usize) -> Vec<f32> {
        (0..len)
            .map(|i| amp * (2.0 * std::f32::consts::PI * freq * i as f32 / RATE).sin())
            .collect()
    }

    fn noise(amp: f32, len: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..len)
            .map(|_| {
                s = s.wrapping_mul(1664525).wrapping_add(1013904223);
                amp * ((s >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    /// Harmonics of `f0` shaped by three formant bumps, a crude stand-in for a vowel.
    fn vowel(f0: f32, amp: f32, len: usize) -> Vec<f32> {
        let formants = [(550.0f32, 1.0f32), (1500.0, 0.5), (2500.0, 0.25)];
        let mut out = vec![0.0f32; len];
        let mut h = 1;
        while f0 * (h as f32) < 5000.0 {
            let f = f0 * h as f32;
            let g: f32 = formants
                .iter()
                .map(|(c, a)| a * (-((f - c) / 300.0).powi(2)).exp())
                .sum::<f32>()
                + 0.02;
            for (i, o) in out.iter_mut().enumerate() {
                *o += g * (2.0 * std::f32::consts::PI * f * i as f32 / RATE).sin();
            }
            h += 1;
        }
        let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
        out.iter().map(|v| v / peak * amp).collect()
    }

    #[test]
    fn silence_is_zero() {
        let mut a = Analyzer::new();
        let f = a.analyze(&vec![0.0; LEN]);
        assert_eq!(f.rms_db, -100.0);
        assert_eq!(f.flux, 0.0);
        assert_eq!(f.voice, 0.0);
        // Very quiet noise is still below the gate.
        let f = a.analyze(&noise(0.0002, LEN, 1));
        assert_eq!((f.flux, f.voice), (0.0, 0.0));
    }

    #[test]
    fn rms_matches_theory() {
        let mut a = Analyzer::new();
        let f = a.analyze(&sine(1000.0, 0.5, LEN));
        assert!((f.rms_db - -9.03).abs() < 0.1, "{}", f.rms_db);
        assert!((rms_db(&vec![1.0; 100]) - 0.0).abs() < 1e-3);
        assert_eq!(rms_db(&[]), -100.0);
    }

    #[test]
    fn steady_tone_has_no_flux_and_is_not_voice() {
        let mut a = Analyzer::new();
        let f = a.analyze(&sine(440.0, 0.3, LEN));
        assert!(f.flux < 0.05, "flux {}", f.flux);
        assert!(f.voice < 0.2, "voice {}", f.voice);
    }

    #[test]
    fn onset_has_high_flux() {
        let mut a = Analyzer::new();
        let mut x = vec![0.0f32; LEN];
        let burst = noise(0.5, 3000, 7);
        x[9000..].copy_from_slice(&burst);
        let f = a.analyze(&x);
        assert!(f.flux > 0.6, "flux {}", f.flux);
        // The same noise throughout is steady.
        let f = a.analyze(&noise(0.5, LEN, 7));
        assert!(f.flux < 0.3, "steady flux {}", f.flux);
    }

    #[test]
    fn vowel_is_voice_and_noise_is_not() {
        let mut a = Analyzer::new();
        for f0 in [110.0, 140.0, 210.0] {
            let f = a.analyze(&vowel(f0, 0.3, LEN));
            assert!(f.voice > 0.5, "f0 {f0} voice {}", f.voice);
        }
        let f = a.analyze(&noise(0.3, LEN, 3));
        assert!(f.voice < 0.2, "noise voice {}", f.voice);
        // High tone outside the speech band.
        let f = a.analyze(&sine(7000.0, 0.3, LEN));
        assert!(f.voice < 0.1, "7k voice {}", f.voice);
    }

    #[test]
    fn short_window_does_not_panic() {
        let mut a = Analyzer::new();
        let _ = a.analyze(&sine(300.0, 0.5, 100));
        let _ = a.analyze(&[]);
    }

    #[test]
    fn band_edges_are_strictly_increasing() {
        let e = band_edges();
        assert_eq!(e.len(), BANDS + 1);
        assert!(e.windows(2).all(|w| w[0] < w[1]));
        assert_eq!(*e.last().unwrap(), BINS);
    }
}
