//! Software decoders for BC1 (DXT1), BC2 (DXT3) and BC3 (DXT5) to RGBA8.
//!
//! The GPU path uploads blocks directly; these exist for previews, tests and fallback.

use crate::{AssetError, Result};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Block {
    Bc1,
    Bc2,
    Bc3,
}

impl Block {
    pub fn bytes_per_block(self) -> usize {
        if self == Block::Bc1 { 8 } else { 16 }
    }

    /// Bytes needed for a `width`×`height` surface (partial blocks round up).
    pub fn surface_size(self, width: u32, height: u32) -> usize {
        width.div_ceil(4) as usize * height.div_ceil(4) as usize * self.bytes_per_block()
    }
}

/// Decodes a whole surface to tightly packed RGBA8 (`width * height * 4` bytes).
pub fn decode(kind: Block, data: &[u8], width: u32, height: u32) -> Result<Vec<u8>> {
    let need = kind.surface_size(width, height);
    if data.len() < need {
        return Err(AssetError::Invalid(format!("{kind:?} surface {width}x{height} needs {need} bytes, got {}", data.len())));
    }
    let (w, h) = (width as usize, height as usize);
    let mut out = vec![0u8; w * h * 4];
    let step = kind.bytes_per_block();
    let mut texels = [[0u8; 4]; 16];
    for (n, block) in data[..need].chunks_exact(step).enumerate() {
        let bx = n % w.div_ceil(4) * 4;
        let by = n / w.div_ceil(4) * 4;
        match kind {
            Block::Bc1 => colour_block(block, true, &mut texels),
            Block::Bc2 => {
                colour_block(&block[8..], false, &mut texels);
                for (i, t) in texels.iter_mut().enumerate() {
                    let nib = (block[i / 2] >> (4 * (i % 2))) & 15;
                    t[3] = nib * 17;
                }
            }
            Block::Bc3 => {
                colour_block(&block[8..], false, &mut texels);
                let alpha = alpha_palette(block[0], block[1]);
                let bits = block[2..8].iter().rev().fold(0u64, |acc, &b| acc << 8 | u64::from(b));
                for (i, t) in texels.iter_mut().enumerate() {
                    t[3] = alpha[(bits >> (3 * i)) as usize & 7];
                }
            }
        }
        for (i, t) in texels.iter().enumerate() {
            let (x, y) = (bx + i % 4, by + i / 4);
            if x < w && y < h {
                let at = (y * w + x) * 4;
                out[at..at + 4].copy_from_slice(t);
            }
        }
    }
    Ok(out)
}

fn rgb565(c: u16) -> [u8; 4] {
    let r = (c >> 11) as u8 & 31;
    let g = (c >> 5) as u8 & 63;
    let b = c as u8 & 31;
    [r << 3 | r >> 2, g << 2 | g >> 4, b << 3 | b >> 2, 255]
}

fn mix(a: [u8; 4], b: [u8; 4], wa: u16, wb: u16) -> [u8; 4] {
    let f = |i: usize| ((u16::from(a[i]) * wa + u16::from(b[i]) * wb) / (wa + wb)) as u8;
    [f(0), f(1), f(2), 255]
}

/// 8-byte colour half. BC1 switches to 3 colours + transparent black when c0 <= c1.
fn colour_block(b: &[u8], bc1: bool, out: &mut [[u8; 4]; 16]) {
    let c0 = u16::from_le_bytes([b[0], b[1]]);
    let c1 = u16::from_le_bytes([b[2], b[3]]);
    let (p0, p1) = (rgb565(c0), rgb565(c1));
    let palette = if c0 > c1 || !bc1 {
        [p0, p1, mix(p0, p1, 2, 1), mix(p0, p1, 1, 2)]
    } else {
        [p0, p1, mix(p0, p1, 1, 1), [0, 0, 0, 0]]
    };
    let idx = u32::from_le_bytes([b[4], b[5], b[6], b[7]]);
    for (i, t) in out.iter_mut().enumerate() {
        *t = palette[(idx >> (2 * i)) as usize & 3];
    }
}

fn alpha_palette(a0: u8, a1: u8) -> [u8; 8] {
    let (x, y) = (u16::from(a0), u16::from(a1));
    let lerp = |wa: u16, wb: u16, d: u16| ((x * wa + y * wb) / d) as u8;
    if a0 > a1 {
        [a0, a1, lerp(6, 1, 7), lerp(5, 2, 7), lerp(4, 3, 7), lerp(3, 4, 7), lerp(2, 5, 7), lerp(1, 6, 7)]
    } else {
        [a0, a1, lerp(4, 1, 5), lerp(3, 2, 5), lerp(2, 3, 5), lerp(1, 4, 5), 0, 255]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bc1(c0: u16, c1: u16, idx: u32) -> Vec<u8> {
        let mut b = c0.to_le_bytes().to_vec();
        b.extend(c1.to_le_bytes());
        b.extend(idx.to_le_bytes());
        b
    }

    #[test]
    fn bc1_solid_colour_is_exact() {
        // Pure red, 4-colour mode (c0 > c1), every texel index 0.
        let px = decode(Block::Bc1, &bc1(0xF800, 0x001F, 0), 4, 4).unwrap();
        assert!(px.chunks(4).all(|p| p == [255, 0, 0, 255]));
        // Pure white 0xFFFF expands to 255 exactly.
        let px = decode(Block::Bc1, &bc1(0xFFFF, 0x0000, 0), 4, 4).unwrap();
        assert!(px.chunks(4).all(|p| p == [255, 255, 255, 255]));
    }

    #[test]
    fn bc1_palette_interpolation_and_punch_through() {
        // Indices 0,1,2,3 on the first row.
        let idx = 0b11_10_01_00;
        let px = decode(Block::Bc1, &bc1(0xFFFF, 0x0000, idx), 4, 4).unwrap();
        assert_eq!(&px[0..16], &[255, 255, 255, 255, 0, 0, 0, 255, 170, 170, 170, 255, 85, 85, 85, 255]);
        // c0 <= c1: index 2 is the midpoint, index 3 transparent black.
        let px = decode(Block::Bc1, &bc1(0x0000, 0xFFFF, idx), 4, 4).unwrap();
        assert_eq!(&px[8..16], &[127, 127, 127, 255, 0, 0, 0, 0]);
    }

    #[test]
    fn bc2_uses_explicit_4bit_alpha() {
        let mut block = vec![0u8; 8];
        block[0] = 0xF0; // texel 0 -> 0, texel 1 -> 15
        block[1] = 0x08; // texel 2 -> 8
        block.extend(bc1(0x07E0, 0x07E0, 0)); // green, and c0 == c1 must NOT punch through
        let px = decode(Block::Bc2, &block, 4, 4).unwrap();
        assert_eq!(&px[0..4], &[0, 255, 0, 0]);
        assert_eq!(&px[4..8], &[0, 255, 0, 255]);
        assert_eq!(px[11], 136);
    }

    #[test]
    fn bc3_interpolates_alpha() {
        // a0=255 > a1=0: 8-step ramp. Texel i gets index i (0..7) on the first 8 texels.
        let mut bits = 0u64;
        for i in 0..8u64 {
            bits |= i << (3 * i);
        }
        let mut block = vec![255, 0];
        block.extend(&bits.to_le_bytes()[..6]);
        block.extend(bc1(0x001F, 0x001F, 0)); // blue
        let px = decode(Block::Bc3, &block, 4, 4).unwrap();
        let alphas: Vec<u8> = px.chunks(4).take(8).map(|p| p[3]).collect();
        assert_eq!(alphas, [255, 0, 218, 182, 145, 109, 72, 36]);
        assert_eq!(&px[0..3], &[0, 0, 255]);
        // a0 <= a1: 6-step ramp with explicit 0 and 255 at indices 6 and 7.
        let mut block = vec![0, 255];
        block.extend(&bits.to_le_bytes()[..6]);
        block.extend(bc1(0, 0, 0));
        let px = decode(Block::Bc3, &block, 4, 4).unwrap();
        let alphas: Vec<u8> = px.chunks(4).take(8).map(|p| p[3]).collect();
        assert_eq!(alphas, [0, 255, 51, 102, 153, 204, 0, 255]);
    }

    #[test]
    fn partial_blocks_and_short_input() {
        // 6x2 needs 2 blocks; texels outside the image are dropped.
        let mut data = bc1(0xF800, 0, 0);
        data.extend(bc1(0x001F, 0, 0));
        let px = decode(Block::Bc1, &data, 6, 2).unwrap();
        assert_eq!(px.len(), 6 * 2 * 4);
        assert_eq!(&px[16..20], &[0, 0, 255, 255]);
        assert!(decode(Block::Bc1, &data[..8], 6, 2).is_err());
    }
}
