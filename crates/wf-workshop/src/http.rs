//! A small HTTPS client on WinHTTP: allow-listed hosts only, manual redirects, timeouts,
//! size caps, per-host rate limiting, a short response cache and cancellable downloads.

use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR};

use crate::Error;
use crate::url::{Target, check_url, follow_redirect};

/// Sent with every request; deliberately carries no personal information.
pub const USER_AGENT: &str = "wallpaper-frame/0.2 (+https://github.com)";
/// Largest page or JSON body read into memory.
pub const MAX_TEXT_BYTES: u64 = 8 * 1024 * 1024;
/// Gap kept between two requests to the same host.
const HOST_INTERVAL: Duration = Duration::from_millis(1000);
/// How long a GET response is reused.
const CACHE_TTL: Duration = Duration::from_secs(300);
const CACHE_MAX_ENTRIES: usize = 64;
// WinHTTP timeouts (ms): fail fast on dead hosts, but give slow workshop mirrors a long
// receive window so large item downloads are not cut between chunks.
const RESOLVE_MS: i32 = 6_000;
const CONNECT_MS: i32 = 9_000;
const SEND_MS: i32 = 20_000;
const RECEIVE_MS: i32 = 40_000;

/// GETs `url` as text (cached for a few minutes).
pub fn get_text(url: &str) -> Result<String, Error> {
    let target = check_url(url)?;
    let key = target.url();
    if let Some(hit) = cache_get(&key) {
        return Ok(hit);
    }
    let mut body = Vec::new();
    let mut resp = open(target, false, None)?;
    read_all(&mut resp, MAX_TEXT_BYTES, &mut |chunk| {
        body.extend_from_slice(chunk);
        Ok(())
    })?;
    let text = String::from_utf8_lossy(&body).into_owned();
    cache_put(key, text.clone());
    Ok(text)
}

/// Drops a cached reply, e.g. one that turned out to be an error page.
pub fn forget(url: &str) {
    if let (Ok(t), Ok(mut guard)) = (check_url(url), CACHE.lock())
        && let Some(map) = guard.as_mut()
    {
        map.remove(&t.url());
    }
}

/// GETs `url` and parses it; a reply that fails to parse is not kept in the cache and is
/// retried once after a short pause (services sometimes answer "busy" with status 200).
pub fn get_parsed<T>(url: &str, parse: impl Fn(&str) -> Result<T, Error>) -> Result<T, Error> {
    match parse(&get_text(url)?) {
        Ok(v) => Ok(v),
        Err(_) => {
            forget(url);
            std::thread::sleep(Duration::from_secs(2));
            let result = parse(&get_text(url)?);
            if result.is_err() {
                forget(url);
            }
            result
        }
    }
}

/// POSTs a `application/x-www-form-urlencoded` body and returns the reply as text.
pub fn post_form(url: &str, form: &str) -> Result<String, Error> {
    let target = check_url(url)?;
    let mut body = Vec::new();
    let mut resp = open(target, true, Some(form.as_bytes()))?;
    read_all(&mut resp, MAX_TEXT_BYTES, &mut |chunk| {
        body.extend_from_slice(chunk);
        Ok(())
    })?;
    Ok(String::from_utf8_lossy(&body).into_owned())
}

/// Streams `url` into `dest`: first into a temporary file beside it, then moved into place.
/// `progress(done, total)` is called after every chunk; setting `cancel` stops the download
/// and removes the partial file. Returns the number of bytes written.
pub fn download(
    url: &str,
    dest: &Path,
    max_bytes: u64,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
) -> Result<u64, Error> {
    let target = check_url(url)?;
    let part = part_path(dest);
    let result = (|| {
        let mut resp = open(target, false, None)?;
        let total = resp.length;
        let mut file = std::fs::File::create(&part)?;
        let mut done = 0u64;
        read_all(&mut resp, max_bytes, &mut |chunk| {
            if cancel.load(Ordering::Relaxed) {
                return Err(Error::Cancelled);
            }
            file.write_all(chunk)?;
            done += chunk.len() as u64;
            progress(done, total);
            Ok(())
        })?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&part, dest)?;
        Ok(done)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

fn part_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".{}.part", std::process::id()));
    dest.with_file_name(name)
}

// ---- cache and rate limit ----

static CACHE: Mutex<Option<HashMap<String, (Instant, String)>>> = Mutex::new(None);
static LAST_HIT: Mutex<Option<HashMap<String, Instant>>> = Mutex::new(None);

fn cache_get(key: &str) -> Option<String> {
    let guard = CACHE.lock().ok()?;
    let (at, text) = guard.as_ref()?.get(key)?;
    (at.elapsed() < CACHE_TTL).then(|| text.clone())
}

fn cache_put(key: String, text: String) {
    if let Ok(mut guard) = CACHE.lock() {
        let map = guard.get_or_insert_with(HashMap::new);
        map.retain(|_, (at, _)| at.elapsed() < CACHE_TTL);
        // shortcut: when full, drop everything rather than track LRU; fine for 64 small entries.
        if map.len() >= CACHE_MAX_ENTRIES {
            map.clear();
        }
        map.insert(key, (Instant::now(), text));
    }
}

/// Reserves the next slot for `host` and sleeps until it comes.
fn wait_turn(host: &str) {
    let wait = {
        let Ok(mut guard) = LAST_HIT.lock() else {
            return;
        };
        let map = guard.get_or_insert_with(HashMap::new);
        let now = Instant::now();
        let slot = map
            .get(host)
            .map_or(now, |last| (*last + HOST_INTERVAL).max(now));
        map.insert(host.to_string(), slot);
        slot - now
    };
    if !wait.is_zero() {
        std::thread::sleep(wait);
    }
}

// ---- WinHTTP ----

struct Handle(*mut c_void);

impl Handle {
    fn new(raw: *mut c_void) -> Result<Handle, Error> {
        if raw.is_null() {
            Err(net(windows::core::Error::from_thread()))
        } else {
            Ok(Handle(raw))
        }
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle came from WinHTTP, is non-null and is closed exactly once here.
        unsafe {
            let _ = WinHttpCloseHandle(self.0);
        }
    }
}

/// An open response. Field order matters: request, then connection, then session are closed.
struct Response {
    request: Handle,
    _connect: Handle,
    _session: Handle,
    length: Option<u64>,
}

fn net(e: windows::core::Error) -> Error {
    Error::Net(e.message())
}

/// Sends the request, following up to [`crate::url::MAX_REDIRECTS`] checked redirects
/// (redirects are followed as GET; a redirected POST is refused).
fn open(mut target: Target, post: bool, body: Option<&[u8]>) -> Result<Response, Error> {
    let mut hops = 0;
    loop {
        let (resp, status) = send_once(&target, post, body)?;
        match status {
            200 => return Ok(resp),
            301 | 302 | 303 | 307 | 308 if !post => {
                let location = query_header(&resp.request, WINHTTP_QUERY_LOCATION)
                    .ok_or_else(|| Error::Net("redirect without Location".into()))?;
                target = follow_redirect(&target, &location, hops)?;
                hops += 1;
            }
            code => return Err(Error::Status(code)),
        }
    }
}

fn send_once(target: &Target, post: bool, body: Option<&[u8]>) -> Result<(Response, u16), Error> {
    wait_turn(&target.host);
    // SAFETY: every pointer handed to WinHTTP below is either null where the API allows it or
    // points into a live local (HSTRING, slice, integer) that outlives the call; handles are
    // checked for null before use and closed by `Handle`.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            &HSTRING::from(USER_AGENT),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ))?;
        WinHttpSetTimeouts(session.0, RESOLVE_MS, CONNECT_MS, SEND_MS, RECEIVE_MS).map_err(net)?;
        WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_REDIRECT_POLICY,
            Some(&WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_le_bytes()),
        )
        .map_err(net)?;
        let flags = WINHTTP_DECOMPRESSION_FLAG_GZIP | WINHTTP_DECOMPRESSION_FLAG_DEFLATE;
        // Older Windows lacks decompression; the request still works without it.
        let _ = WinHttpSetOption(
            Some(session.0),
            WINHTTP_OPTION_DECOMPRESSION,
            Some(&flags.to_le_bytes()),
        );

        let connect = Handle::new(WinHttpConnect(
            session.0,
            &HSTRING::from(target.host.as_str()),
            443,
            0,
        ))?;
        let request = Handle::new(WinHttpOpenRequest(
            connect.0,
            &HSTRING::from(if post { "POST" } else { "GET" }),
            &HSTRING::from(target.path.as_str()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        let _ = WinHttpSetOption(
            Some(request.0),
            WINHTTP_OPTION_DISABLE_FEATURE,
            Some(&WINHTTP_DISABLE_COOKIES.to_le_bytes()),
        );
        let mut headers = String::from("Accept: */*\r\n");
        if post {
            headers.push_str("Content-Type: application/x-www-form-urlencoded\r\n");
        }
        let headers: Vec<u16> = headers.encode_utf16().collect();
        let body = body.unwrap_or(&[]);
        let len = u32::try_from(body.len()).map_err(|_| Error::TooLarge)?;
        WinHttpSendRequest(
            request.0,
            Some(&headers),
            (!body.is_empty()).then_some(body.as_ptr().cast()),
            len,
            len,
            0,
        )
        .map_err(net)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).map_err(net)?;

        let mut status = 0u32;
        let mut size = 4u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&mut status as *mut u32).cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .map_err(net)?;
        let length = query_header(&request, WINHTTP_QUERY_CONTENT_LENGTH)
            .and_then(|s| s.trim().parse().ok());
        let resp = Response {
            request,
            _connect: connect,
            _session: session,
            length,
        };
        Ok((resp, status as u16))
    }
}

fn query_header(request: &Handle, level: u32) -> Option<String> {
    let mut buf = vec![0u16; 1024];
    let mut bytes = (buf.len() * 2) as u32;
    // SAFETY: `buf` is a live writable buffer of `bytes` bytes; WinHTTP writes at most that.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            level,
            PCWSTR::null(),
            Some(buf.as_mut_ptr().cast()),
            &mut bytes,
            std::ptr::null_mut(),
        )
        .ok()?;
    }
    buf.truncate(bytes as usize / 2);
    Some(String::from_utf16_lossy(&buf))
}

/// Reads the body in chunks, refusing bodies over `max` bytes.
fn read_all(
    resp: &mut Response,
    max: u64,
    sink: &mut dyn FnMut(&[u8]) -> Result<(), Error>,
) -> Result<(), Error> {
    if resp.length.is_some_and(|n| n > max) {
        return Err(Error::TooLarge);
    }
    let mut buf = vec![0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let mut got = 0u32;
        // SAFETY: `buf` is a live writable buffer of exactly `buf.len()` bytes.
        unsafe {
            WinHttpReadData(
                resp.request.0,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut got,
            )
        }
        .map_err(net)?;
        if got == 0 {
            return Ok(());
        }
        total += u64::from(got);
        if total > max {
            return Err(Error::TooLarge);
        }
        sink(&buf[..got as usize])?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_agent_has_no_personal_details() {
        assert!(USER_AGENT.starts_with("wallpaper-frame/"));
        assert!(!USER_AGENT.contains('@'));
        let user = std::env::var("USERNAME").unwrap_or_default();
        assert!(user.is_empty() || !USER_AGENT.to_lowercase().contains(&user.to_lowercase()));
    }

    #[test]
    fn refuses_disallowed_urls_before_any_network_use() {
        let cancel = AtomicBool::new(false);
        let dest = std::env::temp_dir().join("wf-workshop-never-written.bin");
        assert!(matches!(
            get_text("http://wallhaven.cc/"),
            Err(Error::Blocked(_))
        ));
        assert!(matches!(
            post_form("https://evil.example/", ""),
            Err(Error::Blocked(_))
        ));
        assert!(matches!(
            download(
                "https://wallhaven.cc.evil.com/a.jpg",
                &dest,
                10,
                &mut |_, _| {},
                &cancel
            ),
            Err(Error::Blocked(_))
        ));
        assert!(!dest.exists());
    }

    #[test]
    fn cache_returns_fresh_entries_only() {
        cache_put("https://wallhaven.cc/test-cache".into(), "body".into());
        assert_eq!(
            cache_get("https://wallhaven.cc/test-cache").as_deref(),
            Some("body")
        );
        assert_eq!(cache_get("https://wallhaven.cc/other"), None);
        forget("https://wallhaven.cc/test-cache");
        assert_eq!(cache_get("https://wallhaven.cc/test-cache"), None);
    }

    #[test]
    fn rate_limit_spaces_requests_to_one_host() {
        let host = "rate-limit-test.invalid";
        let start = Instant::now();
        wait_turn(host);
        wait_turn(host);
        assert!(start.elapsed() >= HOST_INTERVAL - Duration::from_millis(20));
        let other = Instant::now();
        wait_turn("another-host.invalid");
        assert!(other.elapsed() < Duration::from_millis(200));
    }

    #[test]
    fn partial_file_sits_beside_destination() {
        let p = part_path(Path::new(r"C:\pics\sky.jpg"));
        assert_eq!(p.parent(), Some(Path::new(r"C:\pics")));
        assert!(
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("sky.jpg.")
        );
        assert!(p.to_string_lossy().ends_with(".part"));
    }
}
