//! Turning raw device buffers (any common PCM layout) into interleaved stereo f32.

/// How one sample is stored in a device buffer (little endian).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SampleFormat {
    I16,
    /// 24-bit packed in 3 bytes.
    I24,
    /// 32-bit integer; also covers 24-bit-in-32 containers, which are left-justified.
    I32,
    F32,
}

const TAG_PCM: u16 = 1;
const TAG_FLOAT: u16 = 3;
const TAG_EXTENSIBLE: u16 = 0xFFFE;

impl SampleFormat {
    /// Bytes per sample.
    pub fn size(self) -> usize {
        match self {
            Self::I16 => 2,
            Self::I24 => 3,
            Self::I32 | Self::F32 => 4,
        }
    }

    /// Reads the format out of WAVEFORMATEX fields. `extensible_is_float` is only
    /// looked at for WAVE_FORMAT_EXTENSIBLE (is the SubFormat IEEE float?).
    pub fn from_wave(tag: u16, container_bits: u16, extensible_is_float: bool) -> Option<Self> {
        let float = match tag {
            TAG_PCM => false,
            TAG_FLOAT => true,
            TAG_EXTENSIBLE => extensible_is_float,
            _ => return None,
        };
        match (float, container_bits) {
            (true, 32) => Some(Self::F32),
            (false, 16) => Some(Self::I16),
            (false, 24) => Some(Self::I24),
            (false, 32) => Some(Self::I32),
            _ => None,
        }
    }

    fn read(self, b: &[u8]) -> f32 {
        match self {
            Self::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32_768.0,
            Self::I24 => i32::from_le_bytes([0, b[0], b[1], b[2]]) as f32 / 2_147_483_648.0,
            Self::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
            Self::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    }
}

/// Decodes whole frames from `data` and appends them to `out` as interleaved L,R.
///
/// Mono is copied to both sides. With 3+ channels the first two are front
/// left/right and, except for quad (where index 2 is a rear speaker), index 2
/// is the centre speaker and is folded into both sides at half level.
/// A trailing partial frame is ignored.
pub fn append_stereo(data: &[u8], channels: usize, format: SampleFormat, out: &mut Vec<f32>) {
    if channels == 0 {
        return;
    }
    let size = format.size();
    let frame_bytes = channels * size;
    out.reserve(data.len() / frame_bytes * 2);
    for frame in data.chunks_exact(frame_bytes) {
        let ch = |i: usize| format.read(&frame[i * size..]);
        let (l, r) = match channels {
            1 => (ch(0), ch(0)),
            2 | 4 => (ch(0), ch(1)),
            _ => {
                let centre = ch(2) * 0.5;
                (ch(0) + centre, ch(1) + centre)
            }
        };
        out.push(l);
        out.push(r);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn conv(data: &[u8], channels: usize, f: SampleFormat) -> Vec<f32> {
        let mut out = Vec::new();
        append_stereo(data, channels, f, &mut out);
        out
    }

    fn close(a: &[f32], b: &[f32]) {
        assert_eq!(a.len(), b.len(), "{a:?} vs {b:?}");
        for (x, y) in a.iter().zip(b) {
            assert!((x - y).abs() < 1e-4, "{a:?} vs {b:?}");
        }
    }

    #[test]
    fn int16_stereo_and_mono() {
        let mut d = Vec::new();
        d.extend_from_slice(&16_384i16.to_le_bytes());
        d.extend_from_slice(&(-32_768i16).to_le_bytes());
        close(&conv(&d, 2, SampleFormat::I16), &[0.5, -1.0]);
        close(&conv(&d, 1, SampleFormat::I16), &[0.5, 0.5, -1.0, -1.0]);
    }

    #[test]
    fn int24_packed_stereo() {
        // L = +0x400000 (+0.5), R = -0x400000 (-0.5)
        let d = [0x00, 0x00, 0x40, 0x00, 0x00, 0xC0];
        close(&conv(&d, 2, SampleFormat::I24), &[0.5, -0.5]);
        // most negative 24-bit value is exactly -1
        close(&conv(&[0, 0, 0x80], 1, SampleFormat::I24), &[-1.0, -1.0]);
    }

    #[test]
    fn int32_and_24_in_32_container() {
        let mut d = Vec::new();
        d.extend_from_slice(&0x4000_0000i32.to_le_bytes());
        d.extend_from_slice(&(-0x4000_0000i32).to_le_bytes());
        close(&conv(&d, 2, SampleFormat::I32), &[0.5, -0.5]);
        // 24-bit audio left-justified in 32 bits: low byte is padding
        let d = [0x00, 0x00, 0x00, 0x40];
        close(&conv(&d, 1, SampleFormat::I32), &[0.5, 0.5]);
    }

    #[test]
    fn float_stereo_and_partial_frame_dropped() {
        let mut d = Vec::new();
        for v in [0.25f32, -0.75, 0.1] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        close(&conv(&d, 2, SampleFormat::F32), &[0.25, -0.75]);
    }

    #[test]
    fn multichannel_folds_to_stereo() {
        let frame = |vals: &[f32]| vals.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        // 5.1: FL FR FC LFE BL BR
        let d = frame(&[0.2, -0.2, 0.4, 0.9, 0.9, 0.9]);
        close(&conv(&d, 6, SampleFormat::F32), &[0.4, 0.0]);
        // 7.1 too
        let d = frame(&[0.1, 0.3, 0.2, 0.0, 0.0, 0.0, 0.0, 0.0]);
        close(&conv(&d, 8, SampleFormat::F32), &[0.2, 0.4]);
        // quad: FL FR BL BR, no centre
        let d = frame(&[0.1, 0.3, 0.9, 0.9]);
        close(&conv(&d, 4, SampleFormat::F32), &[0.1, 0.3]);
        assert!(conv(&d, 0, SampleFormat::F32).is_empty());
    }

    #[test]
    fn wave_tags_map_to_formats() {
        use SampleFormat::*;
        assert_eq!(SampleFormat::from_wave(TAG_PCM, 16, false), Some(I16));
        assert_eq!(SampleFormat::from_wave(TAG_PCM, 24, false), Some(I24));
        assert_eq!(SampleFormat::from_wave(TAG_PCM, 32, false), Some(I32));
        assert_eq!(SampleFormat::from_wave(TAG_FLOAT, 32, false), Some(F32));
        assert_eq!(SampleFormat::from_wave(TAG_EXTENSIBLE, 32, true), Some(F32));
        assert_eq!(SampleFormat::from_wave(TAG_EXTENSIBLE, 32, false), Some(I32));
        assert_eq!(SampleFormat::from_wave(TAG_EXTENSIBLE, 24, false), Some(I24));
        assert_eq!(SampleFormat::from_wave(TAG_FLOAT, 64, false), None);
        assert_eq!(SampleFormat::from_wave(TAG_PCM, 8, false), None);
        assert_eq!(SampleFormat::from_wave(0x55, 16, false), None);
    }
}
