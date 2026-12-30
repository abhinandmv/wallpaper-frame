//! Where scene files come from: the wallpaper's `scene.pkg`, then its folder, then the
//! engine's stock `assets` directory. Effects add their own folder as a first-choice prefix.

use std::path::{Path, PathBuf};
use wf_pkg::Archive;

pub struct Assets {
    pkg: Option<Archive>,
    folder: Option<PathBuf>,
    stock: Option<PathBuf>,
    /// Folders handed to the shader translator for `#include`.
    pub include_dirs: Vec<PathBuf>,
}

/// Normalises a scene-relative name: forward slashes, no leading slash, no `..`.
fn clean(rel: &str) -> Option<String> {
    let r = rel.replace('\\', "/");
    let r = r.trim_start_matches('/');
    (!r.is_empty() && !r.split('/').any(|p| p == ".." ) && !r.contains(':')).then(|| r.to_owned())
}

/// Stock assets to use: Wallpaper Engine's own folder, else the private copy beside our exe
/// (kept so scenes still render after Wallpaper Engine is uninstalled).
pub fn find_stock_assets() -> Option<PathBuf> {
    installed_stock_assets().or_else(|| stock_assets_copy().filter(|d| d.is_dir()))
}

/// `<folder of the running exe>\we-assets`, where the app keeps its copy of the stock assets.
pub fn stock_assets_copy() -> Option<PathBuf> {
    Some(std::env::current_exe().ok()?.parent()?.join("we-assets"))
}

/// True when `dir` really holds the stock assets. Uninstalling Wallpaper Engine can leave its
/// `assets` folder behind with next to nothing in it; taking that for the real thing would hide
/// our own copy (and replace it, when Workshop items are next copied).
fn is_stock_assets(dir: &Path) -> bool {
    dir.join("shaders").is_dir() && dir.join("materials").is_dir()
}

/// The first of `dirs` that holds the stock assets.
fn first_stock_assets(dirs: impl IntoIterator<Item = PathBuf>) -> Option<PathBuf> {
    dirs.into_iter().find(|d| is_stock_assets(d))
}

/// Wallpaper Engine's stock assets folder, from the first Steam library that has a whole one.
pub fn installed_stock_assets() -> Option<PathBuf> {
    let root = wf_library::steam_root()?;
    let vdf = std::fs::read_to_string(root.join("steamapps").join("libraryfolders.vdf")).unwrap_or_default();
    let mut libs = wf_library::parse_library_folders(&vdf);
    libs.insert(0, root);
    first_stock_assets(libs.into_iter().map(|l| wf_library::assets_dir(&l)))
}

impl Assets {
    /// `source` is a wallpaper folder, a `scene.pkg`, or a `scene.json` path.
    pub fn open(source: &Path, stock: Option<PathBuf>) -> Result<Assets, crate::RenderError> {
        let (pkg_path, folder) = if source.is_dir() {
            (source.join("scene.pkg"), source.to_path_buf())
        } else {
            let folder = source.parent().map(Path::to_path_buf).unwrap_or_default();
            let is_pkg = source.extension().is_some_and(|e| e.eq_ignore_ascii_case("pkg"));
            (if is_pkg { source.to_path_buf() } else { folder.join("scene.pkg") }, folder)
        };
        let pkg = if pkg_path.is_file() {
            Some(Archive::open(&pkg_path).map_err(|e| crate::RenderError::Asset(format!("{}: {e}", pkg_path.display())))?)
        } else {
            None
        };
        let mut include_dirs = vec![folder.join("shaders")];
        if let Some(p) = &pkg {
            include_dirs.extend(extract_headers(p, &pkg_path));
        }
        if let Some(s) = &stock {
            include_dirs.push(s.join("shaders"));
        }
        Ok(Assets { pkg, folder: Some(folder), stock, include_dirs })
    }

    /// An in-memory archive only (tests and tools).
    pub fn from_archive(pkg: Archive, stock: Option<PathBuf>) -> Assets {
        let include_dirs = stock.iter().map(|s| s.join("shaders")).collect();
        Assets { pkg: Some(pkg), folder: None, stock, include_dirs }
    }

    /// Reads `rel` from the package, the folder, then the stock assets.
    pub fn read(&self, rel: &str) -> Option<Vec<u8>> {
        let rel = clean(rel)?;
        if let Some(b) = self.pkg.as_ref().and_then(|p| p.get(&rel)) {
            return Some(b.to_vec());
        }
        let disk = |root: &Path| std::fs::read(root.join(&rel)).ok();
        self.folder.as_deref().and_then(disk).or_else(|| self.stock.as_deref().and_then(disk))
    }

    /// Tries each prefix (e.g. an effect's folder) before the plain name.
    pub fn read_in(&self, prefixes: &[String], rel: &str) -> Option<(String, Vec<u8>)> {
        for p in prefixes {
            let full = format!("{}/{}", p.trim_end_matches('/'), rel.trim_start_matches('/'));
            if let Some(b) = self.read(&full) {
                return Some((full, b));
            }
        }
        self.read(rel).map(|b| (rel.to_owned(), b))
    }

    pub fn read_text(&self, prefixes: &[String], rel: &str) -> Option<(String, String)> {
        self.read_in(prefixes, rel).map(|(p, b)| (p, String::from_utf8_lossy(&b).into_owned()))
    }
}

/// Shader headers inside a package must be real files for `#include`; copy them to a
/// per-package cache folder.
fn extract_headers(pkg: &Archive, pkg_path: &Path) -> Option<PathBuf> {
    let headers: Vec<_> = pkg.entries().iter().filter(|e| e.name.starts_with("shaders/") && e.name.ends_with(".h")).collect();
    if headers.is_empty() {
        return None;
    }
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in pkg_path.to_string_lossy().bytes().chain(pkg.entries().len().to_le_bytes()) {
        h = (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3);
    }
    let dir = std::env::temp_dir().join("wf-render-includes").join(format!("{h:016x}"));
    for e in headers {
        let path = dir.join(&e.name);
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&path, pkg.bytes_of(e));
    }
    Some(dir.join("shaders"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn package_wins_then_prefix_then_plain_and_escapes_are_refused() {
        let pkg = Archive::parse(
            wf_pkg::ArchiveBuilder::new().file("a.json", b"pkg".to_vec()).file("effects/x/a.json", b"fx".to_vec()).build(1),
        )
        .unwrap();
        let a = Assets::from_archive(pkg, None);
        assert_eq!(a.read("a.json").unwrap(), b"pkg");
        assert_eq!(a.read("\\a.json").unwrap(), b"pkg");
        assert_eq!(a.read_in(&["effects/x".into()], "a.json").unwrap().1, b"fx");
        assert_eq!(a.read_in(&["effects/y".into()], "a.json").unwrap().1, b"pkg");
        assert!(a.read("../a.json").is_none());
        assert!(a.read("C:/windows/win.ini").is_none());
    }

    #[test]
    fn a_leftover_assets_folder_is_not_taken_for_the_stock_assets() {
        let root = std::env::temp_dir().join(format!("wf-render-stock-{}", std::process::id()));
        let (stub, whole) = (root.join("stub"), root.join("whole"));
        // what uninstalling Wallpaper Engine left behind on one PC: only a `scenes` folder
        std::fs::create_dir_all(stub.join("scenes")).unwrap();
        for part in ["shaders", "materials"] {
            std::fs::create_dir_all(whole.join(part)).unwrap();
        }
        assert!(!is_stock_assets(&stub) && is_stock_assets(&whole) && !is_stock_assets(&root.join("missing")));
        assert_eq!(first_stock_assets([stub.clone(), whole.clone()]), Some(whole));
        assert_eq!(first_stock_assets([stub]), None);
        let _ = std::fs::remove_dir_all(&root);
    }
}
