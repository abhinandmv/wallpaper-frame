//! Minimal HTTPS GET on WinHTTP: allow-listed hosts, manual checked redirects, timeouts,
//! size caps, cancellable downloads. The token, if any, goes only to api.github.com.

use std::ffi::c_void;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use windows::Win32::Networking::WinHttp::*;
use windows::core::{HSTRING, PCWSTR};

use crate::url::{Target, check_url, follow_redirect};
use crate::{Error, USER_AGENT};

// WinHTTP timeouts (ms). Release JSON is tiny, but installers come off a CDN that can stall
// between chunks, so the receive window is the generous one.
const RESOLVE_MS: i32 = 5_000;
const CONNECT_MS: i32 = 8_000;
const SEND_MS: i32 = 20_000;
const RECEIVE_MS: i32 = 45_000;

/// GETs `url` as text (GitHub API JSON).
pub fn get_text(url: &str, token: Option<&str>, max: u64) -> Result<String, Error> {
    let mut body = Vec::new();
    let mut resp = open(check_url(url)?, token, "application/vnd.github+json")?;
    read_all(&mut resp, max, &mut |c| {
        body.extend_from_slice(c);
        Ok(())
    })?;
    String::from_utf8(body).map_err(|_| Error::BadRelease("reply is not UTF-8".into()))
}

/// Streams a release asset (API URL) into `dest` via a `.part` file beside it.
pub fn download(
    url: &str,
    token: Option<&str>,
    dest: &Path,
    max: u64,
    progress: &mut dyn FnMut(u64, Option<u64>),
    cancel: &AtomicBool,
) -> Result<u64, Error> {
    let target = check_url(url)?;
    let mut part = dest.as_os_str().to_owned();
    part.push(".part");
    let part = PathBuf::from(part);
    let result = (|| {
        let mut resp = open(target, token, "application/octet-stream")?;
        let total = resp.length;
        let mut file = std::fs::File::create(&part)?;
        let mut done = 0u64;
        read_all(&mut resp, max, &mut |chunk| {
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

/// Field order matters: request, then connection, then session are closed.
struct Response {
    request: Handle,
    _connect: Handle,
    _session: Handle,
    length: Option<u64>,
}

fn net(e: windows::core::Error) -> Error {
    Error::Net(e.message())
}

fn open(mut target: Target, token: Option<&str>, accept: &str) -> Result<Response, Error> {
    let mut hops = 0;
    loop {
        let (resp, status) = send_once(&target, token, accept)?;
        match status {
            200 => return Ok(resp),
            301 | 302 | 303 | 307 | 308 => {
                let location = query_header(&resp.request, WINHTTP_QUERY_LOCATION)
                    .ok_or_else(|| Error::Net("redirect without Location".into()))?;
                target = follow_redirect(&target, &location, hops)?;
                hops += 1;
            }
            code => return Err(Error::Status(code)),
        }
    }
}

fn send_once(target: &Target, token: Option<&str>, accept: &str) -> Result<(Response, u16), Error> {
    let mut headers = format!("Accept: {accept}\r\nX-GitHub-Api-Version: 2022-11-28\r\n");
    if let Some(t) = token.filter(|_| target.host == "api.github.com") {
        headers.push_str(&format!("Authorization: Bearer {t}\r\n"));
    }
    let headers: Vec<u16> = headers.encode_utf16().collect();
    // SAFETY: every pointer handed to WinHTTP below is null where the API allows it or points
    // into a live local (HSTRING, Vec, integer) that outlives the call; handles are checked for
    // null before use and closed by `Handle`.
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
        let connect = Handle::new(WinHttpConnect(
            session.0,
            &HSTRING::from(target.host.as_str()),
            443,
            0,
        ))?;
        let request = Handle::new(WinHttpOpenRequest(
            connect.0,
            &HSTRING::from("GET"),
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
        WinHttpSendRequest(request.0, Some(&headers), None, 0, 0, 0).map_err(net)?;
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
        Ok((
            Response {
                request,
                _connect: connect,
                _session: session,
                length,
            },
            status as u16,
        ))
    }
}

fn query_header(request: &Handle, level: u32) -> Option<String> {
    let mut buf = vec![0u16; 4096];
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
