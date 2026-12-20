//! Steam Workshop browsing, subscription watching and free online picture sources.
//!
//! Everything goes over Windows' own WinHTTP, only over HTTPS, and only to the hosts in
//! [`ALLOWED_HOSTS`]. Workshop content is never downloaded here: subscribing hands the item
//! to the user's Steam client.

mod acf;
mod http;
mod sources;
mod steam;
mod url;

pub use acf::{
    Changes, KeyValue, Snapshot, SubscriptionWatcher, WatchHandle, acf_path_for, diff,
    parse_keyvalues, snapshot, subscriptions_from_acf,
};
pub use http::{MAX_TEXT_BYTES, USER_AGENT, download, forget, get_parsed, get_text, post_form};
pub use sources::{
    CommonsSet, MAX_PICTURE_BYTES, NasaQuery, Picture, PicturePage, Source, WallhavenQuery,
    WallhavenSort, WikimediaQuery, default_download_dir, download_picture, nasa_assets_url,
    nasa_url, parse_nasa, parse_wallhaven, parse_wikimedia, pick_nasa_asset, picture_file_name,
    safe_file_name, search_nasa, search_wallhaven, search_wikimedia, sidecar_json, strip_html,
    wallhaven_url, wikimedia_url,
};
pub use steam::{
    DETAILS_URL, WorkshopItem, WorkshopPage, WorkshopQuery, WorkshopSort, browse, browse_url,
    details, details_form, is_workshop_id, item_page_url, may_launch, open_in_steam,
    open_item_page, parse_browse_page, parse_details, steam_client_uri,
};
pub use url::{
    ALLOWED_HOSTS, MAX_REDIRECTS, Target, check_url, encode_component, follow_redirect,
    is_allowed_host, with_query,
};

/// Everything that can go wrong here.
#[derive(Debug)]
pub enum Error {
    /// The URL or launch target is not allowed (scheme, host, port, id…).
    Blocked(String),
    /// WinHTTP or shell failure.
    Net(String),
    /// The server answered with a non-success status.
    Status(u16),
    TooManyRedirects,
    /// The body was larger than the cap.
    TooLarge,
    Cancelled,
    /// The reply was not in the expected shape.
    Parse(String),
    Io(std::io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Blocked(s) => write!(f, "blocked: {s}"),
            Error::Net(s) => write!(f, "network error: {s}"),
            Error::Status(c) => write!(f, "server answered HTTP {c}"),
            Error::TooManyRedirects => write!(f, "too many redirects"),
            Error::TooLarge => write!(f, "response too large"),
            Error::Cancelled => write!(f, "cancelled"),
            Error::Parse(s) => write!(f, "unexpected reply: {s}"),
            Error::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Io(e)
    }
}
