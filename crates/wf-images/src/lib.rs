//! Still and animated image decoding through Windows Imaging Component (WIC).
//!
//! Every decoded frame is a full-canvas buffer of **premultiplied B8G8R8A8**
//! pixels (row stride `width * 4`, no padding), ready to upload into a
//! `DXGI_FORMAT_B8G8R8A8_UNORM` texture blended as premultiplied alpha.
//!
//! COM is initialised (multithreaded) for the duration of each call and torn
//! down again, so the API can be used from any thread. A thread that already
//! entered a single-threaded apartment keeps it.

use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use windows::Win32::Foundation::{
    GENERIC_READ, RPC_E_CHANGED_MODE, WINCODEC_ERR_COMPONENTNOTFOUND,
    WINCODEC_ERR_UNKNOWNIMAGEFORMAT,
};
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::StructuredStorage::{
    PROPVARIANT, PropVariantGetElementCount, PropVariantToBuffer,
};
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, CoUninitialize,
};
use windows_core::{HSTRING, Interface, PCWSTR};

/// Delay used for GIF frames that ask for 0 or 1 hundredths of a second,
/// matching what web browsers do.
pub const MIN_GIF_DELAY: Duration = Duration::from_millis(100);

/// A decoded image: one frame for stills, several for animations.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Image {
    /// Canvas width in pixels.
    pub width: u32,
    /// Canvas height in pixels.
    pub height: u32,
    /// Frames in display order; never empty.
    pub frames: Vec<Frame>,
    /// GIF repeat count from the NETSCAPE block (`0` = forever); `None` if absent.
    pub loop_count: Option<u16>,
}

impl Image {
    /// True when there is more than one frame to play.
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1
    }

    /// Bytes per pixel row.
    pub fn stride(&self) -> usize {
        self.width as usize * 4
    }
}

/// One full-canvas frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    /// Premultiplied BGRA8 pixels, `width * height * 4` bytes.
    pub pixels: Vec<u8>,
    /// How long to show this frame; zero for still images.
    pub delay: Duration,
}

/// Downscale limit applied while decoding. Images are never upscaled and keep
/// their aspect ratio.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SizeCap {
    /// Shrink until the image fits inside `width x height`.
    Fit(u32, u32),
    /// Shrink only as far as the image still covers `width x height`
    /// (for fill/crop wallpaper modes).
    Fill(u32, u32),
}

/// Why an image could not be loaded.
#[derive(Debug)]
pub enum ImageError {
    /// The path does not point at a file.
    NotFound(PathBuf),
    /// No installed WIC codec recognises the file (e.g. WebP on a system
    /// without the WebP Image Extension, or a non-image file).
    Unsupported(PathBuf),
    /// A codec was found but decoding failed (corrupt/truncated data, COM failure).
    Decode {
        /// File being decoded.
        path: PathBuf,
        /// Underlying Windows error.
        source: windows_core::Error,
    },
}

impl fmt::Display for ImageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound(p) => write!(f, "image file not found: {}", p.display()),
            Self::Unsupported(p) => write!(
                f,
                "unsupported image format (no Windows codec installed?): {}",
                p.display()
            ),
            Self::Decode { path, source } => {
                write!(f, "failed to decode {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for ImageError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Decode { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Decodes `path` at full size.
pub fn load(path: impl AsRef<Path>) -> Result<Image, ImageError> {
    load_capped(path, None)
}

/// Decodes `path`, downscaling with high-quality cubic filtering when `cap` asks for it.
pub fn load_capped(path: impl AsRef<Path>, cap: Option<SizeCap>) -> Result<Image, ImageError> {
    let path = path.as_ref();
    if !path.is_file() {
        return Err(ImageError::NotFound(path.to_path_buf()));
    }
    let wrap = |source: windows_core::Error| match source.code() {
        WINCODEC_ERR_COMPONENTNOTFOUND | WINCODEC_ERR_UNKNOWNIMAGEFORMAT => {
            ImageError::Unsupported(path.to_path_buf())
        }
        _ => ImageError::Decode {
            path: path.to_path_buf(),
            source,
        },
    };
    let _com = ComScope::enter().map_err(wrap)?;
    // All WIC objects are created and dropped inside `decode`, before `_com` uninitialises.
    decode(path, cap).map_err(wrap)
}

/// Keeps COM initialised on the current thread while alive.
pub(crate) struct ComScope {
    owned: bool,
}

impl ComScope {
    pub(crate) fn enter() -> windows_core::Result<Self> {
        // SAFETY: plain COM initialisation; balanced by `CoUninitialize` in `Drop` when it succeeded.
        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if hr == RPC_E_CHANGED_MODE {
            // Thread is already in an STA; WIC works there too, and it isn't ours to tear down.
            return Ok(Self { owned: false });
        }
        hr.ok()?;
        Ok(Self { owned: true })
    }
}

impl Drop for ComScope {
    fn drop(&mut self) {
        if self.owned {
            // SAFETY: matches the successful `CoInitializeEx` in `enter` on this same thread.
            unsafe { CoUninitialize() };
        }
    }
}

pub(crate) fn factory() -> windows_core::Result<IWICImagingFactory> {
    // SAFETY: COM is initialised by the caller (`ComScope`); the CLSID/interface pair is valid.
    unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER) }
}

fn decode(path: &Path, cap: Option<SizeCap>) -> windows_core::Result<Image> {
    let wic = factory()?;
    let name = HSTRING::from(path.as_os_str());
    // SAFETY: `name` outlives the call; all arguments are valid for WIC.
    let decoder = unsafe {
        wic.CreateDecoderFromFilename(
            PCWSTR(name.as_ptr()),
            None,
            GENERIC_READ,
            WICDecodeMetadataCacheOnDemand,
        )?
    };
    // SAFETY: `decoder` is a live WIC decoder.
    if unsafe { decoder.GetContainerFormat()? } == GUID_ContainerFormatGif {
        decode_gif(&wic, &decoder, cap)
    } else {
        decode_still(&wic, &decoder, cap)
    }
}

/// Decodes the first frame of any non-GIF container.
fn decode_still(
    wic: &IWICImagingFactory,
    decoder: &IWICBitmapDecoder,
    cap: Option<SizeCap>,
) -> windows_core::Result<Image> {
    // SAFETY: every call below operates on live WIC objects created in this function.
    unsafe {
        let frame = decoder.GetFrame(0)?;
        let mut source: IWICBitmapSource = frame.cast()?;
        if let Some(turn) = orientation(&frame) {
            let rotator = wic.CreateBitmapFlipRotator()?;
            rotator.Initialize(&source, turn)?;
            source = rotator.cast()?;
        }
        let source = scaled(wic, &to_pbgra(wic, &source)?, cap)?;
        let (width, height) = size_of(&source)?;
        let pixels = copy_pixels(&source, width, height)?;
        Ok(Image {
            width,
            height,
            frames: vec![Frame {
                pixels,
                delay: Duration::ZERO,
            }],
            loop_count: None,
        })
    }
}

/// Composes every GIF frame onto a full canvas, honouring frame rects and disposal.
fn decode_gif(
    wic: &IWICImagingFactory,
    decoder: &IWICBitmapDecoder,
    cap: Option<SizeCap>,
) -> windows_core::Result<Image> {
    // SAFETY: every call below operates on live WIC objects created in this function.
    unsafe {
        let count = decoder.GetFrameCount()?;
        let meta = decoder.GetMetadataQueryReader().ok();
        let first = decoder.GetFrame(0)?;
        let (fw, fh) = size_of(&first)?;
        let width = meta
            .as_ref()
            .and_then(|m| read_u16(m, "/logscrdesc/Width"))
            .map_or(fw, u32::from);
        let height = meta
            .as_ref()
            .and_then(|m| read_u16(m, "/logscrdesc/Height"))
            .map_or(fh, u32::from);
        let loop_count = meta.as_ref().and_then(netscape_loops);
        let (out_w, out_h) = capped_size(width, height, cap);

        let mut canvas = vec![0u8; width as usize * height as usize * 4];
        let mut frames = Vec::with_capacity(count as usize);
        for i in 0..count {
            let frame = decoder.GetFrame(i)?;
            let fm = frame.GetMetadataQueryReader().ok();
            let field = |name| fm.as_ref().and_then(|m| read_u16(m, name)).unwrap_or(0);
            let (left, top) = (
                u32::from(field("/imgdesc/Left")),
                u32::from(field("/imgdesc/Top")),
            );
            let disposal = field("/grctlext/Disposal");
            let delay = match field("/grctlext/Delay") {
                0 | 1 => MIN_GIF_DELAY,
                cs => Duration::from_millis(u64::from(cs) * 10),
            };

            let source = to_pbgra(wic, &frame.cast()?)?;
            let (w, h) = size_of(&source)?;
            let rect = Rect {
                left,
                top,
                width: w,
                height: h,
            };
            let patch = copy_pixels(&source, w, h)?;

            let saved = (disposal == 3).then(|| canvas.clone());
            blend(&mut canvas, width, height, &patch, rect);
            let pixels = if (out_w, out_h) == (width, height) {
                canvas.clone()
            } else {
                let bitmap = wic.CreateBitmapFromMemory(
                    width,
                    height,
                    &GUID_WICPixelFormat32bppPBGRA,
                    width * 4,
                    &canvas,
                )?;
                let scaler = wic.CreateBitmapScaler()?;
                scaler.Initialize(
                    &bitmap,
                    out_w,
                    out_h,
                    WICBitmapInterpolationModeHighQualityCubic,
                )?;
                copy_pixels(&scaler, out_w, out_h)?
            };
            frames.push(Frame { pixels, delay });

            match (disposal, saved) {
                (2, _) => clear(&mut canvas, width, height, rect),
                (3, Some(previous)) => canvas = previous,
                _ => {}
            }
        }
        Ok(Image {
            width: out_w,
            height: out_h,
            frames,
            loop_count,
        })
    }
}

/// A frame's placement on the GIF canvas.
#[derive(Clone, Copy)]
struct Rect {
    left: u32,
    top: u32,
    width: u32,
    height: u32,
}

/// Visits each canvas byte offset paired with its offset in the frame patch, clipped to the canvas.
fn for_each_pixel(cw: u32, ch: u32, r: Rect, mut f: impl FnMut(usize, usize)) {
    for y in 0..r.height {
        let cy = r.top + y;
        if cy >= ch {
            break;
        }
        for x in 0..r.width {
            let cx = r.left + x;
            if cx >= cw {
                break;
            }
            f((cy * cw + cx) as usize * 4, (y * r.width + x) as usize * 4);
        }
    }
}

/// Premultiplied source-over of `patch` onto `canvas` at `r`.
fn blend(canvas: &mut [u8], cw: u32, ch: u32, patch: &[u8], r: Rect) {
    for_each_pixel(cw, ch, r, |c, p| {
        let keep = 255 - u32::from(patch[p + 3]);
        for k in 0..4 {
            canvas[c + k] =
                (u32::from(patch[p + k]) + (u32::from(canvas[c + k]) * keep + 127) / 255) as u8;
        }
    });
}

/// Restore-to-background: browsers (and we) treat the background as transparent.
fn clear(canvas: &mut [u8], cw: u32, ch: u32, r: Rect) {
    for_each_pixel(cw, ch, r, |c, _| canvas[c..c + 4].fill(0));
}

/// Output size after applying `cap`; never larger than the input, never zero.
fn capped_size(w: u32, h: u32, cap: Option<SizeCap>) -> (u32, u32) {
    let scale = match cap {
        None => 1.0,
        Some(SizeCap::Fit(mw, mh)) => {
            (f64::from(mw) / f64::from(w)).min(f64::from(mh) / f64::from(h))
        }
        Some(SizeCap::Fill(mw, mh)) => {
            (f64::from(mw) / f64::from(w)).max(f64::from(mh) / f64::from(h))
        }
    };
    if scale >= 1.0 {
        return (w, h);
    }
    let dim = |v: u32| ((f64::from(v) * scale).round() as u32).max(1);
    (dim(w), dim(h))
}

/// SAFETY (callers): `source` must be a live WIC bitmap source.
unsafe fn size_of(source: &IWICBitmapSource) -> windows_core::Result<(u32, u32)> {
    let (mut w, mut h) = (0, 0);
    // SAFETY: out-pointers are valid locals.
    unsafe { source.GetSize(&mut w, &mut h)? };
    Ok((w, h))
}

/// SAFETY (callers): `source` must be a live WIC bitmap source in a 32bpp format of `w x h`.
unsafe fn copy_pixels(source: &IWICBitmapSource, w: u32, h: u32) -> windows_core::Result<Vec<u8>> {
    let mut buf = vec![0u8; w as usize * h as usize * 4];
    // SAFETY: the buffer holds exactly `h` rows of `w * 4` bytes; a null rect means "whole image".
    unsafe { source.CopyPixels(std::ptr::null(), w * 4, &mut buf)? };
    Ok(buf)
}

/// SAFETY (callers): `source` must be a live WIC bitmap source.
unsafe fn to_pbgra(
    wic: &IWICImagingFactory,
    source: &IWICBitmapSource,
) -> windows_core::Result<IWICBitmapSource> {
    // SAFETY: live objects; the GUID reference outlives the call.
    unsafe {
        let converter = wic.CreateFormatConverter()?;
        converter.Initialize(
            source,
            &GUID_WICPixelFormat32bppPBGRA,
            WICBitmapDitherTypeNone,
            None::<&IWICPalette>,
            0.0,
            WICBitmapPaletteTypeMedianCut,
        )?;
        converter.cast()
    }
}

/// SAFETY (callers): `source` must be a live WIC bitmap source.
unsafe fn scaled(
    wic: &IWICImagingFactory,
    source: &IWICBitmapSource,
    cap: Option<SizeCap>,
) -> windows_core::Result<IWICBitmapSource> {
    // SAFETY: live objects created here or passed in by the caller.
    unsafe {
        let (w, h) = size_of(source)?;
        let (nw, nh) = capped_size(w, h, cap);
        if (nw, nh) == (w, h) {
            return Ok(source.clone());
        }
        let scaler = wic.CreateBitmapScaler()?;
        scaler.Initialize(source, nw, nh, WICBitmapInterpolationModeHighQualityCubic)?;
        scaler.cast()
    }
}

/// Reads an integer metadata item, if present.
fn read_u16(reader: &IWICMetadataQueryReader, name: &str) -> Option<u16> {
    read(reader, name).and_then(|v| u16::try_from(&v).ok())
}

fn read(reader: &IWICMetadataQueryReader, name: &str) -> Option<PROPVARIANT> {
    let name = HSTRING::from(name);
    let mut value = PROPVARIANT::default();
    // SAFETY: `name` and `value` are valid for the call; PROPVARIANT frees itself on drop.
    unsafe {
        reader
            .GetMetadataByName(PCWSTR(name.as_ptr()), &mut value)
            .ok()?
    };
    Some(value)
}

fn read_bytes(reader: &IWICMetadataQueryReader, name: &str) -> Option<Vec<u8>> {
    let value = read(reader, name)?;
    // SAFETY: `value` is a live PROPVARIANT; the buffer is sized from its element count.
    unsafe {
        let mut buf = vec![0u8; PropVariantGetElementCount(&value) as usize];
        PropVariantToBuffer(&value, buf.as_mut_ptr().cast(), buf.len() as u32).ok()?;
        Some(buf)
    }
}

/// Repeat count from the NETSCAPE2.0 application extension.
fn netscape_loops(meta: &IWICMetadataQueryReader) -> Option<u16> {
    let app = read_bytes(meta, "/appext/application")?;
    if app != b"NETSCAPE2.0" && app != b"ANIMEXTS1.0" {
        return None;
    }
    // Sub-block: [size, 1, count_lo, count_hi, ...]
    match read_bytes(meta, "/appext/data")?[..] {
        [size, 1, lo, hi, ..] if size >= 3 => Some(u16::from_le_bytes([lo, hi])),
        _ => None,
    }
}

/// Flip/rotate needed to show a frame upright, from its EXIF orientation tag.
fn orientation(frame: &IWICBitmapFrameDecode) -> Option<WICBitmapTransformOptions> {
    // SAFETY: `frame` is a live decoded frame.
    let meta = unsafe { frame.GetMetadataQueryReader().ok()? };
    let tag = ["/app1/ifd/{ushort=274}", "/ifd/{ushort=274}"]
        .iter()
        .find_map(|q| read_u16(&meta, q))?;
    exif_transform(tag)
}

/// Maps EXIF orientation 2..=8 to a WIC transform (WIC flips before it rotates).
fn exif_transform(tag: u16) -> Option<WICBitmapTransformOptions> {
    let flip = WICBitmapTransformFlipHorizontal.0;
    Some(WICBitmapTransformOptions(match tag {
        2 => flip,
        3 => WICBitmapTransformRotate180.0,
        4 => WICBitmapTransformFlipVertical.0,
        5 => WICBitmapTransformRotate270.0 | flip,
        6 => WICBitmapTransformRotate90.0,
        7 => WICBitmapTransformRotate90.0 | flip,
        8 => WICBitmapTransformRotate270.0,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests;
