//! Copying the app into its folder and taking it out again: plain file work, kept apart from
//! the Windows bits (shortcuts, registry, windows) so it can be tested in a temp folder.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// The app exe inside the install folder.
pub const APP_EXE: &str = "wallpaper-frame.exe";
/// The app's own wallpaper folder inside the install folder (the default Library).
pub const WALLPAPERS: &str = "wallpapers";
/// The installer copies itself here so "Uninstall" in Windows settings can run it.
pub const UNINSTALLER: &str = "uninstall.exe";

/// Unpacks `zip` (the release zip) into `dir`, replacing files from an earlier install.
/// Returns the installed size in bytes.
pub fn unpack(zip: &[u8], dir: &Path) -> io::Result<u64> {
    fs::create_dir_all(dir)?;
    let tag = std::process::id();
    let zip_path = dir.join(format!(".install-{tag}.zip"));
    let staging = dir.join(format!(".install-{tag}"));
    let result = (|| {
        fs::write(&zip_path, zip)?;
        wf_update::extract(&zip_path, &staging).map_err(|e| io::Error::other(e.to_string()))?;
        let top = wf_update::hoist(&staging).map_err(|e| io::Error::other(e.to_string()))?;
        let mut size = 0;
        for entry in fs::read_dir(&top)? {
            let entry = entry?;
            if !entry.file_type()?.is_file() {
                continue; // releases are flat
            }
            let to = dir.join(entry.file_name());
            if to.exists() {
                fs::remove_file(&to)?;
            }
            fs::rename(entry.path(), &to)?;
            size += fs::metadata(&to)?.len();
        }
        if !dir.join(APP_EXE).is_file() {
            return Err(io::Error::other(format!("the package has no {APP_EXE}")));
        }
        Ok(size)
    })();
    let _ = fs::remove_file(&zip_path);
    let _ = fs::remove_dir_all(&staging);
    result
}

/// Puts a copy of the running installer in `dir` as the uninstaller.
pub fn keep_uninstaller(own_exe: &Path, dir: &Path) -> io::Result<PathBuf> {
    let to = dir.join(UNINSTALLER);
    if own_exe != to {
        fs::copy(own_exe, &to)?;
    }
    Ok(to)
}

/// Deletes everything in the install folder except `keep` (the running uninstaller, which
/// Windows will not let go of while it runs). Returns the files that could not be removed.
pub fn clear(dir: &Path, keep: Option<&Path>, keep_wallpapers: bool) -> Vec<PathBuf> {
    let mut stuck = Vec::new();
    let Ok(entries) = fs::read_dir(dir) else { return stuck };
    for entry in entries.flatten() {
        let p = entry.path();
        if keep.is_some_and(|k| same_file(k, &p)) || (keep_wallpapers && entry.file_name().eq_ignore_ascii_case(WALLPAPERS)) {
            continue;
        }
        let gone = if p.is_dir() { fs::remove_dir_all(&p) } else { fs::remove_file(&p) };
        if gone.is_err() {
            stuck.push(p);
        }
    }
    stuck
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// The folder to install into when the user picks `chosen`: a "wallpaper frame" folder inside
/// it, so uninstalling only ever empties a folder of its own.
pub fn install_folder(chosen: &Path) -> PathBuf {
    if chosen.file_name().is_some_and(|n| n.to_string_lossy().eq_ignore_ascii_case("wallpaper frame")) {
        chosen.to_path_buf()
    } else {
        chosen.join("wallpaper frame")
    }
}

/// True when `child` is `dir` or inside it (case-insensitive, as Windows paths are).
pub fn is_inside(child: &Path, dir: &Path) -> bool {
    let norm = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase();
    let (c, d) = (norm(child), norm(dir));
    c == d || c.starts_with(&format!("{}\\", d.trim_end_matches('\\')))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wf-installer-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    /// A stored (uncompressed) zip with the given files under one top folder.
    fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut central = Vec::new();
        for (name, data) in files {
            let name = format!("wallpaper-frame-0.0.0/{name}");
            let crc = wf_update::crc32(data);
            let offset = out.len() as u32;
            let head = |sig: u32, central: bool| {
                let mut h = sig.to_le_bytes().to_vec();
                if central {
                    h.extend_from_slice(&20u16.to_le_bytes());
                }
                for v in [20u16, 0, 0, 0, 0] {
                    h.extend_from_slice(&v.to_le_bytes());
                }
                h.extend_from_slice(&crc.to_le_bytes());
                h.extend_from_slice(&(data.len() as u32).to_le_bytes());
                h.extend_from_slice(&(data.len() as u32).to_le_bytes());
                h.extend_from_slice(&(name.len() as u16).to_le_bytes());
                h.extend_from_slice(&0u16.to_le_bytes());
                if central {
                    for v in [0u16, 0, 0] {
                        h.extend_from_slice(&v.to_le_bytes());
                    }
                    h.extend_from_slice(&0u32.to_le_bytes());
                    h.extend_from_slice(&offset.to_le_bytes());
                }
                h.extend_from_slice(name.as_bytes());
                h
            };
            out.extend(head(0x0403_4b50, false));
            out.extend_from_slice(data);
            central.extend(head(0x0201_4b50, true));
        }
        let at = out.len() as u32;
        out.extend_from_slice(&central);
        out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        for v in [0u16, 0, files.len() as u16, files.len() as u16] {
            out.extend_from_slice(&v.to_le_bytes());
        }
        out.extend_from_slice(&(central.len() as u32).to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes());
        out
    }

    #[test]
    fn unpack_installs_over_an_older_copy_and_clear_keeps_the_uninstaller() {
        let dir = temp("unpack");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(APP_EXE), b"old").unwrap();
        let size = unpack(&zip(&[(APP_EXE, b"new app"), ("README.md", b"hi")]), &dir).unwrap();
        assert_eq!(size, 9);
        assert_eq!(fs::read(dir.join(APP_EXE)).unwrap(), b"new app");
        let leftovers: Vec<_> = fs::read_dir(&dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(".install")).collect();
        assert!(leftovers.is_empty(), "staging files left behind");

        fs::write(dir.join(UNINSTALLER), b"me").unwrap();
        fs::create_dir_all(dir.join(WALLPAPERS)).unwrap();
        fs::write(dir.join(WALLPAPERS).join("mine.mp4"), b"v").unwrap();
        assert!(clear(&dir, Some(&dir.join(UNINSTALLER)), true).is_empty());
        let mut left: Vec<_> = fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name()).collect();
        left.sort();
        assert_eq!(left, [std::ffi::OsString::from(UNINSTALLER), WALLPAPERS.into()], "the wallpapers stay");
        assert!(clear(&dir, Some(&dir.join(UNINSTALLER)), false).is_empty());
        assert!(!dir.join(WALLPAPERS).exists(), "unless asked to delete them");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_package_without_the_app_is_refused() {
        let dir = temp("noapp");
        assert!(unpack(&zip(&[("README.md", b"hi")]), &dir).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_picked_folder_gets_its_own_subfolder() {
        assert_eq!(install_folder(Path::new(r"D:\Apps")), Path::new(r"D:\Apps\wallpaper frame"));
        assert_eq!(install_folder(Path::new(r"D:\Apps\Wallpaper Frame")), Path::new(r"D:\Apps\Wallpaper Frame"));
    }

    #[test]
    fn inside_checks_whole_folder_names() {
        let base = Path::new(r"C:\Users\x\AppData\Local\Programs\wallpaper frame");
        assert!(is_inside(&base.join("uninstall.exe"), base));
        assert!(!is_inside(Path::new(r"C:\Users\x\AppData\Local\Programs\wallpaper frame 2\a.exe"), base));
    }
}
