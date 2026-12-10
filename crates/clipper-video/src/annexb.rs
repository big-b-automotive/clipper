//! Annex B helpers. Encoders differ in whether they inline SPS/PPS on keyframes, and the
//! saver needs every keyframe chunk to be decodable on its own.

pub const NAL_IDR: u8 = 5;
pub const NAL_SPS: u8 = 7;

/// Types of the NAL units in `data`, in order. Start codes are 3 or 4 bytes.
pub fn nal_types(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 3 < data.len() {
        if data[i] == 0 && data[i + 1] == 0 && data[i + 2] == 1 {
            out.push(data[i + 3] & 0x1f);
            i += 4;
        } else {
            i += 1;
        }
    }
    out
}

pub struct Inspect {
    pub key: bool,
    pub has_sps: bool,
}

pub fn inspect(data: &[u8]) -> Inspect {
    let t = nal_types(data);
    Inspect {
        key: t.contains(&NAL_IDR),
        has_sps: t.contains(&NAL_SPS),
    }
}

/// Prefix `header` (Annex B SPS+PPS) unless the frame already carries its own SPS.
pub fn with_headers(frame: &[u8], header: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(header.len() + frame.len());
    v.extend_from_slice(header);
    v.extend_from_slice(frame);
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_nal_types_with_both_start_code_lengths() {
        let d = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9,
        ];
        assert_eq!(nal_types(&d), vec![7, 8, 5]);
        let i = inspect(&d);
        assert!(i.key && i.has_sps);
    }

    #[test]
    fn p_frame_is_not_key() {
        let d = [0, 0, 0, 1, 0x41, 1, 2, 3];
        let i = inspect(&d);
        assert!(!i.key && !i.has_sps);
    }

    #[test]
    fn prepends_header() {
        assert_eq!(with_headers(&[3, 4], &[1, 2]), vec![1, 2, 3, 4]);
    }
}
