//! Free, keyless picture sources: Wallhaven (SFW only), NASA Image Library, Wikimedia Commons.

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use serde::Serialize;
use serde_json::Value;

use crate::url::{encode_component, with_query};
use crate::{Error, http};

/// Where a picture comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    Wallhaven,
    Nasa,
    Wikimedia,
}

impl Source {
    pub fn name(self) -> &'static str {
        match self {
            Source::Wallhaven => "wallhaven",
            Source::Nasa => "nasa",
            Source::Wikimedia => "wikimedia",
        }
    }
}

/// A search result from any source.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Picture {
    /// The source's own id.
    pub id: String,
    pub source: Source,
    pub title: String,
    pub thumb_url: String,
    pub full_url: String,
    /// 0 when the source does not say.
    pub width: u32,
    pub height: u32,
    pub author: String,
    pub licence: String,
    pub licence_url: String,
    /// Human page for attribution.
    pub page_url: String,
}

/// One page of pictures.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PicturePage {
    pub items: Vec<Picture>,
    pub page: u32,
    pub has_more: bool,
    /// Total matches, when the source reports it.
    pub total: Option<u64>,
}

// ---- Wallhaven ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WallhavenSort {
    DateAdded,
    Relevance,
    Random,
    Views,
    Favorites,
    Toplist,
}

/// A Wallhaven search. Purity is always SFW only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WallhavenQuery {
    pub text: String,
    pub general: bool,
    pub anime: bool,
    pub people: bool,
    pub sort: WallhavenSort,
    /// Minimum resolution, e.g. (1920, 1080).
    pub at_least: Option<(u32, u32)>,
    /// Exact resolutions, e.g. (3840, 2160).
    pub resolutions: Vec<(u32, u32)>,
    /// Aspect ratios like "16x9", "21x9"; malformed entries are dropped.
    pub ratios: Vec<String>,
    pub page: u32,
}

impl Default for WallhavenQuery {
    fn default() -> Self {
        WallhavenQuery {
            text: String::new(),
            general: true,
            anime: true,
            people: true,
            sort: WallhavenSort::Toplist,
            at_least: None,
            resolutions: Vec::new(),
            ratios: Vec::new(),
            page: 1,
        }
    }
}

fn is_ratio(r: &str) -> bool {
    matches!(r.split_once('x'), Some((a, b)) if !a.is_empty() && !b.is_empty() && a.bytes().chain(b.bytes()).all(|c| c.is_ascii_digit()))
}

pub fn wallhaven_url(q: &WallhavenQuery) -> String {
    let flag = |b: bool| if b { '1' } else { '0' };
    let mut cats = format!("{}{}{}", flag(q.general), flag(q.anime), flag(q.people));
    if cats == "000" {
        cats = "111".into();
    }
    let sorting = match q.sort {
        WallhavenSort::DateAdded => "date_added",
        WallhavenSort::Relevance => "relevance",
        WallhavenSort::Random => "random",
        WallhavenSort::Views => "views",
        WallhavenSort::Favorites => "favorites",
        WallhavenSort::Toplist => "toplist",
    };
    let mut pairs: Vec<(&str, String)> = vec![
        ("q", q.text.trim().to_string()),
        ("categories", cats),
        ("purity", "100".into()),
        ("sorting", sorting.into()),
        ("order", "desc".into()),
        ("page", q.page.max(1).to_string()),
    ];
    if let Some((w, h)) = q.at_least {
        pairs.push(("atleast", format!("{w}x{h}")));
    }
    if !q.resolutions.is_empty() {
        let list: Vec<String> = q
            .resolutions
            .iter()
            .map(|(w, h)| format!("{w}x{h}"))
            .collect();
        pairs.push(("resolutions", list.join(",")));
    }
    let ratios: Vec<&str> = q
        .ratios
        .iter()
        .map(|r| r.trim())
        .filter(|r| is_ratio(r))
        .collect();
    if !ratios.is_empty() {
        pairs.push(("ratios", ratios.join(",")));
    }
    with_query("https://wallhaven.cc/api/v1/search", &pairs)
}

pub fn parse_wallhaven(json: &str) -> Result<PicturePage, Error> {
    let v = parse_json(json)?;
    let data = v["data"]
        .as_array()
        .ok_or_else(|| Error::Parse("wallhaven: no data".into()))?;
    let items = data
        .iter()
        // Belt and braces: drop anything not marked SFW even though we only ask for SFW.
        .filter(|d| d["purity"].as_str().is_none_or(|p| p == "sfw"))
        .filter_map(|d| {
            let id = d["id"].as_str()?.to_string();
            let full = d["path"].as_str()?.to_string();
            Some(Picture {
                title: format!("Wallhaven {id}"),
                thumb_url: str_of(&d["thumbs"]["large"])
                    .or_else(|| str_of(&d["thumbs"]["small"]))
                    .unwrap_or_default(),
                full_url: full,
                width: d["dimension_x"].as_u64().unwrap_or(0) as u32,
                height: d["dimension_y"].as_u64().unwrap_or(0) as u32,
                author: d["uploader"]["username"].as_str().unwrap_or("").to_string(),
                licence: "See source page (uploader's terms)".into(),
                licence_url: String::new(),
                page_url: str_of(&d["url"])
                    .unwrap_or_else(|| format!("https://wallhaven.cc/w/{id}")),
                source: Source::Wallhaven,
                id,
            })
        })
        .collect();
    let page = v["meta"]["current_page"].as_u64().unwrap_or(1) as u32;
    let last = v["meta"]["last_page"].as_u64().unwrap_or(page as u64) as u32;
    Ok(PicturePage {
        items,
        page,
        has_more: page < last,
        total: v["meta"]["total"].as_u64(),
    })
}

pub fn search_wallhaven(q: &WallhavenQuery) -> Result<PicturePage, Error> {
    http::get_parsed(&wallhaven_url(q), parse_wallhaven)
}

// ---- NASA ----

/// NASA Image and Video Library search (images only).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NasaQuery {
    pub text: String,
    pub year_start: Option<u32>,
    pub year_end: Option<u32>,
    pub page: u32,
}

const NASA_PAGE_SIZE: u64 = 100;

pub fn nasa_url(q: &NasaQuery) -> String {
    let mut pairs: Vec<(&str, String)> = vec![
        ("q", q.text.trim().to_string()),
        ("media_type", "image".into()),
        ("page", q.page.max(1).to_string()),
    ];
    if let Some(y) = q.year_start {
        pairs.push(("year_start", y.to_string()));
    }
    if let Some(y) = q.year_end {
        pairs.push(("year_end", y.to_string()));
    }
    with_query("https://images-api.nasa.gov/search", &pairs)
}

/// The asset list of one NASA item.
pub fn nasa_assets_url(nasa_id: &str) -> String {
    let id = encode_component(nasa_id);
    format!("https://images-assets.nasa.gov/image/{id}/collection.json")
}

pub fn parse_nasa(json: &str, page: u32) -> Result<PicturePage, Error> {
    let v = parse_json(json)?;
    let coll = &v["collection"];
    let list = coll["items"]
        .as_array()
        .ok_or_else(|| Error::Parse("nasa: no items".into()))?;
    let items = list
        .iter()
        .filter_map(|it| {
            let d = &it["data"][0];
            if d["media_type"].as_str().is_some_and(|m| m != "image") {
                return None;
            }
            let id = d["nasa_id"].as_str()?.to_string();
            let thumb = it["links"]
                .as_array()
                .and_then(|ls| ls.iter().find(|l| l["rel"] == "preview").or(ls.first()))
                .and_then(|l| str_of(&l["href"]))
                .unwrap_or_default();
            let author = ["photographer", "secondary_creator", "center"]
                .iter()
                .find_map(|k| str_of(&d[*k]).filter(|s| !s.trim().is_empty()))
                .unwrap_or_else(|| "NASA".into());
            Some(Picture {
                title: str_of(&d["title"]).unwrap_or_else(|| id.clone()),
                full_url: thumb.replace("~thumb.", "~orig."),
                thumb_url: thumb,
                width: 0,
                height: 0,
                author,
                licence: "Public domain (NASA); check the page for third-party content".into(),
                licence_url: "https://www.nasa.gov/nasa-brand-center/images-and-media/".into(),
                page_url: format!("https://images.nasa.gov/details/{}", encode_component(&id)),
                source: Source::Nasa,
                id,
            })
        })
        .collect();
    let total = coll["metadata"]["total_hits"].as_u64();
    let has_more = coll["links"]
        .as_array()
        .is_some_and(|ls| ls.iter().any(|l| l["rel"] == "next"))
        || total.is_some_and(|t| u64::from(page.max(1)) * NASA_PAGE_SIZE < t);
    Ok(PicturePage {
        items,
        page: page.max(1),
        has_more,
        total,
    })
}

/// Best full-size picture in a NASA asset list (`collection.json`): the original JPEG or PNG,
/// else the largest rendition.
pub fn pick_nasa_asset(json: &str) -> Option<String> {
    let list: Vec<String> = serde_json::from_str(json).ok()?;
    let is_pic = |u: &&String| {
        let l = u.to_ascii_lowercase();
        l.ends_with(".jpg") || l.ends_with(".jpeg") || l.ends_with(".png")
    };
    for size in ["~orig.", "~large.", "~medium.", ""] {
        if let Some(u) = list.iter().filter(is_pic).find(|u| u.contains(size)) {
            // The asset list uses http:// links; the same files are served over https.
            return Some(match u.strip_prefix("http://") {
                Some(rest) => format!("https://{rest}"),
                None => u.clone(),
            });
        }
    }
    None
}

pub fn search_nasa(q: &NasaQuery) -> Result<PicturePage, Error> {
    http::get_parsed(&nasa_url(q), |s| parse_nasa(s, q.page))
}

// ---- Wikimedia Commons ----

/// Which Commons pictures to search.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommonsSet {
    Featured,
    Quality,
    /// Any bitmap file.
    All,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WikimediaQuery {
    pub text: String,
    pub set: CommonsSet,
    pub page: u32,
}

impl Default for WikimediaQuery {
    fn default() -> Self {
        WikimediaQuery {
            text: String::new(),
            set: CommonsSet::Featured,
            page: 1,
        }
    }
}

const COMMONS_PAGE_SIZE: u32 = 20;

pub fn wikimedia_url(q: &WikimediaQuery) -> String {
    let mut search = format!("{} filetype:bitmap", q.text.replace('"', " ").trim());
    match q.set {
        CommonsSet::Featured => {
            search.push_str(" incategory:Featured_pictures_on_Wikimedia_Commons")
        }
        CommonsSet::Quality => search.push_str(" incategory:Quality_images"),
        CommonsSet::All => {}
    }
    let pairs: Vec<(&str, String)> = vec![
        ("action", "query".into()),
        ("format", "json".into()),
        ("formatversion", "2".into()),
        ("generator", "search".into()),
        ("gsrnamespace", "6".into()),
        ("gsrsearch", search.trim().to_string()),
        ("gsrlimit", COMMONS_PAGE_SIZE.to_string()),
        (
            "gsroffset",
            ((q.page.max(1) - 1) * COMMONS_PAGE_SIZE).to_string(),
        ),
        ("prop", "imageinfo".into()),
        ("iiprop", "url|size|mime|extmetadata".into()),
        ("iiurlwidth", "640".into()),
        (
            "iiextmetadatafilter",
            "Artist|LicenseShortName|LicenseUrl|ObjectName".into(),
        ),
    ];
    with_query("https://commons.wikimedia.org/w/api.php", &pairs)
}

pub fn parse_wikimedia(json: &str, page: u32) -> Result<PicturePage, Error> {
    let v = parse_json(json)?;
    if let Some(info) = v["error"]["info"].as_str().or(v["error"]["code"].as_str()) {
        return Err(Error::Parse(format!("wikimedia: {info}")));
    }
    // formatversion=2 gives an array of pages; the older format an object keyed by page id.
    let pages: Vec<&Value> = match &v["query"]["pages"] {
        Value::Array(a) => a.iter().collect(),
        Value::Object(m) => m.values().collect(),
        _ if v.get("batchcomplete").is_some() || v.get("query").is_none() => Vec::new(),
        _ => return Err(Error::Parse("wikimedia: no pages".into())),
    };
    let mut ranked: Vec<(i64, Picture)> = pages
        .into_iter()
        .filter_map(|p| {
            let info = &p["imageinfo"][0];
            let mime = info["mime"].as_str()?;
            if !matches!(mime, "image/jpeg" | "image/png" | "image/webp") {
                return None;
            }
            let file = p["title"].as_str()?;
            let meta = &info["extmetadata"];
            let meta_text = |k: &str| strip_html(meta[k]["value"].as_str().unwrap_or(""));
            Some((
                p["index"].as_i64().unwrap_or(0),
                Picture {
                    id: p["pageid"]
                        .as_u64()
                        .map(|n| n.to_string())
                        .unwrap_or_else(|| file.to_string()),
                    source: Source::Wikimedia,
                    title: title_from_file(file),
                    thumb_url: commons_media_url(info["thumburl"].as_str().unwrap_or("")),
                    full_url: commons_media_url(info["url"].as_str()?),
                    width: info["width"].as_u64().unwrap_or(0) as u32,
                    height: info["height"].as_u64().unwrap_or(0) as u32,
                    author: meta_text("Artist"),
                    licence: meta_text("LicenseShortName"),
                    licence_url: meta_text("LicenseUrl"),
                    page_url: str_of(&info["descriptionurl"]).unwrap_or_default(),
                },
            ))
        })
        .collect();
    ranked.sort_by_key(|(i, _)| *i);
    Ok(PicturePage {
        items: ranked.into_iter().map(|(_, p)| p).collect(),
        page: page.max(1),
        has_more: v["continue"]["gsroffset"].is_number(),
        total: None,
    })
}

pub fn search_wikimedia(q: &WikimediaQuery) -> Result<PicturePage, Error> {
    http::get_parsed(&wikimedia_url(q), |s| parse_wikimedia(s, q.page))
}

/// Commons now hands out thumbnails on thumb.wikimedia.org with tracking parameters; the same
/// path is served by upload.wikimedia.org, which is on the allow-list.
fn commons_media_url(url: &str) -> String {
    match url.strip_prefix("https://thumb.wikimedia.org/") {
        Some(rest) => format!(
            "https://upload.wikimedia.org/{}",
            rest.split('?').next().unwrap_or(rest)
        ),
        None => url.to_string(),
    }
}

/// "File:Mount_Fuji_(dawn).jpg" → "Mount Fuji (dawn)".
fn title_from_file(file: &str) -> String {
    let name = file.strip_prefix("File:").unwrap_or(file);
    let stem = name.rsplit_once('.').map_or(name, |(s, _)| s);
    stem.replace('_', " ").trim().to_string()
}

/// Drops tags and decodes the common entities.
pub fn strip_html(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            c if !in_tag => out.push(c),
            _ => {}
        }
    }
    let out = out
        .replace("&nbsp;", " ")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&amp;", "&");
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn parse_json(json: &str) -> Result<Value, Error> {
    serde_json::from_str(json).map_err(|e| Error::Parse(e.to_string()))
}

fn str_of(v: &Value) -> Option<String> {
    v.as_str().map(str::to_string)
}

// ---- downloading ----

/// Largest picture we will save.
pub const MAX_PICTURE_BYTES: u64 = 80 * 1024 * 1024;

/// `%USERPROFILE%\Pictures\wallpaper frame`.
pub fn default_download_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    home.join("Pictures").join("wallpaper frame")
}

/// A Windows-safe file name stem: no reserved characters or device names, no trailing dots or
/// spaces, at most 80 characters, never empty.
pub fn safe_file_name(raw: &str) -> String {
    let mut s: String = raw
        .chars()
        .map(|c| {
            if c.is_control() || r#"<>:"/\|?*"#.contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s = s.chars().take(80).collect();
    let s = s.trim_matches(|c: char| c == '.' || c == ' ').to_string();
    if s.is_empty() {
        return "wallpaper".into();
    }
    let base = s
        .split('.')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_uppercase();
    let reserved = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ((base.starts_with("COM") || base.starts_with("LPT"))
            && base.len() == 4
            && base.as_bytes()[3].is_ascii_digit());
    if reserved { format!("_{s}") } else { s }
}

/// File name (with extension) a picture is saved under.
pub fn picture_file_name(p: &Picture) -> String {
    let ext = p
        .full_url
        .split(['?', '#'])
        .next()
        .and_then(|u| u.rsplit_once('.'))
        .map(|(_, e)| e.to_ascii_lowercase())
        .filter(|e| matches!(e.as_str(), "jpg" | "jpeg" | "png" | "webp"))
        .unwrap_or_else(|| "jpg".into());
    format!(
        "{}.{ext}",
        safe_file_name(&format!("{}-{} {}", p.source.name(), p.id, p.title))
    )
}

/// The attribution sidecar written next to a downloaded picture.
pub fn sidecar_json(p: &Picture) -> String {
    serde_json::to_string_pretty(&serde_json::json!({
        "source": p.source,
        "id": p.id,
        "title": p.title,
        "author": p.author,
        "licence": p.licence,
        "licence_url": p.licence_url,
        "page_url": p.page_url,
        "full_url": p.full_url,
        "width": p.width,
        "height": p.height,
    }))
    .unwrap_or_default()
}

/// Saves `p` into `dir` (created if needed) with an attribution sidecar `<file>.json`.
/// Returns the picture's path; an existing file is reused without downloading again.
pub fn download_picture(
    p: &Picture,
    dir: &Path,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
) -> Result<PathBuf, Error> {
    let mut p = p.clone();
    if p.source == Source::Nasa
        && let Ok(list) = http::get_text(&nasa_assets_url(&p.id))
        && let Some(best) = pick_nasa_asset(&list)
    {
        p.full_url = best;
    }
    std::fs::create_dir_all(dir)?;
    let dest = dir.join(picture_file_name(&p));
    if !dest.exists() {
        http::download(&p.full_url, &dest, MAX_PICTURE_BYTES, progress, cancel)?;
    }
    let mut sidecar = dest.clone().into_os_string();
    sidecar.push(".json");
    std::fs::write(PathBuf::from(sidecar), sidecar_json(&p))?;
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wallhaven_url_is_always_sfw_with_filters() {
        let q = WallhavenQuery {
            text: "misty forest".into(),
            anime: false,
            sort: WallhavenSort::Favorites,
            at_least: Some((2560, 1440)),
            resolutions: vec![(3840, 2160), (2560, 1440)],
            ratios: vec!["16x9".into(), "bad".into(), "21x9".into(), "x9".into()],
            page: 4,
            ..Default::default()
        };
        let url = wallhaven_url(&q);
        assert!(url.starts_with("https://wallhaven.cc/api/v1/search?q=misty%20forest"));
        assert!(url.contains("&categories=101&purity=100&sorting=favorites"));
        assert!(url.contains("&page=4"));
        assert!(url.contains("&atleast=2560x1440"));
        assert!(url.contains("&resolutions=3840x2160%2C2560x1440"));
        assert!(url.contains("&ratios=16x9%2C21x9"));
        let none = WallhavenQuery {
            general: false,
            anime: false,
            people: false,
            ..Default::default()
        };
        assert!(wallhaven_url(&none).contains("categories=111&purity=100"));
    }

    #[test]
    fn parses_wallhaven_and_drops_non_sfw() {
        let json = r#"{"data":[
            {"id":"q1w2e3","url":"https://wallhaven.cc/w/q1w2e3","path":"https://w.wallhaven.cc/full/q1/wallhaven-q1w2e3.jpg",
             "purity":"sfw","dimension_x":5120,"dimension_y":2880,"thumbs":{"large":"https://th.wallhaven.cc/lg/q1/q1w2e3.jpg"}},
            {"id":"zz","path":"https://w.wallhaven.cc/full/zz/wallhaven-zz.jpg","purity":"sketchy"},
            {"id":"noPath"}],
            "meta":{"current_page":2,"last_page":9,"total":180}}"#;
        let page = parse_wallhaven(json).unwrap();
        assert_eq!(page.items.len(), 1);
        let p = &page.items[0];
        assert_eq!((p.id.as_str(), p.width, p.height), ("q1w2e3", 5120, 2880));
        assert_eq!(p.thumb_url, "https://th.wallhaven.cc/lg/q1/q1w2e3.jpg");
        assert_eq!(p.page_url, "https://wallhaven.cc/w/q1w2e3");
        assert!(page.has_more);
        assert_eq!(page.total, Some(180));
        assert!(parse_wallhaven("{\"error\":1}").is_err());
    }

    #[test]
    fn nasa_url_and_parse() {
        let url = nasa_url(&NasaQuery {
            text: "pillars of creation".into(),
            year_start: Some(2020),
            page: 2,
            ..Default::default()
        });
        assert!(url.starts_with(
            "https://images-api.nasa.gov/search?q=pillars%20of%20creation&media_type=image&page=2"
        ));
        assert!(url.contains("year_start=2020") && !url.contains("year_end"));
        let json = r#"{"collection":{"metadata":{"total_hits":250},"links":[{"rel":"next","href":"x"}],"items":[
            {"data":[{"nasa_id":"Lunar 7","title":"Crescent Over Sea","media_type":"image","photographer":"A. Person","center":"JSC"}],
             "links":[{"rel":"preview","href":"https://images-assets.nasa.gov/image/Lunar 7/Lunar 7~thumb.jpg"}]},
            {"data":[{"nasa_id":"vid1","media_type":"video"}],"links":[]},
            {"data":[{"nasa_id":"plain","media_type":"image","center":"GSFC"}],"links":[{"rel":"preview","href":"https://images-assets.nasa.gov/image/plain/plain~thumb.jpg"}]}]}}"#;
        let page = parse_nasa(json, 2).unwrap();
        assert_eq!(page.items.len(), 2);
        let p = &page.items[0];
        assert_eq!(p.title, "Crescent Over Sea");
        assert_eq!(p.author, "A. Person");
        assert_eq!(
            p.full_url,
            "https://images-assets.nasa.gov/image/Lunar 7/Lunar 7~orig.jpg"
        );
        assert_eq!(p.page_url, "https://images.nasa.gov/details/Lunar%207");
        assert!(p.licence.starts_with("Public domain"));
        assert_eq!(page.items[1].author, "GSFC");
        assert_eq!(page.items[1].title, "plain");
        assert!(page.has_more);
        assert_eq!(page.total, Some(250));
        assert!(crate::url::check_url(&p.full_url).is_ok());
        assert_eq!(
            nasa_assets_url("Lunar 7"),
            "https://images-assets.nasa.gov/image/Lunar%207/collection.json"
        );
    }

    #[test]
    fn picks_best_nasa_asset() {
        let list = r#"["https://images-assets.nasa.gov/image/a/a~thumb.jpg","https://images-assets.nasa.gov/image/a/a~orig.tif",
                       "https://images-assets.nasa.gov/image/a/a~large.jpg","https://images-assets.nasa.gov/image/a/metadata.json"]"#;
        assert_eq!(
            pick_nasa_asset(list).unwrap(),
            "https://images-assets.nasa.gov/image/a/a~large.jpg"
        );
        assert_eq!(
            pick_nasa_asset("[\"https://x/a~orig.JPG\",\"https://x/a~large.jpg\"]").unwrap(),
            "https://x/a~orig.JPG"
        );
        assert_eq!(pick_nasa_asset("[\"https://x/metadata.json\"]"), None);
        assert_eq!(
            pick_nasa_asset("[\"http://images-assets.nasa.gov/image/b/b~orig.jpg\"]").unwrap(),
            "https://images-assets.nasa.gov/image/b/b~orig.jpg"
        );
        assert_eq!(pick_nasa_asset("garbage"), None);
    }

    #[test]
    fn wikimedia_url_and_parse_with_attribution() {
        let url = wikimedia_url(&WikimediaQuery {
            text: "glacier \"lake\"".into(),
            set: CommonsSet::Quality,
            page: 3,
        });
        assert!(url.starts_with("https://commons.wikimedia.org/w/api.php?action=query"));
        assert!(url.contains(
            "&gsrsearch=glacier%20%20lake%20filetype%3Abitmap%20incategory%3AQuality_images"
        ));
        assert!(url.contains("&gsroffset=40"));
        assert!(url.contains("&iiprop=url%7Csize%7Cmime%7Cextmetadata"));

        let json = r#"{"continue":{"gsroffset":20},"query":{"pages":[
            {"pageid":77,"index":2,"title":"File:Blue_Lagoon_(winter).jpg","imageinfo":[{"mime":"image/jpeg","width":6000,"height":4000,
              "url":"https://upload.wikimedia.org/wikipedia/commons/b/bb/Blue_Lagoon_(winter).jpg",
              "thumburl":"https://thumb.wikimedia.org/wikipedia/commons/thumb/b/bb/x/640px-x.jpg?utm_source=t",
              "descriptionurl":"https://commons.wikimedia.org/wiki/File:Blue_Lagoon_(winter).jpg",
              "extmetadata":{"Artist":{"value":"<a href=\"//commons.wikimedia.org/wiki/User:Someone\">Some&nbsp;One</a> &amp; co"},
                             "LicenseShortName":{"value":"CC BY-SA 4.0"},"LicenseUrl":{"value":"https://creativecommons.org/licenses/by-sa/4.0"}}}]},
            {"pageid":78,"index":1,"title":"File:Map.svg","imageinfo":[{"mime":"image/svg+xml","url":"https://upload.wikimedia.org/a.svg"}]},
            {"pageid":79,"index":0,"title":"File:Plain.png","imageinfo":[{"mime":"image/png","url":"https://upload.wikimedia.org/p.png"}]}]}}"#;
        let page = parse_wikimedia(json, 1).unwrap();
        assert_eq!(page.items.len(), 2);
        assert_eq!(page.items[0].title, "Plain");
        let p = &page.items[1];
        assert_eq!(p.title, "Blue Lagoon (winter)");
        assert_eq!(p.author, "Some One & co");
        assert_eq!(p.licence, "CC BY-SA 4.0");
        assert_eq!((p.width, p.height), (6000, 4000));
        assert_eq!(p.id, "77");
        assert_eq!(
            p.thumb_url,
            "https://upload.wikimedia.org/wikipedia/commons/thumb/b/bb/x/640px-x.jpg"
        );
        assert!(crate::url::check_url(&p.thumb_url).is_ok());
        assert!(page.has_more);

        // Old object-keyed format and an empty result.
        let old = r#"{"query":{"pages":{"5":{"pageid":5,"title":"File:A.webp","imageinfo":[{"mime":"image/webp","url":"https://upload.wikimedia.org/a.webp"}]}}}}"#;
        assert_eq!(parse_wikimedia(old, 1).unwrap().items[0].title, "A");
        let empty = parse_wikimedia(r#"{"batchcomplete":true}"#, 1).unwrap();
        assert!(empty.items.is_empty() && !empty.has_more);
        assert!(parse_wikimedia("[", 1).is_err());
        let busy = r#"{"error":{"code":"search-busy","info":"Search is busy"}}"#;
        assert!(matches!(parse_wikimedia(busy, 1), Err(Error::Parse(m)) if m.contains("busy")));
    }

    #[test]
    fn safe_file_names() {
        assert_eq!(
            safe_file_name("a<b>c:d\"e/f\\g|h?i*j"),
            "a_b_c_d_e_f_g_h_i_j"
        );
        assert_eq!(
            safe_file_name("  ..dots and   spaces.. "),
            "dots and spaces"
        );
        assert_eq!(safe_file_name("CON"), "_CON");
        assert_eq!(safe_file_name("com1.txt"), "_com1.txt");
        assert_eq!(safe_file_name("LPT9"), "_LPT9");
        assert_eq!(safe_file_name("COMET"), "COMET");
        assert_eq!(safe_file_name(""), "wallpaper");
        assert_eq!(safe_file_name("..."), "wallpaper");
        assert_eq!(safe_file_name("tab\there\nnewline"), "tab_here_newline");
        assert_eq!(safe_file_name(&"é".repeat(200)).chars().count(), 80);
        assert_eq!(safe_file_name("../../etc/passwd"), "_.._etc_passwd");
    }

    fn sample() -> Picture {
        Picture {
            id: "q1".into(),
            source: Source::Wallhaven,
            title: "Wallhaven q1".into(),
            thumb_url: String::new(),
            full_url: "https://w.wallhaven.cc/full/q1/wallhaven-q1.PNG?x=1".into(),
            width: 1,
            height: 2,
            author: "someone".into(),
            licence: "L".into(),
            licence_url: String::new(),
            page_url: "https://wallhaven.cc/w/q1".into(),
        }
    }

    #[test]
    fn picture_file_name_and_sidecar() {
        let p = sample();
        assert_eq!(picture_file_name(&p), "wallhaven-q1 Wallhaven q1.png");
        let odd = Picture {
            full_url: "https://upload.wikimedia.org/x.exe".into(),
            id: "a/b".into(),
            ..sample()
        };
        assert_eq!(picture_file_name(&odd), "wallhaven-a_b Wallhaven q1.jpg");
        let side: Value = serde_json::from_str(&sidecar_json(&p)).unwrap();
        assert_eq!(side["source"], "wallhaven");
        assert_eq!(side["author"], "someone");
        assert_eq!(side["page_url"], "https://wallhaven.cc/w/q1");
    }

    #[test]
    fn existing_download_is_reused_and_gets_sidecar() {
        let dir = std::env::temp_dir().join(format!("wf-workshop-dl-{}", std::process::id()));
        let p = sample();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(picture_file_name(&p)), b"img").unwrap();
        let cancel = AtomicBool::new(false);
        let got = download_picture(&p, &dir, &mut |_, _| {}, &cancel).unwrap();
        assert_eq!(std::fs::read(&got).unwrap(), b"img");
        assert!(dir.join(format!("{}.json", picture_file_name(&p))).exists());
        let blocked = Picture {
            full_url: "https://evil.example/x.jpg".into(),
            id: "zz".into(),
            ..sample()
        };
        assert!(matches!(
            download_picture(&blocked, &dir, &mut |_, _| {}, &cancel),
            Err(Error::Blocked(_))
        ));
        assert!(!dir.join(picture_file_name(&blocked)).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn default_dir_is_under_pictures() {
        assert!(default_download_dir().ends_with(Path::new("Pictures").join("wallpaper frame")));
    }

    #[test]
    #[ignore = "network: one search per free source, thumbnails not downloaded"]
    fn live_searches() {
        let wh = search_wallhaven(&WallhavenQuery {
            text: "mountain".into(),
            ..Default::default()
        })
        .unwrap();
        println!(
            "wallhaven: {} items, more {}, total {:?}, first {:?}",
            wh.items.len(),
            wh.has_more,
            wh.total,
            wh.items.first().map(|p| (&p.full_url, p.width, p.height))
        );
        assert!(!wh.items.is_empty());
        let nasa = search_nasa(&NasaQuery {
            text: "nebula".into(),
            page: 1,
            ..Default::default()
        })
        .unwrap();
        println!(
            "nasa: {} items, more {}, total {:?}, first {:?}",
            nasa.items.len(),
            nasa.has_more,
            nasa.total,
            nasa.items
                .first()
                .map(|p| (&p.title, &p.author, &p.thumb_url))
        );
        assert!(!nasa.items.is_empty());
        let assets = http::get_text(&nasa_assets_url(&nasa.items[0].id)).unwrap();
        println!("nasa best asset: {:?}", pick_nasa_asset(&assets));
        let wm = search_wikimedia(&WikimediaQuery {
            text: "sunset".into(),
            ..Default::default()
        })
        .unwrap();
        println!(
            "wikimedia: {} items, more {}, first {:?}",
            wm.items.len(),
            wm.has_more,
            wm.items
                .first()
                .map(|p| (&p.title, &p.author, &p.licence, p.width))
        );
        assert!(!wm.items.is_empty());
    }
}
