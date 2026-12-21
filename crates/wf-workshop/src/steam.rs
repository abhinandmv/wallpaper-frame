//! Browsing Wallpaper Engine's Steam Workshop and handing items to the Steam client.

use serde::Serialize;
use serde_json::Value;
use wf_library::{Kind, WE_APP_ID};

use crate::url::{encode_component, with_query};
use crate::{Error, http};

/// Order of a workshop listing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkshopSort {
    /// Most popular over the last `days` days (1, 7, 90, 180, 365; anything else means all time).
    Trending {
        days: u32,
    },
    MostRecent,
    LastUpdated,
    TopRated,
    MostSubscribed,
    /// Best text match (meant for searches).
    Relevance,
}

impl WorkshopSort {
    fn param(self) -> &'static str {
        match self {
            WorkshopSort::Trending { .. } => "trend",
            WorkshopSort::MostRecent => "mostrecent",
            WorkshopSort::LastUpdated => "lastupdated",
            WorkshopSort::TopRated => "toprated",
            WorkshopSort::MostSubscribed => "totaluniquesubscribers",
            WorkshopSort::Relevance => "textsearch",
        }
    }
}

/// One workshop listing request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkshopQuery {
    pub sort: WorkshopSort,
    /// Free text; empty for none.
    pub text: String,
    /// Tags every result must have, e.g. "Scene", "Abstract", "3840 x 2160", "Everyone".
    pub tags: Vec<String>,
    /// Tags no result may have.
    pub excluded_tags: Vec<String>,
    /// 1-based page.
    pub page: u32,
}

impl Default for WorkshopQuery {
    fn default() -> Self {
        WorkshopQuery {
            sort: WorkshopSort::Trending { days: 7 },
            text: String::new(),
            tags: Vec::new(),
            excluded_tags: Vec::new(),
            page: 1,
        }
    }
}

/// A workshop item as listed by Steam.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkshopItem {
    pub id: String,
    pub title: String,
    pub description: String,
    pub preview_url: String,
    pub tags: Vec<String>,
    /// Scene / video / web / application / preset, from the tags.
    pub kind: Option<Kind>,
    /// A tag like "3840 x 2160", if any.
    pub resolution: Option<String>,
    /// 0–5 stars, when Steam reports it.
    pub rating: Option<f32>,
    pub votes: u64,
    pub subscriptions: u64,
    pub favorites: u64,
    pub file_size: u64,
    pub time_updated: u64,
}

/// One page of results.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WorkshopPage {
    pub items: Vec<WorkshopItem>,
    pub page: u32,
    pub total_pages: u32,
    pub total_count: u64,
}

/// The public browse page URL for `q`.
pub fn browse_url(q: &WorkshopQuery) -> String {
    let mut pairs: Vec<(&str, String)> = vec![
        ("appid", WE_APP_ID.to_string()),
        ("browsesort", q.sort.param().to_string()),
        ("section", "readytouseitems".to_string()),
        ("p", q.page.max(1).to_string()),
    ];
    if let WorkshopSort::Trending { days } = q.sort {
        let days = if [1, 7, 90, 180, 365].contains(&days) {
            days as i32
        } else {
            -1
        };
        pairs.push(("days", days.to_string()));
    }
    if !q.text.trim().is_empty() {
        pairs.push(("searchtext", q.text.trim().to_string()));
    }
    for t in q.tags.iter().filter(|t| !t.trim().is_empty()) {
        pairs.push(("requiredtags[]", t.trim().to_string()));
    }
    for t in q.excluded_tags.iter().filter(|t| !t.trim().is_empty()) {
        pairs.push(("excludedtags[]", t.trim().to_string()));
    }
    with_query("https://steamcommunity.com/workshop/browse/", &pairs)
}

/// Fetches and parses one page of the workshop.
pub fn browse(q: &WorkshopQuery) -> Result<WorkshopPage, Error> {
    let mut page = http::get_parsed(&browse_url(q), parse_browse_page)?;
    // Steam may ignore excluded tags in some layouts; enforce them here too.
    page.items.retain(|it| {
        !q.excluded_tags
            .iter()
            .any(|x| it.tags.iter().any(|t| t.eq_ignore_ascii_case(x)))
    });
    Ok(page)
}

/// Finds the listing data embedded in a browse page: any JSON object with a `results` array of
/// items carrying `publishedfileid`, inside `<script type="application/json">` blocks, including
/// JSON that is itself stored as a string inside that JSON.
pub fn parse_browse_page(html: &str) -> Result<WorkshopPage, Error> {
    for script in json_scripts(html) {
        let Ok(v) = serde_json::from_str::<Value>(script) else {
            continue;
        };
        if let Some(listing) = find_listing(&v, 0) {
            return Ok(page_from_listing(&listing));
        }
    }
    Err(Error::Parse("no workshop listing found in page".into()))
}

/// Bodies of every `<script ... type="application/json" ...>` element.
fn json_scripts(html: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = html;
    while let Some(start) = rest.find("<script") {
        rest = &rest[start..];
        let Some(tag_end) = rest.find('>') else { break };
        let tag = &rest[..tag_end];
        let body_start = tag_end + 1;
        let Some(len) = rest[body_start..].find("</script") else {
            break;
        };
        if tag.contains("application/json") {
            out.push(&rest[body_start..body_start + len]);
        }
        rest = &rest[body_start + len..];
    }
    out
}

fn find_listing(v: &Value, depth: u32) -> Option<Value> {
    if depth > 64 {
        return None;
    }
    match v {
        Value::Object(map) => {
            if let Some(Value::Array(results)) = map.get("results")
                && results
                    .first()
                    .is_some_and(|r| r.get("publishedfileid").is_some())
            {
                return Some(v.clone());
            }
            map.values().find_map(|x| find_listing(x, depth + 1))
        }
        Value::Array(items) => items.iter().find_map(|x| find_listing(x, depth + 1)),
        Value::String(s) if s.starts_with('{') || s.starts_with('[') => {
            serde_json::from_str::<Value>(s)
                .ok()
                .and_then(|x| find_listing(&x, depth + 1))
        }
        _ => None,
    }
}

fn page_from_listing(listing: &Value) -> WorkshopPage {
    let items = listing["results"]
        .as_array()
        .map(|a| a.iter().filter_map(item_from_json).collect())
        .unwrap_or_default();
    WorkshopPage {
        items,
        page: num(&listing["current_page"]).max(1) as u32,
        total_pages: num(&listing["total_pages"]) as u32,
        total_count: num(&listing["total_count"]),
    }
}

/// Reads a number that Steam may send as a JSON number or a string.
fn num(v: &Value) -> u64 {
    match v {
        Value::Number(n) => n
            .as_u64()
            .or_else(|| n.as_f64().map(|f| f.max(0.0) as u64))
            .unwrap_or(0),
        Value::String(s) => s.trim().parse().unwrap_or(0),
        _ => 0,
    }
}

fn text(v: &Value) -> String {
    v.as_str().unwrap_or("").to_string()
}

/// Converts one item object (browse listing or Web API details) to a [`WorkshopItem`].
fn item_from_json(v: &Value) -> Option<WorkshopItem> {
    let id = match &v["publishedfileid"] {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => return None,
    };
    if !is_workshop_id(&id) {
        return None;
    }
    let tags: Vec<String> = v["tags"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|t| t["tag"].as_str().or(t.as_str()))
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let kind = tags.iter().filter_map(|t| Kind::from_name(t)).find(|k| {
        matches!(
            k,
            Kind::Scene | Kind::Video | Kind::Web | Kind::Application | Kind::Preset
        )
    });
    let resolution = tags.iter().find(|t| is_resolution_tag(t)).cloned();
    let description = if v["short_description"].is_string() {
        &v["short_description"]
    } else {
        &v["description"]
    };
    Some(WorkshopItem {
        id,
        title: text(&v["title"]),
        description: text(description),
        preview_url: text(&v["preview_url"]),
        kind,
        resolution,
        tags,
        rating: v["star_rating"].as_f64().map(|r| r as f32),
        votes: num(&v["total_votes"]),
        subscriptions: num(&v["subscriptions"]),
        favorites: num(&v["favorited"]),
        file_size: num(&v["file_size"]),
        time_updated: num(&v["time_updated"]),
    })
}

/// "3840 x 2160" style tags.
fn is_resolution_tag(t: &str) -> bool {
    let mut parts = t.split(" x ");
    matches!((parts.next(), parts.next(), parts.next()),
        (Some(w), Some(h), None) if !w.is_empty() && !h.is_empty() && (w.bytes().chain(h.bytes())).all(|b| b.is_ascii_digit()))
}

/// The keyless Web API endpoint for item details.
pub const DETAILS_URL: &str =
    "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/";

/// Form body asking for the details of `ids` (invalid ids are skipped).
pub fn details_form(ids: &[&str]) -> String {
    let ids: Vec<&&str> = ids.iter().filter(|id| is_workshop_id(id)).collect();
    let mut body = format!("itemcount={}", ids.len());
    for (i, id) in ids.iter().enumerate() {
        body.push_str(&format!(
            "&{}={id}",
            encode_component(&format!("publishedfileids[{i}]"))
        ));
    }
    body
}

/// Parses a `GetPublishedFileDetails` reply; items Steam reports as missing are skipped.
pub fn parse_details(json: &str) -> Result<Vec<WorkshopItem>, Error> {
    let v: Value = serde_json::from_str(json).map_err(|e| Error::Parse(e.to_string()))?;
    let list = v["response"]["publishedfiledetails"]
        .as_array()
        .ok_or_else(|| Error::Parse("no publishedfiledetails".into()))?;
    Ok(list
        .iter()
        .filter(|d| d["result"].as_i64().unwrap_or(1) == 1)
        .filter_map(item_from_json)
        .collect())
}

/// Looks up items by id through the public Web API (no key needed).
pub fn details(ids: &[&str]) -> Result<Vec<WorkshopItem>, Error> {
    if !ids.iter().any(|id| is_workshop_id(id)) {
        return Ok(Vec::new());
    }
    parse_details(&http::post_form(DETAILS_URL, &details_form(ids))?)
}

/// True for a plausible workshop id: 1–20 ASCII digits, fits a u64, not zero.
pub fn is_workshop_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 20
        && id.bytes().all(|b| b.is_ascii_digit())
        && id.parse::<u64>().is_ok_and(|n| n > 0)
}

/// `steam://url/CommunityFilePage/<id>` — opens the item in the Steam client to subscribe.
pub fn steam_client_uri(id: &str) -> Result<String, Error> {
    if !is_workshop_id(id) {
        return Err(Error::Blocked(format!("not a workshop id: {id}")));
    }
    Ok(format!("steam://url/CommunityFilePage/{id}"))
}

/// The item's public page on steamcommunity.com.
pub fn item_page_url(id: &str) -> Result<String, Error> {
    if !is_workshop_id(id) {
        return Err(Error::Blocked(format!("not a workshop id: {id}")));
    }
    Ok(format!(
        "https://steamcommunity.com/sharedfiles/filedetails/?id={id}"
    ))
}

/// Only these may be handed to the shell: the Steam client page of a valid id, or an https
/// page on steamcommunity.com.
pub fn may_launch(uri: &str) -> bool {
    if let Some(id) = uri.strip_prefix("steam://url/CommunityFilePage/") {
        return is_workshop_id(id);
    }
    crate::url::check_url(uri).is_ok_and(|t| t.host == "steamcommunity.com")
}

/// Opens the item in the user's Steam client, where they can subscribe.
pub fn open_in_steam(id: &str) -> Result<(), Error> {
    shell_open(&steam_client_uri(id)?)
}

/// Opens the item's page in the default browser.
pub fn open_item_page(id: &str) -> Result<(), Error> {
    shell_open(&item_page_url(id)?)
}

fn shell_open(uri: &str) -> Result<(), Error> {
    use windows::Win32::UI::Shell::ShellExecuteW;
    use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    use windows::core::{HSTRING, PCWSTR, w};

    if !may_launch(uri) {
        return Err(Error::Blocked(uri.to_string()));
    }
    // SAFETY: all strings are live, null-terminated HSTRING/static wide strings for the call.
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(uri),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    // ShellExecuteW reports success with a value above 32.
    if result.0 as usize > 32 {
        Ok(())
    } else {
        Err(Error::Net(format!(
            "could not open {uri} (code {})",
            result.0 as usize
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn browse_url_encodes_text_tags_and_paging() {
        let q = WorkshopQuery {
            sort: WorkshopSort::Trending { days: 90 },
            text: " neon city & rain ".into(),
            tags: vec!["Scene".into(), "2560 x 1440".into(), " ".into()],
            excluded_tags: vec!["Retro".into()],
            page: 3,
        };
        let url = browse_url(&q);
        assert!(url.starts_with(
            "https://steamcommunity.com/workshop/browse/?appid=431960&browsesort=trend"
        ));
        assert!(url.contains("&p=3"));
        assert!(url.contains("&days=90"));
        assert!(url.contains("&searchtext=neon%20city%20%26%20rain"));
        assert!(url.contains("&requiredtags%5B%5D=Scene"));
        assert!(url.contains("&requiredtags%5B%5D=2560%20x%201440"));
        assert!(url.contains("&excludedtags%5B%5D=Retro"));
        assert_eq!(url.matches("requiredtags").count(), 2);
        assert!(crate::url::check_url(&url).is_ok());

        let plain = browse_url(&WorkshopQuery {
            sort: WorkshopSort::MostSubscribed,
            page: 0,
            ..Default::default()
        });
        assert!(plain.contains("browsesort=totaluniquesubscribers"));
        assert!(plain.contains("&p=1"));
        assert!(!plain.contains("days=") && !plain.contains("searchtext"));
        assert!(
            browse_url(&WorkshopQuery {
                sort: WorkshopSort::Trending { days: 5 },
                ..Default::default()
            })
            .contains("days=-1")
        );
    }

    /// A page where the listing is JSON stored as a string inside the JSON script, as Steam does.
    fn synthetic_page() -> String {
        let listing = serde_json::json!({
            "current_page": 2, "total_pages": 40, "total_count": "1200",
            "results": [
                { "publishedfileid": "4100000001", "title": "Harbour at Dusk", "short_description": "Boats",
                  "preview_url": "https://images.steamusercontent.com/ugc/9/AA/", "file_size": "73400320",
                  "subscriptions": 512, "favorited": 40, "star_rating": 4, "total_votes": 77, "time_updated": 1700000000u64,
                  "tags": [{ "tag": "Video", "display_name": "Video" }, { "tag": "1920 x 1080" }, { "tag": "Everyone" }] },
                { "publishedfileid": "not-an-id", "title": "Broken" },
                { "publishedfileid": 4100000002u64, "title": "Orbit", "tags": [{ "tag": "Scene" }, { "tag": "Space" }],
                  "file_size": 1000 }
            ]
        });
        let outer = serde_json::json!({ "other": { "queryData": listing.to_string() }, "noise": "{not json" });
        format!(
            "<html><script>var x = 1;</script><script type=\"application/json\" id=\"data\">{outer}</script><div>results</div></html>"
        )
    }

    #[test]
    fn parses_listing_embedded_as_string_in_page_json() {
        let page = parse_browse_page(&synthetic_page()).unwrap();
        assert_eq!(
            (page.page, page.total_pages, page.total_count),
            (2, 40, 1200)
        );
        assert_eq!(page.items.len(), 2);
        let a = &page.items[0];
        assert_eq!(a.id, "4100000001");
        assert_eq!(a.title, "Harbour at Dusk");
        assert_eq!(a.kind, Some(Kind::Video));
        assert_eq!(a.resolution.as_deref(), Some("1920 x 1080"));
        assert_eq!(
            (a.file_size, a.subscriptions, a.favorites, a.votes),
            (73_400_320, 512, 40, 77)
        );
        assert_eq!(a.rating, Some(4.0));
        assert_eq!(page.items[1].id, "4100000002");
        assert_eq!(page.items[1].kind, Some(Kind::Scene));
        assert_eq!(page.items[1].rating, None);
    }

    #[test]
    fn page_without_listing_is_an_error() {
        assert!(parse_browse_page("<html><body>busy</body></html>").is_err());
        assert!(
            parse_browse_page("<script type=\"application/json\">{\"results\":[]}</script>")
                .is_err()
        );
        assert!(parse_browse_page("<script type=\"application/json\">{broken").is_err());
    }

    #[test]
    fn details_form_and_reply() {
        assert_eq!(
            details_form(&["12", "x", "34"]),
            "itemcount=2&publishedfileids%5B0%5D=12&publishedfileids%5B1%5D=34"
        );
        let reply = r#"{"response":{"result":1,"resultcount":2,"publishedfiledetails":[
            {"publishedfileid":"12","result":1,"title":"Forest","description":"Long text","preview_url":"https://images.steamusercontent.com/ugc/1/",
             "file_size":2048,"subscriptions":"9","favorited":1,"tags":[{"tag":"Web"}],"time_updated":5},
            {"publishedfileid":"34","result":9}]}}"#;
        let items = parse_details(reply).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].kind, Some(Kind::Web));
        assert_eq!(items[0].description, "Long text");
        assert_eq!((items[0].file_size, items[0].subscriptions), (2048, 9));
        assert!(parse_details("{}").is_err());
        assert!(parse_details("nope").is_err());
    }

    #[test]
    fn validates_workshop_ids_and_launch_targets() {
        assert!(is_workshop_id("1"));
        assert!(is_workshop_id("2718281828"));
        for bad in [
            "",
            "0",
            "12a",
            "-5",
            " 12",
            "1/2",
            "99999999999999999999999",
            "١٢",
        ] {
            assert!(!is_workshop_id(bad), "{bad}");
        }
        assert_eq!(
            steam_client_uri("42").unwrap(),
            "steam://url/CommunityFilePage/42"
        );
        assert!(steam_client_uri("42 && calc").is_err());
        assert!(may_launch("steam://url/CommunityFilePage/42"));
        assert!(may_launch(&item_page_url("42").unwrap()));
        assert!(!may_launch("steam://url/CommunityFilePage/42/../../run"));
        assert!(!may_launch("steam://run/431960"));
        assert!(!may_launch("https://wallhaven.cc/"));
        assert!(!may_launch("http://steamcommunity.com/"));
        assert!(!may_launch("file:///C:/Windows/System32/calc.exe"));
        assert!(open_in_steam("abc").is_err());
    }

    #[test]
    #[ignore = "network: fetches one Steam Workshop page"]
    fn live_browse_trending() {
        let page = browse(&WorkshopQuery::default()).unwrap();
        println!(
            "steam: page {}/{} total {} items {}",
            page.page,
            page.total_pages,
            page.total_count,
            page.items.len()
        );
        for it in page.items.iter().take(3) {
            println!(
                "  {} {:?} {:?} {} subs {} bytes",
                it.id, it.title, it.kind, it.subscriptions, it.file_size
            );
        }
        assert!(!page.items.is_empty());
        let first = &page.items[0];
        let d = details(&[first.id.as_str()]).unwrap();
        println!("details: {:?}", d.first().map(|x| (&x.title, x.file_size)));
        assert_eq!(d[0].id, first.id);
    }
}
