//! `scene.pkg` archives.
//!
//! Layout (little-endian): `u32 len` + `"PKGVnnnn"`, `u32 count`, then `count` records of
//! (`u32 len` + name, `u32 offset`, `u32 size`). File bodies follow the table; offsets are
//! relative to the end of the table. Every known version shares this layout.

use std::collections::HashMap;
use std::path::Path;

use crate::read::{split_tag, Bytes};
use crate::{AssetError, Result};

/// Newest archive version seen in the wild.
pub const NEWEST_VERSION: u32 = 24;

const MAX_TAG_LEN: usize = 32;
const MAX_NAME_LEN: usize = 4096;

/// A file inside an archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Normalised name: forward slashes, no leading slash.
    pub name: String,
    /// Absolute byte range in the archive.
    pub start: usize,
    pub size: usize,
}

/// A parsed archive that owns its bytes.
#[derive(Debug, Clone)]
pub struct Archive {
    pub version: u32,
    entries: Vec<Entry>,
    by_name: HashMap<String, usize>,
    data: Vec<u8>,
}

impl Archive {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::parse(std::fs::read(path)?)
    }

    pub fn parse(data: Vec<u8>) -> Result<Self> {
        let mut b = Bytes::new(&data);
        let tag_len = b.u32("pkg header length")? as usize;
        if tag_len > MAX_TAG_LEN {
            return Err(AssetError::BadMagic { expected: "PKGV", found: format!("header length {tag_len}") });
        }
        let tag = b.take(tag_len, "pkg header")?;
        let version = match <[u8; 8]>::try_from(tag).ok().as_ref().and_then(split_tag) {
            Some((b"PKGV", v)) if (1..=NEWEST_VERSION).contains(&v) => v,
            Some((b"PKGV", _)) => {
                return Err(AssetError::UnsupportedVersion { tag: String::from_utf8_lossy(tag).into() });
            }
            _ => {
                return Err(AssetError::BadMagic { expected: "PKGV", found: String::from_utf8_lossy(tag).into() });
            }
        };
        let count = b.u32("pkg entry count")? as usize;
        // Each record needs at least 12 bytes; reject absurd counts before allocating.
        if count > b.left() / 12 {
            return Err(AssetError::Truncated { what: "pkg entry table", offset: data.len() });
        }
        let mut raw = Vec::with_capacity(count);
        for _ in 0..count {
            let name_len = b.u32("pkg entry name length")? as usize;
            if name_len > MAX_NAME_LEN {
                return Err(AssetError::Invalid(format!("entry name of {name_len} bytes")));
            }
            let name = String::from_utf8_lossy(b.take(name_len, "pkg entry name")?).into_owned();
            let offset = b.u32("pkg entry offset")? as usize;
            let size = b.u32("pkg entry size")? as usize;
            raw.push((name, offset, size));
        }
        let base = b.pos;
        let mut entries = Vec::with_capacity(count);
        let mut by_name = HashMap::with_capacity(count);
        for (name, offset, size) in raw {
            let name = safe_name(&name)?;
            let start = base.checked_add(offset);
            if start.and_then(|s| s.checked_add(size)).is_none_or(|end| end > data.len()) {
                return Err(AssetError::EntryOutOfBounds { name });
            }
            by_name.insert(name.clone(), entries.len());
            entries.push(Entry { name, start: start.unwrap(), size });
        }
        Ok(Self { version, entries, by_name, data })
    }

    pub fn entries(&self) -> &[Entry] {
        &self.entries
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.entries.iter().map(|e| e.name.as_str())
    }

    /// Looks up a file; `\` and `/` are interchangeable and a leading `/` is ignored.
    pub fn get(&self, name: &str) -> Option<&[u8]> {
        let key = name.replace('\\', "/");
        let e = &self.entries[*self.by_name.get(key.trim_start_matches('/'))?];
        Some(&self.data[e.start..e.start + e.size])
    }

    pub fn bytes_of(&self, entry: &Entry) -> &[u8] {
        &self.data[entry.start..entry.start + entry.size]
    }
}

/// Normalises separators and refuses names that could escape a target directory.
fn safe_name(name: &str) -> Result<String> {
    let n = name.replace('\\', "/");
    let bad = n.is_empty()
        || n.starts_with('/')
        || n.contains('\0')
        || n.contains(':')
        || n.split('/').any(|part| part == "..");
    if bad { Err(AssetError::UnsafePath(name.to_string())) } else { Ok(n) }
}

/// Builds archives in memory (used by tests and tools).
#[derive(Debug, Default)]
pub struct ArchiveBuilder {
    files: Vec<(String, Vec<u8>)>,
}

impl ArchiveBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn file(mut self, name: &str, data: impl Into<Vec<u8>>) -> Self {
        self.files.push((name.to_string(), data.into()));
        self
    }

    /// Serialises with the given 4-digit version (written verbatim, not validated).
    pub fn build(&self, version: u32) -> Vec<u8> {
        let tag = format!("PKGV{version:04}");
        let mut out = Vec::new();
        out.extend((tag.len() as u32).to_le_bytes());
        out.extend(tag.as_bytes());
        out.extend((self.files.len() as u32).to_le_bytes());
        let mut offset = 0u32;
        for (name, data) in &self.files {
            out.extend((name.len() as u32).to_le_bytes());
            out.extend(name.as_bytes());
            out.extend(offset.to_le_bytes());
            out.extend((data.len() as u32).to_le_bytes());
            offset += data.len() as u32;
        }
        for (_, data) in &self.files {
            out.extend(data);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_and_reads_back_an_archive() {
        let bytes = ArchiveBuilder::new()
            .file("scene.json", b"{\"objects\":[]}".to_vec())
            .file("materials\\sky.json", b"{}".to_vec())
            .file("empty.bin", Vec::new())
            .build(2);
        let a = Archive::parse(bytes).unwrap();
        assert_eq!(a.version, 2);
        assert_eq!(a.names().collect::<Vec<_>>(), ["scene.json", "materials/sky.json", "empty.bin"]);
        assert_eq!(a.get("scene.json").unwrap(), b"{\"objects\":[]}");
        assert_eq!(a.get("materials\\sky.json").unwrap(), b"{}");
        assert_eq!(a.get("/materials/sky.json").unwrap(), b"{}");
        assert_eq!(a.get("empty.bin").unwrap(), b"");
        assert!(a.get("missing.json").is_none());
    }

    #[test]
    fn accepts_every_known_version() {
        for v in 1..=NEWEST_VERSION {
            let a = Archive::parse(ArchiveBuilder::new().file("a", vec![1]).build(v)).unwrap();
            assert_eq!(a.version, v);
        }
    }

    #[test]
    fn refuses_unknown_versions_and_foreign_headers() {
        let e = Archive::parse(ArchiveBuilder::new().build(9999)).unwrap_err();
        assert!(matches!(e, AssetError::UnsupportedVersion { ref tag } if tag == "PKGV9999"), "{e}");
        let e = Archive::parse(ArchiveBuilder::new().build(0)).unwrap_err();
        assert!(matches!(e, AssetError::UnsupportedVersion { .. }), "{e}");
        let mut zip = b"\x08\0\0\0PK\x03\x04abcd".to_vec();
        zip.extend(0u32.to_le_bytes());
        assert!(matches!(Archive::parse(zip), Err(AssetError::BadMagic { .. })));
        let mut huge = 0xFFFF_FFFFu32.to_le_bytes().to_vec();
        huge.extend(b"PKGV0001");
        assert!(matches!(Archive::parse(huge), Err(AssetError::BadMagic { .. })));
        assert!(matches!(Archive::parse(vec![1, 2]), Err(AssetError::Truncated { .. })));
    }

    #[test]
    fn refuses_names_that_escape_the_archive() {
        for evil in ["../evil.dll", "a/../../b", "..\\x", "/etc/passwd", "\\abs", "C:/win.ini", ""] {
            let bytes = ArchiveBuilder::new().file("ok.txt", vec![0]).file(evil, vec![1]).build(1);
            assert!(matches!(Archive::parse(bytes), Err(AssetError::UnsafePath(_))), "{evil:?} accepted");
        }
        // Dots inside names are fine.
        let ok = ArchiveBuilder::new().file("a..b/c.d..json", vec![1]).build(1);
        assert!(Archive::parse(ok).is_ok());
    }

    #[test]
    fn refuses_entries_outside_the_file() {
        let mut bytes = ArchiveBuilder::new().file("a.bin", vec![1, 2, 3, 4]).build(2);
        // Grow the declared size past the end.
        let size_at = 4 + 8 + 4 + 4 + "a.bin".len() + 4;
        bytes[size_at..size_at + 4].copy_from_slice(&5u32.to_le_bytes());
        assert!(matches!(Archive::parse(bytes.clone()), Err(AssetError::EntryOutOfBounds { .. })));
        // Offset that overflows.
        bytes[size_at - 4..size_at].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(Archive::parse(bytes), Err(AssetError::EntryOutOfBounds { .. })));
        // Entry count far larger than the data.
        let mut lying = ArchiveBuilder::new().build(1);
        let n = lying.len();
        lying[n - 4..].copy_from_slice(&1_000_000u32.to_le_bytes());
        assert!(matches!(Archive::parse(lying), Err(AssetError::Truncated { .. })));
    }
}
