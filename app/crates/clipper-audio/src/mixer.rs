//! Timeline mixing. Pure: no Windows, no threads, no clock.
//!
//! Every source writes samples at positions on a shared timeline (frames at 48 kHz since
//! the recorder started). The mixer thread asks each source for exactly one 100 ms slot at a
//! time, so a source that is silent, late or absent just contributes zeros and the output
//! stays continuous. That is the only way to get silence right for process loopback, which
//! produces no packets at all while the process is quiet.

use clipper_core::types::SAMPLE_RATE;

pub const RATE: i64 = SAMPLE_RATE as i64;
pub const CHUNK_US: i64 = 100_000;
pub const CHUNK_FRAMES: usize = (RATE * CHUNK_US / 1_000_000) as usize;
/// A source whose timestamps disagree with its own sample count by more than this is
/// re-aligned. Below it, sample count wins, which keeps capture jitter from becoming
/// glitches while still bounding long-term clock drift.
pub const RESYNC_FRAMES: i64 = RATE * 40 / 1000;

/// Microseconds to timeline frames, rounded to nearest.
pub fn us_to_frames(us: i64) -> i64 {
    (us * RATE + 500_000).div_euclid(1_000_000)
}

pub fn frames_to_us(frames: i64) -> i64 {
    frames * 1_000_000 / RATE
}

/// Samples of one source, interleaved, on the track's channel layout.
pub struct SourceBuf {
    channels: usize,
    /// Timeline frame of `data[0]`. Everything before it was already mixed.
    base: i64,
    data: Vec<f32>,
    /// Where the next packet should start if the source is continuous.
    next: Option<i64>,
    pub resyncs: u32,
}

impl SourceBuf {
    pub fn new(channels: usize, start_frame: i64) -> Self {
        Self {
            channels,
            base: start_frame,
            data: Vec::new(),
            next: None,
            resyncs: 0,
        }
    }

    /// Adds a packet whose first frame was captured at `ts_frame` on the timeline.
    pub fn push(&mut self, ts_frame: i64, samples: &[f32]) {
        let frames = (samples.len() / self.channels) as i64;
        if frames == 0 {
            return;
        }
        let pos = match self.next {
            Some(n) if (ts_frame - n).abs() <= RESYNC_FRAMES => n,
            Some(_) => {
                self.resyncs += 1;
                ts_frame
            }
            None => ts_frame,
        };
        self.next = Some(pos + frames);
        self.write_at(pos, samples);
    }

    fn write_at(&mut self, pos: i64, samples: &[f32]) {
        let ch = self.channels;
        let mut pos = pos;
        let mut samples = samples;
        if pos < self.base {
            // Too late: that part of the timeline was already mixed.
            let skip = ((self.base - pos) as usize).min(samples.len() / ch);
            samples = &samples[skip * ch..];
            pos = self.base;
        }
        if samples.is_empty() {
            return;
        }
        let off = (pos - self.base) as usize * ch;
        // Cap how far ahead a bogus timestamp can make us allocate (10 s).
        if off > (RATE as usize) * 10 * ch {
            return;
        }
        let need = off + samples.len();
        if self.data.len() < need {
            self.data.resize(need, 0.0);
        }
        self.data[off..need].copy_from_slice(samples);
    }

    /// Removes and returns frames `[from, from + frames)`, zero-filled where nothing arrived.
    /// Anything before `from + frames` is discarded.
    pub fn take(&mut self, from: i64, frames: usize) -> Vec<f32> {
        let ch = self.channels;
        let mut out = vec![0.0f32; frames * ch];
        if from < self.base {
            // Caller asked for something already consumed: leave zeros, keep the buffer.
            return out;
        }
        let skip = (from - self.base) as usize * ch;
        if skip < self.data.len() {
            let avail = (self.data.len() - skip).min(out.len());
            out[..avail].copy_from_slice(&self.data[skip..skip + avail]);
        }
        let consumed = (skip + out.len()).min(self.data.len());
        self.data.drain(..consumed);
        self.base = from + frames as i64;
        out
    }

    pub fn buffered_frames(&self) -> usize {
        self.data.len() / self.channels
    }
}

/// Smooth limiter: identity up to the knee, then a tanh shoulder approaching 1.
/// A lone source below the knee passes bit-exact, so mixing only colours loud overlaps.
pub fn soft_clip(x: f32) -> f32 {
    const KNEE: f32 = 0.8;
    let a = x.abs();
    if a <= KNEE {
        x
    } else {
        x.signum() * (KNEE + (1.0 - KNEE) * ((a - KNEE) / (1.0 - KNEE)).tanh())
    }
}

pub fn to_i16(x: f32) -> i16 {
    (x * 32767.0).round().clamp(-32768.0, 32767.0) as i16
}

/// Sums equal-length interleaved buffers and returns s16le bytes.
pub fn mix_to_pcm(parts: &[Vec<f32>], len: usize) -> (Vec<u8>, Vec<f32>) {
    let mut sum = vec![0.0f32; len];
    for p in parts {
        for (d, s) in sum.iter_mut().zip(p) {
            *d += *s;
        }
    }
    let mut bytes = Vec::with_capacity(len * 2);
    for s in sum.iter_mut() {
        *s = soft_clip(*s);
        bytes.extend_from_slice(&to_i16(*s).to_le_bytes());
    }
    (bytes, sum)
}

/// Builds exactly `start..end` of PCM from chunks (each `t` and 16-bit LE data), padding with
/// silence. Chunks may start before `start` or end after `end`.
pub fn assemble(
    chunks: &[(i64, &[u8])],
    channels: usize,
    start: i64,
    end: i64,
) -> Result<Vec<u8>, String> {
    if end < start {
        return Err(format!("end {end} before start {start}"));
    }
    let bpf = channels * 2;
    let total = us_to_frames(end - start) as usize;
    if total > (RATE as usize) * 600 {
        return Err("snapshot longer than 10 minutes".into());
    }
    let mut out = vec![0u8; total * bpf];
    for (t, data) in chunks {
        let first = us_to_frames(*t - start);
        let n = (data.len() / bpf) as i64;
        // Copy the overlap of [first, first+n) with [0, total).
        let lo = first.max(0);
        let hi = (first + n).min(total as i64);
        if lo >= hi {
            continue;
        }
        let src = ((lo - first) as usize) * bpf;
        let dst = (lo as usize) * bpf;
        let len = ((hi - lo) as usize) * bpf;
        out[dst..dst + len].copy_from_slice(&data[src..src + len]);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contiguous_packets_ignore_small_timestamp_jitter() {
        let mut s = SourceBuf::new(1, 0);
        s.push(0, &[1.0; 480]);
        // 10 ms late timestamp is inside tolerance, so the data stays contiguous.
        s.push(480 + 480, &[2.0; 480]);
        let out = s.take(0, 960);
        assert!(out[..480].iter().all(|&v| v == 1.0));
        assert!(out[480..].iter().all(|&v| v == 2.0));
        assert_eq!(s.resyncs, 0);
    }

    #[test]
    fn gap_is_silence_and_resyncs() {
        let mut s = SourceBuf::new(1, 0);
        s.push(0, &[1.0; 480]);
        // 1 s gap: far beyond tolerance.
        s.push(48_000, &[2.0; 480]);
        assert_eq!(s.resyncs, 1);
        let out = s.take(0, 48_480);
        assert!(out[..480].iter().all(|&v| v == 1.0));
        assert!(out[480..48_000].iter().all(|&v| v == 0.0));
        assert!(out[48_000..].iter().all(|&v| v == 2.0));
        assert_eq!(s.buffered_frames(), 0);
    }

    #[test]
    fn source_running_ahead_is_realigned_by_overwrite() {
        let mut s = SourceBuf::new(1, 0);
        s.push(0, &[1.0; 4800]);
        // Timestamp says 100 ms earlier than our count: resync to the timestamp.
        s.push(0, &[3.0; 480]);
        assert_eq!(s.resyncs, 1);
        let out = s.take(0, 4800);
        assert!(out[..480].iter().all(|&v| v == 3.0));
        assert!(out[480..].iter().all(|&v| v == 1.0));
    }

    #[test]
    fn late_data_is_dropped_not_misplaced() {
        let mut s = SourceBuf::new(1, 0);
        let _ = s.take(0, 4800);
        // Packet for frames 4000..5000 arrives after 0..4800 was mixed: keep only 4800..5000.
        s.push(4000, &(0..1000).map(|i| i as f32).collect::<Vec<_>>());
        let out = s.take(4800, 200);
        assert_eq!(out[0], 800.0);
        assert_eq!(out[199], 999.0);
    }

    #[test]
    fn take_without_data_is_zeros_and_advances() {
        let mut s = SourceBuf::new(2, 0);
        let a = s.take(0, 100);
        assert_eq!(a.len(), 200);
        assert!(a.iter().all(|&v| v == 0.0));
        s.push(100, &[0.5; 20]);
        let b = s.take(100, 10);
        assert!(b.iter().all(|&v| v == 0.5));
    }

    #[test]
    fn slow_drift_is_corrected_within_tolerance_band() {
        // Device clock 0.1 % slow: timestamps fall behind the sample count by 10 ms per
        // 10 s. 20 s is inside tolerance; by 220 s a handful of resyncs have fixed it.
        let mut s = SourceBuf::new(1, 0);
        let mut ts = 0.0f64;
        for _ in 0..2000 {
            s.push(ts.round() as i64, &[0.1; 480]);
            ts += 480.0 * 0.999;
        }
        assert_eq!(s.resyncs, 0, "drift below tolerance should not resync");
        for _ in 0..20_000 {
            s.push(ts.round() as i64, &[0.1; 480]);
            ts += 480.0 * 0.999;
        }
        assert!((3..30).contains(&s.resyncs), "{}", s.resyncs);
    }

    #[test]
    fn soft_clip_properties() {
        assert_eq!(soft_clip(0.5), 0.5);
        assert_eq!(soft_clip(-0.8), -0.8);
        assert!(soft_clip(1.5) < 1.0 && soft_clip(1.5) > 0.8);
        assert!(soft_clip(100.0) <= 1.0);
        assert_eq!(soft_clip(-2.0), -soft_clip(2.0));
        // Monotonic.
        let mut prev = -2.0;
        let mut x = -3.0f32;
        while x < 3.0 {
            let y = soft_clip(x);
            assert!(y >= prev);
            prev = y;
            x += 0.01;
        }
    }

    #[test]
    fn mix_sums_and_clips() {
        let (bytes, _) = mix_to_pcm(&[vec![0.5, 0.9], vec![0.25, 0.9]], 2);
        let a = i16::from_le_bytes([bytes[0], bytes[1]]);
        let b = i16::from_le_bytes([bytes[2], bytes[3]]);
        assert_eq!(a, to_i16(0.75));
        assert!(b < 32767 && b > to_i16(0.9));
    }

    #[test]
    fn assemble_pads_and_trims_exactly() {
        let c0: Vec<u8> = (0..4800).flat_map(|_| 1000i16.to_le_bytes()).collect();
        let c1: Vec<u8> = (0..4800).flat_map(|_| 2000i16.to_le_bytes()).collect();
        let chunks = [(1_000_000, c0.as_slice()), (1_100_000, c1.as_slice())];
        // Starts 50 ms before the first chunk and ends 50 ms after the second.
        let pcm = assemble(&chunks, 1, 950_000, 1_250_000).unwrap();
        assert_eq!(pcm.len(), 14_400 * 2);
        let s = |i: usize| i16::from_le_bytes([pcm[i * 2], pcm[i * 2 + 1]]);
        assert_eq!(s(0), 0);
        assert_eq!(s(2399), 0);
        assert_eq!(s(2400), 1000);
        assert_eq!(s(2400 + 4799), 1000);
        assert_eq!(s(2400 + 4800), 2000);
        assert_eq!(s(2400 + 9599), 2000);
        assert_eq!(s(2400 + 9600), 0);
        // Window inside one chunk.
        let pcm = assemble(&chunks, 1, 1_020_000, 1_030_000).unwrap();
        assert_eq!(pcm.len(), 480 * 2);
        assert!(
            pcm.chunks(2)
                .all(|b| i16::from_le_bytes([b[0], b[1]]) == 1000)
        );
        // Stereo length.
        assert_eq!(assemble(&[], 2, 0, 1_000_000).unwrap().len(), 48_000 * 4);
        assert!(assemble(&[], 2, 10, 5).is_err());
        assert_eq!(assemble(&[], 1, 5, 5).unwrap().len(), 0);
    }
}
