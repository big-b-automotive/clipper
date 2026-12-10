//! Synthesized sounds played by our own process. The audio crate excludes our process from
//! capture, so neither sound can end up in a clip.

use std::sync::OnceLock;
use windows::{
    Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT},
    core::PCWSTR,
};

const RATE: u32 = 44_100;

/// A soft note: sine plus a quiet octave, with a short attack and exponential decay so there
/// is no click and no harsh edge.
fn note(out: &mut Vec<f32>, start: usize, freq: f32, len_s: f32, amp: f32) {
    let n = (len_s * RATE as f32) as usize;
    if out.len() < start + n {
        out.resize(start + n, 0.0);
    }
    for i in 0..n {
        let t = i as f32 / RATE as f32;
        let attack = (t / 0.008).min(1.0);
        let env = attack * (-t * 9.0).exp();
        let ph = std::f32::consts::TAU * freq * t;
        out[start + i] += amp * env * (ph.sin() + 0.18 * (2.0 * ph).sin());
    }
}

fn wav(samples: &[f32]) -> Vec<u8> {
    let data_len = (samples.len() * 2) as u32;
    let mut b = Vec::with_capacity(44 + data_len as usize);
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&((s.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    b
}

pub fn chime_wav() -> Vec<u8> {
    let mut s = Vec::new();
    // E5 then B5: a rising fifth reads as "done" without being shrill.
    note(&mut s, 0, 659.25, 0.40, 0.22);
    note(&mut s, (0.09 * RATE as f32) as usize, 987.77, 0.45, 0.20);
    wav(&s)
}

pub fn tick_wav() -> Vec<u8> {
    let mut s = Vec::new();
    note(&mut s, 0, 1760.0, 0.06, 0.07);
    wav(&s)
}

fn play(bytes: &'static [u8]) {
    // SAFETY: SND_MEMORY|SND_ASYNC needs the buffer to stay valid while playing; it is a
    // `'static` OnceLock value.
    unsafe {
        let _ = PlaySoundW(
            PCWSTR(bytes.as_ptr().cast()),
            None,
            SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
        );
    }
}

pub fn play_chime() {
    static W: OnceLock<Vec<u8>> = OnceLock::new();
    play(W.get_or_init(chime_wav));
}

pub fn play_tick() {
    static W: OnceLock<Vec<u8>> = OnceLock::new();
    play(W.get_or_init(tick_wav));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wav_is_well_formed_and_quiet() {
        let w = chime_wav();
        assert_eq!(&w[..4], b"RIFF");
        let len = u32::from_le_bytes([w[40], w[41], w[42], w[43]]) as usize;
        assert_eq!(w.len(), 44 + len);
        let peak = w[44..]
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| i16::from_le_bytes([c[0], c[1]]).unsigned_abs())
            .max()
            .unwrap_or(0);
        assert!(peak > 2000 && peak < 16000, "peak {peak}");
    }
}
