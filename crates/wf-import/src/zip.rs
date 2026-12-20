//! A small `.zip` reader: central directory (with ZIP64), stored and deflate
//! entries, CRC-32 checks. Sizes come from the central directory, so entries
//! written with data descriptors read the same as any other.

use std::fs::{self, File};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use miniz_oxide::inflate::stream::{InflateState, inflate};
use miniz_oxide::{DataFormat, MZFlush, MZStatus};

use crate::{ImportError, Limits, create_entry_file, safe_rel_path};

const EOCD_SIG: u32 = 0x0605_4b50;
const ZIP64_LOCATOR_SIG: u32 = 0x0706_4b50;
const ZIP64_EOCD_SIG: u32 = 0x0606_4b50;
const CENTRAL_SIG: u32 = 0x0201_4b50;
const LOCAL_SIG: u32 = 0x0403_4b50;
/// Entries smaller than this may have any ratio (a blank image packs well).
const RATIO_FLOOR: u64 = 1 << 20;
const MAX_DIRECTORY: u64 = 256 << 20;

struct Entry {
    name: String,
    flags: u16,
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64,
    is_dir: bool,
    is_link: bool,
}

pub(crate) fn extract(
    path: &Path,
    dest: &Path,
    limits: &Limits,
    warnings: &mut Vec<String>,
) -> Result<(), ImportError> {
    let mut f = File::open(path)?;
    let len = f.metadata()?.len();
    let entries = read_directory(&mut f, len)?;
    if entries.len() > limits.max_entries {
        return Err(ImportError::TooManyEntries {
            limit: limits.max_entries,
        });
    }

    // Check every entry before writing a single byte.
    let mut plan = Vec::new();
    let mut total = 0u64;
    let mut junk = 0usize;
    for e in entries {
        if e.flags & 1 != 0 {
            return Err(ImportError::Encrypted(e.name));
        }
        if e.is_link {
            return Err(ImportError::Symlink(e.name));
        }
        let Some(rel) = safe_rel_path(&e.name)? else {
            junk += 1;
            continue;
        };
        if !e.is_dir {
            if e.method != 0 && e.method != 8 {
                return Err(ImportError::Unsupported(format!(
                    "{}: compression method {}",
                    e.name, e.method
                )));
            }
            total = total.saturating_add(e.size);
            if total > limits.max_total_bytes {
                return Err(ImportError::TooLarge {
                    limit: limits.max_total_bytes,
                });
            }
            if e.size > RATIO_FLOOR && e.size / e.packed.max(1) > limits.max_ratio {
                return Err(ImportError::Bomb(format!(
                    "{} packs {} bytes into {}",
                    e.name, e.size, e.packed
                )));
            }
            if (e.method == 0 && e.packed != e.size) || e.offset.saturating_add(e.packed) > len {
                return Err(ImportError::Corrupt(format!("{}: bad sizes", e.name)));
            }
        }
        plan.push((rel, e));
    }
    if junk > 0 {
        warnings.push(format!(
            "skipped {junk} junk entries (__MACOSX, ._*, .DS_Store, Thumbs.db)"
        ));
    }

    for (rel, e) in plan {
        if e.is_dir {
            fs::create_dir_all(dest.join(&rel))?;
            continue;
        }
        let Some(out) = create_entry_file(dest, &rel, warnings)? else {
            continue;
        };
        let start = data_start(&mut f, &e)?;
        f.seek(SeekFrom::Start(start))?;
        let mut sink = Sink {
            out: BufWriter::new(out),
            crc: !0,
            written: 0,
            entry: &e,
        };
        let mut src = (&mut f).take(e.packed);
        if e.method == 0 {
            let mut buf = vec![0u8; 64 << 10];
            loop {
                let n = src.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                sink.put(&buf[..n])?;
            }
        } else {
            inflate_into(&mut src, &mut sink)?;
        }
        sink.out.flush()?;
        if sink.written != e.size {
            return Err(ImportError::Corrupt(format!(
                "{}: size does not match the directory",
                e.name
            )));
        }
        if !sink.crc != e.crc {
            return Err(ImportError::Checksum(e.name.clone()));
        }
    }
    Ok(())
}

struct Sink<'a, W: Write> {
    out: W,
    crc: u32,
    written: u64,
    entry: &'a Entry,
}

impl<W: Write> Sink<'_, W> {
    fn put(&mut self, chunk: &[u8]) -> Result<(), ImportError> {
        self.written += chunk.len() as u64;
        if self.written > self.entry.size {
            return Err(ImportError::Bomb(format!(
                "{} unpacks to more than it claims",
                self.entry.name
            )));
        }
        self.crc = crc32_update(self.crc, chunk);
        self.out.write_all(chunk)?;
        Ok(())
    }
}

fn inflate_into<R: Read, W: Write>(src: &mut R, sink: &mut Sink<'_, W>) -> Result<(), ImportError> {
    let mut state = InflateState::new_boxed(DataFormat::Raw);
    let mut input = vec![0u8; 64 << 10];
    let mut output = vec![0u8; 64 << 10];
    let (mut lo, mut hi) = (0, 0);
    loop {
        if lo == hi {
            hi = src.read(&mut input)?;
            lo = 0;
        }
        let r = inflate(&mut state, &input[lo..hi], &mut output, MZFlush::None);
        lo += r.bytes_consumed;
        sink.put(&output[..r.bytes_written])?;
        match r.status {
            Ok(MZStatus::StreamEnd) => return Ok(()),
            Ok(_) if r.bytes_consumed > 0 || r.bytes_written > 0 => {}
            _ => {
                return Err(ImportError::Corrupt(format!(
                    "{}: bad deflate data",
                    sink.entry.name
                )));
            }
        }
    }
}

fn data_start(f: &mut File, e: &Entry) -> Result<u64, ImportError> {
    let mut h = [0u8; 30];
    f.seek(SeekFrom::Start(e.offset))?;
    f.read_exact(&mut h)?;
    if u32_at(&h, 0) != LOCAL_SIG {
        return Err(ImportError::Corrupt(format!(
            "{}: missing local header",
            e.name
        )));
    }
    Ok(e.offset + 30 + u64::from(u16_at(&h, 26)) + u64::from(u16_at(&h, 28)))
}

fn corrupt(what: &str) -> ImportError {
    ImportError::Corrupt(what.to_owned())
}

fn read_at(f: &mut File, pos: u64, len: usize) -> Result<Vec<u8>, ImportError> {
    let mut buf = vec![0u8; len];
    f.seek(SeekFrom::Start(pos))?;
    f.read_exact(&mut buf)
        .map_err(|_| corrupt("unexpected end of file"))?;
    Ok(buf)
}

fn read_directory(f: &mut File, len: u64) -> Result<Vec<Entry>, ImportError> {
    let tail_len = len.min(22 + 0xFFFF);
    let tail_pos = len - tail_len;
    let tail = read_at(f, tail_pos, tail_len as usize)?;
    let at = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| u32_at(&tail, i) == EOCD_SIG)
        .ok_or_else(|| corrupt("not a zip file"))?;
    let eocd = &tail[at..];
    let mut count = u64::from(u16_at(eocd, 10));
    let mut dir_size = u64::from(u32_at(eocd, 12));
    let mut dir_pos = u64::from(u32_at(eocd, 16));

    if count == 0xFFFF || dir_size == 0xFFFF_FFFF || dir_pos == 0xFFFF_FFFF {
        let eocd_pos = tail_pos + at as u64;
        let loc = read_at(
            f,
            eocd_pos
                .checked_sub(20)
                .ok_or_else(|| corrupt("no ZIP64 locator"))?,
            20,
        )?;
        if u32_at(&loc, 0) != ZIP64_LOCATOR_SIG {
            return Err(corrupt("no ZIP64 locator"));
        }
        let rec = read_at(f, u64_at(&loc, 8), 56)?;
        if u32_at(&rec, 0) != ZIP64_EOCD_SIG {
            return Err(corrupt("bad ZIP64 end record"));
        }
        count = u64_at(&rec, 32);
        dir_size = u64_at(&rec, 40);
        dir_pos = u64_at(&rec, 48);
    }
    if dir_size > MAX_DIRECTORY || dir_pos.saturating_add(dir_size) > len {
        return Err(corrupt("central directory out of range"));
    }
    let dir = read_at(f, dir_pos, dir_size as usize)?;

    let mut entries = Vec::new();
    let mut p = 0usize;
    for _ in 0..count {
        let fixed = dir
            .get(p..p + 46)
            .ok_or_else(|| corrupt("central directory truncated"))?;
        if u32_at(fixed, 0) != CENTRAL_SIG {
            return Err(corrupt("bad central directory entry"));
        }
        let made_by = u16_at(fixed, 4);
        let flags = u16_at(fixed, 8);
        let (name_len, extra_len, comment_len) = (
            u16_at(fixed, 28) as usize,
            u16_at(fixed, 30) as usize,
            u16_at(fixed, 32) as usize,
        );
        let attrs = u32_at(fixed, 38);
        let name_end = p + 46 + name_len;
        let extra_end = name_end + extra_len;
        let raw_name = dir
            .get(p + 46..name_end)
            .ok_or_else(|| corrupt("central directory truncated"))?;
        let extra = dir
            .get(name_end..extra_end)
            .ok_or_else(|| corrupt("central directory truncated"))?;

        let name = match std::str::from_utf8(raw_name) {
            Ok(s) => s.to_owned(),
            Err(_) if flags & 0x800 != 0 => return Err(corrupt("entry name is not UTF-8")),
            Err(_) => raw_name.iter().map(|&b| cp437(b)).collect(),
        };
        let mut packed = u64::from(u32_at(fixed, 20));
        let mut size = u64::from(u32_at(fixed, 24));
        let mut offset = u64::from(u32_at(fixed, 42));
        apply_zip64(extra, &mut size, &mut packed, &mut offset)?;

        let unix_mode = if made_by >> 8 == 3 { attrs >> 16 } else { 0 };
        entries.push(Entry {
            is_dir: name.ends_with('/') || name.ends_with('\\'),
            is_link: unix_mode & 0o170000 == 0o120000 || attrs & 0x400 != 0,
            name,
            flags,
            method: u16_at(fixed, 10),
            crc: u32_at(fixed, 16),
            packed,
            size,
            offset,
        });
        p = extra_end + comment_len;
    }
    Ok(entries)
}

/// Replaces 0xFFFFFFFF placeholders with values from the ZIP64 extra field.
fn apply_zip64(
    mut extra: &[u8],
    size: &mut u64,
    packed: &mut u64,
    offset: &mut u64,
) -> Result<(), ImportError> {
    while extra.len() >= 4 {
        let (id, len) = (u16_at(extra, 0), u16_at(extra, 2) as usize);
        let body = extra
            .get(4..4 + len)
            .ok_or_else(|| corrupt("bad extra field"))?;
        if id == 1 {
            let mut vals = body.as_chunks::<8>().0.iter().map(|c| u64::from_le_bytes(*c));
            for field in [size, packed, offset] {
                if *field == 0xFFFF_FFFF {
                    *field = vals
                        .next()
                        .ok_or_else(|| corrupt("short ZIP64 extra field"))?;
                }
            }
            return Ok(());
        }
        extra = &extra[4 + len..];
    }
    Ok(())
}

fn u16_at(b: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([b[i], b[i + 1]])
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    u32::from_le_bytes(b[i..i + 4].try_into().expect("4 bytes"))
}

fn u64_at(b: &[u8], i: usize) -> u64 {
    u64::from_le_bytes(b[i..i + 8].try_into().expect("8 bytes"))
}

/// Old zips without the UTF-8 flag use the DOS code page.
fn cp437(b: u8) -> char {
    const HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜ¢£¥₧ƒáíóúñÑªº¿⌐¬½¼¡«»░▒▓│┤╡╢╖╕╣║╗╝╜╛┐└┴┬├─┼╞╟╚╔╩╦╠═╬╧╨╤╥╙╘╒╓╫╪┘┌█▄▌▐▀αßΓπΣσµτΦΘΩδ∞φε∩≡±≥≤⌠⌡÷≈°∙·√ⁿ²■\u{a0}";
    if b < 0x80 {
        b as char
    } else {
        HIGH.chars().nth(usize::from(b - 0x80)).unwrap_or('_')
    }
}

const CRC_TABLE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
};

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    for &b in data {
        crc = CRC_TABLE[((crc ^ u32::from(b)) & 0xFF) as usize] ^ (crc >> 8);
    }
    crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crc32_matches_reference() {
        assert_eq!(!crc32_update(!0, b"123456789"), 0xCBF4_3926);
    }

    #[test]
    fn cp437_table_is_complete() {
        assert_eq!(cp437(0x80), 'Ç');
        assert_eq!(cp437(0xE1), 'ß');
        assert_eq!(cp437(0xFF), '\u{a0}');
    }
}
