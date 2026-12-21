//! Serving a wallpaper folder to WebView2 from a private origin.
//!
//! Everything here is plain Rust with no WebView2 types, so it is unit tested directly.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Host name of the private origin wallpapers are served from. `.localhost` never resolves
/// to the network, and the page is a secure context because the scheme is https.
pub const HOST: &str = "wallpaper-frame.localhost";
/// Origin (scheme + host) of every wallpaper page.
pub const ORIGIN: &str = "https://wallpaper-frame.localhost";

/// Largest body handed out for one ranged request; media players ask for the next piece.
pub const MAX_CHUNK: u64 = 8 * 1024 * 1024;

/// Decodes `%XX` escapes. Bad escapes are kept as written; invalid UTF-8 becomes U+FFFD.
pub fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(hex) = bytes.get(i + 1..i + 3)
            && let Ok(hex) = std::str::from_utf8(hex)
            && let Ok(byte) = u8::from_str_radix(hex, 16)
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encodes one path segment (keeps RFC 3986 unreserved characters).
fn encode_segment(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// URL that opens `entry` (a path relative to the wallpaper folder, either slash style).
pub fn entry_url(entry: &str) -> String {
    let path: Vec<String> = entry
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .map(encode_segment)
        .collect();
    format!("{ORIGIN}/{}", path.join("/"))
}

/// The path part (`/a/b.js?x`) of a URL on our origin, or `None` for any other URL.
pub fn path_on_origin(url: &str) -> Option<&str> {
    let head = url.get(..ORIGIN.len())?;
    if !head.eq_ignore_ascii_case(ORIGIN) {
        return None;
    }
    let rest = &url[ORIGIN.len()..];
    match rest.chars().next() {
        None => Some("/"),
        Some('/' | '?' | '#') => Some(rest),
        // `https://wallpaper-frame.localhost.evil.com/` must not count as ours.
        Some(_) => None,
    }
}

/// Maps a request path to a file under `root`, or `None` when it would leave `root`.
///
/// Query and fragment are ignored, escapes are decoded first (so `%2e%2e` is caught),
/// and both slash styles separate segments. Segments made only of dots/spaces, or holding
/// `:` (drive letters, alternate data streams) or NUL, are refused.
pub fn resolve_request_path(root: &Path, request_path: &str) -> Option<PathBuf> {
    let path = request_path.split(['?', '#']).next().unwrap_or_default();
    let decoded = percent_decode(path);
    let mut out = root.to_path_buf();
    let mut pushed = false;
    for segment in decoded.split(['/', '\\']) {
        if segment.is_empty() || segment == "." {
            continue;
        }
        // Windows drops trailing dots and spaces, so "..." or ".. " act like "..".
        if segment.trim_end_matches(['.', ' ']).is_empty() || segment.contains([':', '\0']) {
            return None;
        }
        out.push(segment);
        pushed = true;
    }
    pushed.then_some(out)
}

/// Content type for a file, by extension (case-insensitive).
pub fn mime_for(path: &Path) -> &'static str {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        "wasm" => "application/wasm",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "ico" => "image/x-icon",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "ogv" => "video/ogg",
        "mov" => "video/quicktime",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" => "audio/ogg",
        "wav" => "audio/wav",
        "m4a" | "aac" => "audio/mp4",
        "flac" => "audio/flac",
        "opus" => "audio/opus",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "glb" => "model/gltf-binary",
        "gltf" => "model/gltf+json",
        _ => "application/octet-stream",
    }
}

/// What a `Range` header asks for, checked against the file length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RangeAnswer {
    /// No usable range: send the whole file with 200 (RFC 9110 says ignore bad headers).
    Whole,
    /// Send bytes `start..=end` with 206.
    Part { start: u64, end: u64 },
    /// Range lies outside the file: 416.
    Unsatisfiable,
}

/// Parses `bytes=a-b`, `bytes=a-` and `bytes=-n`. Multiple ranges are answered with the whole file.
pub fn parse_range(header: &str, len: u64) -> RangeAnswer {
    let header = header.trim();
    let Some(spec) = header
        .get(..6)
        .filter(|unit| unit.eq_ignore_ascii_case("bytes="))
        .map(|_| header[6..].trim())
    else {
        return RangeAnswer::Whole;
    };
    if spec.contains(',') {
        return RangeAnswer::Whole;
    }
    let Some((first, last)) = spec.split_once('-') else {
        return RangeAnswer::Whole;
    };
    let (first, last) = (first.trim(), last.trim());
    let number = |s: &str| {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    if first.is_empty() {
        return match number(last) {
            None => RangeAnswer::Whole,
            Some(0) => RangeAnswer::Unsatisfiable,
            Some(_) if len == 0 => RangeAnswer::Unsatisfiable,
            Some(n) => RangeAnswer::Part {
                start: len.saturating_sub(n),
                end: len - 1,
            },
        };
    }
    let Some(start) = number(first) else {
        return RangeAnswer::Whole;
    };
    let end = if last.is_empty() {
        u64::MAX
    } else {
        match number(last) {
            Some(end) if end >= start => end,
            _ => return RangeAnswer::Whole,
        }
    };
    if start >= len {
        return RangeAnswer::Unsatisfiable;
    }
    RangeAnswer::Part {
        start,
        end: end.min(len - 1),
    }
}

/// An HTTP answer ready to hand to WebView2.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reply {
    pub status: u16,
    pub reason: &'static str,
    pub headers: Vec<(&'static str, String)>,
    pub body: Vec<u8>,
}

impl Reply {
    fn empty(status: u16, reason: &'static str) -> Self {
        Reply {
            status,
            reason,
            headers: vec![("Content-Length", "0".into())],
            body: Vec::new(),
        }
    }

    /// Header block in the `Name: value\r\n` form WebView2 expects.
    pub fn header_text(&self) -> String {
        self.headers
            .iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>()
            .join("\r\n")
    }

    /// Value of the first header called `name`.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// Answers a GET for `request_path` from the folder `root`, honouring an optional `Range`.
pub fn respond(root: &Path, request_path: &str, range: Option<&str>) -> Reply {
    let Some(file_path) = resolve_request_path(root, request_path) else {
        return Reply::empty(403, "Forbidden");
    };
    // Symlinks/junctions inside the folder must not lead outside it either.
    let (Ok(real_root), Ok(real_file)) = (root.canonicalize(), file_path.canonicalize()) else {
        return Reply::empty(404, "Not Found");
    };
    if !real_file.starts_with(&real_root) {
        return Reply::empty(403, "Forbidden");
    }
    match read_reply(&real_file, range) {
        Ok(reply) => reply,
        Err(_) => Reply::empty(404, "Not Found"),
    }
}

fn read_reply(path: &Path, range: Option<&str>) -> std::io::Result<Reply> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::ErrorKind::NotFound.into());
    }
    let len = meta.len();
    let mut headers = vec![
        ("Content-Type", mime_for(path).to_string()),
        ("Accept-Ranges", "bytes".to_string()),
        ("Cache-Control", "no-cache".to_string()),
        ("Access-Control-Allow-Origin", "*".to_string()),
    ];
    let answer = range.map_or(RangeAnswer::Whole, |r| parse_range(r, len));
    let (status, reason, body) = match answer {
        // shortcut: whole-file answers are read fully; Chromium always ranges media, so only small files land here.
        RangeAnswer::Whole => {
            let mut body = Vec::with_capacity(len as usize);
            file.read_to_end(&mut body)?;
            (200, "OK", body)
        }
        RangeAnswer::Part { start, end } => {
            let end = end.min(start + MAX_CHUNK - 1);
            let mut body = vec![0; (end - start + 1) as usize];
            file.seek(SeekFrom::Start(start))?;
            file.read_exact(&mut body)?;
            headers.push(("Content-Range", format!("bytes {start}-{end}/{len}")));
            (206, "Partial Content", body)
        }
        RangeAnswer::Unsatisfiable => {
            headers.push(("Content-Range", format!("bytes */{len}")));
            (416, "Range Not Satisfiable", Vec::new())
        }
    };
    headers.push(("Content-Length", body.len().to_string()));
    Ok(Reply {
        status,
        reason,
        headers,
        body,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_escapes_and_keeps_broken_ones() {
        assert_eq!(
            percent_decode("/night%20sky/stars%201.png"),
            "/night sky/stars 1.png"
        );
        assert_eq!(percent_decode("caf%C3%A9"), "café");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%zz%4"), "%zz%4");
        assert_eq!(percent_decode("a+b"), "a+b");
    }

    #[test]
    fn maps_paths_inside_the_root() {
        let root = Path::new(r"C:\wallpapers\rain");
        assert_eq!(
            resolve_request_path(root, "/assets/bg%20image.png?v=3#top"),
            Some(root.join("assets").join("bg image.png"))
        );
        assert_eq!(
            resolve_request_path(root, "/./js//main.js"),
            Some(root.join("js").join("main.js"))
        );
        assert_eq!(
            resolve_request_path(root, r"/sub\deep\x.css"),
            Some(root.join("sub").join("deep").join("x.css"))
        );
    }

    #[test]
    fn refuses_paths_that_escape_the_root() {
        let root = Path::new(r"C:\wallpapers\rain");
        for bad in [
            "/../../Windows/win.ini",
            "/assets/../../secret.txt",
            "/%2e%2e/%2E%2E/secret.txt",
            "/..%2f..%2fsecret.txt",
            "/..%5c..%5csecret.txt",
            r"/..\secret.txt",
            "/.../secret.txt",
            "/.. /secret.txt",
            "/C:/Windows/win.ini",
            "/index.html:hidden",
            "/a%00b.js",
            "/",
            "",
            "?only=query",
        ] {
            assert_eq!(resolve_request_path(root, bad), None, "{bad}");
        }
    }

    #[test]
    fn builds_entry_urls_and_recognises_our_origin() {
        assert_eq!(entry_url("index.html"), format!("{ORIGIN}/index.html"));
        assert_eq!(
            entry_url(r".\sub\my page.html"),
            format!("{ORIGIN}/sub/my%20page.html")
        );
        assert_eq!(entry_url("/a/b#c.html"), format!("{ORIGIN}/a/b%23c.html"));

        assert_eq!(
            path_on_origin(&format!("{ORIGIN}/x.js?q=1")),
            Some("/x.js?q=1")
        );
        assert_eq!(
            path_on_origin("HTTPS://Wallpaper-Frame.LocalHost/x"),
            Some("/x")
        );
        assert_eq!(path_on_origin(ORIGIN), Some("/"));
        assert_eq!(
            path_on_origin("https://wallpaper-frame.localhost.evil.com/x"),
            None
        );
        assert_eq!(path_on_origin("https://example.com/"), None);
        assert_eq!(path_on_origin("http://wallpaper-frame.localhost/x"), None);
    }

    #[test]
    fn knows_common_web_content_types() {
        let cases = [
            ("index.HTML", "text/html; charset=utf-8"),
            ("app.js", "text/javascript; charset=utf-8"),
            ("mod.mjs", "text/javascript; charset=utf-8"),
            ("style.css", "text/css; charset=utf-8"),
            ("project.json", "application/json; charset=utf-8"),
            ("engine/core.wasm", "application/wasm"),
            ("a.png", "image/png"),
            ("a.JPG", "image/jpeg"),
            ("a.jpeg", "image/jpeg"),
            ("a.gif", "image/gif"),
            ("a.webp", "image/webp"),
            ("a.svg", "image/svg+xml"),
            ("a.mp4", "video/mp4"),
            ("a.webm", "video/webm"),
            ("a.mp3", "audio/mpeg"),
            ("a.ogg", "audio/ogg"),
            ("a.wav", "audio/wav"),
            ("a.woff", "font/woff"),
            ("a.woff2", "font/woff2"),
            ("a.ttf", "font/ttf"),
            ("a.glb", "model/gltf-binary"),
            ("noext", "application/octet-stream"),
            ("a.weird", "application/octet-stream"),
        ];
        for (name, mime) in cases {
            assert_eq!(mime_for(Path::new(name)), mime, "{name}");
        }
    }

    #[test]
    fn parses_byte_ranges() {
        use RangeAnswer::*;
        assert_eq!(parse_range("bytes=7-12", 20), Part { start: 7, end: 12 });
        assert_eq!(parse_range("bytes=0-0", 20), Part { start: 0, end: 0 });
        assert_eq!(parse_range("bytes=15-", 20), Part { start: 15, end: 19 });
        assert_eq!(parse_range("bytes=10-999", 20), Part { start: 10, end: 19 });
        assert_eq!(parse_range("Bytes = 2 - 3", 20), Whole); // space inside the unit
        assert_eq!(parse_range("BYTES=2-3", 20), Part { start: 2, end: 3 });
        // suffix
        assert_eq!(parse_range("bytes=-5", 20), Part { start: 15, end: 19 });
        assert_eq!(parse_range("bytes=-500", 20), Part { start: 0, end: 19 });
        // out of range
        assert_eq!(parse_range("bytes=20-", 20), Unsatisfiable);
        assert_eq!(parse_range("bytes=25-30", 20), Unsatisfiable);
        assert_eq!(parse_range("bytes=-0", 20), Unsatisfiable);
        assert_eq!(parse_range("bytes=0-", 0), Unsatisfiable);
        assert_eq!(parse_range("bytes=-3", 0), Unsatisfiable);
        // malformed: ignored, whole file
        for bad in [
            "",
            "bytes=",
            "bytes=-",
            "bytes=abc",
            "bytes=5-2",
            "bytes=1-2,4-5",
            "items=0-1",
            "bytes=+1-2",
            "bytes=1--2",
            "bytes=99999999999999999999-",
        ] {
            assert_eq!(parse_range(bad, 20), Whole, "{bad:?}");
        }
    }

    fn temp_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("wf-web-{tag}-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(dir.join("media")).unwrap();
        dir
    }

    #[test]
    fn serves_files_whole_partial_and_refused() {
        let root = temp_root("serve");
        std::fs::write(
            root.join("media").join("clip one.mp4"),
            b"ABCDEFGHIJKLMNOPQRSTUVWX",
        )
        .unwrap();
        std::fs::write(root.join("index.html"), b"<p>hi</p>").unwrap();

        let whole = respond(&root, "/index.html", None);
        assert_eq!(
            (whole.status, whole.body.as_slice()),
            (200, &b"<p>hi</p>"[..])
        );
        assert_eq!(
            whole.header("content-type"),
            Some("text/html; charset=utf-8")
        );
        assert_eq!(whole.header("Content-Length"), Some("9"));

        let part = respond(&root, "/media/clip%20one.mp4", Some("bytes=6-11"));
        assert_eq!(part.status, 206);
        assert_eq!(part.body, b"GHIJKL");
        assert_eq!(part.header("Content-Range"), Some("bytes 6-11/24"));
        assert_eq!(part.header("Content-Type"), Some("video/mp4"));

        let tail = respond(&root, "/media/clip%20one.mp4", Some("bytes=-3"));
        assert_eq!((tail.status, tail.body.as_slice()), (206, &b"VWX"[..]));
        assert_eq!(tail.header("Content-Range"), Some("bytes 21-23/24"));

        let open = respond(&root, "/media/clip%20one.mp4", Some("bytes=22-"));
        assert_eq!(open.body, b"WX");

        let past = respond(&root, "/media/clip%20one.mp4", Some("bytes=24-"));
        assert_eq!(past.status, 416);
        assert_eq!(past.header("Content-Range"), Some("bytes */24"));
        assert!(past.body.is_empty());

        assert_eq!(respond(&root, "/../outside.txt", None).status, 403);
        assert_eq!(respond(&root, "/missing.js", None).status, 404);
        assert_eq!(respond(&root, "/media", None).status, 404);
        assert!(whole.header_text().contains("Accept-Ranges: bytes\r\n"));

        std::fs::remove_dir_all(&root).unwrap();
    }
}
