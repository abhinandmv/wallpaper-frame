//! The library: wallpapers found in Videos, Pictures, the user's extra folders, installed
//! workshop items and our own imports and downloads, scanned on a background thread.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use wf_library::{Catalog, Item, Kind};
use wf_manager::ipc::WallpaperInfo;

/// Most items the tray submenu lists.
pub const MENU_LIMIT: usize = 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub title: String,
    pub path: String,
}

/// One finished scan: the items, the manager's view of them (sizes are read here, off the
/// UI thread) and what was skipped.
pub struct Scan {
    pub items: Vec<Item>,
    pub infos: Vec<WallpaperInfo>,
    pub warnings: Vec<String>,
}

/// Starts a scan; the result arrives once on the returned channel.
/// `extra` is the user's own library folders.
pub fn scan_in_background(extra: Vec<String>) -> Receiver<Scan> {
    let (tx, rx) = channel();
    let _ = std::thread::Builder::new().name("library scan".into()).spawn(move || {
        let cat = Catalog::scan(&roots(&extra));
        let managed = downloads_dir();
        let infos = cat.items.iter().map(|i| WallpaperInfo::from_item(i, &managed)).collect();
        let _ = tx.send(Scan { items: cat.items, infos, warnings: cat.warnings });
    });
    rx
}

/// Our own folder: imports and online downloads land here, and only here may the manager delete.
pub fn downloads_dir() -> PathBuf {
    wf_manager::guard::downloads_dir()
}

pub fn imports_dir() -> PathBuf {
    downloads_dir().join("imported")
}

pub fn online_dir() -> PathBuf {
    downloads_dir().join("online")
}

/// Folders to scan: Videos, Pictures, the user's extra folders, workshop content and ours.
/// Missing folders are left out so they don't show up as scan warnings.
pub fn roots(extra: &[String]) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|home| vec![home.join("Videos"), home.join("Pictures")])
        .unwrap_or_default();
    roots.extend(extra.iter().map(PathBuf::from));
    roots.extend(wf_library::installed_workshop_dirs());
    roots.push(downloads_dir());
    roots.retain(|r| Path::new(r).is_dir());
    roots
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
}
