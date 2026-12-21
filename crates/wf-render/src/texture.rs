//! `.tex` (and loose image) files to GPU textures, plus sprite-sheet animation.

use crate::RenderError;
use crate::gpu::{Tex, upload, upload_rgba};
use wf_pkg::tex::{PixelFormat, SpriteSheet, TexFlags};
use wf_pkg::Texture;
use windows::Win32::Graphics::Direct3D11::ID3D11Device;
use windows::Win32::Graphics::Dxgi::Common::*;

/// A loaded texture: one GPU texture per page (sprite sheets may span several images).
pub struct GpuTexture {
    pub pages: Vec<Tex>,
    /// Engine format id for the `TEXnFORMAT` combo (0 = RGBA8888).
    pub format_id: i64,
    /// Allocated size (may be padded to a power of two).
    pub texture_size: (u32, u32),
    /// Meaningful pixels in the top-left corner.
    pub image_size: (u32, u32),
    pub sprites: Option<SpriteSheet>,
    pub clamp: bool,
    pub nearest: bool,
    /// Index of the video player feeding this texture, if it is a video.
    pub video: Option<usize>,
}

impl GpuTexture {
    pub fn srv(&self, page: usize) -> &windows::Win32::Graphics::Direct3D11::ID3D11ShaderResourceView {
        &self.pages[page.min(self.pages.len() - 1)].srv
    }

    /// `g_TextureNResolution`: allocated width/height, then image width/height.
    pub fn resolution(&self) -> [f32; 4] {
        [self.texture_size.0 as f32, self.texture_size.1 as f32, self.image_size.0 as f32, self.image_size.1 as f32]
    }

    pub fn from_rgba(device: &ID3D11Device, w: u32, h: u32, rgba: &[u8]) -> Result<GpuTexture, RenderError> {
        Ok(GpuTexture {
            pages: vec![upload_rgba(device, w, h, rgba)?],
            format_id: 0,
            texture_size: (w, h),
            image_size: (w, h),
            sprites: None,
            clamp: false,
            nearest: false,
            video: None,
        })
    }

    /// Parses `.tex` bytes, or decodes PNG/JPG bytes when they are not a `.tex`.
    pub fn load(device: &ID3D11Device, bytes: &[u8]) -> Result<GpuTexture, RenderError> {
        if !bytes.starts_with(b"TEXV") {
            let img = crate::image::decode(bytes)?;
            return GpuTexture::from_rgba(device, img.width, img.height, &img.pixels);
        }
        let tex = Texture::parse(bytes).map_err(|e| RenderError::Asset(format!("tex: {e}")))?;
        let flags = tex.flags;
        let mut out = GpuTexture {
            pages: Vec::new(),
            format_id: 0,
            texture_size: tex.texture_size,
            image_size: tex.image_size,
            sprites: tex.sprites.clone(),
            clamp: flags.has(TexFlags::CLAMP),
            nearest: flags.has(TexFlags::NEAREST),
            video: None,
        };
        if tex.is_video {
            // shortcut: videos inside scenes show mid-grey; decode with wf-media when the app wires it.
            out.pages.push(upload_rgba(device, 1, 1, &[128, 128, 128, 255])?);
            out.texture_size = (1, 1);
            out.image_size = (1, 1);
            return Ok(out);
        }
        if let Some((_, data)) = tex.embedded_file() {
            for image in &tex.images {
                let bytes = image.first().map_or(data, |m| m.data.as_slice());
                let img = crate::image::decode(bytes)?;
                out.pages.push(upload_rgba(device, img.width, img.height, &img.pixels)?);
                if out.pages.len() == 1 {
                    // Embedded files are stored unpadded: the image fills the texture.
                    out.texture_size = (img.width, img.height);
                    if tex.image_size.0 == 0 || tex.image_size.0 > img.width || tex.image_size.1 > img.height {
                        out.image_size = (img.width, img.height);
                    }
                }
            }
            return Ok(out);
        }
        let format = tex.format.ok_or(RenderError::Asset(format!("tex format {}", tex.format_id)))?;
        out.format_id = i64::from(tex.format_id);
        for (i, mips) in tex.images.iter().enumerate() {
            out.pages.push(upload_page(device, &tex, i, mips, format)?);
        }
        if out.pages.is_empty() {
            return Err(RenderError::Asset("tex has no images".into()));
        }
        if let Some(m) = tex.top_mip() {
            out.texture_size = (m.width, m.height);
        }
        Ok(out)
    }
}

fn upload_page(device: &ID3D11Device, tex: &Texture, image: usize, mips: &[wf_pkg::tex::Mip], format: PixelFormat) -> Result<Tex, RenderError> {
    let (dxgi, block) = match format {
        PixelFormat::Rgba8 => (DXGI_FORMAT_R8G8B8A8_UNORM, None),
        PixelFormat::R8 => (DXGI_FORMAT_R8_UNORM, None),
        PixelFormat::Rg8 => (DXGI_FORMAT_R8G8_UNORM, None),
        PixelFormat::Bc1 => (DXGI_FORMAT_BC1_UNORM, Some(8)),
        PixelFormat::Bc2 => (DXGI_FORMAT_BC2_UNORM, Some(16)),
        PixelFormat::Bc3 => (DXGI_FORMAT_BC3_UNORM, Some(16)),
    };
    let bpp = match format {
        PixelFormat::R8 => 1,
        PixelFormat::Rg8 => 2,
        _ => 4,
    };
    let top = mips.first().ok_or(RenderError::Asset("tex image without mips".into()))?;
    // Every level must be the expected size and halve correctly, else fall back to CPU decode.
    let mut levels = Vec::new();
    let (mut w, mut h) = (top.width, top.height);
    for m in mips {
        if (m.width, m.height) != (w, h) {
            break;
        }
        let (pitch, need) = match block {
            Some(b) => (w.div_ceil(4).max(1) * b, (w.div_ceil(4).max(1) * h.div_ceil(4).max(1) * b) as usize),
            None => (w * bpp, (w * h * bpp) as usize),
        };
        if m.data.len() < need {
            break;
        }
        levels.push((pitch, &m.data[..need]));
        if w == 1 && h == 1 {
            break;
        }
        (w, h) = ((w / 2).max(1), (h / 2).max(1));
    }
    let bc_ok = block.is_none() || (top.width % 4 == 0 && top.height % 4 == 0);
    if !levels.is_empty() && bc_ok
        && let Ok(t) = upload(device, top.width, top.height, dxgi, &levels) {
            return Ok(t);
        }
    let rgba = tex.decode(image, 0).map_err(|e| RenderError::Asset(format!("tex decode: {e}")))?;
    upload_rgba(device, rgba.width, rgba.height, &rgba.pixels)
}

/// Where a sprite sheet is at a moment: the page plus the UV transform for
/// `g_Texture0Translation` / `g_Texture0Rotation` (`uv = t + u·rot.xy + v·rot.zw`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SpriteFrameUv {
    pub index: usize,
    pub page: usize,
    pub translation: [f32; 2],
    pub rotation: [f32; 4],
    /// Frame size in pixels.
    pub size: [f32; 2],
}

/// The frame shown `seconds` in (looping), or a fixed `frame` when a script drives it.
pub fn sprite_frame(sheet: &SpriteSheet, texture_size: (u32, u32), seconds: f32, frame: Option<usize>) -> Option<SpriteFrameUv> {
    if sheet.frames.is_empty() {
        return None;
    }
    let index = match frame {
        Some(f) => f % sheet.frames.len(),
        None => {
            let total = sheet.total_seconds();
            if total <= 0.0 {
                0
            } else {
                let mut t = seconds.rem_euclid(total);
                sheet.frames.iter().position(|f| {
                    t -= f.seconds;
                    t < 0.0
                }).unwrap_or(sheet.frames.len() - 1)
            }
        }
    };
    let f = &sheet.frames[index];
    let (tw, th) = (texture_size.0.max(1) as f32, texture_size.1.max(1) as f32);
    // Old sheets store pixels, newer ones may already be normalised.
    let pixels = [f.x, f.y, f.u[0], f.u[1], f.v[0], f.v[1]].iter().any(|v| v.abs() > 1.5);
    let (sx, sy) = if pixels { (1.0 / tw, 1.0 / th) } else { (1.0, 1.0) };
    let size = if pixels { [f.width(), f.height()] } else { [f.width() * tw, f.height() * th] };
    Some(SpriteFrameUv {
        index,
        page: f.image as usize,
        translation: [f.x * sx, f.y * sy],
        rotation: [f.u[0] * sx, f.u[1] * sy, f.v[0] * sx, f.v[1] * sy],
        size,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use wf_pkg::tex::SpriteFrame;

    #[test]
    fn sprite_frames_advance_over_time_across_pages() {
        let f = |image, x, y| SpriteFrame { image, seconds: 0.5, x, y, u: [512.0, 0.0], v: [0.0, 256.0] };
        let sheet = SpriteSheet { version: 3, authored_size: None, frames: vec![f(0, 0.0, 0.0), f(1, 512.0, 256.0)] };
        let a = sprite_frame(&sheet, (1024, 512), 0.1, None).unwrap();
        assert_eq!((a.index, a.page, a.translation), (0, 0, [0.0, 0.0]));
        assert_eq!(a.rotation, [0.5, 0.0, 0.0, 0.5]);
        let b = sprite_frame(&sheet, (1024, 512), 0.6, None).unwrap();
        assert_eq!((b.index, b.page, b.translation), (1, 1, [0.5, 0.5]));
        assert_eq!(sprite_frame(&sheet, (1024, 512), 1.1, None).unwrap().index, 0, "loops");
        assert_eq!(sprite_frame(&sheet, (1024, 512), 0.0, Some(3)).unwrap().index, 1, "script frame wraps");
        assert_eq!(b.size, [512.0, 256.0]);
    }
}
