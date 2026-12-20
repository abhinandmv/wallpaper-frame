//! Strict HTTPS URL checks, the host allow-list, redirects and percent-encoding. All pure.

use crate::Error;

/// The only hosts this crate ever talks to (exact matches, no wildcard subdomains).
pub const ALLOWED_HOSTS: &[&str] = &[
    "steamcommunity.com",
    "api.steampowered.com",
    "steamuserimages-a.akamaihd.net",
    "images.steamusercontent.com",
    "wallhaven.cc",
    "w.wallhaven.cc",
    "th.wallhaven.cc",
    "images-api.nasa.gov",
    "images-assets.nasa.gov",
    "commons.wikimedia.org",
    "upload.wikimedia.org",
];

/// Most redirects followed for one request.
pub const MAX_REDIRECTS: usize = 5;

/// A checked `https://` address on an allowed host, port 443.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Lower-case host name from [`ALLOWED_HOSTS`].
    pub host: String,
    /// Path plus query, starting with `/`, percent-encoded; the fragment is dropped.
    pub path: String,
}

impl Target {
    /// The full URL again.
    pub fn url(&self) -> String {
        format!("https://{}{}", self.host, self.path)
    }
}

/// True if `host` (already lower-case) is on the allow-list.
pub fn is_allowed_host(host: &str) -> bool {
    ALLOWED_HOSTS.contains(&host)
}

/// Checks `url` and splits it, or says why it is refused.
pub fn check_url(url: &str) -> Result<Target, Error> {
    let bad = |why: &str| Error::Blocked(format!("{why}: {url}"));
    if url.chars().any(|c| c.is_control() || c == '\\') {
        return Err(bad("control character or backslash"));
    }
    let rest = match url.get(..8) {
        Some(s) if s.eq_ignore_ascii_case("https://") => &url[8..],
        _ => return Err(bad("only https:// is allowed")),
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.contains('@') {
        return Err(bad("user info in URL"));
    }
    if authority.starts_with('[') {
        return Err(bad("IP address host"));
    }
    let host = match authority.rsplit_once(':') {
        Some((h, "443")) => h,
        Some(_) => return Err(bad("port not allowed")),
        None => authority,
    }
    .to_ascii_lowercase();
    if host.parse::<std::net::Ipv4Addr>().is_ok()
        || host
            .split('.')
            .all(|l| l.chars().all(|c| c.is_ascii_digit()))
    {
        return Err(bad("IP address host"));
    }
    if !is_allowed_host(&host) {
        return Err(bad("host not allowed"));
    }
    let tail = tail.split('#').next().unwrap_or("");
    let path = if tail.starts_with('/') {
        encode_loose(tail)
    } else {
        format!("/{}", encode_loose(tail))
    };
    Ok(Target { host, path })
}

/// Where a redirect `location` sent from `from` leads, checked against the allow-list.
/// `hops` is how many redirects were already followed.
pub fn follow_redirect(from: &Target, location: &str, hops: usize) -> Result<Target, Error> {
    if hops >= MAX_REDIRECTS {
        return Err(Error::TooManyRedirects);
    }
    let location = location.trim();
    let absolute = if location
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
    {
        location.to_string()
    } else if location.contains("://") {
        // http:// or any other scheme is a downgrade or a jump out: refused by check_url.
        location.to_string()
    } else if let Some(rest) = location.strip_prefix("//") {
        format!("https://{rest}")
    } else if location.starts_with('/') {
        format!("https://{}{}", from.host, location)
    } else {
        let path = from.path.split('?').next().unwrap_or("/");
        let dir = &path[..path.rfind('/').map_or(1, |i| i + 1)];
        format!("https://{}{}{}", from.host, dir, location)
    };
    check_url(&absolute)
}

/// Percent-encodes everything except RFC 3986 unreserved characters (for query values and
/// path segments).
pub fn encode_component(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || b"-_.~".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Encodes only bytes that can never appear raw in a URL (spaces, quotes, non-ASCII…), keeping
/// existing `%xx` escapes and URL punctuation.
fn encode_loose(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_graphic() && !b"\"<>^`{|}".contains(&b) {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `base?k=v&k=v…` with every key and value encoded.
pub fn with_query(base: &str, pairs: &[(&str, String)]) -> String {
    let mut url = base.to_string();
    for (i, (k, v)) in pairs.iter().enumerate() {
        url.push(if i == 0 { '?' } else { '&' });
        url.push_str(&encode_component(k));
        url.push('=');
        url.push_str(&encode_component(v));
    }
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn allows_listed_https_hosts() {
        for url in [
            "https://steamcommunity.com/workshop/browse/?appid=431960",
            "https://api.steampowered.com/ISteamRemoteStorage/GetPublishedFileDetails/v1/",
            "https://images.steamusercontent.com/ugc/1/ABC/",
            "https://steamuserimages-a.akamaihd.net/ugc/2/x.jpg",
            "https://wallhaven.cc/api/v1/search",
            "https://w.wallhaven.cc/full/zz/wallhaven-zz11.png",
            "https://th.wallhaven.cc/lg/zz/zz11.jpg",
            "https://images-api.nasa.gov/search?q=moon",
            "https://images-assets.nasa.gov/image/x/x~orig.jpg",
            "https://commons.wikimedia.org/w/api.php",
            "https://upload.wikimedia.org/wikipedia/commons/1/1a/Hill.jpg",
            "HTTPS://WALLHAVEN.CC:443/w/abc",
        ] {
            assert!(check_url(url).is_ok(), "{url}");
        }
    }

    #[test]
    fn rejects_plain_http_ip_userinfo_ports_and_lookalikes() {
        for url in [
            "http://wallhaven.cc/",
            "ftp://wallhaven.cc/",
            "wallhaven.cc/w/1",
            "https://wallhaven.cc.evil.com/",
            "https://evilwallhaven.cc/",
            "https://wallhaven.cc.",
            "https://sub.wallhaven.cc/",
            "https://steamcommunity.com.attacker.net/x",
            "https://steamcommunity.co/x",
            "https://user:pw@wallhaven.cc/",
            "https://wallhaven.cc@evil.com/",
            "https://wallhaven.cc:8443/",
            "https://wallhaven.cc:/",
            "https://93.184.216.34/",
            "https://[::1]/",
            "https://0x7f.1/",
            "https://wallhaven.cc\\@evil.com/",
            "https://wallhaven.cc/\npath",
            "https://example.com/payload.exe",
        ] {
            assert!(check_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn splits_and_encodes_path_and_drops_fragment() {
        let t = check_url("https://images-assets.nasa.gov/image/Moon Rise/Moon Rise~orig.jpg#top")
            .unwrap();
        assert_eq!(t.host, "images-assets.nasa.gov");
        assert_eq!(t.path, "/image/Moon%20Rise/Moon%20Rise~orig.jpg");
        assert_eq!(check_url("https://wallhaven.cc").unwrap().path, "/");
        assert_eq!(check_url("https://wallhaven.cc?q=1").unwrap().path, "/?q=1");
        assert_eq!(
            check_url("https://wallhaven.cc/a%20b").unwrap().path,
            "/a%20b"
        );
    }

    #[test]
    fn redirect_policy_stays_on_allowed_https_hosts() {
        let from = check_url("https://wallhaven.cc/dir/page?x=1").unwrap();
        assert_eq!(
            follow_redirect(&from, "/w/abc", 0).unwrap().url(),
            "https://wallhaven.cc/w/abc"
        );
        assert_eq!(
            follow_redirect(&from, "other", 0).unwrap().url(),
            "https://wallhaven.cc/dir/other"
        );
        assert_eq!(
            follow_redirect(&from, "//w.wallhaven.cc/full/a.jpg", 0)
                .unwrap()
                .url(),
            "https://w.wallhaven.cc/full/a.jpg"
        );
        assert_eq!(
            follow_redirect(&from, "https://upload.wikimedia.org/a.jpg", 2)
                .unwrap()
                .host,
            "upload.wikimedia.org"
        );
        assert!(follow_redirect(&from, "http://wallhaven.cc/w/abc", 0).is_err());
        assert!(follow_redirect(&from, "https://evil.example/", 0).is_err());
        assert!(follow_redirect(&from, "//wallhaven.cc.evil.com/", 0).is_err());
        assert!(follow_redirect(&from, "javascript://alert(1)", 0).is_err());
        assert!(matches!(
            follow_redirect(&from, "/ok", MAX_REDIRECTS),
            Err(Error::TooManyRedirects)
        ));
    }

    #[test]
    fn encodes_query_components() {
        assert_eq!(
            encode_component("cyber punk/cat&x=1"),
            "cyber%20punk%2Fcat%26x%3D1"
        );
        assert_eq!(encode_component("requiredtags[]"), "requiredtags%5B%5D");
        assert_eq!(encode_component("ünï"), "%C3%BCn%C3%AF");
        assert_eq!(encode_component("a-b_c.d~e"), "a-b_c.d~e");
        assert_eq!(
            with_query("https://x/s", &[("q", "a b".into()), ("p", "2".into())]),
            "https://x/s?q=a%20b&p=2"
        );
    }
}
