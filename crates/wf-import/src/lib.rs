//! Importing wallpapers the user drops in: loose videos, images and pages,
//! plus `.zip` and `.7z` archives, unpacked safely into the library folder.
//!
//! Everything is unpacked into a hidden staging folder inside the library and
//! only renamed into place once it is complete, so a failed import leaves
//! nothing behind and never touches anything outside the library.

mod sevenz;
mod zip;

use std::fmt;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value};
use wf_library::{Kind, Manifest};

/// Caps that keep a hostile archive from filling the disk.
#[derive(Debug, Clone)]
pub struct Limits {
    /// Most bytes all entries may unpack to together.
    pub max_total_bytes: u64,
    /// Most entries (files and folders) an archive may hold.
    pub max_entries: usize,
    /// Highest unpacked/packed ratio allowed for entries over 1 MiB.
    pub max_ratio: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            max_total_bytes: 4 << 30,
            max_entries: 20_000,
            max_ratio: 200,
        }
    }
}

/// Where imports go and how much they may unpack.
#[derive(Debug, Clone)]
pub struct ImportOptions {
    pub library: PathBuf,
    pub limits: Limits,
}

impl Default for ImportOptions {
    fn default() -> Self {
        ImportOptions {
            library: default_library(),
            limits: Limits::default(),
        }
    }
}

/// `%USERPROFILE%\Videos\wallpaper frame\imports`.
pub fn default_library() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    home.join("Videos").join("wallpaper frame").join("imports")
}

/// What an import produced.
#[derive(Debug, Clone)]
pub struct ImportReport {
    /// The new wallpaper folder inside the library.
    pub folder: PathBuf,
    pub kind: Kind,
    pub title: String,
    /// Files in the new folder, relative, `/`-separated, sorted.
    pub files: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug)]
pub enum ImportError {
    Io(io::Error),
    /// Not a file type or archive feature we import.
    Unsupported(String),
    /// An entry name that would land outside the destination.
    UnsafePath(String),
    Symlink(String),
    Encrypted(String),
    TooLarge {
        limit: u64,
    },
    TooManyEntries {
        limit: usize,
    },
    /// Compression ratio or size claims look like a zip bomb.
    Bomb(String),
    Corrupt(String),
    Checksum(String),
    /// Nothing in the import can be shown as a wallpaper.
    NothingToShow,
}

impl fmt::Display for ImportError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ImportError::Io(e) => write!(f, "file error: {e}"),
            ImportError::Unsupported(s) => write!(f, "not supported: {s}"),
            ImportError::UnsafePath(s) => write!(f, "unsafe path in archive: {s:?}"),
            ImportError::Symlink(s) => write!(f, "archive contains a link: {s:?}"),
            ImportError::Encrypted(s) => write!(f, "archive entry is password protected: {s:?}"),
            ImportError::TooLarge { limit } => {
                write!(f, "archive unpacks to more than {limit} bytes")
            }
            ImportError::TooManyEntries { limit } => {
                write!(f, "archive has more than {limit} entries")
            }
            ImportError::Bomb(s) => write!(f, "archive looks like a zip bomb: {s}"),
            ImportError::Corrupt(s) => write!(f, "archive is damaged: {s}"),
            ImportError::Checksum(s) => write!(f, "checksum mismatch: {s}"),
            ImportError::NothingToShow => f.write_str("no wallpaper found in the import"),
        }
    }
}

impl std::error::Error for ImportError {}

impl From<io::Error> for ImportError {
    fn from(e: io::Error) -> Self {
        ImportError::Io(e)
    }
}

/// Whether `path` names an archive we can unpack.
pub fn is_archive(path: &Path) -> bool {
    matches!(ext_of(path).as_str(), "zip" | "7z")
}

/// Imports `source` (a loose file or an archive) into `opts.library`.
pub fn import(source: &Path, opts: &ImportOptions) -> Result<ImportReport, ImportError> {
    if !fs::symlink_metadata(source)?.is_file() {
        return Err(ImportError::Unsupported(format!(
            "{} is not a regular file",
            source.display()
        )));
    }
    fs::create_dir_all(&opts.library)?;
    let stage = Stage::new(&opts.library)?;
    let mut warnings = Vec::new();
    match ext_of(source).as_str() {
        "zip" => zip::extract(source, &stage.0, &opts.limits, &mut warnings)?,
        "7z" => sevenz::extract(source, &stage.0, &opts.limits, &mut warnings)?,
        _ => copy_loose(source, &stage.0)?,
    }
    let root = hoist(&stage.0)?;
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    let (kind, title) = describe(&root, stem, &mut warnings)?;
    let folder = place(&root, &opts.library, &title)?;
    Ok(ImportReport {
        files: list_files(&folder)?,
        folder,
        kind,
        title,
        warnings,
    })
}

/// Checks an archive entry name. `Ok(None)` means harmless junk to skip
/// (`__MACOSX`, `._*`, `.DS_Store`, `Thumbs.db`, bare folders like `./`);
/// anything that could escape the destination is an error.
pub fn safe_rel_path(raw: &str) -> Result<Option<PathBuf>, ImportError> {
    let bad = || ImportError::UnsafePath(raw.to_owned());
    let norm = raw.replace('\\', "/");
    if norm.starts_with('/') || norm.contains('\0') {
        return Err(bad());
    }
    let parts: Vec<&str> = norm
        .split('/')
        .filter(|p| !p.is_empty() && *p != ".")
        .collect();
    let mut out = PathBuf::new();
    for p in &parts {
        // Windows drops trailing dots/spaces, so ".. " would become "..".
        let trimmed = p.trim_end_matches(['.', ' ']);
        if trimmed.is_empty()
            || p.contains(':')
            || p.chars().any(|c| c.is_control() || "<>\"|?*".contains(c))
            || is_reserved(p)
        {
            return Err(bad());
        }
        out.push(p);
    }
    let junk = parts.iter().any(|p| p.eq_ignore_ascii_case("__MACOSX"))
        || parts.last().is_some_and(|l| {
            l.starts_with("._")
                || l.eq_ignore_ascii_case(".DS_Store")
                || l.eq_ignore_ascii_case("Thumbs.db")
        });
    Ok(if junk || parts.is_empty() {
        None
    } else {
        Some(out)
    })
}

/// DOS device names (`CON`, `nul.txt`, `COM1`...) that Windows will not create as files.
fn is_reserved(component: &str) -> bool {
    let stem = component
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && stem.as_bytes()[3].is_ascii_digit())
}

/// Creates `dest/rel` without ever replacing an existing file. Returns `None`
/// (with a warning) for duplicate names, e.g. ones differing only in case.
pub(crate) fn create_entry_file(
    dest: &Path,
    rel: &Path,
    warnings: &mut Vec<String>,
) -> Result<Option<File>, ImportError> {
    let target = dest.join(rel);
    if let Some(parent) = target.parent() {
        fs::create_dir_all(parent)?;
    }
    match OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&target)
    {
        Ok(f) => Ok(Some(f)),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            warnings.push(format!("skipped duplicate entry {}", rel.display()));
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

/// Fresh hidden folder in the library; removed on drop unless renamed away.
struct Stage(PathBuf);

impl Stage {
    fn new(library: &Path) -> io::Result<Stage> {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir = library.join(format!(".importing-{}-{nanos}-{n}", std::process::id()));
        fs::create_dir(&dir)?;
        Ok(Stage(dir))
    }
}

impl Drop for Stage {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn ext_of(path: &Path) -> String {
    path.extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn copy_loose(source: &Path, stage: &Path) -> Result<(), ImportError> {
    let name = source
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let rel = safe_rel_path(name)?.ok_or_else(|| ImportError::Unsupported(name.to_owned()))?;
    if !matches!(
        Kind::from_file_name(name),
        Kind::Video | Kind::Image | Kind::Gif | Kind::Web
    ) {
        return Err(ImportError::Unsupported(format!(
            "{name} is not a video, image, gif or web page"
        )));
    }
    fs::copy(source, stage.join(rel))?;
    Ok(())
}

/// Steps down through folders that are the only thing in their parent, so
/// `Wall/project.json` in an archive lands as `project.json`.
fn hoist(stage: &Path) -> io::Result<PathBuf> {
    let mut cur = stage.to_path_buf();
    loop {
        let entries: Vec<_> = fs::read_dir(&cur)?.collect::<Result<_, _>>()?;
        match entries.as_slice() {
            [only] if only.file_type()?.is_dir() => cur = only.path(),
            _ => return Ok(cur),
        }
    }
}

/// Every file under `root`, relative and `/`-separated, sorted.
fn list_files(root: &Path) -> io::Result<Vec<String>> {
    fn walk(dir: &Path, prefix: &str, out: &mut Vec<String>) -> io::Result<()> {
        for e in fs::read_dir(dir)? {
            let e = e?;
            let name = e.file_name().to_string_lossy().into_owned();
            let rel = if prefix.is_empty() {
                name
            } else {
                format!("{prefix}/{name}")
            };
            let t = e.file_type()?;
            if t.is_dir() {
                walk(&e.path(), &rel, out)?;
            } else if t.is_file() {
                out.push(rel);
            }
        }
        Ok(())
    }
    let mut out = Vec::new();
    walk(root, "", &mut out)?;
    out.sort();
    Ok(out)
}

fn has_ext(path: &str, exts: &[&str]) -> bool {
    let lower = path.to_ascii_lowercase();
    exts.iter().any(|e| lower.ends_with(e))
}

fn base_name(path: &str) -> String {
    path.rsplit('/').next().unwrap_or(path).to_ascii_lowercase()
}

const IMAGE_EXTS: [&str; 7] = [".png", ".jpg", ".jpeg", ".gif", ".webp", ".bmp", ".tif"];

/// Works out kind and title, writing a `project.json` when there is none.
fn describe(
    root: &Path,
    stem: &str,
    warnings: &mut Vec<String>,
) -> Result<(Kind, String), ImportError> {
    let manifest_path = root.join("project.json");
    if manifest_path.is_file() {
        match Manifest::load(root) {
            Ok(m) => {
                if m.entry.is_some() && !m.entry_path(root).is_ok_and(|p| p.is_file()) {
                    warnings.push(format!(
                        "project.json names a missing file {:?}",
                        m.entry.unwrap_or_default()
                    ));
                }
                let title = if m.title.is_empty() {
                    title_from(stem)
                } else {
                    m.title
                };
                return Ok((m.kind, title));
            }
            Err(e) => {
                warnings.push(format!(
                    "ignored unreadable project.json ({e}); kept as project.json.invalid"
                ));
                fs::rename(&manifest_path, root.join("project.json.invalid"))?;
            }
        }
    }

    let mut files = list_files(root)?;
    // Shallow files first, then by name, so a top-level index.html wins.
    files.sort_by_key(|f| (f.matches('/').count(), f.clone()));
    let find = |pred: &dyn Fn(&str) -> bool| files.iter().find(|f| pred(f)).cloned();

    let (kind, entry) = if let Some(e) = find(&|f| has_ext(f, &[".model3.json"])) {
        if !files.iter().any(|f| has_ext(f, &[".moc3"])) {
            warnings.push("Live2D model has no .moc3 file".into());
        }
        (Kind::Live2d, e)
    } else if let Some(e) = find(&|f| matches!(base_name(f).as_str(), "scene.pkg" | "scene.json")) {
        (Kind::Scene, e)
    } else if let Some(e) = find(&|f| base_name(f) == "index.html")
        .or_else(|| find(&|f| has_ext(f, &[".html", ".htm"])))
    {
        (Kind::Web, e)
    } else if let Some(e) = find(&|f| Kind::from_file_name(f) == Kind::Video)
        .or_else(|| find(&|f| Kind::from_file_name(f) == Kind::Gif))
        .or_else(|| find(&|f| Kind::from_file_name(f) == Kind::Image))
    {
        (Kind::from_file_name(&e), e)
    } else if let Some(e) = find(&|f| has_ext(f, &[".exe"])) {
        warnings
            .push("application wallpapers run their own program; only use ones you trust".into());
        (Kind::Application, e)
    } else {
        return Err(ImportError::NothingToShow);
    };

    let title = title_from(stem);
    let mut obj = Map::new();
    obj.insert("title".into(), Value::String(title.clone()));
    obj.insert(
        "type".into(),
        serde_json::to_value(kind).expect("kind serialises"),
    );
    obj.insert("file".into(), Value::String(entry));
    if let Some(p) = find(&|f| has_ext(f, &IMAGE_EXTS)) {
        obj.insert("preview".into(), Value::String(p));
    }
    let text = serde_json::to_string_pretty(&Value::Object(obj)).expect("json serialises");
    fs::write(&manifest_path, text)?;
    Ok((kind, title))
}

/// Human title from a file name: `my_cool-wall` -> `my cool wall`.
fn title_from(stem: &str) -> String {
    let t = stem.replace(['_', '-'], " ");
    let t = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        "Imported wallpaper".into()
    } else {
        t
    }
}

/// A folder name Windows accepts, from a title.
fn folder_name(title: &str) -> String {
    let cleaned: String = title
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\\|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(60)
        .collect();
    let cleaned = cleaned
        .trim()
        .trim_end_matches(['.', ' '])
        .trim_start_matches('.')
        .trim();
    match cleaned {
        "" => "Imported wallpaper".into(),
        c if is_reserved(c) => format!("_{c}"),
        c => c.to_owned(),
    }
}

/// Renames the finished folder into the library under a name nobody uses yet.
fn place(root: &Path, library: &Path, title: &str) -> Result<PathBuf, ImportError> {
    let base = folder_name(title);
    for n in 1..10_000 {
        let name = if n == 1 {
            base.clone()
        } else {
            format!("{base} ({n})")
        };
        let target = library.join(name);
        if fs::symlink_metadata(&target).is_ok() {
            continue;
        }
        match fs::rename(root, &target) {
            Ok(()) => return Ok(target),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
    Err(ImportError::Unsupported(format!(
        "too many wallpapers named {base:?}"
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_names_are_windows_safe() {
        assert_eq!(folder_name("a/b:c?"), "a_b_c_");
        assert_eq!(folder_name("..."), "Imported wallpaper");
        assert_eq!(folder_name("nul"), "_nul");
        assert_eq!(folder_name(" Rainy Night. "), "Rainy Night");
    }

    #[test]
    fn titles_come_from_file_names() {
        assert_eq!(title_from("my_cool-wall"), "my cool wall");
        assert_eq!(title_from("__"), "Imported wallpaper");
    }
}
