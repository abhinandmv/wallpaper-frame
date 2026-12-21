//! The library: the wallpapers inside the one wallpaper folder the user picked (nothing else
//! on the PC is scanned), plus installed Steam Workshop items, which the manager lists on
//! their own page. Scans run on a background thread.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use wf_library::{Catalog, Item, Kind};
use wf_manager::ipc::WallpaperInfo;

/// Most items the tray submenu lists.
pub const MENU_LIMIT: usize = 30;

/// File types "Add wallpapers" accepts (the same list the file dialog offers).
pub const ADDABLE: [&str; 20] = [
    "mp4", "m4v", "mov", "wmv", "mkv", "avi", "webm", "png", "jpg", "jpeg", "bmp", "gif", "webp", "tif", "tiff", "html",
    "htm", "zip", "7z", "jfif",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub title: String,
    pub path: String,
}

/// One finished scan: the wallpaper folder's items and the installed Workshop items, the
/// manager's view of both (sizes are read here, off the UI thread) and what was skipped.
pub struct Scan {
    pub library: Vec<Item>,
    pub workshop: Vec<Item>,
    pub infos: Vec<WallpaperInfo>,
    pub workshop_infos: Vec<WallpaperInfo>,
    pub warnings: Vec<String>,
    /// Why the Workshop may be empty, checked with the scan.
    pub steam: wf_library::SteamStatus,
}

/// Starts a scan of `folder` (created if missing) and the Workshop; the result arrives once
/// on the returned channel. Afterwards thumbnails in `thumbs` that belong to neither are
/// deleted, so previews of files that were never meant to be in the library don't linger.
pub fn scan_in_background(folder: PathBuf, thumbs: PathBuf) -> Receiver<Scan> {
    let (tx, rx) = channel();
    let _ = std::thread::Builder::new().name("library scan".into()).spawn(move || {
        let mut scan = scan(&folder, &wf_library::installed_workshop_dirs());
        scan.steam = wf_library::steam_status();
        wf_manager::thumbs::prune_cache(&thumbs, scan.infos.iter().chain(&scan.workshop_infos));
        let _ = tx.send(scan);
    });
    rx
}

fn scan(folder: &Path, workshop_dirs: &[PathBuf]) -> Scan {
    let _ = std::fs::create_dir_all(folder);
    let lib = Catalog::scan(&roots(folder));
    let mut ws = Catalog::scan(workshop_dirs);
    // A wallpaper folder chosen inside Steam's folder would list items twice. Our own copies
    // (crate::archive) are listed in both places: the Library plays the copy, Installed
    // marks the original as copied.
    ws.items.retain(|w| !inside(&w.folder, folder));
    let infos = lib.items.iter().map(|i| WallpaperInfo::from_item(i, folder)).collect();
    let listed = crate::archive::listed(folder);
    let workshop_infos = ws
        .items
        .iter()
        .map(|i| {
            let mut info = WallpaperInfo::from_item(i, folder);
            info.copied = crate::archive::copy_dir(&i.folder, folder).is_some_and(|c| c.join("project.json").is_file());
            info.copy_deleted = !info.copied && i.folder.file_name().and_then(|n| n.to_str()).is_some_and(|n| listed.contains(n));
            info
        })
        .collect();
    let mut warnings = lib.warnings;
    warnings.extend(ws.warnings);
    Scan { library: lib.items, workshop: ws.items, infos, workshop_infos, warnings, steam: wf_library::SteamStatus::Ready }
}

/// What the Library scans: only the wallpaper folder.
pub fn roots(folder: &Path) -> Vec<PathBuf> {
    vec![folder.to_path_buf()]
}

/// Where online downloads go inside the wallpaper folder.
pub fn downloads_dir(folder: &Path) -> PathBuf {
    folder.join("Downloads")
}

/// What adding files did: the new wallpapers (files, or folders for unpacked archives) and
/// one line per file that failed.
#[derive(Debug, Default)]
pub struct Added {
    pub added: Vec<PathBuf>,
    pub errors: Vec<String>,
}

/// Copies `paths` into `folder` (the originals stay where they are); `.zip`/`.7z` are
/// unpacked there by wf-import. Files already inside the folder are used as they are.
/// Blocking: call it on a worker thread.
pub fn add_files(paths: &[PathBuf], folder: &Path) -> Added {
    let mut out = Added::default();
    let name = |p: &Path| p.file_name().map_or_else(|| p.display().to_string(), |n| n.to_string_lossy().into_owned());
    for p in paths {
        let ext = p.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase();
        let result = if !p.is_file() {
            Err("not a file".to_string())
        } else if !ADDABLE.contains(&ext.as_str()) {
            Err("not a video, picture, GIF, web page or .zip/.7z".to_string())
        } else if inside(p, folder) {
            Ok(p.clone())
        } else if wf_import::is_archive(p) {
            let options = wf_import::ImportOptions { library: folder.to_path_buf(), ..Default::default() };
            wf_import::import(p, &options).map(|r| r.folder).map_err(|e| e.to_string())
        } else {
            copy_into(p, folder).map_err(|e| e.to_string())
        };
        match result {
            Ok(added) => out.added.push(added),
            Err(e) => out.errors.push(format!("{}: {e}", name(p))),
        }
    }
    out
}

/// True when `path` is somewhere inside `folder` (compared case-insensitively).
fn inside(path: &Path, folder: &Path) -> bool {
    let key = |p: &Path| std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()).to_string_lossy().to_lowercase();
    let (p, f) = (key(path), key(folder));
    p.len() > f.len() && p.starts_with(&f) && matches!(p.as_bytes()[f.len()], b'\\' | b'/')
}

/// Copies `src` into `folder`, naming it `name (2).ext`, `name (3).ext`… if taken.
pub fn copy_into(src: &Path, folder: &Path) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(folder)?;
    let stem = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "wallpaper".into());
    let ext = src.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    for n in 1.. {
        let name = if n == 1 { format!("{stem}{ext}") } else { format!("{stem} ({n}){ext}") };
        let dest = folder.join(name);
        // create_new claims the name atomically, so two copies never pick the same one.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&dest) {
            Ok(file) => {
                drop(file);
                if let Err(e) = std::fs::copy(src, &dest) {
                    let _ = std::fs::remove_file(&dest);
                    return Err(e);
                }
                return Ok(dest);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    unreachable!("ran out of names")
}

/// The file to show for something [`add_files`] added: the file itself, or the entry of
/// the wallpaper an archive unpacked into.
pub fn playable(added: &Path) -> Option<String> {
    if added.is_file() {
        return Some(added.to_string_lossy().into_owned());
    }
    let cat = Catalog::scan(&[added]);
    cat.items.iter().find_map(|i| i.entry.as_ref()).map(|e| e.to_string_lossy().into_owned())
}

/// Items we can play today, sorted by title, capped for the menu.
pub fn menu_entries(items: &[Item]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = items
        .iter()
        .filter(|i| matches!(i.kind, Kind::Video | Kind::Image | Kind::Gif | Kind::Web | Kind::Application | Kind::Scene | Kind::Live2d))
        .filter_map(|i| {
            let path = i.entry.as_ref()?.to_string_lossy().into_owned();
            Some(Entry { title: i.title.clone(), path })
        })
        .collect();
    entries.sort_by_cached_key(|e| (e.title.to_lowercase(), e.path.clone()));
    entries.truncate(MENU_LIMIT);
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(title: &str, kind: Kind, entry: Option<&str>) -> Item {
        Item {
            id: title.into(),
            title: title.into(),
            kind,
            folder: PathBuf::from("C:\\w"),
            entry: entry.map(PathBuf::from),
            preview: None,
            manifest: None,
        }
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wf-library-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(p: &Path, body: &[u8]) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    #[test]
    fn keeps_playable_kinds_sorted_by_title() {
        let items = vec![
            item("zebra", Kind::Video, Some("z.mp4")),
            item("Scene", Kind::Scene, Some("scene.json")),
            item("apple", Kind::Gif, Some("a.gif")),
            item("Mango", Kind::Image, Some("m.png")),
            item("site", Kind::Web, Some("index.html")),
            item("Demo", Kind::Application, Some("demo.exe")),
            item("preset", Kind::Video, None),
        ];
        let titles: Vec<_> = menu_entries(&items).into_iter().map(|e| e.title).collect();
        assert_eq!(titles, ["apple", "Demo", "Mango", "Scene", "site", "zebra"]);
    }

    #[test]
    fn caps_the_menu() {
        let items: Vec<Item> = (0..100).map(|i| item(&format!("w{i:03}"), Kind::Video, Some("x.mp4"))).collect();
        let got = menu_entries(&items);
        assert_eq!(got.len(), MENU_LIMIT);
        assert_eq!(got[0].title, "w000");
    }

    #[test]
    fn only_the_wallpaper_folder_is_scanned() {
        let d = scratch("roots");
        let pictures = d.join("Pictures");
        let folder = pictures.join("wallpaper frame");
        put(&pictures.join("holiday.png"), b"x");
        put(&pictures.join("Screenshots").join("shot.png"), b"x");
        put(&d.join("Videos").join("family.mp4"), b"x");
        put(&folder.join("sea.mp4"), b"x");
        put(&folder.join("Downloads").join("peak.jpg"), b"x");
        let workshop = d.join("workshop");
        put(&workshop.join("123").join("project.json"), br#"{"title":"Rain","type":"video","file":"rain.mp4"}"#);
        put(&workshop.join("123").join("rain.mp4"), b"x");

        assert_eq!(roots(&folder), std::slice::from_ref(&folder));
        let s = scan(&folder, std::slice::from_ref(&workshop));
        let mut titles: Vec<_> = s.library.iter().map(|i| i.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, ["peak", "sea"], "personal photos, screenshots and videos stay out");
        assert_eq!(s.workshop.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["Rain"]);
        assert_eq!((s.infos.len(), s.workshop_infos.len()), (2, 1));
        assert!(s.infos.iter().all(|i| i.deletable), "inside the wallpaper folder");
        assert!(!s.workshop_infos[0].deletable, "Steam owns Workshop items");

        // A missing wallpaper folder is created on first use.
        let fresh = d.join("new").join("wallpaper frame");
        assert!(scan(&fresh, &[]).library.is_empty());
        assert!(fresh.is_dir());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn installed_lists_every_workshop_item_and_marks_the_copied_ones() {
        let d = scratch("copies");
        let folder = d.join("walls");
        let workshop = d.join("workshop");
        // Rain has a workshopid, so copy and original share an id; Sun is copied, then deleted.
        for root in [&workshop, &folder.join("Workshop")] {
            put(&root.join("123").join("project.json"), br#"{"title":"Rain","type":"video","file":"rain.mp4","workshopid":"123"}"#);
            put(&root.join("123").join("rain.mp4"), b"x");
        }
        for n in ["456", "789"] {
            put(&workshop.join(n).join("project.json"), br#"{"title":"Sun","type":"video","file":"sun.mp4"}"#);
            put(&workshop.join(n).join("sun.mp4"), b"x");
        }
        put(&folder.join("Workshop").join(".copied"), b"123\n456\n");
        let s = scan(&folder, std::slice::from_ref(&workshop));
        assert_eq!(s.library.iter().map(|i| i.title.as_str()).collect::<Vec<_>>(), ["Rain"]);
        let mut flags: Vec<_> = s
            .workshop_infos
            .iter()
            .map(|i| (Path::new(&i.folder).file_name().unwrap().to_string_lossy().into_owned(), i.copied, i.copy_deleted))
            .collect();
        flags.sort();
        assert_eq!(flags, [("123".into(), true, false), ("456".into(), false, true), ("789".into(), false, false)]);
        assert!(s.infos.iter().all(|i| !i.copied), "only Workshop items carry the flag");

        // A wallpaper folder inside the Workshop folder doesn't list its items twice.
        let s = scan(&workshop, std::slice::from_ref(&workshop));
        assert_eq!((s.library.len(), s.workshop.len()), (3, 0));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn adding_copies_files_in_renames_on_collision_and_unpacks_archives() {
        let d = scratch("add");
        let folder = d.join("walls");
        let src = d.join("elsewhere");
        put(&src.join("sea.mp4"), b"one");
        put(&src.join("notes.txt"), b"x");
        put(&folder.join("sea.mp4"), b"already here");
        put(&folder.join("sea (2).mp4"), b"also taken");
        put(&folder.join("own.png"), b"in place");
        // A .zip with one picture (stored, no compression), written by hand.
        let zip = src.join("pack.zip");
        std::fs::write(&zip, stored_zip("dune.bmp", &wf_manager::demo::sample_bmp(8, 8, 1))).unwrap();

        let paths = [src.join("sea.mp4"), src.join("notes.txt"), folder.join("own.png"), zip.clone(), src.join("missing.mp4")];
        let got = add_files(&paths, &folder);
        assert_eq!(got.added[0], folder.join("sea (3).mp4"));
        assert_eq!(std::fs::read(&got.added[0]).unwrap(), b"one");
        assert_eq!(std::fs::read(folder.join("sea.mp4")).unwrap(), b"already here", "nothing overwritten");
        assert!(src.join("sea.mp4").is_file(), "the original stays");
        assert_eq!(got.added[1], folder.join("own.png"), "already inside: used as it is");
        assert!(got.added[2].starts_with(&folder) && got.added[2].is_dir(), "archives unpack into the folder: {:?}", got.added[2]);
        let shown = playable(&got.added[2]).unwrap();
        assert!(shown.to_lowercase().ends_with("dune.bmp"), "{shown}");
        assert_eq!(playable(&got.added[0]).unwrap(), got.added[0].to_string_lossy());
        assert_eq!(got.errors.len(), 2, "{:?}", got.errors);
        assert!(got.errors[0].starts_with("notes.txt:") && got.errors[1].starts_with("missing.mp4:"), "{:?}", got.errors);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn inside_needs_a_real_child_path() {
        let f = Path::new(r"C:\a\walls");
        assert!(inside(Path::new(r"C:\a\walls\x.png"), f));
        assert!(inside(Path::new(r"c:\A\WALLS\sub\x.png"), f));
        assert!(!inside(Path::new(r"C:\a\walls2\x.png"), f));
        assert!(!inside(f, f));
    }

    /// A one-entry zip archive with the file stored uncompressed.
    fn stored_zip(name: &str, data: &[u8]) -> Vec<u8> {
        let crc = crc32(data);
        let (n, len) = (name.len() as u16, data.len() as u32);
        let mut z = Vec::new();
        z.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        for v in [20u16, 0, 0, 0, 0] {
            z.extend_from_slice(&v.to_le_bytes());
        }
        for v in [crc, len, len] {
            z.extend_from_slice(&v.to_le_bytes());
        }
        z.extend_from_slice(&n.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z.extend_from_slice(name.as_bytes());
        z.extend_from_slice(data);
        let central_at = z.len() as u32;
        z.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        for v in [20u16, 20, 0, 0, 0, 0] {
            z.extend_from_slice(&v.to_le_bytes());
        }
        for v in [crc, len, len] {
            z.extend_from_slice(&v.to_le_bytes());
        }
        for v in [n, 0, 0, 0, 0] {
            z.extend_from_slice(&v.to_le_bytes());
        }
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(&0u32.to_le_bytes());
        z.extend_from_slice(name.as_bytes());
        let central_len = z.len() as u32 - central_at;
        z.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
        for v in [0u16, 0, 1, 1] {
            z.extend_from_slice(&v.to_le_bytes());
        }
        z.extend_from_slice(&central_len.to_le_bytes());
        z.extend_from_slice(&central_at.to_le_bytes());
        z.extend_from_slice(&0u16.to_le_bytes());
        z
    }

    fn crc32(data: &[u8]) -> u32 {
        !data.iter().fold(!0u32, |c, &b| (0..8).fold(c ^ u32::from(b), |c, _| if c & 1 != 0 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 }))
    }
}
