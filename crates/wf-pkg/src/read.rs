//! Bounds-checked little-endian reader shared by every format.

use crate::{AssetError, Result};

pub(crate) struct Bytes<'a> {
    data: &'a [u8],
    pub pos: usize,
}

impl<'a> Bytes<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, pos: 0 }
    }

    pub fn at(data: &'a [u8], pos: usize) -> Self {
        Self { data, pos }
    }

    pub fn left(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    pub fn rest(&self) -> &'a [u8] {
        &self.data[self.pos.min(self.data.len())..]
    }

    pub fn take(&mut self, n: usize, what: &'static str) -> Result<&'a [u8]> {
        if n > self.left() {
            return Err(AssetError::Truncated { what, offset: self.data.len() });
        }
        let s = &self.data[self.pos..self.pos + n];
        self.pos += n;
        Ok(s)
    }

    pub fn u8(&mut self, what: &'static str) -> Result<u8> {
        Ok(self.take(1, what)?[0])
    }

    pub fn u16(&mut self, what: &'static str) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2, what)?.try_into().unwrap()))
    }

    pub fn u32(&mut self, what: &'static str) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4, what)?.try_into().unwrap()))
    }

    pub fn i32(&mut self, what: &'static str) -> Result<i32> {
        Ok(self.u32(what)? as i32)
    }

    pub fn f32(&mut self, what: &'static str) -> Result<f32> {
        Ok(f32::from_bits(self.u32(what)?))
    }

    pub fn floats<const N: usize>(&mut self, what: &'static str) -> Result<[f32; N]> {
        let mut out = [0.0; N];
        for v in &mut out {
            *v = self.f32(what)?;
        }
        Ok(out)
    }

    /// A length read from the file, checked against what is actually left.
    pub fn len(&mut self, what: &'static str) -> Result<usize> {
        let n = self.u32(what)? as usize;
        if n > self.left() {
            return Err(AssetError::Truncated { what, offset: self.data.len() });
        }
        Ok(n)
    }

    /// NUL-terminated UTF-8 (lossy) string.
    pub fn cstr(&mut self, what: &'static str) -> Result<String> {
        let rest = self.rest();
        let end = rest
            .iter()
            .position(|&b| b == 0)
            .ok_or(AssetError::Truncated { what, offset: self.data.len() })?;
        self.pos += end + 1;
        Ok(String::from_utf8_lossy(&rest[..end]).into_owned())
    }

    /// The next 8-character section tag (`XXXXnnnn\0`) without consuming it.
    pub fn peek_tag(&self) -> Option<[u8; 8]> {
        let r = self.rest();
        (r.len() >= 9 && r[8] == 0).then(|| r[..8].try_into().unwrap())
    }
}

/// Splits a tag like `TEXB0003` into (`TEXB`, 3). `None` if the suffix is not 4 digits.
pub(crate) fn split_tag(tag: &[u8; 8]) -> Option<(&[u8], u32)> {
    let digits = &tag[4..];
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let n = digits.iter().fold(0u32, |n, d| n * 10 + u32::from(d - b'0'));
    Some((&tag[..4], n))
}

pub(crate) fn show(tag: &[u8]) -> String {
    String::from_utf8_lossy(tag).into_owned()
}

/// Reads a tag and checks its 4-letter family; returns the numeric version.
pub(crate) fn expect_tag(b: &mut Bytes, family: &'static str, max: u32) -> Result<u32> {
    let start = b.pos;
    let raw = b.take(9.min(b.left()), family)?;
    let tag: Option<[u8; 8]> = (raw.len() == 9 && raw[8] == 0).then(|| raw[..8].try_into().unwrap());
    let parsed = tag.as_ref().and_then(split_tag);
    match parsed {
        Some((fam, v)) if fam == family.as_bytes() => {
            if v == 0 || v > max {
                Err(AssetError::UnsupportedVersion { tag: show(&tag.unwrap()) })
            } else {
                Ok(v)
            }
        }
        _ => {
            b.pos = start;
            Err(AssetError::BadMagic { expected: family, found: show(&raw[..raw.len().min(8)]) })
        }
    }
}
