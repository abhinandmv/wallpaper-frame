//! Wallpaper Engine style `project.json` manifests.

use std::fmt;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use serde_json::{Map, Value};

use crate::relaxed::parse_relaxed;

/// What kind of wallpaper an item is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Video,
    Scene,
    Web,
    Application,
    Image,
    Gif,
    Live2d,
    /// A workshop item that only overrides settings of another item.
    Preset,
    Unknown,
}

impl Kind {
    /// Kind named by a manifest `type` value, if recognised.
    pub fn from_name(name: &str) -> Option<Kind> {
        Some(match name.trim().to_ascii_lowercase().as_str() {
            "video" => Kind::Video,
            "scene" => Kind::Scene,
            "web" => Kind::Web,
            "application" | "app" => Kind::Application,
            "image" => Kind::Image,
            "gif" => Kind::Gif,
            "live2d" | "cubism" => Kind::Live2d,
            "preset" => Kind::Preset,
            _ => return None,
        })
    }

    /// Kind implied by a file name's extension.
    pub fn from_file_name(name: &str) -> Kind {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".model3.json") {
            return Kind::Live2d;
        }
        match lower.rsplit_once('.').map(|(_, ext)| ext) {
            Some("mp4" | "mkv" | "webm" | "mov" | "avi" | "wmv" | "m4v") => Kind::Video,
            Some("json") => Kind::Scene,
            Some("html" | "htm") => Kind::Web,
            Some("exe") => Kind::Application,
            Some("png" | "jpg" | "jpeg" | "bmp" | "webp" | "tif" | "tiff") => Kind::Image,
            Some("gif") => Kind::Gif,
            _ => Kind::Unknown,
        }
    }
}

/// One user-adjustable setting declared under `general.properties`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Setting {
    pub key: String,
    /// Control type as written, e.g. `color`, `slider`, `bool`, `combo`.
    pub control: String,
    pub label: String,
    pub default: Value,
    pub order: i64,
    /// Remaining fields (min, max, options, condition...) as written.
    pub extra: Map<String, Value>,
}

/// A parsed `project.json`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Manifest {
    pub title: String,
    pub kind: Kind,
    pub entry: Option<String>,
    pub preview: Option<String>,
    pub tags: Vec<String>,
    pub rating: Option<String>,
    pub workshop_id: Option<String>,
    /// Workshop id of the item a preset builds on.
    pub depends_on: Option<String>,
    /// Setting values a preset overrides (nulls dropped).
    pub overrides: Map<String, Value>,
    /// Settings sorted by their `order`.
    pub settings: Vec<Setting>,
}

/// Errors from reading wallpapers.
#[derive(Debug)]
pub enum LibraryError {
    Io(std::io::Error),
    Json(serde_json::Error),
    NotAnObject,
    /// A manifest path that is empty or points outside the wallpaper folder.
    UnsafePath(String),
}

impl fmt::Display for LibraryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LibraryError::Io(e) => write!(f, "cannot read: {e}"),
            LibraryError::Json(e) => write!(f, "bad json: {e}"),
            LibraryError::NotAnObject => f.write_str("project.json is not a JSON object"),
            LibraryError::UnsafePath(p) => write!(f, "path leaves the wallpaper folder: {p:?}"),
        }
    }
}

impl std::error::Error for LibraryError {}

impl From<std::io::Error> for LibraryError {
    fn from(e: std::io::Error) -> Self {
        LibraryError::Io(e)
    }
}

/// Case-insensitive object lookup.
fn field<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a Value> {
    obj.get(key).or_else(|| {
        obj.iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v)
    })
}

/// Strings and numbers as text (workshop ids appear as both).
fn text(v: Option<&Value>) -> Option<String> {
    match v? {
        Value::String(s) if !s.trim().is_empty() => Some(s.trim().to_owned()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

impl Manifest {
    /// Parses manifest text (comments and trailing commas allowed).
    pub fn parse(text_in: &str) -> Result<Manifest, LibraryError> {
        let root = parse_relaxed(text_in).map_err(LibraryError::Json)?;
        let obj = root.as_object().ok_or(LibraryError::NotAnObject)?;

        let entry = text(field(obj, "file"));
        let depends_on = text(field(obj, "dependency"));
        let overrides: Map<String, Value> = field(obj, "preset")
            .and_then(Value::as_object)
            .map(|m| {
                m.iter()
                    .filter(|(_, v)| !v.is_null())
                    .map(|(k, v)| (k.clone(), v.clone()))
                    .collect()
            })
            .unwrap_or_default();

        let named = text(field(obj, "type")).and_then(|t| Kind::from_name(&t));
        let kind = match (named, &entry) {
            (Some(k), _) => k,
            (None, Some(file)) => Kind::from_file_name(file),
            (None, None) if depends_on.is_some() => Kind::Preset,
            (None, None) => Kind::Unknown,
        };

        let tags = match field(obj, "tags") {
            Some(Value::Array(a)) => a.iter().filter_map(|t| text(Some(t))).collect(),
            Some(v) => text(Some(v)).into_iter().collect(),
            None => Vec::new(),
        };

        let mut settings: Vec<Setting> = field(obj, "general")
            .and_then(Value::as_object)
            .and_then(|g| field(g, "properties"))
            .and_then(Value::as_object)
            .map(|props| {
                props
                    .iter()
                    .filter_map(|(k, v)| Some(Setting::from_json(k, v.as_object()?)))
                    .collect()
            })
            .unwrap_or_default();
        settings.sort_by_key(|s| s.order);

        Ok(Manifest {
            title: text(field(obj, "title")).unwrap_or_default(),
            kind,
            entry,
            preview: text(field(obj, "preview")),
            tags,
            rating: text(field(obj, "contentrating")),
            workshop_id: text(field(obj, "workshopid")),
            depends_on,
            overrides,
            settings,
        })
    }

    /// Reads and parses `<folder>/project.json`.
    pub fn load(folder: &Path) -> Result<Manifest, LibraryError> {
        Manifest::parse(&std::fs::read_to_string(folder.join("project.json"))?)
    }

    /// Absolute path of the entry file inside `folder`, refusing escapes.
    pub fn entry_path(&self, folder: &Path) -> Result<PathBuf, LibraryError> {
        join_inside(folder, self.entry.as_deref().unwrap_or(""))
    }
}

impl Setting {
    fn from_json(key: &str, obj: &Map<String, Value>) -> Setting {
        let mut extra = obj.clone();
        let mut take = |name: &str| {
            let k = extra
                .keys()
                .find(|k| k.eq_ignore_ascii_case(name))
                .cloned()?;
            extra.remove(&k)
        };
        let control = text(take("type").as_ref())
            .unwrap_or_default()
            .to_ascii_lowercase();
        let label = text(take("text").as_ref()).unwrap_or_default();
        let default = take("value").unwrap_or(Value::Null);
        let order = take("order").and_then(|v| v.as_i64()).unwrap_or(i64::MAX);
        Setting {
            key: key.to_owned(),
            control,
            label,
            default,
            order,
            extra,
        }
    }
}

/// Joins a manifest-relative path onto `folder`; rejects empty, absolute,
/// drive-letter, UNC and `..` paths.
pub fn join_inside(folder: &Path, rel: &str) -> Result<PathBuf, LibraryError> {
    let bad = || LibraryError::UnsafePath(rel.to_owned());
    let rel_t = rel.trim();
    if rel_t.is_empty() || rel_t.starts_with(['/', '\\']) || rel_t.contains(':') {
        return Err(bad());
    }
    let mut out = folder.to_path_buf();
    for part in rel_t.split(['/', '\\']) {
        match Path::new(part).components().next() {
            None => {}
            Some(Component::CurDir) => {}
            Some(Component::Normal(_)) => out.push(part),
            Some(_) => return Err(bad()),
        }
    }
    if out == folder { Err(bad()) } else { Ok(out) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn video_manifest_with_mixed_case_keys() {
        let m = Manifest::parse(
            r#"{
                "Title": "Harbour Lights", "TYPE": "Video", "File": "harbour.mp4",
                "Preview": "thumb.gif", "Tags": ["Night", "City"], "ContentRating": "Everyone",
                "WorkshopID": 98765,
                "General": { "Properties": {
                    "glow": { "Order": 2, "Text": "Glow", "Type": "Slider", "Value": 0.5, "min": 0, "max": 1 },
                    "tint": { "order": 1, "text": "Tint", "type": "color", "value": "0.1 0.2 0.3" }
                } },
            }"#,
        )
        .unwrap();
        assert_eq!(m.title, "Harbour Lights");
        assert_eq!(m.kind, Kind::Video);
        assert_eq!(m.entry.as_deref(), Some("harbour.mp4"));
        assert_eq!(m.preview.as_deref(), Some("thumb.gif"));
        assert_eq!(m.tags, ["Night", "City"]);
        assert_eq!(m.rating.as_deref(), Some("Everyone"));
        assert_eq!(m.workshop_id.as_deref(), Some("98765"));
        let keys: Vec<_> = m.settings.iter().map(|s| s.key.as_str()).collect();
        assert_eq!(keys, ["tint", "glow"]);
        assert_eq!(m.settings[1].control, "slider");
        assert_eq!(m.settings[1].label, "Glow");
        assert_eq!(m.settings[1].default, json!(0.5));
        assert_eq!(m.settings[1].extra["max"], json!(1));
        assert_eq!(m.settings[0].default, json!("0.1 0.2 0.3"));
        assert_eq!(
            m.entry_path(Path::new("D:/walls/98765")).unwrap(),
            Path::new("D:/walls/98765").join("harbour.mp4")
        );
    }

    #[test]
    fn kind_is_inferred_from_entry_extension_when_type_missing() {
        let cases = [
            ("a.json", Kind::Scene),
            ("A.MP4", Kind::Video),
            ("clip.webm", Kind::Video),
            ("index.html", Kind::Web),
            ("tool.exe", Kind::Application),
            ("pic.jpeg", Kind::Image),
            ("anim.gif", Kind::Gif),
            ("hiyori.model3.json", Kind::Live2d),
            ("readme.txt", Kind::Unknown),
        ];
        for (file, want) in cases {
            let m = Manifest::parse(&format!(r#"{{"title":"t","file":"{file}"}}"#)).unwrap();
            assert_eq!(m.kind, want, "{file}");
        }
        // An unrecognised type string also falls back to the extension.
        let m = Manifest::parse(r#"{"type":"weird","file":"x.mkv"}"#).unwrap();
        assert_eq!(m.kind, Kind::Video);
    }

    #[test]
    fn preset_records_dependency_and_non_null_overrides() {
        let m = Manifest::parse(
            r#"{ "title": "Teal variant", "dependency": "445566",
                 "preset": { "tint": "0 0.5 0.5", "speed": 1.75, "caption": null } }"#,
        )
        .unwrap();
        assert_eq!(m.kind, Kind::Preset);
        assert_eq!(m.depends_on.as_deref(), Some("445566"));
        assert_eq!(m.overrides.len(), 2);
        assert_eq!(m.overrides["tint"], json!("0 0.5 0.5"));
        assert_eq!(m.overrides["speed"], json!(1.75));
        assert!(m.entry_path(Path::new("C:/w")).is_err());
    }

    #[test]
    fn entry_paths_that_escape_the_folder_are_refused() {
        let folder = Path::new("C:/walls/1");
        for bad in [
            "../evil.mp4",
            "sub/../../evil.mp4",
            "..\\evil.mp4",
            "/etc/passwd",
            "\\Windows\\x.exe",
            "C:/Windows/x.exe",
            "c:evil.mp4",
            "\\\\server\\share\\x.mp4",
            "//server/share/x.mp4",
            "",
            "  ",
            ".",
        ] {
            assert!(join_inside(folder, bad).is_err(), "{bad:?}");
        }
        assert_eq!(
            join_inside(folder, "./media\\a b.mp4").unwrap(),
            folder.join("media").join("a b.mp4")
        );
        let m = Manifest::parse(r#"{"type":"video","file":"../../x.mp4"}"#).unwrap();
        assert!(matches!(
            m.entry_path(folder),
            Err(LibraryError::UnsafePath(_))
        ));
    }

    #[test]
    fn malformed_manifests_are_errors_not_panics() {
        assert!(matches!(
            Manifest::parse("{ title: }"),
            Err(LibraryError::Json(_))
        ));
        assert!(matches!(
            Manifest::parse("[1,2]"),
            Err(LibraryError::NotAnObject)
        ));
        let m = Manifest::parse("{}").unwrap();
        assert_eq!((m.kind, m.title.as_str()), (Kind::Unknown, ""));
    }
}
