//! The https-only host allow-list and redirect checks. Pure.

use crate::Error;

/// The only hosts the updater talks to (exact matches, no wildcard subdomains).
pub const ALLOWED_HOSTS: &[&str] = &[
    "api.github.com",
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];

/// Most redirects followed for one request.
pub const MAX_REDIRECTS: usize = 5;

/// A checked `https://` URL on an allowed host, port 443.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// Lower-case host from [`ALLOWED_HOSTS`].
    pub host: String,
    /// Path plus query, starting with `/`; fragment dropped.
    pub path: String,
}

/// Checks `url` against the rules above. Error text is safe to show (URLs never carry tokens).
pub fn check_url(url: &str) -> Result<Target, Error> {
    let bad = |why: &str| Error::Blocked(format!("{why}: {url}"));
    if url
        .chars()
        .any(|c| c.is_control() || c.is_whitespace() || c == '\\' || !c.is_ascii())
    {
        return Err(bad("unexpected character"));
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
    let host = match authority.rsplit_once(':') {
        Some((h, "443")) => h,
        Some(_) => return Err(bad("port not allowed")),
        None => authority,
    }
    .to_ascii_lowercase();
    if !ALLOWED_HOSTS.contains(&host.as_str()) {
        return Err(bad("host not allowed"));
    }
    let tail = tail.split('#').next().unwrap_or("");
    let path = match tail.chars().next() {
        Some('/') => tail.to_owned(),
        _ => format!("/{tail}"),
    };
    Ok(Target { host, path })
}

/// Resolves a `Location` header against `from` and checks the result; `hops` is how many
/// redirects were already followed.
pub fn follow_redirect(from: &Target, location: &str, hops: usize) -> Result<Target, Error> {
    if hops >= MAX_REDIRECTS {
        return Err(Error::Blocked("too many redirects".into()));
    }
    let location = location.trim();
    if location.starts_with("//") {
        return check_url(&format!("https:{location}"));
    }
    if location.starts_with('/') {
        return check_url(&format!("https://{}{location}", from.host));
    }
    check_url(location)
}
