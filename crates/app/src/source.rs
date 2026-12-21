//! Wallpaper sources. Each one keeps its current picture in a Direct2D bitmap that any
//! number of monitors draw from: a hardware-decoded video (Media Foundation media engine),
//! or a still / animated image decoded by wf-images.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct2D::Common::D2D_SIZE_U;
use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_NONE, ID2D1Bitmap1};
use windows::Win32::Graphics::Direct3D11::{
    D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE, D3D11_TEXTURE2D_DESC,
    D3D11_USAGE_DEFAULT, ID3D11Texture2D,
};
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
use windows::Win32::Graphics::Dxgi::IDXGISurface;
use windows::Win32::Media::MediaFoundation::{
    CLSID_MFMediaEngineClassFactory, IMFMediaEngine, IMFMediaEngineClassFactory,
    IMFMediaEngineNotify, IMFMediaEngineNotify_Impl, MF_MEDIA_ENGINE_CALLBACK,
    MF_MEDIA_ENGINE_DXGI_MANAGER, MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT,
    MFARGB, MFCreateAttributes, MFCreateDXGIDeviceManager,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance};
use windows::core::{BSTR, Interface, implement};
use wf_fit::Size;
use wf_images::SizeCap;
use wf_library::Kind;

use crate::gpu::{Gpu, bitmap_props};

/// What a source needs to know about how it is being shown.
#[derive(Clone, Copy, PartialEq)]
pub struct Playback {
    pub paused: bool,
    pub muted: bool,
    /// 0..=100.
    pub volume: u8,
    pub speed: f32,
}

pub enum Source {
    Video(Video),
    Picture(Picture),
}

impl Source {
    /// Opens `path` as a video or image, by file extension.
    pub fn open(gpu: &Gpu, path: &str, cap: Option<SizeCap>) -> Result<Self, String> {
        let name = Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match Kind::from_file_name(&name) {
            Kind::Image | Kind::Gif => Picture::open(gpu, path, cap).map(Self::Picture),
            Kind::Video => Video::open(gpu, path).map(Self::Video).map_err(|e| e.message()),
            _ => Err("wallpaper frame can't show this kind of file yet".into()),
        }
    }

    /// Size the image was decoded at, so a fit/layout change knows whether to decode again.
    pub fn decoded_with(&self) -> Option<Option<SizeCap>> {
        match self {
            Self::Picture(p) => Some(p.cap),
            Self::Video(_) => None,
        }
    }

    pub fn size(&self) -> Option<Size> {
        match self {
            Self::Video(v) => v.size,
            Self::Picture(p) => Some(Size::new(p.image.width as i32, p.image.height as i32)),
        }
    }

    pub fn bitmap(&self) -> Option<&ID2D1Bitmap1> {
        match self {
            Self::Video(v) => v.frame.as_ref().map(|(_, b)| b),
            Self::Picture(p) => Some(&p.bitmap),
        }
    }

    /// Brings the bitmap up to date; true when it changed and monitors should redraw.
    pub fn update(&mut self, gpu: &Gpu, now: Instant) -> bool {
        match self {
            Self::Video(v) => v.update(gpu),
            Self::Picture(p) => p.update(now),
        }
    }

    pub fn apply(&mut self, playback: Playback, now: Instant) {
        match self {
            Self::Video(v) => v.apply(playback),
            Self::Picture(p) => p.apply(playback, now),
        }
    }

    /// Quality limits: videos decode no taller than `video_max_h`; animated images redraw at
    /// most `fps` times a second (skipping frames rather than slowing down).
    pub fn set_limits(&mut self, video_max_h: u32, fps: u32) {
        match self {
            Self::Video(v) => v.max_h = video_max_h,
            Self::Picture(p) => p.min_gap = Duration::from_secs_f64(1.0 / f64::from(fps.max(1))),
        }
    }

    pub fn is_video(&self) -> bool {
        matches!(self, Self::Video(_))
    }

    /// When an animated image wants its next frame.
    pub fn next_due(&self) -> Option<Instant> {
        match self {
            Self::Picture(p) if !p.paused => p.next_at,
            _ => None,
        }
    }

    /// True once if Media Foundation gave up on the file.
    pub fn take_failure(&self) -> bool {
        matches!(self, Self::Video(v) if v.failed.swap(false, Ordering::SeqCst))
    }
}

// ---- video ----

#[implement(IMFMediaEngineNotify)]
struct Notify(Arc<AtomicBool>);

impl IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, _param1: usize, _param2: u32) -> windows::core::Result<()> {
        if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
            self.0.store(true, Ordering::SeqCst);
        }
        Ok(())
    }
}

pub struct Video {
    engine: IMFMediaEngine,
    failed: Arc<AtomicBool>,
    /// The latest decoded frame at native size, and the Direct2D view of it.
    frame: Option<(ID3D11Texture2D, ID2D1Bitmap1)>,
    size: Option<Size>,
    last_pts: Option<i64>,
    applied: Option<Playback>,
    max_h: u32,
}

impl Video {
    fn open(gpu: &Gpu, path: &str) -> windows::core::Result<Self> {
        let failed = Arc::new(AtomicBool::new(false));
        // SAFETY: Media Foundation setup on our own objects; out-pointers are locals.
        unsafe {
            let mut token = 0;
            let mut manager = None;
            MFCreateDXGIDeviceManager(&mut token, &mut manager)?;
            let manager = manager.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            manager.ResetDevice(&gpu.device, token)?;

            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 3)?;
            let attrs = attrs.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            let notify: IMFMediaEngineNotify = Notify(failed.clone()).into();
            attrs.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            attrs.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &manager)?;
            attrs.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;

            let factory: IMFMediaEngineClassFactory =
                CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)?;
            let engine = factory.CreateInstance(0, &attrs)?;
            engine.SetMuted(true)?; // muted until `apply` says otherwise
            engine.SetLoop(true)?;
            engine.SetAutoPlay(true)?;
            engine.SetSource(&BSTR::from(path))?;
            Ok(Self { engine, failed, frame: None, size: None, last_pts: None, applied: None, max_h: u32::MAX })
        }
    }

    fn update(&mut self, gpu: &Gpu) -> bool {
        // SAFETY: COM calls on our own engine, device and textures.
        unsafe {
            let Ok(pts) = self.engine.OnVideoStreamTick() else { return false };
            if self.last_pts == Some(pts) {
                return false;
            }
            let (mut w, mut h) = (0u32, 0u32);
            if self.engine.GetNativeVideoSize(Some(&mut w), Some(&mut h)).is_err() || w == 0 || h == 0 {
                return false;
            }
            let (w, h) = crate::quality::video_size(w, h, self.max_h);
            let size = Size::new(w as i32, h as i32);
            if self.size != Some(size) || self.frame.is_none() {
                match frame_texture(gpu, w, h) {
                    Ok(f) => self.frame = Some(f),
                    Err(_) => return false,
                }
                self.size = Some(size);
            }
            let Some((texture, _)) = &self.frame else { return false };
            let black = MFARGB { rgbBlue: 0, rgbGreen: 0, rgbRed: 0, rgbAlpha: 255 };
            let all = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
            if self.engine.TransferVideoFrame(texture, None, &all, Some(&black)).is_err() {
                return false;
            }
            self.last_pts = Some(pts);
            true
        }
    }

    fn apply(&mut self, p: Playback) {
        if self.applied == Some(p) {
            return;
        }
        // SAFETY: COM calls on our own media engine.
        unsafe {
            let _ = self.engine.SetMuted(p.muted);
            let _ = self.engine.SetVolume(f64::from(p.volume.min(100)) / 100.0);
            let rate = f64::from(p.speed.clamp(wf_settings::SPEED_RANGE.0, wf_settings::SPEED_RANGE.1));
            // The default rate survives looping; the current rate takes effect now.
            let _ = self.engine.SetDefaultPlaybackRate(rate);
            let _ = self.engine.SetPlaybackRate(rate);
            if self.applied.is_none_or(|a| a.paused != p.paused) {
                let _ = if p.paused { self.engine.Pause() } else { self.engine.Play() };
            }
        }
        self.applied = Some(p);
    }
}

impl Drop for Video {
    fn drop(&mut self) {
        // SAFETY: stops the engine's worker threads before its COM object is released.
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}

/// A native-size BGRA texture the engine can render into and Direct2D can draw from.
fn frame_texture(gpu: &Gpu, w: u32, h: u32) -> windows::core::Result<(ID3D11Texture2D, ID2D1Bitmap1)> {
    let desc = D3D11_TEXTURE2D_DESC {
        Width: w,
        Height: h,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        ..Default::default()
    };
    // SAFETY: creates a texture on our device; the out-pointer is a local.
    unsafe {
        let mut texture = None;
        gpu.device.CreateTexture2D(&desc, None, Some(&mut texture))?;
        let texture: ID3D11Texture2D = texture.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
        let props = bitmap_props(D2D1_BITMAP_OPTIONS_NONE, false);
        let bitmap = gpu.d2d().CreateBitmapFromDxgiSurface(&texture.cast::<IDXGISurface>()?, Some(&props))?;
        Ok((texture, bitmap))
    }
}

// ---- images ----

pub struct Picture {
    image: wf_images::Image,
    cap: Option<SizeCap>,
    bitmap: ID2D1Bitmap1,
    frame: usize,
    shown: bool,
    paused: bool,
    speed: f32,
    next_at: Option<Instant>,
    /// Shortest time between two redraws.
    min_gap: Duration,
}

impl Picture {
    fn open(gpu: &Gpu, path: &str, cap: Option<SizeCap>) -> Result<Self, String> {
        let mut image = wf_images::load_capped(path, cap).map_err(|e| e.to_string())?;
        let size = D2D_SIZE_U { width: image.width, height: image.height };
        let props = bitmap_props(D2D1_BITMAP_OPTIONS_NONE, true);
        // SAFETY: the pixel buffer holds `height` rows of `stride` bytes and outlives the call.
        let bitmap = unsafe {
            gpu.d2d().CreateBitmap(size, Some(image.frames[0].pixels.as_ptr().cast()), image.stride() as u32, &props)
        }
        .map_err(|e| e.message())?;
        if !image.is_animated() {
            image.frames[0].pixels = Vec::new(); // the GPU has its own copy; stills never change
        }
        Ok(Self { image, cap, bitmap, frame: 0, shown: false, paused: false, speed: 1.0, next_at: None, min_gap: Duration::ZERO })
    }

    fn delay(&self) -> Duration {
        self.image.frames[self.frame].delay.div_f32(self.speed.max(0.01))
    }

    fn update(&mut self, now: Instant) -> bool {
        if !self.shown {
            // Still images: this first draw is the only one until something changes.
            self.shown = true;
            if self.image.is_animated() {
                self.next_at = Some(now + self.delay());
            }
            return true;
        }
        let Some(due) = self.next_at else { return false };
        if self.paused || now < due {
            return false;
        }
        // Every frame whose time has come; only the last one is drawn.
        let mut due = due;
        for _ in 0..self.image.frames.len() {
            if due > now {
                break;
            }
            self.frame = (self.frame + 1) % self.image.frames.len();
            due += self.delay();
        }
        let pixels = &self.image.frames[self.frame].pixels;
        // SAFETY: the buffer covers the whole bitmap at the image stride.
        let _ = unsafe { self.bitmap.CopyFromMemory(None, pixels.as_ptr().cast(), self.image.stride() as u32) };
        // Keep the rhythm, but don't try to catch up after a long stall.
        let next = if due <= now { now + self.delay() } else { due };
        self.next_at = Some(next.max(now + self.min_gap));
        true
    }

    fn apply(&mut self, p: Playback, now: Instant) {
        self.speed = p.speed;
        if self.paused && !p.paused && self.next_at.is_some() {
            self.next_at = Some(now + self.delay());
        }
        self.paused = p.paused;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gpu() -> Option<Gpu> {
        // SAFETY: test-thread COM init for Media Foundation; harmless if already initialised.
        let _ = unsafe { windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED) };
        Gpu::new(wf_quality::GpuPolicy::Auto).map_err(|_| eprintln!("no hardware GPU; skipped")).ok()
    }

    fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let p = std::env::temp_dir().join(format!("wf-app-{}-{name}", std::process::id()));
        std::fs::write(&p, bytes).unwrap();
        p
    }

    /// A 1x1 GIF with two frames (black, white) of 20 ms each.
    const TWO_FRAME_GIF: &[u8] = &[
        b'G', b'I', b'F', b'8', b'9', b'a', 1, 0, 1, 0, 0x80, 0, 0, // screen, 2-colour table
        0, 0, 0, 255, 255, 255, // black, white
        0x21, 0xF9, 4, 0, 2, 0, 0, 0, // 20 ms
        0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x44, 0x01, 0, // pixel = colour 0
        0x21, 0xF9, 4, 0, 2, 0, 0, 0,
        0x2C, 0, 0, 0, 0, 1, 0, 1, 0, 0, 2, 2, 0x4C, 0x01, 0, // pixel = colour 1
        0x3B,
    ];

    #[test]
    fn still_image_draws_once_then_idles() {
        let Some(gpu) = gpu() else { return };
        // 2x1 24-bit BMP.
        let mut bmp = vec![b'B', b'M', 62, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0, 40, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0];
        bmp.extend([0u8; 24]);
        bmp.extend([0, 0, 255, 0, 255, 0, 0, 0]); // red, green, row padding
        let path = temp_file("still.bmp", &bmp);
        let mut src = Source::open(&gpu, path.to_str().unwrap(), Some(SizeCap::Fill(1920, 1080))).unwrap();
        let _ = std::fs::remove_file(&path);
        let now = Instant::now();
        assert_eq!(src.size(), Some(Size::new(2, 1)));
        assert!(src.bitmap().is_some() && !src.is_video());
        assert!(src.update(&gpu, now), "first draw");
        assert!(!src.update(&gpu, now + Duration::from_secs(60)), "no redraws while nothing changes");
        assert_eq!(src.next_due(), None, "no timer for stills");
    }

    #[test]
    fn gif_advances_on_its_delays_and_stops_while_paused() {
        let Some(gpu) = gpu() else { return };
        let path = temp_file("two.gif", TWO_FRAME_GIF);
        let mut src = Source::open(&gpu, path.to_str().unwrap(), None).unwrap();
        let _ = std::fs::remove_file(&path);
        let t = Instant::now();
        assert!(src.update(&gpu, t));
        assert_eq!(src.next_due(), Some(t + Duration::from_millis(20)));
        assert!(!src.update(&gpu, t + Duration::from_millis(10)), "too early");
        assert!(src.update(&gpu, t + Duration::from_millis(20)), "next frame");
        let paused = Playback { paused: true, muted: true, volume: 0, speed: 1.0 };
        src.apply(paused, t);
        assert!(!src.update(&gpu, t + Duration::from_secs(1)) && src.next_due().is_none());
        // A frame cap skips frames instead of slowing the animation down.
        let mut capped = Source::open(&gpu, temp_file("cap.gif", TWO_FRAME_GIF).to_str().unwrap(), None).unwrap();
        capped.set_limits(u32::MAX, 20); // 50 ms between redraws, frames are 20 ms
        assert!(capped.update(&gpu, t));
        assert!(capped.update(&gpu, t + Duration::from_millis(20)));
        assert_eq!(capped.next_due(), Some(t + Duration::from_millis(70)));
        assert!(capped.update(&gpu, t + Duration::from_millis(70)));
        // Double speed halves the delay.
        let t2 = t + Duration::from_secs(2);
        src.apply(Playback { paused: false, speed: 2.0, ..paused }, t2);
        assert_eq!(src.next_due(), Some(t2 + Duration::from_millis(10)));
    }

    #[test]
    fn unknown_or_missing_files_are_reported() {
        let Some(gpu) = gpu() else { return };
        assert!(Source::open(&gpu, "C:\\nope\\scene.json", None).is_err());
        assert!(Source::open(&gpu, "C:\\nope\\missing.png", None).is_err());
    }

    /// Set WF_TEST_VIDEO to a local video file to run this.
    #[test]
    fn video_decodes_frames_into_a_bitmap() {
        let Some(path) = std::env::var_os("WF_TEST_VIDEO") else { return eprintln!("WF_TEST_VIDEO not set; skipped") };
        let Some(gpu) = gpu() else { return };
        let mut src = Source::open(&gpu, &path.to_string_lossy(), None).unwrap();
        src.apply(Playback { paused: false, muted: true, volume: 0, speed: 2.0 }, Instant::now());
        let start = Instant::now();
        let mut frames = 0;
        while start.elapsed() < Duration::from_secs(5) && frames < 3 {
            frames += usize::from(src.update(&gpu, Instant::now()));
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(frames >= 3, "decoded {frames} frames");
        assert!(src.size().is_some_and(|s| !s.is_empty()) && src.bitmap().is_some());
        assert!(!src.take_failure());
    }
}
