//! One-time move of the wallpaper folder from its old default (`Pictures\wallpaper frame`) to
//! the app's own `wallpapers` folder. Wallpaper ids come from paths, so the per-wallpaper
//! settings (favourites, speed, sound, property values) are re-keyed along with the paths.

use std::fs;
use std::io;
use std::path::Path;

use serde_json::Value;
use wf_library::stable_id;
use wf_settings::Settings;

/// Moves what is in `old` into `new` (skipping names already there) when the user never
/// picked a folder of their own, and points the settings at the moved files.
/// Returns how many items moved.
pub fn move_old_library(settings: &mut Settings, old: &Path, new: &Path) -> usize {
    if settings.library_folder.is_some() || !old.is_dir() || same_dir(old, new) {
        return 0;
    }
    let Ok(entries) = fs::read_dir(old) else { return 0 };
    if fs::create_dir_all(new).is_err() {
        return 0;
    }
    let mut ids = Vec::new();
    let mut count = 0;
    for entry in entries.flatten() {
        let from = entry.path();
        let to = new.join(entry.file_name());
        if to.exists() {
            continue;
        }
        let old_id = stable_id(&from);
        if move_path(&from, &to).is_ok() {
            ids.push((old_id, stable_id(&to)));
            count += 1;
        }
    }
    if count > 0 {
        rewrite(settings, old, new, &ids);
    }
    let _ = fs::remove_dir(old); // only if now empty
    count
}

fn same_dir(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase();
    norm(a) == norm(b)
}

/// Rename, or copy then delete when the folders are on different drives.
fn move_path(from: &Path, to: &Path) -> io::Result<()> {
    if fs::rename(from, to).is_ok() {
        return Ok(());
    }
    copy_all(from, to)?;
    if from.is_dir() { fs::remove_dir_all(from) } else { fs::remove_file(from) }
}

fn copy_all(from: &Path, to: &Path) -> io::Result<()> {
    if from.is_dir() {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            copy_all(&e.path(), &to.join(e.file_name()))?;
        }
        Ok(())
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

/// Swaps old ids for new ones (map keys and values) and the old folder for the new one at
/// the start of any path, through the settings' own JSON form.
fn rewrite(settings: &mut Settings, old: &Path, new: &Path, ids: &[(String, String)]) {
    let Ok(mut v) = serde_json::to_value(&*settings) else { return };
    let (old, new) = (old.to_string_lossy().replace('/', "\\"), new.to_string_lossy().into_owned());
    fix(&mut v, &old, &new, ids);
    if let Ok(s) = serde_json::from_value(v) {
        *settings = s;
    }
}

fn fix(v: &mut Value, old: &str, new: &str, ids: &[(String, String)]) {
    match v {
        Value::String(s) => *s = fix_str(s, old, new, ids),
        Value::Array(a) => a.iter_mut().for_each(|x| fix(x, old, new, ids)),
        Value::Object(o) => {
            let taken = std::mem::take(o);
            for (k, mut x) in taken {
                fix(&mut x, old, new, ids);
                o.insert(fix_str(&k, old, new, ids), x);
            }
        }
        _ => {}
    }
}

fn fix_str(s: &str, old: &str, new: &str, ids: &[(String, String)]) -> String {
    if let Some((_, to)) = ids.iter().find(|(from, _)| from == s) {
        return to.clone();
    }
    let flat = s.replace('/', "\\");
    // paths compare case-insensitively on Windows; only whole folder names count
    let n = old.len();
    if flat.len() >= n && flat.is_char_boundary(n) && flat[..n].eq_ignore_ascii_case(old) && matches!(flat[n..].chars().next(), None | Some('\\')) {
        return format!("{new}{}", &flat[n..]);
    }
    s.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_the_old_folder_and_keeps_per_wallpaper_settings() {
        let base = std::env::temp_dir().join(format!("wf-migrate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let (old, new) = (base.join("Pictures").join("wallpaper frame"), base.join("app").join("wallpapers"));
        fs::create_dir_all(old.join("scene")).unwrap();
        fs::write(old.join("clip.mp4"), b"v").unwrap();
        fs::write(old.join("scene").join("project.json"), b"{}").unwrap();
        let clip = old.join("clip.mp4");
        let id = stable_id(&clip);

        let mut s = Settings::default();
        s.screen_mut("*").wallpaper = Some(clip.to_string_lossy().into_owned());
        s.favourites = vec![id.clone()];
        s.speed_tweaks.insert(id.clone(), 0.5);
        let other = r"D:\elsewhere\wallpaper frame two\x.mp4".to_string();
        s.screen_mut("other").wallpaper = Some(other.clone());

        assert_eq!(move_old_library(&mut s, &old, &new), 2);
        let moved = new.join("clip.mp4");
        let new_id = stable_id(&moved);
        assert!(moved.is_file() && new.join("scene").join("project.json").is_file() && !old.exists());
        assert_eq!(s.screens["*"].wallpaper.as_deref(), Some(moved.to_string_lossy().as_ref()));
        assert_eq!(s.screens["other"].wallpaper.as_deref(), Some(other.as_str()), "other paths stay");
        assert_eq!(s.favourites, std::slice::from_ref(&new_id));
        assert_eq!(s.speed_tweaks.get(&new_id), Some(&0.5));

        // a folder the user chose is never touched
        let mut chosen = Settings { library_folder: Some("D:\\mine".into()), ..Settings::default() };
        assert_eq!(move_old_library(&mut chosen, &new, &base.join("x")), 0);
        fs::remove_dir_all(&base).unwrap();
    }
}
