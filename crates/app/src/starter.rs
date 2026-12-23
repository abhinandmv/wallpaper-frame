//! The twelve wallpapers that come with the app. They are put into `Starter` in the wallpaper
//! folder once; after that they are the user's files, so deleted ones stay deleted.
//! The art is drawn by `assets/starter/make.mjs`.

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::Path;

use wf_settings::Settings;

macro_rules! files {
    ($($name:literal),* $(,)?) => { &[$(($name, include_bytes!(concat!("../../../assets/starter/", $name)))),*] };
}

/// Path inside `Starter` and contents. The Library takes picture titles from the file names.
const FILES: &[(&str, &[u8])] = files![
    "Noon dunes.png",
    "Late train home.png",
    "First snow.png",
    "Fog in the pines.png",
    "Shapes on paper.png",
    "Evening hills.png",
    "October road.png",
    "Orrery.png",
    "Winter bay.png",
    "Slow tide/index.html",
    "Slow tide/preview.png",
    "Slow tide/project.json",
    "Koi pond/index.html",
    "Koi pond/preview.png",
    "Koi pond/project.json",
    "Ringed/index.html",
    "Ringed/preview.png",
    "Ringed/project.json",
];

/// Adds the starter wallpapers to `library` unless that was done before. True when the
/// settings changed and need saving; after a failure they don't, so the next start retries.
pub fn add_once(settings: &mut Settings, library: &Path) -> bool {
    if settings.starter_wallpapers_added || write_all(&library.join("Starter")).is_err() {
        return false;
    }
    settings.starter_wallpapers_added = true;
    true
}

fn write_all(dir: &Path) -> std::io::Result<()> {
    for (name, bytes) in FILES {
        let path = dir.join(name);
        fs::create_dir_all(path.parent().unwrap_or(dir))?;
        // create_new: a file that is already there is never overwritten
        let mut file = match fs::OpenOptions::new().write(true).create_new(true).open(&path) {
            Ok(f) => f,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        };
        if let Err(e) = file.write_all(bytes) {
            // no half-written file may stay, or the retry would keep it
            drop(file);
            let _ = fs::remove_file(&path);
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use wf_library::{Catalog, Kind};

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wf-starter-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn adds_all_twelve_once_and_deleted_ones_stay_deleted() {
        let library = scratch("once");
        let mut s = Settings::default();
        assert!(add_once(&mut s, &library));
        assert!(s.starter_wallpapers_added);

        let cat = Catalog::scan(&[&library]);
        assert!(cat.warnings.is_empty(), "{:?}", cat.warnings);
        let titles = |kind| {
            let mut t: Vec<_> = cat.items.iter().filter(|i| i.kind == kind).map(|i| i.title.as_str()).collect();
            t.sort();
            t
        };
        assert_eq!(
            titles(Kind::Image),
            [
                "Evening hills",
                "First snow",
                "Fog in the pines",
                "Late train home",
                "Noon dunes",
                "October road",
                "Orrery",
                "Shapes on paper",
                "Winter bay",
            ]
        );
        assert_eq!(titles(Kind::Web), ["Koi pond", "Ringed", "Slow tide"]);
        assert_eq!(cat.items.len(), 12);
        for i in &cat.items {
            assert!(i.entry.as_ref().is_some_and(|e| e.is_file()) && i.preview.is_some(), "{}", i.title);
        }

        let gone = library.join("Starter").join("Orrery.png");
        fs::remove_file(&gone).unwrap();
        fs::remove_dir_all(library.join("Starter").join("Ringed")).unwrap();
        assert!(!add_once(&mut s, &library));
        assert!(!gone.exists());
        assert_eq!(Catalog::scan(&[&library]).items.len(), 10);
        fs::remove_dir_all(library).unwrap();
    }

    #[test]
    fn keeps_existing_files_and_retries_after_a_failure() {
        let library = scratch("existing");
        fs::create_dir_all(&library).unwrap();
        let mut s = Settings::default();
        // a file where the folder should go stands in for a folder that can't be written
        fs::write(library.join("Starter"), b"x").unwrap();
        assert!(!add_once(&mut s, &library));
        assert!(!s.starter_wallpapers_added, "tried again next start");

        fs::remove_file(library.join("Starter")).unwrap();
        let mine = library.join("Starter").join("Orrery.png");
        fs::create_dir_all(mine.parent().unwrap()).unwrap();
        fs::write(&mine, b"mine").unwrap();
        assert!(add_once(&mut s, &library));
        assert_eq!(fs::read(&mine).unwrap(), b"mine");
        assert!(library.join("Starter").join("Winter bay.png").is_file());
        fs::remove_dir_all(library).unwrap();
    }

    #[test]
    fn moving_ones_need_no_network() {
        for (name, bytes) in FILES.iter().filter(|(n, _)| n.ends_with(".html")) {
            let html = std::str::from_utf8(bytes).unwrap().replace("http://www.w3.org/2000/svg", "");
            assert!(!html.contains("://") && !html.contains("<script"), "{name}");
            assert!(html.contains("prefers-reduced-motion"), "{name}");
        }
    }
}
