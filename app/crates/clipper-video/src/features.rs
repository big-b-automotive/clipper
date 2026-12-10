//! Pure video-feature math. Operates on a tiny luma thumbnail so it is cheap and testable
//! without a GPU; the GPU side only has to produce the thumbnail.

use clipper_core::types::VideoFeat;

pub const THUMB_W: usize = 64;
pub const THUMB_H: usize = 36;
const BINS: usize = 32;

/// Convert a BGRA thumbnail (row pitch in bytes) to BT.709 luma. Integer math: this runs 4x/s on 2304 px.
pub fn luma_from_bgra(data: &[u8], pitch: usize, w: usize, h: usize, out: &mut Vec<u8>) {
    out.clear();
    for y in 0..h {
        let Some(row) = data.get(y * pitch..y * pitch + w * 4) else {
            break;
        };
        out.extend(row.as_chunks::<4>().0.iter().map(|p| {
            // 0.2126 R + 0.7152 G + 0.0722 B, scaled by 256.
            ((54 * p[2] as u32 + 183 * p[1] as u32 + 19 * p[0] as u32) >> 8) as u8
        }));
    }
}

#[derive(Default)]
pub struct FeatureExtractor {
    prev: Option<Prev>,
}

struct Prev {
    luma: Vec<u8>,
    hist: [f32; BINS],
    mean: f32,
}

fn histogram(luma: &[u8]) -> [f32; BINS] {
    let mut h = [0f32; BINS];
    for &v in luma {
        h[(v as usize * BINS) >> 8] += 1.0;
    }
    let n = luma.len().max(1) as f32;
    h.iter_mut().for_each(|b| *b /= n);
    h
}

impl FeatureExtractor {
    /// All outputs are 0-1. The first sample has no history, so motion/flash/cut are 0.
    pub fn update(&mut self, luma: &[u8]) -> VideoFeat {
        if luma.is_empty() {
            return VideoFeat::default();
        }
        let hist = histogram(luma);
        let mean = luma.iter().map(|&v| v as u32).sum::<u32>() as f32 / (luma.len() as f32 * 255.0);
        let mut feat = VideoFeat {
            luma: mean,
            ..Default::default()
        };
        if let Some(p) = &self.prev
            && p.luma.len() == luma.len()
        {
            let sad: u32 = luma
                .iter()
                .zip(&p.luma)
                .map(|(&a, &b)| a.abs_diff(b) as u32)
                .sum();
            feat.motion = sad as f32 / (luma.len() as f32 * 255.0);
            // A rise of half the full range already counts as a full flash.
            feat.flash = ((mean - p.mean) * 2.0).clamp(0.0, 1.0);
            // Total variation distance between histograms.
            feat.cut = (0.5
                * hist
                    .iter()
                    .zip(&p.hist)
                    .map(|(a, b)| (a - b).abs())
                    .sum::<f32>())
            .clamp(0.0, 1.0);
        }
        let mut buf = self.prev.take().map(|p| p.luma).unwrap_or_default();
        buf.clear();
        buf.extend_from_slice(luma);
        self.prev = Some(Prev {
            luma: buf,
            hist,
            mean,
        });
        feat
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flat(v: u8) -> Vec<u8> {
        vec![v; THUMB_W * THUMB_H]
    }

    #[test]
    fn first_sample_has_no_history() {
        let f = FeatureExtractor::default().update(&flat(128));
        assert!((f.luma - 128.0 / 255.0).abs() < 1e-4);
        assert_eq!((f.motion, f.flash, f.cut), (0.0, 0.0, 0.0));
    }

    #[test]
    fn identical_frames_are_still() {
        let mut e = FeatureExtractor::default();
        e.update(&flat(90));
        let f = e.update(&flat(90));
        assert_eq!((f.motion, f.flash, f.cut), (0.0, 0.0, 0.0));
    }

    #[test]
    fn black_to_white_is_a_flash_and_a_cut() {
        let mut e = FeatureExtractor::default();
        e.update(&flat(0));
        let f = e.update(&flat(255));
        assert_eq!(f.motion, 1.0);
        assert_eq!(f.flash, 1.0);
        assert!((f.cut - 1.0).abs() < 1e-4);
    }

    #[test]
    fn darkening_is_motion_but_not_flash() {
        let mut e = FeatureExtractor::default();
        e.update(&flat(200));
        let f = e.update(&flat(100));
        assert!(f.motion > 0.3);
        assert_eq!(f.flash, 0.0);
    }

    #[test]
    fn small_brightness_shift_is_motion_without_a_cut() {
        let mut e = FeatureExtractor::default();
        e.update(&flat(100));
        let f = e.update(&flat(103));
        assert!(f.motion > 0.0 && f.motion < 0.02);
        // Same histogram bin, so no cut.
        assert_eq!(f.cut, 0.0);
    }

    #[test]
    fn luma_conversion_matches_bt709() {
        // B, G, R, A for pure red, green, blue, white.
        let px = [
            0, 0, 255, 255, 0, 255, 0, 255, 255, 0, 0, 255, 255, 255, 255, 255,
        ];
        let mut out = Vec::new();
        luma_from_bgra(&px, 16, 4, 1, &mut out);
        assert_eq!(out, vec![53, 182, 18, 255]);
    }

    #[test]
    fn luma_respects_row_pitch() {
        let mut data = vec![0u8; 32];
        data[16..20].copy_from_slice(&[255, 255, 255, 255]); // second row, padded pitch 16
        let mut out = Vec::new();
        luma_from_bgra(&data, 16, 1, 2, &mut out);
        assert_eq!(out, vec![0, 255]);
    }
}
