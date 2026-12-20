//! Finding Wallpaper Engine's workshop folders through Steam.

use std::path::{Path, PathBuf};

/// Wallpaper Engine's Steam app id.
pub const WE_APP_ID: &str = "431960";

/// Library folder paths listed in a `libraryfolders.vdf` text.
pub fn parse_library_folders(vdf: &str) -> Vec<PathBuf> {
    let strings = quoted_strings(vdf);
    let mut out: Vec<PathBuf> = Vec::new();
    for pair in strings.windows(2) {
        if pair[0].eq_ignore_ascii_case("path") && !pair[1].is_empty() {
            let p = PathBuf::from(&pair[1]);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// Every quoted token in order, with `\\` and `\"` unescaped.
// shortcut: treats any `"path" "<value>"` pair as a library path regardless of nesting; fine for Steam's file.
fn quoted_strings(vdf: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = vdf.chars();
    while let Some(c) = chars.next() {
        if c != '"' {
            continue;
        }
        let mut s = String::new();
        while let Some(c) = chars.next() {
            match c {
                '"' => break,
                '\\' => match chars.next() {
                    Some('n') => s.push('\n'),
                    Some('t') => s.push('\t'),
                    Some(e) => s.push(e),
                    None => {}
                },
                _ => s.push(c),
            }
        }
        out.push(s);
    }
    out
}

/// `<library>\steamapps\workshop\content\431960`.
pub fn workshop_dir(library: &Path) -> PathBuf {
    library
        .join("steamapps")
        .join("workshop")
        .join("content")
        .join(WE_APP_ID)
}

/// `<library>\steamapps\common\wallpaper_engine\assets`.
pub fn assets_dir(library: &Path) -> PathBuf {
    library
        .join("steamapps")
        .join("common")
        .join("wallpaper_engine")
        .join("assets")
}

/// Existing workshop folders across all libraries of the Steam install at `steam_root`.
pub fn workshop_dirs_in(steam_root: &Path) -> Vec<PathBuf> {
    let vdf = std::fs::read_to_string(steam_root.join("steamapps").join("libraryfolders.vdf"))
        .unwrap_or_default();
    let mut libs = vec![steam_root.to_path_buf()];
    libs.extend(parse_library_folders(&vdf));
    let mut out: Vec<PathBuf> = Vec::new();
    for lib in libs {
        let dir = workshop_dir(&lib);
        if dir.is_dir() && !out.iter().any(|d| same_path(d, &dir)) {
            out.push(dir);
        }
    }
    out
}

fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// Steam install folder from `HKCU\Software\Valve\Steam\SteamPath`.
pub fn steam_root() -> Option<PathBuf> {
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::core::w;

    let mut buf = [0u16; 1024];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` is a live, writable buffer and `bytes` holds its size in bytes;
    // RRF_RT_REG_SZ makes the API null-terminate within that size.
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            w!("Software\\Valve\\Steam"),
            w!("SteamPath"),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut bytes),
        )
    };
    if status.is_err() {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let path = PathBuf::from(String::from_utf16_lossy(&buf[..len]));
    path.is_dir().then_some(path)
}

/// Wallpaper Engine workshop folders of the installed Steam, if any.
pub fn installed_workshop_dirs() -> Vec<PathBuf> {
    steam_root()
        .map(|r| workshop_dirs_in(&r))
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scratch;

    const VDF: &str = r#"
"libraryfolders"
{
	"0"
	{
		"path"		"C:\\Program Files (x86)\\Steam"
		"label"		""
		"contentid"		"123"
		"apps"
		{
			"228980"		"1000"
			"431960"		"2000"
		}
	}
	"1"
	{
		"Path"		"E:\\Spiele\\Steam Bibliothek \"2\""
		"apps"
		{
		}
	}
}
"#;

    #[test]
    fn reads_library_paths_from_modern_vdf() {
        assert_eq!(
            parse_library_folders(VDF),
            [
                PathBuf::from(r"C:\Program Files (x86)\Steam"),
                PathBuf::from(r#"E:\Spiele\Steam Bibliothek "2""#),
            ]
        );
        assert!(parse_library_folders("").is_empty());
        assert!(parse_library_folders("\"path\" \"").is_empty());
    }

    #[test]
    fn derives_wallpaper_engine_folders() {
        let lib = Path::new(r"C:\Program Files (x86)\Steam");
        assert!(workshop_dir(lib).ends_with(r"steamapps\workshop\content\431960"));
        assert!(assets_dir(lib).ends_with(r"steamapps\common\wallpaper_engine\assets"));
    }

    #[test]
    fn lists_only_libraries_that_have_the_workshop_folder() {
        let s = Scratch::new("steam");
        let root = s.0.join("Steam");
        let other = s.0.join("Second Lib");
        let empty = s.0.join("Empty Lib");
        std::fs::create_dir_all(workshop_dir(&root)).unwrap();
        std::fs::create_dir_all(workshop_dir(&other)).unwrap();
        std::fs::create_dir_all(&empty).unwrap();
        let esc = |p: &Path| p.display().to_string().replace('\\', "\\\\");
        s.put(
            "Steam/steamapps/libraryfolders.vdf",
            &format!(
                "\"libraryfolders\" {{ \"0\" {{ \"path\" \"{}\" }} \"1\" {{ \"path\" \"{}\" }} \"2\" {{ \"path\" \"{}\" }} }}",
                esc(&root),
                esc(&other),
                esc(&empty)
            ),
        );
        assert_eq!(
            workshop_dirs_in(&root),
            [workshop_dir(&root), workshop_dir(&other)]
        );
        // No vdf at all still checks the Steam folder itself.
        assert!(workshop_dirs_in(&s.0.join("nowhere")).is_empty());
    }

    #[test]
    fn registry_lookup_does_not_panic() {
        let _ = installed_workshop_dirs();
    }
}
