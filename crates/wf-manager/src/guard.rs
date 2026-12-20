//! Which paths the manager may delete, and where its files live.

use std::path::{Component, Path, PathBuf};

/// `%LOCALAPPDATA%\wallpaper-frame`.
pub fn data_root() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .filter(|v| !v.is_empty())
        .map_or_else(std::env::temp_dir, PathBuf::from)
        .join("wallpaper-frame")
}

/// The only folder whose items "Delete from library" may remove.
pub fn downloads_dir() -> PathBuf {
    data_root().join("downloads")
}

/// Cached thumbnails.
pub fn thumbs_dir() -> PathBuf {
    data_root().join("thumbs")
}

/// Why a path may not be deleted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    NotAbsolute,
    /// `..`, `.`, device (`\\?\`, `\\.\`) or stream (`a:b`) tricks.
    Suspicious,
    /// Not strictly inside the managed folder (the folder itself counts as outside).
    OutsideManaged,
    /// The managed folder itself sits in a protected system location.
    ProtectedRoot,
}

/// Folders that are never a valid managed root, from the environment.
fn protected_dirs() -> Vec<PathBuf> {
    ["SystemRoot", "windir", "ProgramFiles", "ProgramFiles(x86)", "ProgramW6432", "ProgramData"]
        .iter()
        .filter_map(std::env::var_os)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .collect()
}

/// Lower-case, backslash form of plain path parts, or `None` if any part is a trick.
fn plain_parts(path: &Path) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for c in path.components() {
        match c {
            Component::Prefix(p) => match p.kind() {
                std::path::Prefix::Disk(d) => out.push(format!("{}:", (d as char).to_ascii_lowercase())),
                std::path::Prefix::UNC(server, share) => out.push(format!(
                    r"\\{}\{}",
                    server.to_string_lossy().to_lowercase(),
                    share.to_string_lossy().to_lowercase()
                )),
                // \\?\ and \\.\ forms skip Win32 path rules; refuse them.
                _ => return None,
            },
            Component::RootDir => {}
            Component::Normal(s) => {
                let s = s.to_str()?;
                // Windows drops trailing dots/spaces, and ':' would name a stream.
                if s.trim_end_matches(['.', ' ']).is_empty() || s.contains([':', '\0']) {
                    return None;
                }
                out.push(s.trim_end_matches(['.', ' ']).to_lowercase());
            }
            Component::CurDir | Component::ParentDir => return None,
        }
    }
    Some(out)
}

/// Pure check: may `path` be deleted given the managed folder and protected folders?
pub fn check_deletable_with(path: &Path, managed: &Path, protected: &[PathBuf]) -> Result<(), Refusal> {
    if !path.is_absolute() || !managed.is_absolute() {
        return Err(Refusal::NotAbsolute);
    }
    let target = plain_parts(path).ok_or(Refusal::Suspicious)?;
    let root = plain_parts(managed).ok_or(Refusal::Suspicious)?;
    // The managed folder must be at least drive\a\b deep and not inside a system folder.
    if root.len() < 3
        || protected
            .iter()
            .filter_map(|p| plain_parts(p))
            .any(|p| root.starts_with(&p) || p.starts_with(&root))
    {
        return Err(Refusal::ProtectedRoot);
    }
    if target.len() > root.len() && target.starts_with(&root) {
        Ok(())
    } else {
        Err(Refusal::OutsideManaged)
    }
}

/// May `path` be deleted? It must be strictly inside `managed` (our downloads folder) after
/// resolving links, and nothing may point into a system folder.
pub fn check_deletable(path: &Path, managed: &Path) -> Result<(), Refusal> {
    let protected = protected_dirs();
    check_deletable_with(path, managed, &protected)?;
    // Same check on the real locations, so a junction inside the folder can't escape it.
    let real = |p: &Path| {
        std::fs::canonicalize(p).map(|c| {
            let s = c.to_string_lossy();
            PathBuf::from(s.strip_prefix(r"\\?\UNC\").map_or_else(
                || s.strip_prefix(r"\\?\").unwrap_or(&s).to_string(),
                |rest| format!(r"\\{rest}"),
            ))
        })
    };
    match (real(path), real(managed)) {
        (Ok(p), Ok(m)) => check_deletable_with(&p, &m, &protected),
        // Nothing on disk to resolve yet: the lexical check stands.
        _ => Ok(()),
    }
}

/// Cache file name for a thumbnail of `source` (64-bit FNV-1a over path, length, mtime).
/// Changing the source file changes the key, so stale thumbnails are never served.
pub fn thumb_key(source: &Path, len: u64, modified_secs: u64) -> String {
    let text = format!(
        "{}|{len}|{modified_secs}",
        source.to_string_lossy().replace('/', "\\").to_lowercase()
    );
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("{hash:016x}.jpg")
}

/// [`thumb_key`] from the file's current metadata.
pub fn thumb_key_for(source: &Path) -> Option<String> {
    let meta = std::fs::metadata(source).ok()?;
    let secs = meta
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    Some(thumb_key(source, meta.len(), secs))
}
