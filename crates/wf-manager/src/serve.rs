//! The manager page's private origin: embedded UI files and thumbnails by wallpaper id.

use std::collections::HashMap;
use std::path::Path;

use wf_web::serve::{Reply, mime_for, percent_decode};

use crate::thumbs::{ThumbSource, not_found, thumbnail_reply};

pub const HOST: &str = "manager.wallpaper-frame.localhost";
pub const ORIGIN: &str = "https://manager.wallpaper-frame.localhost";

/// The UI, built into the binary.
const ASSETS: &[(&str, &[u8])] = &[
    ("index.html", include_bytes!("../ui/index.html")),
    ("app.css", include_bytes!("../ui/app.css")),
    ("app.js", include_bytes!("../ui/app.js")),
    ("desktop.js", include_bytes!("../ui/desktop.js")),
    ("widgets.js", include_bytes!("../ui/widgets.js")),
    ("library.js", include_bytes!("../ui/library.js")),
    ("discover.js", include_bytes!("../ui/discover.js")),
    ("playlists.js", include_bytes!("../ui/playlists.js")),
    ("settings.js", include_bytes!("../ui/settings.js")),
    ("icon.svg", include_bytes!("../ui/icon.svg")),
];

/// What a request URL asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    Asset { body: &'static [u8], mime: &'static str },
    /// `/thumb/<id>`: answered off the UI thread.
    Thumb(String),
    BadRequest,
    NotFound,
    /// Not our origin at all.
    Foreign,
}

/// Stable thumbnail URL of a wallpaper.
pub fn thumb_url(id: &str) -> String {
    format!("{ORIGIN}/thumb/{id}")
}

fn id_ok(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && !id.starts_with('.')
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))
}

/// Maps a URL to a route. Anything that tries to climb, use backslashes, drive letters or
/// odd ids is a bad request; assets are looked up by exact name only.
pub fn route(url: &str) -> Route {
    let Some(head) = url.get(..ORIGIN.len()) else { return Route::Foreign };
    if !head.eq_ignore_ascii_case(ORIGIN) {
        return Route::Foreign;
    }
    let rest = &url[ORIGIN.len()..];
    if !(rest.is_empty() || rest.starts_with(['/', '?', '#'])) {
        return Route::Foreign;
    }
    let path = percent_decode(rest.split(['?', '#']).next().unwrap_or_default());
    if path.contains("..") || path.contains(['\\', ':', '\0']) {
        return Route::BadRequest;
    }
    let path = path.trim_start_matches('/');
    if let Some(id) = path.strip_prefix("thumb/") {
        return if id_ok(id) { Route::Thumb(id.to_string()) } else { Route::BadRequest };
    }
    let name = if path.is_empty() { "index.html" } else { path };
    ASSETS
        .iter()
        .find(|(n, _)| *n == name)
        .map_or(Route::NotFound, |(n, body)| Route::Asset { body, mime: mime_for(Path::new(n)) })
}

fn plain(status: u16, reason: &'static str) -> Reply {
    Reply {
        status,
        reason,
        headers: vec![("Content-Type", "text/plain; charset=utf-8".into())],
        body: reason.as_bytes().to_vec(),
    }
}

/// The reply for an asset route (or an error route).
pub fn asset_reply(route: &Route) -> Reply {
    match route {
        Route::Asset { body, mime } => Reply {
            status: 200,
            reason: "OK",
            headers: vec![
                ("Content-Type", (*mime).to_string()),
                ("Content-Length", body.len().to_string()),
                ("Cache-Control", "no-cache".into()),
                ("X-Content-Type-Options", "nosniff".into()),
            ],
            body: body.to_vec(),
        },
        Route::BadRequest => plain(400, "Bad Request"),
        _ => not_found(),
    }
}

/// Answers any URL synchronously (thumbnails included). The window answers thumbnails on a
/// worker thread instead; this is the same logic in one call.
pub fn serve(url: &str, thumbs: &HashMap<String, ThumbSource>, cache_dir: &Path) -> Reply {
    match route(url) {
        Route::Thumb(id) => thumbs.get(&id).map_or_else(not_found, |s| thumbnail_reply(s, cache_dir)),
        other => asset_reply(&other),
    }
}
