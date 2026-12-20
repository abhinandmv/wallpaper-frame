//! LZ4 *block* decompression (no frame header), as used for `.tex` mip data.

use crate::{AssetError, Result};

/// Decompresses one LZ4 block whose decoded size is known up front.
pub fn decompress(src: &[u8], decoded_len: usize) -> Result<Vec<u8>> {
    // LZ4 cannot expand more than ~255x; refuse lies before allocating.
    if decoded_len > src.len().saturating_mul(255).saturating_add(16) {
        return Err(AssetError::Lz4("declared size impossible for input"));
    }
    let mut out = Vec::with_capacity(decoded_len);
    let mut i = 0;
    let byte = |i: &mut usize| -> Result<u8> {
        let b = *src.get(*i).ok_or(AssetError::Lz4("input ends inside a sequence"))?;
        *i += 1;
        Ok(b)
    };
    // 4-bit length with 255-byte continuation chain.
    let length = |i: &mut usize, nibble: u8| -> Result<usize> {
        let mut n = usize::from(nibble);
        if nibble == 15 {
            loop {
                let b = byte(i)?;
                n += usize::from(b);
                if b != 255 {
                    break;
                }
            }
        }
        Ok(n)
    };
    while i < src.len() {
        let token = byte(&mut i)?;
        let lit = length(&mut i, token >> 4)?;
        let lits = src.get(i..i + lit).ok_or(AssetError::Lz4("literals run past input"))?;
        if out.len() + lit > decoded_len {
            return Err(AssetError::Lz4("output larger than declared"));
        }
        out.extend_from_slice(lits);
        i += lit;
        if i == src.len() {
            break; // the last sequence has literals only
        }
        let offset = usize::from(byte(&mut i)?) | usize::from(byte(&mut i)?) << 8;
        if offset == 0 || offset > out.len() {
            return Err(AssetError::Lz4("match offset outside output"));
        }
        let len = length(&mut i, token & 15)? + 4;
        if out.len() + len > decoded_len {
            return Err(AssetError::Lz4("output larger than declared"));
        }
        let from = out.len() - offset;
        // Byte-wise so overlapping matches (offset < len) repeat correctly.
        for k in 0..len {
            out.push(out[from + k]);
        }
    }
    if out.len() != decoded_len {
        return Err(AssetError::Lz4("output shorter than declared"));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn literals_only() {
        assert_eq!(decompress(&[0x30, b'a', b'b', b'c'], 3).unwrap(), b"abc");
    }

    #[test]
    fn overlapping_match_repeats_a_run() {
        // "ab" then copy 10 bytes from offset 2, then the 5 mandatory trailing literals.
        let block = [0x26, b'a', b'b', 2, 0, 0x50, b'v', b'w', b'x', b'y', b'z'];
        assert_eq!(decompress(&block, 17).unwrap(), b"ababababababvwxyz");
    }

    #[test]
    fn long_lengths_use_continuation_bytes() {
        // 1 literal, then a match of 4 + 15 + 255 + 10 = 284 bytes.
        let mut block = vec![0x1F, b'z', 1, 0, 255, 10];
        block.extend([0x10, b'!']);
        let out = decompress(&block, 1 + 284 + 1).unwrap();
        assert!(out[..285].iter().all(|&b| b == b'z'));
        assert_eq!(out[285], b'!');
    }

    #[test]
    fn rejects_corrupt_blocks() {
        assert!(decompress(&[0x10, b'a', 5, 0], 10).is_err()); // offset past start
        assert!(decompress(&[0x10, b'a', 0, 0], 10).is_err()); // zero offset
        assert!(decompress(&[0x50, b'a'], 5).is_err()); // literals past input
        assert!(decompress(&[0x30, b'a', b'b', b'c'], 2).is_err()); // too long
        assert!(decompress(&[0x30, b'a', b'b', b'c'], 4).is_err()); // too short
    }
}
