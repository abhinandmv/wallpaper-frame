//! Thumbnails: animated GIF previews pass through; images are downscaled and videos have a
//! frame pulled out (Media Foundation), both saved as JPEG (WIC) in the thumbnail cache.

use std::path::{Path, PathBuf};

use windows::Win32::Foundation::{GENERIC_READ, GENERIC_WRITE, RPC_E_CHANGED_MODE};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0};
use windows::Win32::System::Variant::VT_I8;
use windows_core::{GUID, HSTRING, Interface};
use wf_web::serve::Reply;

use crate::guard::thumb_key_for;
use crate::ipc::WallpaperInfo;

/// Longest side of a generated thumbnail, in pixels.
pub const THUMB_SIZE: u32 = 480;
/// GIF previews up to this size are served as-is (animated); bigger ones get a still.
const PASSTHROUGH_LIMIT: u64 = 6 * 1024 * 1024;

/// Where a wallpaper's thumbnail comes from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThumbSource {
    /// Served unchanged (small GIF previews).
    Passthrough(PathBuf),
    Image(PathBuf),
    Video(PathBuf),
}

fn ext_of(p: &Path) -> String {
    p.extension().and_then(|e| e.to_str()).unwrap_or_default().to_ascii_lowercase()
}

fn is_video(p: &Path) -> bool {
    matches!(ext_of(p).as_str(), "mp4" | "m4v" | "webm" | "mkv" | "mov" | "avi" | "wmv")
}

fn is_image(p: &Path) -> bool {
    matches!(ext_of(p).as_str(), "jpg" | "jpeg" | "png" | "bmp" | "gif" | "webp" | "tif" | "tiff")
}

/// Picks the thumbnail source: the preview file if there is one, else the entry of an
/// image or video wallpaper.
pub fn source_for(info: &WallpaperInfo) -> Option<ThumbSource> {
    let preview = info.preview.as_deref().map(PathBuf::from);
    let entry = info.entry.as_deref().map(PathBuf::from);
    let file = preview.or(entry.filter(|e| is_video(e) || is_image(e)))?;
    Some(if is_video(&file) {
        ThumbSource::Video(file)
    } else if ext_of(&file) == "gif"
        && std::fs::metadata(&file).is_ok_and(|m| m.len() <= PASSTHROUGH_LIMIT)
    {
        ThumbSource::Passthrough(file)
    } else {
        ThumbSource::Image(file)
    })
}

fn reply(status: u16, reason: &'static str, mime: &str, body: Vec<u8>) -> Reply {
    let mut headers = vec![
        ("Content-Type", mime.to_string()),
        ("Content-Length", body.len().to_string()),
        ("X-Content-Type-Options", "nosniff".to_string()),
    ];
    if status == 200 {
        // Thumbnail URLs are keyed by wallpaper id; a short cache lets edits show up.
        headers.push(("Cache-Control", "max-age=300".to_string()));
    }
    Reply { status, reason, headers, body }
}

pub(crate) fn not_found() -> Reply {
    reply(404, "Not Found", "text/plain; charset=utf-8", b"not found".to_vec())
}

/// Makes (or reuses) the cached JPEG for `src`; `None` if it cannot be made.
pub fn cached_thumbnail(src: &ThumbSource, cache_dir: &Path) -> Option<PathBuf> {
    let (file, video) = match src {
        ThumbSource::Passthrough(_) => return None,
        ThumbSource::Image(f) => (f, false),
        ThumbSource::Video(f) => (f, true),
    };
    let out = cache_dir.join(thumb_key_for(file)?);
    if out.is_file() {
        return Some(out);
    }
    std::fs::create_dir_all(cache_dir).ok()?;
    let tmp = out.with_extension(format!("{}.tmp", std::process::id()));
    let made = if video {
        video_thumbnail(file, &tmp, THUMB_SIZE)
    } else {
        image_thumbnail(file, &tmp, THUMB_SIZE)
    };
    if made.is_ok() && std::fs::rename(&tmp, &out).is_ok() {
        return Some(out);
    }
    let _ = std::fs::remove_file(&tmp);
    None
}

/// Deletes cached thumbnails that belong to none of `keep`, so previews of files that left
/// the library (or were never meant to be in it) don't linger. Returns how many went.
pub fn prune_cache<'a>(cache_dir: &Path, keep: impl IntoIterator<Item = &'a WallpaperInfo>) -> usize {
    let wanted: std::collections::HashSet<String> = keep
        .into_iter()
        .filter_map(|i| match source_for(i)? {
            ThumbSource::Image(f) | ThumbSource::Video(f) => thumb_key_for(&f),
            ThumbSource::Passthrough(_) => None,
        })
        .collect();
    let Ok(entries) = std::fs::read_dir(cache_dir) else { return 0 };
    entries
        .flatten()
        .map(|e| e.path())
        // Only finished thumbnails: a `.tmp` may be one the window is writing right now.
        .filter(|p| ext_of(p) == "jpg" && p.is_file())
        .filter(|p| !p.file_name().and_then(|n| n.to_str()).is_some_and(|n| wanted.contains(n)))
        .filter(|p| std::fs::remove_file(p).is_ok())
        .count()
}

/// The HTTP reply for a thumbnail. Blocking (may decode video); call off the UI thread.
pub fn thumbnail_reply(src: &ThumbSource, cache_dir: &Path) -> Reply {
    if let ThumbSource::Passthrough(file) = src {
        return match std::fs::read(file) {
            Ok(bytes) => reply(200, "OK", "image/gif", bytes),
            Err(_) => not_found(),
        };
    }
    match cached_thumbnail(src, cache_dir).and_then(|p| std::fs::read(p).ok()) {
        Some(bytes) => reply(200, "OK", "image/jpeg", bytes),
        None => not_found(),
    }
}

fn com_init() {
    // SAFETY: joins this thread to the MTA (or keeps its STA); never uninitialized, so COM
    // stays usable for the thread's life. Either apartment works for WIC and MF.
    let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    debug_assert!(hr.is_ok() || hr == RPC_E_CHANGED_MODE);
}

fn wic() -> windows_core::Result<IWICImagingFactory> {
    com_init();
    // SAFETY: plain in-proc COM creation.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

/// Downscales `src` to fit `max_side` and writes it to `out` as JPEG.
fn write_jpeg(factory: &IWICImagingFactory, src: &IWICBitmapSource, out: &Path, max_side: u32) -> windows_core::Result<()> {
    // SAFETY: WIC calls on live interfaces; out pointers are locals.
    unsafe {
        let (mut w, mut h) = (0u32, 0u32);
        src.GetSize(&mut w, &mut h)?;
        let scale = (f64::from(max_side) / f64::from(w.max(h).max(1))).min(1.0);
        let tw = ((f64::from(w) * scale).round() as u32).max(1);
        let th = ((f64::from(h) * scale).round() as u32).max(1);
        let scaler = factory.CreateBitmapScaler()?;
        scaler.Initialize(src, tw, th, WICBitmapInterpolationModeHighQualityCubic)?;
        let conv = factory.CreateFormatConverter()?;
        conv.Initialize(&scaler, &GUID_WICPixelFormat24bppBGR, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeCustom)?;

        let stream = factory.CreateStream()?;
        stream.InitializeFromFilename(&HSTRING::from(out.as_os_str()), GENERIC_WRITE.0)?;
        let encoder = factory.CreateEncoder(&GUID_ContainerFormatJpeg, std::ptr::null())?;
        encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;
        let mut frame = None;
        let mut bag = None;
        encoder.CreateNewFrame(&mut frame, &mut bag)?;
        let frame = frame.ok_or_else(windows_core::Error::empty)?;
        frame.Initialize(bag.as_ref())?;
        frame.SetSize(tw, th)?;
        let mut format = GUID_WICPixelFormat24bppBGR;
        frame.SetPixelFormat(&mut format)?;
        frame.WriteSource(&conv, std::ptr::null())?;
        frame.Commit()?;
        encoder.Commit()?;
    }
    Ok(())
}

/// JPEG thumbnail of an image file (first frame for animated formats).
pub fn image_thumbnail(source: &Path, out: &Path, max_side: u32) -> windows_core::Result<()> {
    let factory = wic()?;
    // SAFETY: WIC decode of a file path we own a copy of.
    let frame = unsafe {
        let decoder = factory.CreateDecoderFromFilename(
            &HSTRING::from(source.as_os_str()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?;
        decoder.GetFrame(0)?
    };
    write_jpeg(&factory, &frame.cast()?, out, max_side)
}

/// JPEG thumbnail of a video: a frame about one second in (or the first frame).
pub fn video_thumbnail(source: &Path, out: &Path, max_side: u32) -> windows_core::Result<()> {
    com_init();
    // SAFETY: MFStartup/MFShutdown are reference counted and paired here.
    unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE)? };
    let result = grab_frame(source).and_then(|(w, h, stride, pixels)| {
        let factory = wic()?;
        // SAFETY: `pixels` holds h rows of `stride` bytes of 32bpp BGRX; WIC copies them.
        let bitmap = unsafe {
            factory.CreateBitmapFromMemory(w, h, &GUID_WICPixelFormat32bppBGR, stride, &pixels)?
        };
        write_jpeg(&factory, &bitmap.cast()?, out, max_side)
    });
    // SAFETY: pairs the MFStartup above.
    unsafe {
        let _ = MFShutdown();
    }
    result
}

/// Decodes one frame to top-down BGRX: (width, height, stride, pixels).
fn grab_frame(source: &Path) -> windows_core::Result<(u32, u32, u32, Vec<u8>)> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    // SAFETY: Media Foundation calls on live interfaces with local out pointers; the locked
    // buffer is read only between Lock and Unlock.
    unsafe {
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.ok_or_else(windows_core::Error::empty)?;
        // Lets the reader convert any codec output to RGB32 for us.
        attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(source.as_os_str()), &attrs)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(stream, true)?;
        let wanted = MFCreateMediaType()?;
        wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(stream, None, &wanted)?;
        let current = reader.GetCurrentMediaType(stream)?;
        let size = current.GetUINT64(&MF_MT_FRAME_SIZE)?;
        let (w, h) = ((size >> 32) as u32, size as u32);
        if w == 0 || h == 0 {
            return Err(windows_core::Error::empty());
        }
        let default_stride = current.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(w as i32 * 4, |s| s as i32);

        // One second in skips fade-from-black intros; short clips fall back to the start.
        for start in [10_000_000i64, 0] {
            let pos = PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: std::mem::ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_I8,
                        Anonymous: PROPVARIANT_0_0_0 { hVal: start },
                        ..Default::default()
                    }),
                },
            };
            // A plain VT_I8 value owns nothing, so it needs no PropVariantClear.
            let _ = reader.SetCurrentPosition(&GUID::zeroed(), &pos);
            for _ in 0..60 {
                let mut flags = 0u32;
                let mut sample = None;
                reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample))?;
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
                let Some(sample) = sample else { continue };
                let buffer = sample.ConvertToContiguousBuffer()?;
                let mut data = std::ptr::null_mut();
                let mut len = 0u32;
                buffer.Lock(&mut data, None, Some(&mut len))?;
                let bytes = std::slice::from_raw_parts(data, len as usize).to_vec();
                buffer.Unlock()?;
                let row = default_stride.unsigned_abs();
                if row < w * 4 || (bytes.len() as u64) < u64::from(row) * u64::from(h) {
                    return Err(windows_core::Error::empty());
                }
                let mut pixels = Vec::with_capacity((w * 4 * h) as usize);
                for y in 0..h {
                    // A negative stride means the rows are stored bottom-up.
                    let src_row = if default_stride < 0 { h - 1 - y } else { y };
                    let at = (src_row * row) as usize;
                    pixels.extend_from_slice(&bytes[at..at + (w * 4) as usize]);
                }
                return Ok((w, h, w * 4, pixels));
            }
        }
        Err(windows_core::Error::empty())
    }
}
