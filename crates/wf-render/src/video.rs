//! Video textures: MP4 bytes decoded with Media Foundation's source reader into a GPU texture,
//! looping, advanced by scene time (so pausing the scene pauses the video).

use crate::RenderError;
use crate::gpu::{Tex, made, texture_desc};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::UI::Shell::SHCreateMemStream;

/// Starts Media Foundation once per process (it is reference counted and cheap to keep).
pub(crate) fn mf_startup() -> Result<(), RenderError> {
    static STARTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    // SAFETY: plain library initialisation; never shut down on purpose (process lifetime).
    let ok = *STARTED.get_or_init(|| unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE).is_ok() });
    if ok { Ok(()) } else { Err(RenderError::Asset("Media Foundation unavailable".into())) }
}

pub struct VideoPlayer {
    reader: IMFSourceReader,
    pub tex: Tex,
    width: u32,
    height: u32,
    /// Bytes between rows in decoded samples; negative means bottom-up.
    stride: i32,
    /// Scene seconds since the video started.
    clock: f64,
    /// Presentation time (s) of the next undecoded sample.
    next: f64,
    /// Where the current loop started on our clock.
    loop_base: f64,
    pixels: Vec<u8>,
    pub frames_shown: u64,
}

fn err(e: windows_core::Error) -> RenderError {
    RenderError::Asset(format!("video: {e}"))
}

impl VideoPlayer {
    /// Opens MP4 bytes and decodes the first frame.
    pub fn open(device: &ID3D11Device, ctx: &ID3D11DeviceContext, mp4: &[u8]) -> Result<VideoPlayer, RenderError> {
        crate::image::com_init();
        mf_startup()?;
        // SAFETY: Media Foundation calls on objects created here; out-pointers are valid locals.
        let (reader, width, height, stride) = unsafe {
            let stream = SHCreateMemStream(Some(mp4)).ok_or_else(|| RenderError::Asset("video: no memory stream".into()))?;
            let bytes = MFCreateMFByteStreamOnStream(&stream).map_err(err)?;
            let mut attrs = None;
            MFCreateAttributes(&mut attrs, 1).map_err(err)?;
            let attrs = attrs.ok_or_else(|| RenderError::Asset("video: no attributes".into()))?;
            // lets the reader convert whatever the decoder outputs to RGB32
            attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).map_err(err)?;
            let reader = MFCreateSourceReaderFromByteStream(&bytes, &attrs).map_err(err)?;
            let all = MF_SOURCE_READER_ALL_STREAMS.0 as u32;
            let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            reader.SetStreamSelection(all, false).map_err(err)?;
            reader.SetStreamSelection(video, true).map_err(err)?;
            let ty = MFCreateMediaType().map_err(err)?;
            ty.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(err)?;
            ty.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(err)?;
            reader.SetCurrentMediaType(video, None, &ty).map_err(err)?;
            let cur = reader.GetCurrentMediaType(video).map_err(err)?;
            let size = cur.GetUINT64(&MF_MT_FRAME_SIZE).map_err(err)?;
            let (w, h) = ((size >> 32) as u32, size as u32);
            let stride = cur.GetUINT32(&MF_MT_DEFAULT_STRIDE).map_or(w as i32 * 4, |s| s as i32);
            (reader, w, h, stride)
        };
        if width == 0 || height == 0 || width > 8192 || height > 8192 {
            return Err(RenderError::Asset(format!("video: frame size {width}x{height}")));
        }
        let desc = texture_desc(width, height, 1, DXGI_FORMAT_B8G8R8A8_UNORM, D3D11_BIND_SHADER_RESOURCE.0 as u32);
        let (mut texture, mut srv) = (None, None);
        // SAFETY: plain descriptor; the view targets the texture just made.
        unsafe {
            device.CreateTexture2D(&desc, None, Some(&mut texture))?;
            device.CreateShaderResourceView(texture.as_ref().expect("created"), None, Some(&mut srv))?;
        }
        let tex = Tex { texture: made(texture)?, srv: made(srv)?, rtv: None, width, height };
        let mut v = VideoPlayer { reader, tex, width, height, stride, clock: 0.0, next: 0.0, loop_base: 0.0, pixels: Vec::new(), frames_shown: 0 };
        if !v.decode_next()? {
            return Err(RenderError::Asset("video: no frames".into()));
        }
        v.upload(ctx);
        Ok(v)
    }

    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Reads one sample into `pixels`; false at end of stream (after rewinding).
    fn decode_next(&mut self) -> Result<bool, RenderError> {
        let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let (mut flags, mut stamp, mut sample) = (0u32, 0i64, None);
        // SAFETY: valid out-pointers; the buffer is locked only while we copy out of it.
        unsafe {
            self.reader.ReadSample(video, 0, None, Some(&mut flags), Some(&mut stamp), Some(&mut sample)).map_err(err)?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                let start = PROPVARIANT::from(0i64);
                self.reader.SetCurrentPosition(&windows_core::GUID::zeroed(), &start).map_err(err)?;
                return Ok(false);
            }
            let Some(sample) = sample else { return Ok(true) };
            let buf = sample.ConvertToContiguousBuffer().map_err(err)?;
            let (mut ptr, mut len) = (std::ptr::null_mut(), 0u32);
            buf.Lock(&mut ptr, None, Some(&mut len)).map_err(err)?;
            let data = std::slice::from_raw_parts(ptr, len as usize);
            let row = self.width as usize * 4;
            let pitch = self.stride.unsigned_abs() as usize;
            self.pixels.resize(row * self.height as usize, 0);
            for y in 0..self.height as usize {
                let src_row = if self.stride < 0 { self.height as usize - 1 - y } else { y };
                if let Some(src) = data.get(src_row * pitch..src_row * pitch + row) {
                    let dst = &mut self.pixels[y * row..(y + 1) * row];
                    dst.copy_from_slice(src);
                    // RGB32 leaves alpha undefined
                    for px in dst.as_chunks_mut::<4>().0 {
                        px[3] = 255;
                    }
                }
            }
            buf.Unlock().map_err(err)?;
        }
        self.next = stamp as f64 / 1e7;
        Ok(true)
    }

    fn upload(&mut self, ctx: &ID3D11DeviceContext) {
        // SAFETY: `pixels` holds width*height*4 bytes matching the texture.
        unsafe { ctx.UpdateSubresource(&self.tex.texture, 0, None, self.pixels.as_ptr().cast(), self.width * 4, 0) };
        self.frames_shown += 1;
    }

    /// Advances by `dt` seconds, decoding and uploading the frame due now (looping at the end).
    pub fn advance(&mut self, ctx: &ID3D11DeviceContext, dt: f32) -> Result<(), RenderError> {
        if dt <= 0.0 {
            return Ok(());
        }
        self.clock += f64::from(dt);
        let mut decoded = false;
        // decode samples until the next one is still in the future (bounded per call)
        for _ in 0..240 {
            if self.loop_base + self.next > self.clock {
                break;
            }
            if self.decode_next()? {
                decoded = true;
            } else {
                // looped: the stream restarts where our clock is now
                self.loop_base = self.clock;
                self.next = 0.0;
                if !self.decode_next()? {
                    break;
                }
                decoded = true;
            }
        }
        if decoded {
            self.upload(ctx);
        }
        Ok(())
    }
}
