//! Thin Direct3D 11 helpers: devices, textures, render targets, buffers and pipeline states.

use crate::RenderError;
use windows::Win32::Foundation::HMODULE;
use windows::Win32::Graphics::Direct3D::{D3D_DRIVER_TYPE, D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;

pub(crate) fn made<T>(v: Option<T>) -> Result<T, RenderError> {
    v.ok_or_else(|| RenderError::Gpu("Direct3D returned no object".into()))
}

/// Creates a device: hardware first, then WARP (software), so tests and headless tools run anywhere.
/// `WF_RENDER_WARP=1` forces WARP.
pub fn create_device() -> Result<(ID3D11Device, ID3D11DeviceContext), RenderError> {
    let force_warp = std::env::var_os("WF_RENDER_WARP").is_some_and(|v| v == "1");
    // hardware with video decode support first (for GPU video textures), then plain, then WARP
    let video = D3D11_CREATE_DEVICE_BGRA_SUPPORT | D3D11_CREATE_DEVICE_VIDEO_SUPPORT;
    let kinds: &[(D3D_DRIVER_TYPE, D3D11_CREATE_DEVICE_FLAG)] = if force_warp {
        &[(D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT)]
    } else {
        &[(D3D_DRIVER_TYPE_HARDWARE, video), (D3D_DRIVER_TYPE_HARDWARE, D3D11_CREATE_DEVICE_BGRA_SUPPORT), (D3D_DRIVER_TYPE_WARP, D3D11_CREATE_DEVICE_BGRA_SUPPORT)]
    };
    let mut last = None;
    for &(kind, flags) in kinds {
        let (mut device, mut ctx) = (None, None);
        // SAFETY: out-pointers are valid `Option` slots that live across the call.
        let r = unsafe {
            D3D11CreateDevice(
                None,
                kind,
                HMODULE::default(),
                flags,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut ctx),
            )
        };
        match (r, device, ctx) {
            (Ok(()), Some(d), Some(c)) => return Ok((d, c)),
            (r, _, _) => last = Some(r),
        }
    }
    Err(RenderError::Gpu(format!("no Direct3D 11 device: {last:?}")))
}

/// A 2D texture with the views we need.
#[derive(Clone)]
pub struct Tex {
    pub texture: ID3D11Texture2D,
    pub srv: ID3D11ShaderResourceView,
    pub rtv: Option<ID3D11RenderTargetView>,
    pub width: u32,
    pub height: u32,
}

pub(crate) fn texture_desc(w: u32, h: u32, mips: u32, format: DXGI_FORMAT, bind: u32) -> D3D11_TEXTURE2D_DESC {
    D3D11_TEXTURE2D_DESC {
        Width: w.max(1),
        Height: h.max(1),
        MipLevels: mips,
        ArraySize: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: bind,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    }
}

/// Uploads a texture. `levels` is (row pitch, bytes) per mip, largest first.
pub fn upload(device: &ID3D11Device, w: u32, h: u32, format: DXGI_FORMAT, levels: &[(u32, &[u8])]) -> Result<Tex, RenderError> {
    let desc = texture_desc(w, h, levels.len() as u32, format, D3D11_BIND_SHADER_RESOURCE.0 as u32);
    let init: Vec<D3D11_SUBRESOURCE_DATA> =
        levels.iter().map(|(pitch, b)| D3D11_SUBRESOURCE_DATA { pSysMem: b.as_ptr().cast(), SysMemPitch: *pitch, SysMemSlicePitch: 0 }).collect();
    let mut texture = None;
    // SAFETY: `init` holds one entry per mip, each pointing at bytes that outlive the call.
    unsafe { device.CreateTexture2D(&desc, Some(init.as_ptr()), Some(&mut texture))? };
    let texture = made(texture)?;
    let mut srv = None;
    // SAFETY: the texture was created with the shader-resource bind flag.
    unsafe { device.CreateShaderResourceView(&texture, None, Some(&mut srv))? };
    Ok(Tex { texture, srv: made(srv)?, rtv: None, width: w.max(1), height: h.max(1) })
}

pub fn upload_rgba(device: &ID3D11Device, w: u32, h: u32, rgba: &[u8]) -> Result<Tex, RenderError> {
    upload(device, w, h, DXGI_FORMAT_R8G8B8A8_UNORM, &[(w * 4, rgba)])
}

/// A render target that can also be sampled.
pub fn render_target(device: &ID3D11Device, w: u32, h: u32, format: DXGI_FORMAT) -> Result<Tex, RenderError> {
    let desc = texture_desc(w, h, 1, format, (D3D11_BIND_SHADER_RESOURCE.0 | D3D11_BIND_RENDER_TARGET.0) as u32);
    let mut texture = None;
    // SAFETY: plain descriptor, no initial data.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    let texture = made(texture)?;
    let (mut srv, mut rtv) = (None, None);
    // SAFETY: the texture has both bind flags.
    unsafe {
        device.CreateShaderResourceView(&texture, None, Some(&mut srv))?;
        device.CreateRenderTargetView(&texture, None, Some(&mut rtv))?;
    }
    Ok(Tex { texture, srv: made(srv)?, rtv: Some(made(rtv)?), width: w.max(1), height: h.max(1) })
}

pub fn depth_buffer(device: &ID3D11Device, w: u32, h: u32) -> Result<ID3D11DepthStencilView, RenderError> {
    let desc = texture_desc(w, h, 1, DXGI_FORMAT_D32_FLOAT, D3D11_BIND_DEPTH_STENCIL.0 as u32);
    let mut texture = None;
    // SAFETY: plain descriptor, no initial data.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut texture))? };
    let mut dsv = None;
    // SAFETY: the texture has the depth-stencil bind flag.
    unsafe { device.CreateDepthStencilView(&made(texture)?, None, Some(&mut dsv))? };
    made(dsv)
}

pub fn buffer(device: &ID3D11Device, bytes: &[u8], bind: D3D11_BIND_FLAG, dynamic: bool) -> Result<ID3D11Buffer, RenderError> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: (bytes.len().max(16) as u32).next_multiple_of(16),
        Usage: if dynamic { D3D11_USAGE_DYNAMIC } else { D3D11_USAGE_DEFAULT },
        BindFlags: bind.0 as u32,
        CPUAccessFlags: if dynamic { D3D11_CPU_ACCESS_WRITE.0 as u32 } else { 0 },
        MiscFlags: 0,
        StructureByteStride: 0,
    };
    let mut padded = bytes.to_vec();
    padded.resize(desc.ByteWidth as usize, 0);
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: padded.as_ptr().cast(), SysMemPitch: 0, SysMemSlicePitch: 0 };
    let mut out = None;
    // SAFETY: `padded` covers ByteWidth bytes and outlives the call.
    unsafe { device.CreateBuffer(&desc, Some(&init), Some(&mut out))? };
    made(out)
}

/// Overwrites a dynamic buffer.
pub fn write_buffer(ctx: &ID3D11DeviceContext, buf: &ID3D11Buffer, bytes: &[u8]) -> Result<(), RenderError> {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: the buffer is dynamic with CPU write access; callers never write past its size
    // (they size buffers from the same layout they fill).
    unsafe {
        ctx.Map(buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped.pData.cast::<u8>(), bytes.len());
        ctx.Unmap(buf, 0);
    }
    Ok(())
}

/// Reads an RGBA8 / BGRA8 texture back as tightly packed RGBA.
pub fn read_rgba(device: &ID3D11Device, ctx: &ID3D11DeviceContext, tex: &ID3D11Texture2D) -> Result<(u32, u32, Vec<u8>), RenderError> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    // SAFETY: valid out-pointer.
    unsafe { tex.GetDesc(&mut desc) };
    let (w, h) = (desc.Width, desc.Height);
    let bgra = matches!(desc.Format, DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB);
    let staging_desc = D3D11_TEXTURE2D_DESC {
        MipLevels: 1,
        Usage: D3D11_USAGE_STAGING,
        BindFlags: 0,
        CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
        MiscFlags: 0,
        ..desc
    };
    let mut staging = None;
    // SAFETY: staging descriptor derived from the source; no initial data.
    unsafe { device.CreateTexture2D(&staging_desc, None, Some(&mut staging))? };
    let staging = made(staging)?;
    let mut out = vec![0u8; (w * h * 4) as usize];
    // SAFETY: copy subresource 0 into a same-sized staging texture, then read `h` rows of
    // `w*4` bytes at `RowPitch` strides from the mapped memory before unmapping.
    unsafe {
        ctx.CopySubresourceRegion(&staging, 0, 0, 0, 0, tex, 0, None);
        let mut m = D3D11_MAPPED_SUBRESOURCE::default();
        ctx.Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut m))?;
        for y in 0..h as usize {
            let src = std::slice::from_raw_parts(m.pData.cast::<u8>().add(y * m.RowPitch as usize), w as usize * 4);
            out[y * w as usize * 4..(y + 1) * w as usize * 4].copy_from_slice(src);
        }
        ctx.Unmap(&staging, 0);
    }
    if bgra {
        for px in out.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
    }
    Ok((w, h, out))
}

/// How a draw combines with what is already in the target.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Blend {
    /// Overwrite colour and alpha.
    Opaque,
    /// Classic `src·a + dst·(1−a)`; alpha accumulates as coverage.
    Translucent,
    Additive,
    /// `dst · src`.
    Multiply,
    /// `1 − (1−src)(1−dst)`, weighted by alpha.
    Screen,
    /// Source colour already multiplied by alpha.
    Premultiplied,
    /// Write nothing to colour (depth-only).
    Disabled,
}

impl Blend {
    pub const ALL: [Blend; 7] = [Blend::Opaque, Blend::Translucent, Blend::Additive, Blend::Multiply, Blend::Screen, Blend::Premultiplied, Blend::Disabled];

    /// Material `blending` names.
    pub fn from_material(name: &str) -> Blend {
        match name.to_ascii_lowercase().as_str() {
            "translucent" | "translucentalpha" | "alpha" => Blend::Translucent,
            "additive" | "add" => Blend::Additive,
            "multiply" | "modulate" => Blend::Multiply,
            "screen" => Blend::Screen,
            "premultiplied" | "premultipliedalpha" => Blend::Premultiplied,
            "disabled" | "none" => Blend::Disabled,
            _ => Blend::Opaque,
        }
    }

    fn desc(self) -> D3D11_RENDER_TARGET_BLEND_DESC {
        use Blend::*;
        let (on, src, dst, sa, da) = match self {
            Opaque | Disabled => (false, D3D11_BLEND_ONE, D3D11_BLEND_ZERO, D3D11_BLEND_ONE, D3D11_BLEND_ZERO),
            Translucent => (true, D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA),
            Additive => (true, D3D11_BLEND_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_ZERO, D3D11_BLEND_ONE),
            Multiply => (true, D3D11_BLEND_DEST_COLOR, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ZERO, D3D11_BLEND_ONE),
            Screen => (true, D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_COLOR, D3D11_BLEND_ZERO, D3D11_BLEND_ONE),
            Premultiplied => (true, D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA),
        };
        D3D11_RENDER_TARGET_BLEND_DESC {
            BlendEnable: on.into(),
            SrcBlend: src,
            DestBlend: dst,
            BlendOp: D3D11_BLEND_OP_ADD,
            SrcBlendAlpha: sa,
            DestBlendAlpha: da,
            BlendOpAlpha: D3D11_BLEND_OP_ADD,
            RenderTargetWriteMask: if self == Disabled { 0 } else { D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8 },
        }
    }

    /// Whether the pixel shader must output `rgb·a` for this blend to be right.
    pub fn wants_premultiplied(self) -> bool {
        matches!(self, Blend::Screen | Blend::Multiply)
    }
}

/// Pipeline states shared by every draw.
pub struct States {
    pub blends: Vec<(Blend, ID3D11BlendState)>,
    pub sampler_wrap: ID3D11SamplerState,
    pub sampler_clamp: ID3D11SamplerState,
    pub sampler_point: ID3D11SamplerState,
    pub raster: ID3D11RasterizerState,
    pub raster_back: ID3D11RasterizerState,
    pub depth_off: ID3D11DepthStencilState,
    pub depth_test: ID3D11DepthStencilState,
    pub depth_test_write: ID3D11DepthStencilState,
}

impl States {
    pub fn new(device: &ID3D11Device) -> Result<States, RenderError> {
        let mut blends = Vec::new();
        for b in Blend::ALL {
            let mut d = D3D11_BLEND_DESC::default();
            d.RenderTarget[0] = b.desc();
            let mut s = None;
            // SAFETY: valid descriptor and out slot.
            unsafe { device.CreateBlendState(&d, Some(&mut s))? };
            blends.push((b, made(s)?));
        }
        let sampler = |filter, mode| -> Result<ID3D11SamplerState, RenderError> {
            let d = D3D11_SAMPLER_DESC {
                Filter: filter,
                AddressU: mode,
                AddressV: mode,
                AddressW: mode,
                MipLODBias: 0.0,
                MaxAnisotropy: 1,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                BorderColor: [0.0; 4],
                MinLOD: 0.0,
                MaxLOD: f32::MAX,
            };
            let mut s = None;
            // SAFETY: valid descriptor and out slot.
            unsafe { device.CreateSamplerState(&d, Some(&mut s))? };
            made(s)
        };
        let raster = |cull| -> Result<ID3D11RasterizerState, RenderError> {
            let d = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: cull,
                FrontCounterClockwise: true.into(),
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut s = None;
            // SAFETY: valid descriptor and out slot.
            unsafe { device.CreateRasterizerState(&d, Some(&mut s))? };
            made(s)
        };
        let depth = |test: bool, write: bool| -> Result<ID3D11DepthStencilState, RenderError> {
            let d = D3D11_DEPTH_STENCIL_DESC {
                DepthEnable: test.into(),
                DepthWriteMask: if write { D3D11_DEPTH_WRITE_MASK_ALL } else { D3D11_DEPTH_WRITE_MASK_ZERO },
                DepthFunc: D3D11_COMPARISON_LESS_EQUAL,
                ..Default::default()
            };
            let mut s = None;
            // SAFETY: valid descriptor and out slot.
            unsafe { device.CreateDepthStencilState(&d, Some(&mut s))? };
            made(s)
        };
        Ok(States {
            blends,
            sampler_wrap: sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_WRAP)?,
            sampler_clamp: sampler(D3D11_FILTER_MIN_MAG_MIP_LINEAR, D3D11_TEXTURE_ADDRESS_CLAMP)?,
            sampler_point: sampler(D3D11_FILTER_MIN_MAG_MIP_POINT, D3D11_TEXTURE_ADDRESS_CLAMP)?,
            raster: raster(D3D11_CULL_NONE)?,
            raster_back: raster(D3D11_CULL_BACK)?,
            depth_off: depth(false, false)?,
            depth_test: depth(true, false)?,
            depth_test_write: depth(true, true)?,
        })
    }

    pub fn blend(&self, b: Blend) -> &ID3D11BlendState {
        &self.blends.iter().find(|(k, _)| *k == b).expect("every blend is created").1
    }
}

pub fn viewport(w: u32, h: u32) -> D3D11_VIEWPORT {
    D3D11_VIEWPORT { TopLeftX: 0.0, TopLeftY: 0.0, Width: w as f32, Height: h as f32, MinDepth: 0.0, MaxDepth: 1.0 }
}

pub fn as_bytes<T: Copy>(v: &[T]) -> &[u8] {
    // SAFETY: plain-old-data slices (f32/u32/u16 and repr(C) structs of them) viewed as bytes.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
}
