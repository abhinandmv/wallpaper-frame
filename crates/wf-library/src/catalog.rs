//! Scanning folders for wallpapers.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Serialize;

use crate::manifest::{Kind, Manifest, join_inside};

/// How deep below a root the scanner looks for wallpapers.
const MAX_DEPTH: usize = 4;

/// One wallpaper found on disk.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Item {
    /// Stable id: the workshop id, or a hash of the canonical path.
    pub id: String,
    pub title: String,
    pub kind: Kind,
    /// The wallpaper folder (for loose files, the file's folder).
    pub folder: PathBuf,
    /// Absolute entry file; `None` only for presets.
    pub entry: Option<PathBuf>,
    /// Preview image, only if it exists.
    pub preview: Option<PathBuf>,
    /// Parsed project.json; `None` for loose media files.
    pub manifest: Option<Manifest>,
}

/// Every wallpaper found under some roots, plus what was skipped and why.
#[derive(Debug, Clone, Default)]
pub struct Catalog {
    pub items: Vec<Item>,
    pub warnings: Vec<String>,
}

/// Stable id from a path: `wf-` plus a 64-bit FNV-1a hash of the
/// canonical, lower-cased, backslash-separated path.
pub fn stable_id(path: &Path) -> String {
    let canon = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let s = canon.to_string_lossy().replace('/', "\\").to_lowercase();
    let s = s.strip_prefix(r"\\?\").unwrap_or(&s);
    let s = s.trim_end_matches('\\');
    let hash = s.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    });
    format!("wf-{hash:016x}")
}

impl Catalog {
    /// Scans every root; bad items become warnings, never failures.
    pub fn scan<P: AsRef<Path>>(roots: &[P]) -> Catalog {
        let mut cat = Catalog::default();
        let mut seen = HashSet::new();
        for root in roots {
            let root = root.as_ref();
            if !root.is_dir() {
                cat.warnings
                    .push(format!("{}: not a folder", root.display()));
                continue;
            }
            cat.visit(root, 0, &mut seen);
        }
        cat
    }

    /// Finds by exact id, then exact title, then title substring (case-insensitive).
    pub fn find(&self, query: &str) -> Option<&Item> {
        let q = query.trim().to_lowercase();
        self.items
            .iter()
            .find(|i| i.id.eq_ignore_ascii_case(query.trim()))
            .or_else(|| self.items.iter().find(|i| i.title.to_lowercase() == q))
            .or_else(|| {
                (!q.is_empty())
                    .then(|| {
                        self.items
                            .iter()
                            .find(|i| i.title.to_lowercase().contains(&q))
                    })
                    .flatten()
            })
    }

    fn visit(&mut self, dir: &Path, depth: usize, seen: &mut HashSet<String>) {
        if dir.join("project.json").is_file() {
            match project_item(dir) {
                Ok(item) => self.add(item, seen),
                Err(why) => self.warnings.push(format!("{}: {why}", dir.display())),
            }
            return;
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(e) => e,
            Err(e) => return self.warnings.push(format!("{}: {e}", dir.display())),
        };
        let mut paths: Vec<PathBuf> = entries.filter_map(|e| e.ok().map(|e| e.path())).collect();
        paths.sort();
        if let Some(item) = live2d_item(dir, &paths) {
            return self.add(item, seen);
        }
        for path in paths {
            if path.is_dir() {
                // Dot folders are hidden working folders (e.g. a copy still in progress).
                let hidden = path.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.'));
                if depth < MAX_DEPTH && !hidden {
                    self.visit(&path, depth + 1, seen);
                }
            } else if let Some(item) = loose_item(&path) {
                self.add(item, seen);
            }
        }
    }

    fn add(&mut self, item: Item, seen: &mut HashSet<String>) {
        if seen.insert(item.id.clone()) {
            self.items.push(item);
        } else {
            self.warnings.push(format!(
                "{}: duplicate of id {}",
                item.folder.display(),
                item.id
            ));
        }
    }
}

fn project_item(dir: &Path) -> Result<Item, String> {
    let m = Manifest::load(dir).map_err(|e| e.to_string())?;
    let entry = match m.kind {
        Kind::Preset if m.entry.is_none() => None,
        _ => Some(m.entry_path(dir).map_err(|e| e.to_string())?),
    };
    let preview = m
        .preview
        .as_deref()
        .and_then(|p| join_inside(dir, p).ok())
        .filter(|p| p.is_file());
    let title = if m.title.is_empty() {
        folder_name(dir)
    } else {
        m.title.clone()
    };
    Ok(Item {
        id: m.workshop_id.clone().unwrap_or_else(|| stable_id(dir)),
        title,
        kind: m.kind,
        folder: dir.to_path_buf(),
        entry,
        preview,
        manifest: Some(m),
    })
}

fn loose_item(file: &Path) -> Option<Item> {
    let name = file.file_name()?.to_string_lossy();
    let kind = Kind::from_file_name(&name);
    if !matches!(kind, Kind::Video | Kind::Image | Kind::Gif | Kind::Web) {
        return None;
    }
    Some(Item {
        id: stable_id(file),
        title: file.file_stem()?.to_string_lossy().into_owned(),
        kind,
        folder: file.parent()?.to_path_buf(),
        entry: Some(file.to_path_buf()),
        preview: matches!(kind, Kind::Image | Kind::Gif).then(|| file.to_path_buf()),
        manifest: None,
    })
}

/// A loose Live2D model: a folder holding a `*.model3.json` and a `.moc3`.
/// `paths` are the folder's sorted entries.
fn live2d_item(dir: &Path, paths: &[PathBuf]) -> Option<Item> {
    let lower = |p: &PathBuf| p.file_name().map(|n| n.to_string_lossy().to_lowercase());
    let is_file_ending =
        |p: &PathBuf, ext: &str| p.is_file() && lower(p).is_some_and(|n| n.ends_with(ext));
    let model = paths.iter().find(|p| is_file_ending(p, ".model3.json"))?;
    paths.iter().find(|p| is_file_ending(p, ".moc3"))?;
    let preview = paths.iter().find(|p| {
        is_file_ending(p, ".png")
            && lower(p).is_some_and(|n| {
                ["preview", "icon", "thumbnail"]
                    .iter()
                    .any(|w| n.starts_with(w))
            })
    });
    Some(Item {
        id: stable_id(dir),
        title: folder_name(dir),
        kind: Kind::Live2d,
        folder: dir.to_path_buf(),
        entry: Some(model.clone()),
        preview: preview.cloned(),
        manifest: None,
    })
}

fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Scratch;

    #[test]
    fn finds_project_folders_and_looks_up_by_id_or_title() {
        let s = Scratch::new("lookup");
        s.put(
            "200001/project.json",
            r#"{"title":"Misty Pines","type":"scene","file":"scene.json","preview":"preview.png","workshopid":"200001"}"#,
        );
        s.put("200001/preview.png", "png");
        s.put(
            "mine/project.json",
            r#"{"title":"Neon Alley","type":"video","file":"alley.mp4"}"#,
        );

        let cat = Catalog::scan(&[&s.0]);
        assert_eq!(cat.items.len(), 2, "{:?}", cat.warnings);
        assert!(cat.warnings.is_empty());

        let pines = cat.find("200001").unwrap();
        assert_eq!(pines.title, "Misty Pines");
        assert_eq!(pines.kind, Kind::Scene);
        assert_eq!(
            pines.preview.as_deref(),
            Some(s.0.join("200001").join("preview.png").as_path())
        );
        assert_eq!(
            pines.entry.as_deref(),
            Some(s.0.join("200001").join("scene.json").as_path())
        );

        let alley = cat.find("NEON alley").unwrap();
        assert_eq!(alley.kind, Kind::Video);
        assert!(alley.id.starts_with("wf-"));
        assert_eq!(alley.preview, None);
        assert_eq!(cat.find("alley").unwrap().id, alley.id);
        assert_eq!(
            cat.find(&alley.id.to_uppercase()).unwrap().title,
            "Neon Alley"
        );
        assert!(cat.find("nothing like this").is_none());
        assert!(cat.find("").is_none());
    }

    #[test]
    fn exact_title_beats_substring() {
        let s = Scratch::new("exact");
        s.put(
            "a/project.json",
            r#"{"title":"Rain Forest","file":"a.mp4"}"#,
        );
        s.put("b/project.json", r#"{"title":"Rain","file":"b.mp4"}"#);
        assert_eq!(Catalog::scan(&[&s.0]).find("rain").unwrap().title, "Rain");
    }

    #[test]
    fn ids_do_not_change_when_items_are_added() {
        let s = Scratch::new("stable");
        s.put("one/project.json", r#"{"title":"One","file":"1.mp4"}"#);
        s.put("loose.png", "x");
        let before = Catalog::scan(&[&s.0]);

        s.put("0-first/project.json", r#"{"title":"Zero","file":"0.mp4"}"#);
        s.put("aaa.mp4", "x");
        let after = Catalog::scan(&[&s.0]);
        assert_eq!(after.items.len(), 4);
        for old in &before.items {
            assert_eq!(after.find(&old.id).unwrap().title, old.title);
        }

        assert_eq!(
            stable_id(Path::new(r"c:\lib\431960\111")),
            stable_id(Path::new("C:/LIB/431960/111/"))
        );
        assert_ne!(
            stable_id(Path::new(r"c:\lib\431960\111")),
            stable_id(Path::new(r"c:\lib\431960\222"))
        );
    }

    #[test]
    fn broken_items_become_warnings_without_hiding_good_ones() {
        let s = Scratch::new("broken");
        s.put("good/project.json", r#"{"title":"Good","file":"g.mp4"}"#);
        s.put("syntax/project.json", r#"{"title": "Oops" "#);
        s.put("array/project.json", "[]");
        s.put(
            "escape/project.json",
            r#"{"title":"Sneaky","file":"../../outside.mp4"}"#,
        );
        s.put("nofile/project.json", r#"{"title":"Empty","type":"video"}"#);
        s.put(
            "dup1/project.json",
            r#"{"title":"D1","file":"x.mp4","workshopid":"7"}"#,
        );
        s.put(
            "dup2/project.json",
            r#"{"title":"D2","file":"x.mp4","workshopid":"7"}"#,
        );
        s.put(
            "preset/project.json",
            r#"{"title":"Tweak","dependency":"7","preset":{"a":1}}"#,
        );

        let cat = Catalog::scan(&[s.0.as_path(), s.0.join("missing-root").as_path()]);
        let mut titles: Vec<_> = cat.items.iter().map(|i| i.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, ["D1", "Good", "Tweak"]);
        assert_eq!(cat.warnings.len(), 6, "{:#?}", cat.warnings);
        let preset = cat.find("tweak").unwrap();
        assert_eq!((preset.kind, preset.entry.as_ref()), (Kind::Preset, None));
    }

    #[test]
    fn loose_media_files_are_wallpapers_and_other_files_are_ignored() {
        let s = Scratch::new("loose");
        for f in [
            "clip.MP4",
            "a.mkv",
            "b.webm",
            "c.mov",
            "d.avi",
            "e.wmv",
            "p.png",
            "q.JPG",
            "r.jpeg",
            "s.bmp",
            "t.webp",
            "u.gif",
            "v.tiff",
            "page.html",
        ] {
            s.put(&format!("media/{f}"), "x");
        }
        for f in ["notes.txt", "data.json", "tool.exe", "noext"] {
            s.put(&format!("media/{f}"), "x");
        }
        let cat = Catalog::scan(&[&s.0]);
        assert_eq!(
            cat.items.len(),
            14,
            "{:?}",
            cat.items.iter().map(|i| &i.title).collect::<Vec<_>>()
        );
        assert_eq!(cat.find("clip").unwrap().kind, Kind::Video);
        assert_eq!(cat.find("u").unwrap().kind, Kind::Gif);
        assert_eq!(cat.find("page").unwrap().kind, Kind::Web);
        let pic = cat.find("p").unwrap();
        assert_eq!(pic.kind, Kind::Image);
        assert_eq!(pic.preview, pic.entry);
        assert!(pic.manifest.is_none());
    }

    #[test]
    fn files_inside_a_project_folder_are_not_separate_items() {
        let s = Scratch::new("inside");
        s.put("proj/project.json", r#"{"title":"Proj","file":"main.mp4"}"#);
        s.put("proj/main.mp4", "x");
        s.put("proj/preview.jpg", "x");
        s.put("proj/nested/other.mp4", "x");
        assert_eq!(Catalog::scan(&[&s.0]).items.len(), 1);
    }

    #[test]
    fn dot_folders_are_skipped() {
        let s = Scratch::new("dot");
        s.put("Workshop/.123.partial/rain.mp4", "x");
        s.put("Workshop/123/project.json", r#"{"title":"Rain","file":"rain.mp4"}"#);
        s.put("Workshop/123/rain.mp4", "x");
        let titles: Vec<_> = Catalog::scan(&[&s.0]).items.into_iter().map(|i| i.title).collect();
        assert_eq!(titles, ["Rain"]);
    }

    #[test]
    fn unicode_and_space_paths_and_jsonc_manifests_work() {
        let s = Scratch::new("ünï cödé");
        s.put(
            "Mes fonds d'écran/夜の街 2/project.json",
            "\u{feff}{ // comment\n \"title\": \"夜の街\", \"file\": \"動画 1.mp4\", \"preview\": \"プレビュー.jpg\", }",
        );
        s.put("Mes fonds d'écran/夜の街 2/プレビュー.jpg", "x");
        s.put("Mes fonds d'écran/plage été.webp", "x");
        let cat = Catalog::scan(&[&s.0]);
        assert!(cat.warnings.is_empty(), "{:?}", cat.warnings);
        let night = cat.find("夜の街").unwrap();
        assert!(night.entry.as_ref().unwrap().ends_with("動画 1.mp4"));
        assert!(night.preview.is_some());
        assert_eq!(cat.find("PLAGE ÉTÉ").unwrap().kind, Kind::Image);
    }

    #[test]
    fn missing_title_falls_back_to_folder_name_and_roots_are_deduplicated() {
        let s = Scratch::new("fallback");
        s.put("Untitled Thing/project.json", r#"{"file":"x.mp4"}"#);
        let cat = Catalog::scan(&[&s.0, &s.0]);
        assert_eq!(cat.items.len(), 1);
        assert_eq!(cat.items[0].title, "Untitled Thing");
        assert_eq!(cat.warnings.len(), 1);
    }

    #[test]
    fn loose_live2d_model_folders_are_one_item_without_their_textures() {
        let s = Scratch::new("live2d");
        for f in [
            "Hiyori/hiyori.model3.json",
            "Hiyori/hiyori.moc3",
            "Hiyori/Icon.PNG",
            "Hiyori/hiyori.2048/texture_00.png",
            "Hiyori/texture_01.png",
            "Hiyori/motions/idle.motion3.json",
            "Hiyori/extra.mp4",
            "bare/bare.model3.json",
            "bare/bare.moc3",
            "bare/texture_00.png",
            "nomoc/x.model3.json",
            "nomoc/shown.png",
        ] {
            s.put(&format!("collection/sub/{f}"), "x");
        }
        s.put(
            "proj/project.json",
            r#"{"title":"Proj","type":"video","file":"main.mp4"}"#,
        );
        s.put("proj/m.model3.json", "x");
        s.put("proj/m.moc3", "x");

        let cat = Catalog::scan(&[&s.0]);
        assert!(cat.warnings.is_empty(), "{:?}", cat.warnings);
        let mut titles: Vec<_> = cat.items.iter().map(|i| i.title.as_str()).collect();
        titles.sort();
        assert_eq!(titles, ["Hiyori", "Proj", "bare", "shown"]);

        let dir = s.0.join("collection/sub/Hiyori");
        let hiyori = cat.find("hiyori").unwrap();
        assert_eq!(hiyori.kind, Kind::Live2d);
        assert_eq!(hiyori.id, stable_id(&dir));
        assert_eq!(hiyori.folder, dir);
        assert_eq!(hiyori.entry, Some(dir.join("hiyori.model3.json")));
        assert_eq!(hiyori.preview, Some(dir.join("Icon.PNG")));
        assert!(hiyori.manifest.is_none());

        assert_eq!(cat.find("bare").unwrap().preview, None);
        assert_eq!(cat.find("proj").unwrap().kind, Kind::Video);
    }

    #[test]
    fn a_root_that_is_itself_a_wallpaper_is_found() {
        let s = Scratch::new("selfroot");
        s.put("project.json", r#"{"title":"Root","file":"r.mp4"}"#);
        assert_eq!(Catalog::scan(&[&s.0]).items[0].title, "Root");
    }
}
