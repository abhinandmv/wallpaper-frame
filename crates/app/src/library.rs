//! The tray "Library": wallpapers found in Videos, Pictures and Wallpaper Engine's workshop
//! folders, scanned once on a background thread.

use std::path::PathBuf;
use std::sync::mpsc::{Receiver, channel};

use wf_library::{Catalog, Item, Kind};

/// Most items the tray submenu lists.
pub const MENU_LIMIT: usize = 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Entry {
    pub title: String,
    pub path: String,
}

/// Starts the scan; the result arrives once on the returned channel.
pub fn scan_in_background() -> Receiver<Vec<Entry>> {
    let (tx, rx) = channel();
    let _ = std::thread::Builder::new().name("library scan".into()).spawn(move || {
        let _ = tx.send(menu_entries(Catalog::scan(&roots()).items));
    });
    rx
}

fn roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|home| vec![home.join("Videos"), home.join("Pictures")])
        .unwrap_or_default();
    roots.extend(wf_library::installed_workshop_dirs());
    roots
}

/// Items we can play today, sorted by title, capped for the menu.
pub fn menu_entries(items: Vec<Item>) -> Vec<Entry> {
    let mut entries: Vec<Entry> = items
        .into_iter()
        .filter(|i| matches!(i.kind, Kind::Video | Kind::Image | Kind::Gif | Kind::Web | Kind::Application))
        .filter_map(|i| {
            let path = i.entry?.to_string_lossy().into_owned();
            Some(Entry { title: i.title, path })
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
        let titles: Vec<_> = menu_entries(items).into_iter().map(|e| e.title).collect();
        assert_eq!(titles, ["apple", "Demo", "Mango", "site", "zebra"]);
    }

    #[test]
    fn caps_the_menu() {
        let items = (0..100).map(|i| item(&format!("w{i:03}"), Kind::Video, Some("x.mp4"))).collect();
        let got = menu_entries(items);
        assert_eq!(got.len(), MENU_LIMIT);
        assert_eq!(got[0].title, "w000");
    }
}
