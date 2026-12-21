//! Minimal safe `.zip` extraction for update packages: central directory only (no ZIP64),
//! stored and deflate, CRC-32 checked, entry names vetted by `wf_import::safe_rel_path`,
//! links and encrypted entries refused, size and entry caps.

use std::fs;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use crate::Error;

const MAX_ENTRIES: usize = 10_000;
const MAX_TOTAL: u64 = 1 << 30;

fn err(s: impl Into<String>) -> Error {
    Error::Archive(s.into())
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]])
}

pub fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// Extracts `zip` into `dest` (created; must not already hold files).
pub fn extract(zip: &Path, dest: &Path) -> Result<(), Error> {
    let mut f = fs::File::open(zip)?;
    let len = f.metadata()?.len();
    let tail_len = len.min(65_557);
    f.seek(SeekFrom::Start(len - tail_len))?;
    let mut tail = vec![0u8; tail_len as usize];
    f.read_exact(&mut tail)?;
    let eocd = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| u32_at(&tail, i) == 0x0605_4b50)
        .ok_or_else(|| err("no end of central directory"))?;
    let count = usize::from(u16_at(&tail, eocd + 10));
    let cd_size = u64::from(u32_at(&tail, eocd + 12));
    let cd_off = u64::from(u32_at(&tail, eocd + 16));
    if count > MAX_ENTRIES || cd_off.saturating_add(cd_size) > len {
        return Err(err("bad central directory"));
    }
    f.seek(SeekFrom::Start(cd_off))?;
    let mut cd = vec![0u8; cd_size as usize];
    f.read_exact(&mut cd)?;

    fs::create_dir_all(dest)?;
    let mut total = 0u64;
    let mut p = 0usize;
    for _ in 0..count {
        if p + 46 > cd.len() || u32_at(&cd, p) != 0x0201_4b50 {
            return Err(err("bad central directory entry"));
        }
        let made_by_unix = cd[p + 5] == 3;
        let flags = u16_at(&cd, p + 8);
        let method = u16_at(&cd, p + 10);
        let crc = u32_at(&cd, p + 16);
        let packed = u64::from(u32_at(&cd, p + 20));
        let size = u64::from(u32_at(&cd, p + 24));
        let (nl, xl, cl) = (
            usize::from(u16_at(&cd, p + 28)),
            usize::from(u16_at(&cd, p + 30)),
            usize::from(u16_at(&cd, p + 32)),
        );
        let attrs = u32_at(&cd, p + 38);
        let offset = u64::from(u32_at(&cd, p + 42));
        let name_bytes = cd
            .get(p + 46..p + 46 + nl)
            .ok_or_else(|| err("truncated name"))?;
        let name = String::from_utf8_lossy(name_bytes).into_owned();
        p += 46 + nl + xl + cl;

        if [packed, size, offset].contains(&0xFFFF_FFFF) {
            return Err(err("ZIP64 not supported in update packages"));
        }
        if flags & 1 != 0 {
            return Err(err(format!("{name}: encrypted")));
        }
        if made_by_unix && (attrs >> 16) & 0o170000 == 0o120000 {
            return Err(err(format!("{name}: symbolic link")));
        }
        let rel = match wf_import::safe_rel_path(&name) {
            Ok(Some(r)) => r,
            Ok(None) => continue,
            Err(e) => return Err(err(e.to_string())),
        };
        let out = dest.join(&rel);
        if name.ends_with('/') || name.ends_with('\\') {
            fs::create_dir_all(&out)?;
            continue;
        }
        total = total.saturating_add(size);
        if total > MAX_TOTAL || packed > len {
            return Err(Error::TooLarge);
        }

        f.seek(SeekFrom::Start(offset))?;
        let mut local = [0u8; 30];
        f.read_exact(&mut local)?;
        if u32_at(&local, 0) != 0x0403_4b50 {
            return Err(err(format!("{name}: bad local header")));
        }
        let skip = i64::from(u16_at(&local, 26)) + i64::from(u16_at(&local, 28));
        f.seek(SeekFrom::Current(skip))?;
        let mut raw = vec![0u8; packed as usize];
        f.read_exact(&mut raw)?;
        let data = match method {
            0 if packed == size => raw,
            8 => miniz_oxide::inflate::decompress_to_vec_with_limit(&raw, size as usize)
                .map_err(|_| err(format!("{name}: bad deflate data")))?,
            _ => return Err(err(format!("{name}: unsupported compression {method}"))),
        };
        if data.len() as u64 != size || crc32(&data) != crc {
            return Err(err(format!("{name}: size or CRC mismatch")));
        }
        if let Some(parent) = out.parent() {
            fs::create_dir_all(parent)?;
        }
        // create_new: a duplicate entry name must not overwrite an earlier one.
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&out)
            .and_then(|mut w| std::io::Write::write_all(&mut w, &data))
            .map_err(|e| err(format!("{name}: {e}")))?;
    }
    Ok(())
}

/// If `dir` holds exactly one folder and nothing else, returns that folder.
pub fn hoist(dir: &Path) -> Result<PathBuf, Error> {
    let entries: Vec<_> = fs::read_dir(dir)?.collect::<Result<_, _>>()?;
    match &entries[..] {
        [only] if only.file_type()?.is_dir() => Ok(only.path()),
        _ => Ok(dir.to_path_buf()),
    }
}
