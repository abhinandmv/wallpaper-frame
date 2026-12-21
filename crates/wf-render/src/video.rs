//! Video textures: MP4 bytes decoded with Media Foundation's source reader into a GPU texture,
//! looping, advanced by scene time (so pausing the scene pauses the video).
//!
//! Two decode paths:
//! * hardware: the reader decodes on our Direct3D 11 device (DXGI device manager) to NV12
//!   textures; each frame is copied into our own NV12 texture whose luma/chroma planes the
//!   renderer converts to RGBA with a small shader ([`VideoPlayer::planes`]);
//! * software: the reader's video processor outputs RGB32, uploaded to a BGRA texture.
//!   Used when the device has no video support or the hardware path fails.

use crate::RenderError;
use crate::gpu::{Tex, made, render_target, texture_desc};
use crate::texture::GpuTexture;
use std::rc::Rc;
use windows::Win32::Graphics::Direct3D::D3D11_SRV_DIMENSION_TEXTURE2D;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::UI::Shell::SHCreateMemStream;
use windows::core::Interface;

/// Starts Media Foundation once per process (it is reference counted and cheap to keep).
pub(crate) fn mf_startup() -> Result<(), RenderError> {
    static STARTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: plain library initialisation; never shut down on purpose (process lifetime).
    let ok = *STARTED.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok() });
    if ok { Ok(()) } else { Err(RenderError::Asset("Media Foundation unavailable".into())) }
}

fn err(e: windows_core::Error) -> RenderError {
    RenderError::Asset(format!("video: {e}"))
}

enum Decode {
    Software {
        /// Bytes between rows in decoded samples; negative means bottom-up.
        stride: i32,
        pixels: Vec<u8>,
    },
    Hardware {
        nv12: ID3D11Texture2D,
        /// Luma (R8) and chroma (R8G8) views of `nv12`, as textures the renderer can bind.
        planes: [Rc<GpuTexture>; 2],
        /// A new frame waits in `nv12` for conversion into `tex`.
        pending: bool,
        /// `[uses BT.601, full range]`.
        yuv: [f32; 2],
        _manager: IMFDXGIDeviceManager,
    },
}

pub struct VideoPlayer {
    reader: IMFSourceReader,
    /// What layers sample: BGRA (software) or an RGBA render target (hardware).
    pub tex: Tex,
    width: u32,
    height: u32,
    decode: Decode,
    /// Scene seconds since the video started.
    clock: f64,
    /// Presentation time (s) of the latest decoded sample.
    next: f64,
    /// Where the current loop started on our clock.
    loop_base: f64,
    pub frames_shown: u64,
    /// Scripts can pause and resume playback (`getVideoTexture().pause()`).
    pub playing: bool,
    /// Playback speed (`getVideoTexture().rate`).
    pub rate: f64,
    /// Start over at the end (`getVideoTexture().loop`); otherwise hold the last frame.
    pub looping: bool,
    /// Clip length in seconds (0 when the container does not say).
    duration: f64,
    /// A non-looping clip reached its end and holds its last frame.
    at_end: bool,
}

/// A source reader over in-memory MP4 bytes, video stream only, outputting `subtype`.
/// What a reader produced: the reader, frame size, row stride (software output) and the YUV
/// encoding of the stream as `[uses BT.601, full range]` (for the hardware conversion).
type Opened = (IMFSourceReader, u32, u32, i32, [f32; 2]);

fn reader(mp4: &[u8], manager: Option<&IMFDXGIDeviceManager>, subtype: &windows_core::GUID) -> Result<Opened, RenderError> {
    // SAFETY: Media Foundation calls on objects created here; out-pointers are valid locals.
    unsafe {
        let stream = SHCreateMemStream(Some(mp4)).ok_or_else(|| RenderError::Asset("video: no memory stream".into()))?;
        let bytes = MFCreateMFByteStreamOnStream(&stream).map_err(err)?;
        let mut attrs = None;
        MFCreateAttributes(&mut attrs, 2).map_err(err)?;
        let attrs = attrs.ok_or_else(|| RenderError::Asset("video: no attributes".into()))?;
        match manager {
            Some(m) => {
                attrs.SetUnknown(&MF_SOURCE_READER_D3D_MANAGER, m).map_err(err)?;
                attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1).map_err(err)?;
            }
            // lets the reader convert whatever the decoder outputs to RGB32
            None => attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).map_err(err)?,
        }
        let reader = MFCreateSourceReaderFromByteStream(&bytes, &attrs).map_err(err)?;
        let all = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        reader.SetStreamSelection(all, false).map_err(err)?;
        reader.SetStreamSelection(video, true).map_err(err)?;
        let ty = MFCreateMediaType().map_err(err)?;
        ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(err)?;
        ty.SetGUID(&MF_MT_SUBTYPE, subtype).map_err(err)?;
        reader.SetCurrentMediaType(video, None, &ty).map_err(err)?;
        let cur = reader.GetCurrentMediaType(video).map_err(err)?;
        let size = cur.GetUINT64(&MF_MT_FRAME_SIZE).map_err(err)?;
        let (w, h) = ((size >> 32) as u32, size as u32);
        let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(w as i32 * 4, |s| s as i32);
        if w == 0 || h == 0 || w > 8192 || h > 8192 {
            return Err(RenderError::Asset(format!("video: frame size {w}x{h}")));
        }
        // untagged streams: BT.601 for SD sizes, BT.709 from 720p up (the usual convention)
        let bt601 = match cur.GetUINT32(&MF_MT_YUV_MATRIX) {
            Ok(m) => m == MFVideoTransferMatrix_BT601.0 as u32,
            Err(_) => h < 720,
        };
        let full = cur.GetUINT32(&MF_MT_VIDEO_NOMINAL_RANGE).is_ok_and(|r| r == MFNominalRange_0_255.0 as u32);
        Ok((reader, w, h, stride, [f32::from(u8::from(bt601)), f32::from(u8::from(full))]))
    }
}

/// The clip length in seconds, from the container (0 when unknown).
fn clip_seconds(reader: &IMFSourceReader) -> f64 {
    // SAFETY: a plain attribute query on a live reader.
    unsafe {
        reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()
            .and_then(|v| u64::try_from(&v).ok())
            .map_or(0.0, |hns| hns as f64 / 1e7)
    }
}

fn plane(device: &ID3D11Device, nv12: &ID3D11Texture2D, format: DXGI_FORMAT, w: u32, h: u32) -> Result<Rc<GpuTexture>, RenderError> {
    let desc = D3D11_SHADER_RESOURCE_VIEW_DESC {
        Format: format,
        ViewDimension: D3D11_SRV_DIMENSION_TEXTURE2D,
        Anonymous: D3D11_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D11_TEX2D_SRV { MostDetailedMip: 0, MipLevels: 1 } },
    };
    let mut srv = None;
    // SAFETY: NV12 textures expose their planes through R8 / R8G8 views.
    unsafe { device.CreateShaderResourceView(nv12, Some(&desc), Some(&mut srv))? };
    let tex = Tex { texture: nv12.clone(), srv: made(srv)?, rtv: None, width: w, height: h };
    Ok(Rc::new(GpuTexture { pages: vec![tex], format_id: 0, texture_size: (w, h), image_size: (w, h), sprites: None, clamp: true, nearest: false, video: None }))
}

impl VideoPlayer {
    /// Opens MP4 bytes, preferring hardware decode on `device` unless `software` is set, and
    /// shows the first frame.
    pub fn open(device: &ID3D11Device, ctx: &ID3D11DeviceContext, mp4: &[u8], software: bool) -> Result<VideoPlayer, RenderError> {
        crate::image::com_init();
        mf_startup()?;
        if !software && let Ok(v) = Self::open_hardware(device, ctx, mp4) {
            return Ok(v);
        }
        Self::open_software(device, ctx, mp4)
    }

    pub fn is_hardware(&self) -> bool {
        matches!(self.decode, Decode::Hardware { .. })
    }

    fn open_software(device: &ID3D11Device, ctx: &ID3D11DeviceContext, mp4: &[u8]) -> Result<VideoPlayer, RenderError> {
        let (reader, width, height, stride, _) = reader(mp4, None, &MFVideoFormat_RGB32)?;
        let desc = texture_desc(width, height, 1, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE.0 as u32);
        let (mut texture, mut srv) = (None, None);
        // SAFETY: plain descriptor; the view targets the texture just made.
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            device.CreateShaderResourceView(texture.as_ref().expect("created"), None, Some(&mut srv))?;
        }
        let tex = Tex { texture: made(texture)?, srv: made(srv)?, rtv: None, width, height };
        let decode = Decode::Software { stride, pixels: Vec::new() };
        Self::start(VideoPlayer { reader, tex, width, height, decode, clock: 0.0, next: 0.0, loop_base: 0.0, frames_shown: 0, playing: true, rate: 1.0, looping: true, duration: 0.0, at_end: false }, ctx)
    }

    fn open_hardware(device: &ID3D11Device, ctx: &ID3D11DeviceContext, mp4: &[u8]) -> Result<VideoPlayer, RenderError> {
        // decoding needs a video-capable device, used from Media Foundation's threads too
        device.cast::<ID3D11VideoDevice>().map_err(err)?;
        // SAFETY: toggling the device's own lock; harmless when already on.
        let _was_protected = unsafe { device.cast::<ID3D11Multithread>().map_err(err)?.SetMultithreadProtected(true) };
        let (mut token, mut manager) = (0u32, None);
        // SAFETY: valid out-pointers; the manager adopts our device.
        let manager = unsafe {
            MFCreateDXGIDeviceManager(&mut token, &mut manager).map_err(err)?;
            let m = manager.ok_or_else(|| RenderError::Asset("video: no device manager".into()))?;
            m.ResetDevice(device, token).map_err(err)?;
            m
        };
        let (reader, width, height, _, yuv) = reader(mp4, Some(&manager), &MFVideoFormat_NV12)?;
        // NV12 needs even sizes
        let (ew, eh) = ((width + 1) & !1, (height + 1) & !1);
        let desc = texture_desc(ew, eh, 1, DXGI_FORMAT_NV12, D3D11_BIND_SHADER_RESOURCE.0 as u32);
        let mut nv12 = None;
        // SAFETY: plain descriptor, no initial data.
        unsafe { device.CreateTexture2D(&desc, None, Some(&mut nv12))? };
        let nv12 = made(nv12)?;
        let planes = [plane(device, &nv12, DXGI_FORMAT_R8_UNORM, ew, eh)?, plane(device, &nv12, DXGI_FORMAT_R8G8_UNORM, ew / 2, eh / 2)?];
        let tex = render_target(device, width, height, DXGI_FORMAT_R8G8B8A8_UNORM)?;
        let decode = Decode::Hardware { nv12, planes, pending: false, yuv, _manager: manager };
        Self::start(VideoPlayer { reader, tex, width, height, decode, clock: 0.0, next: 0.0, loop_base: 0.0, frames_shown: 0, playing: true, rate: 1.0, looping: true, duration: 0.0, at_end: false }, ctx)
    }

    fn start(mut v: VideoPlayer, ctx: &ID3D11DeviceContext) -> Result<VideoPlayer, RenderError> {
        v.duration = clip_seconds(&v.reader);
        if !v.decode_next(ctx)? {
            return Err(RenderError::Asset("video: no frames".into()));
        }
        v.upload(ctx);
        Ok(v)
    }

    /// Position in the clip, seconds.
    pub fn position(&self) -> f64 {
        if self.at_end { self.duration.max(self.next) } else { (self.clock - self.loop_base).max(0.0) }
    }

    /// Clip length in seconds (0 when unknown).
    pub fn duration(&self) -> f64 {
        self.duration
    }

    /// Starts or pauses playback; starting a clip that finished (without looping) restarts it.
    pub fn set_playing(&mut self, ctx: &ID3D11DeviceContext, playing: bool) -> Result<(), RenderError> {
        if playing && !self.playing && self.at_end {
            self.seek(ctx, 0.0)?;
        }
        self.playing = playing;
        Ok(())
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Hardware frames waiting for conversion: the luma and chroma planes to convert into
    /// [`VideoPlayer::tex`]. Call [`VideoPlayer::converted`] afterwards.
    pub fn planes(&self) -> Option<&[Rc<GpuTexture>; 2]> {
        match &self.decode {
            Decode::Hardware { planes, pending: true, .. } => Some(planes),
            _ => None,
        }
    }

    /// `[uses BT.601, full range]` for the conversion shader (hardware decode only).
    pub fn yuv(&self) -> [f32; 2] {
        match &self.decode {
            Decode::Hardware { yuv, .. } => *yuv,
            Decode::Software { .. } => [0.0; 2],
        }
    }

    pub fn converted(&mut self) {
        if let Decode::Hardware { pending, .. } = &mut self.decode {
            *pending = false;
        }
    }

    /// Reads one sample; false at end of stream (after rewinding).
    fn decode_next(&mut self, ctx: &ID3D11DeviceContext) -> Result<bool, RenderError> {
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let (mut flags, mut stamp, mut sample) = (0u32, 0i64, None);
        // SAFETY: valid out-pointers; buffers are locked only while we copy out of them, and the
        // decoder texture is only read by a GPU copy on our (multithread-protected) context.
        unsafe {
            self.reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut stamp), Some(&mut sample)).map_err(err)?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                let start = PROPVARIANT::from(0i64);
                self.reader.SetCurrentPosition(&windows_core::GUID::zeroed(), &start).map_err(err)?;
                return Ok(false);
            }
            let Some(sample) = sample else { return Ok(true) };
            let (w, h) = (self.width, self.height);
            match &mut self.decode {
                Decode::Software { stride, pixels } => {
                    let buf = sample.ConvertToContiguousBuffer().map_err(err)?;
                    let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
                    buf.Lock(&mut ptr, None, Some(&mut len)).map_err(err)?;
                    let data = std::slice::from_raw_parts(ptr, len as usize);
                    let row = w as usize * 4;
                    let pitch = stride.unsigned_abs() as usize;
                    pixels.resize(row * h as usize, 0);
                    for y in 0..h as usize {
                        let src_row = if *stride < 0 { h as usize - 1 - y } else { y };
                        if let Some(src) = data.get(src_row * pitch..src_row * pitch + row) {
                            let dst = &mut pixels[y * row..(y + 1) * row];
                            dst.copy_from_slice(src);
                            // RGB32 leaves alpha undefined
                            for px in dst.as_chunks_mut::<4>().0 {
                                px[3] = 255;
                            }
                        }
                    }
                    buf.Unlock().map_err(err)?;
                }
                Decode::Hardware { nv12, pending, .. } => {
                    let dxgi: IMFDXGIBuffer = sample.GetBufferByIndex(0).map_err(err)?.cast().map_err(err)?;
                    let mut raw = std::ptr::null_mut();
                    dxgi.GetResource(&ID3D11Texture2D::IID, &mut raw).map_err(err)?;
                    let src = ID3D11Texture2D::from_raw(raw);
                    let sub = dxgi.GetSubresourceIndex().map_err(err)?;
                    let mut d = D3D11_TEXTURE2D_DESC::default();
                    src.GetDesc(&mut d);
                    let mut nd = D3D11_TEXTURE2D_DESC::default();
                    nv12.GetDesc(&mut nd);
                    let bx = D3D11_BOX { left: 0, top: 0, front: 0, right: d.Width.min(nd.Width), bottom: d.Height.min(nd.Height), back: 1 };
                    ctx.CopySubresourceRegion(&*nv12, 0, 0, 0, 0, &src, sub, Some(&bx));
                    *pending = true;
                }
            }
        }
        self.next = stamp as f64 / 1e7;
        Ok(true)
    }

    fn upload(&mut self, ctx: &ID3D11DeviceContext) {
        if let Decode::Software { pixels, .. } = &self.decode {
            // SAFETY: `pixels` holds width*height*4 bytes matching the texture.
            unsafe { ctx.UpdateSubresource(&self.tex.texture, 0, None, pixels.as_ptr().cast(), self.width * 4, 0) };
        }
        self.frames_shown += 1;
    }

    /// Jumps to `seconds` into the clip and shows the frame there.
    pub fn seek(&mut self, ctx: &ID3D11DeviceContext, seconds: f64) -> Result<(), RenderError> {
        let start = PROPVARIANT::from((seconds.max(0.0) * 1e7) as i64);
        // SAFETY: valid GUID and PROPVARIANT for a 100-ns position.
        unsafe { self.reader.SetCurrentPosition(&windows_core::GUID::zeroed(), &start).map_err(err)? };
        let target = seconds.max(0.0);
        self.loop_base = self.clock - target;
        self.at_end = false;
        // the reader lands on the key frame before `target`: decode forward to the frame shown there
        let mut shown = false;
        for _ in 0..600 {
            if !self.decode_next(ctx)? {
                break;
            }
            shown = true;
            if self.next + 1e-3 >= target {
                break;
            }
        }
        if shown {
            self.upload(ctx);
        }
        Ok(())
    }

    /// Advances by `dt` seconds, decoding the frame due now (looping at the end).
    /// Returns true when the clip reached its end during this call.
    pub fn advance(&mut self, ctx: &ID3D11DeviceContext, dt: f32) -> Result<bool, RenderError> {
        let mut ended = false;
        if dt <= 0.0 || !self.playing || self.at_end || self.rate <= 0.0 {
            return Ok(false);
        }
        self.clock += f64::from(dt) * self.rate;
        let mut decoded = false;
        // decode samples until the next one is still in the future (bounded per call)
        for _ in 0..240 {
            if self.loop_base + self.next > self.clock {
                break;
            }
            if self.decode_next(ctx)? {
                decoded = true;
            } else if !self.looping {
                // hold the last frame; the reader was rewound for a later play()
                ended = true;
                self.at_end = true;
                self.playing = false;
                break;
            } else {
                // looped: the stream restarts where our clock is now
                ended = true;
                self.loop_base = self.clock;
                self.next = 0.0;
                if !self.decode_next(ctx)? {
                    break;
                }
                decoded = true;
            }
        }
        if decoded {
            self.upload(ctx);
        }
        Ok(ended)
    }
}
