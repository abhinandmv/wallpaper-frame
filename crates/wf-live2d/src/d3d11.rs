//! Direct3D 11 renderer for one model.
//!
//! Textures are premultiplied BGRA (from `wf-images`), so every blend state
//! is premultiplied and fully transparent texels contribute nothing.
//! Clipping masks are drawn first into one channel-and-tile slot each of a
//! shared atlas ([`crate::view::mask_slots`]) and sampled while drawing.

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::{D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST, ID3DBlob};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows_core::{Error, Result, s};

use crate::model::{Model, ModelState};
use crate::rig::evaluate;
use crate::view::{fit, mask_slots, Bounds};

/// Edge length of the square mask atlas texture.
pub const MASK_ATLAS_SIZE: u32 = 2048;

const SHADER: &str = r#"
cbuffer C : register(b0) {
    float4x4 mvp; float4x4 maskm; float4 mulc; float4 scr; float4 chan; float4 rect; float4 flags;
};
Texture2D tex : register(t0);
Texture2D maskTex : register(t1);
SamplerState smp : register(s0);
struct V { float4 pos : SV_Position; float2 uv : TEXCOORD0; float2 m : TEXCOORD1; };
V vs_main(float2 p : POSITION, float2 uv : TEXCOORD0) {
    V o;
    o.pos = mul(mvp, float4(p, 0, 1));
    o.uv = float2(uv.x, 1 - uv.y);
    o.m = mul(maskm, float4(p, 0, 1)).xy;
    return o;
}
float4 ps_main(V i) : SV_Target {
    float4 c = tex.Sample(smp, i.uv);
    c.rgb *= mulc.rgb;
    c.rgb = c.rgb + scr.rgb * c.a - c.rgb * scr.rgb;
    c *= mulc.a;
    if (flags.x > 0.5) {
        float2 m = i.m;
        float inside = step(rect.x, m.x) * step(m.x, rect.x + rect.z) * step(rect.y, m.y) * step(m.y, rect.y + rect.w);
        float v = dot(maskTex.Sample(smp, m), chan) * inside;
        if (flags.y > 0.5) v = 1 - v;
        c *= v;
    }
    return c;
}
float4 mask_main(V i) : SV_Target {
    return chan * tex.Sample(smp, i.uv).a;
}
"#;

#[repr(C)]
#[derive(Clone, Copy)]
struct Constants {
    mvp: [f32; 16],
    mask: [f32; 16],
    multiply: [f32; 4],
    screen: [f32; 4],
    channel: [f32; 4],
    rect: [f32; 4],
    flags: [f32; 4],
}

const IDENTITY: [f32; 16] = [1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1., 0., 0., 0., 0., 1.];

struct GpuMesh {
    pos: ID3D11Buffer,
    uv: ID3D11Buffer,
    index: ID3D11Buffer,
    count: u32,
}

/// Draws one [`Model`]'s state into a render target.
pub struct Renderer {
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    mask_ps: ID3D11PixelShader,
    layout: ID3D11InputLayout,
    cb: ID3D11Buffer,
    sampler: ID3D11SamplerState,
    blends: [ID3D11BlendState; 3],
    mask_blend: ID3D11BlendState,
    /// `[double sided, back-face culled]`.
    raster: [ID3D11RasterizerState; 2],
    textures: Vec<ID3D11ShaderResourceView>,
    meshes: Vec<Option<GpuMesh>>,
    atlas: Option<(ID3D11RenderTargetView, ID3D11ShaderResourceView)>,
    /// Distinct mask lists; `mesh_mask[i]` indexes into it.
    mask_sets: Vec<Vec<usize>>,
    mesh_mask: Vec<Option<usize>>,
    /// Region of the model kept in view.
    pub bounds: Bounds,
}

fn compile(entry: windows_core::PCSTR, target: windows_core::PCSTR) -> Result<Vec<u8>> {
    let mut code: Option<ID3DBlob> = None;
    let mut errors: Option<ID3DBlob> = None;
    // SAFETY: the source pointer/length describe `SHADER`, which outlives the
    // call; entry/target are NUL-terminated literals; out-params are valid.
    let r = unsafe {
        D3DCompile(
            SHADER.as_ptr().cast(),
            SHADER.len(),
            s!("live2d.hlsl"),
            None,
            None,
            entry,
            target,
            0,
            0,
            &mut code,
            Some(&mut errors),
        )
    };
    let blob_bytes = |b: &ID3DBlob| {
        // SAFETY: a blob's pointer is valid for its reported size while the blob lives.
        unsafe { std::slice::from_raw_parts(b.GetBufferPointer() as *const u8, b.GetBufferSize()).to_vec() }
    };
    if let Err(e) = r {
        let msg = errors.as_ref().map(|b| String::from_utf8_lossy(&blob_bytes(b)).into_owned()).unwrap_or_default();
        return Err(Error::new(e.code(), msg));
    }
    made(code).map(|b| blob_bytes(&b))
}

fn made<T>(v: Option<T>) -> Result<T> {
    // E_FAIL: the API reported success but returned nothing.
    v.ok_or_else(|| Error::from_hresult(windows_core::HRESULT(0x8000_4005_u32 as i32)))
}

fn buffer(device: &ID3D11Device, bytes: &[u8], bind: D3D11_BIND_FLAG, dynamic: bool) -> Result<ID3D11Buffer> {
    let desc = D3D11_BUFFER_DESC {
        ByteWidth: bytes.len().max(16).next_multiple_of(16) as u32,
        Usage: if dynamic { D3D11_USAGE_DYNAMIC } else { D3D11_USAGE_IMMUTABLE },
        BindFlags: bind.0 as u32,
        CPUAccessFlags: if dynamic { D3D11_CPU_ACCESS_WRITE.0 as u32 } else { 0 },
        ..Default::default()
    };
    let mut padded = bytes.to_vec();
    padded.resize(desc.ByteWidth as usize, 0);
    let init = D3D11_SUBRESOURCE_DATA { pSysMem: padded.as_ptr().cast(), ..Default::default() };
    let mut out = None;
    // SAFETY: `init` points at `padded`, which holds exactly ByteWidth bytes and lives past the call.
    unsafe { device.CreateBuffer(&desc, Some(&init), Some(&mut out))? };
    made(out)
}

fn as_bytes<T: Copy>(v: &[T]) -> &[u8] {
    // SAFETY: only used with plain-old-data (f32/u16 arrays, repr(C) structs of f32);
    // the byte view covers exactly the slice's memory.
    unsafe { std::slice::from_raw_parts(v.as_ptr().cast(), std::mem::size_of_val(v)) }
}

fn write(ctx: &ID3D11DeviceContext, buf: &ID3D11Buffer, bytes: &[u8]) -> Result<()> {
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    // SAFETY: `buf` is a CPU-writable dynamic buffer created at least as large as
    // `bytes` (callers write the same data size used at creation).
    unsafe {
        ctx.Map(buf, 0, D3D11_MAP_WRITE_DISCARD, 0, Some(&mut mapped))?;
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), mapped.pData.cast::<u8>(), bytes.len());
        ctx.Unmap(buf, 0);
    }
    Ok(())
}

fn blend_state(device: &ID3D11Device, src: D3D11_BLEND, dst: D3D11_BLEND, src_a: D3D11_BLEND, dst_a: D3D11_BLEND) -> Result<ID3D11BlendState> {
    let mut desc = D3D11_BLEND_DESC::default();
    desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
        BlendEnable: true.into(),
        SrcBlend: src,
        DestBlend: dst,
        BlendOp: D3D11_BLEND_OP_ADD,
        SrcBlendAlpha: src_a,
        DestBlendAlpha: dst_a,
        BlendOpAlpha: D3D11_BLEND_OP_ADD,
        RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
    };
    let mut out = None;
    // SAFETY: `desc` is a fully initialised descriptor on the stack.
    unsafe { device.CreateBlendState(&desc, Some(&mut out))? };
    made(out)
}

impl Renderer {
    /// Creates shaders, states and uploads the model's textures and meshes.
    pub fn new(device: &ID3D11Device, model: &Model) -> Result<Renderer> {
        let vs_code = compile(s!("vs_main"), s!("vs_4_0"))?;
        let (mut vs, mut ps, mut mask_ps, mut layout, mut sampler) = (None, None, None, None, None);
        let elements = [
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("POSITION"),
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 0,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                ..Default::default()
            },
            D3D11_INPUT_ELEMENT_DESC {
                SemanticName: s!("TEXCOORD"),
                Format: DXGI_FORMAT_R32G32_FLOAT,
                InputSlot: 1,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                ..Default::default()
            },
        ];
        let sampler_desc = D3D11_SAMPLER_DESC {
            Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
            AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
            AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
            MaxLOD: f32::MAX,
            ..Default::default()
        };
        // SAFETY: bytecode slices come from successful D3DCompile calls; all
        // descriptors are initialised locals; out-params are valid Options.
        unsafe {
            device.CreateVertexShader(&vs_code, None, Some(&mut vs))?;
            device.CreatePixelShader(&compile(s!("ps_main"), s!("ps_4_0"))?, None, Some(&mut ps))?;
            device.CreatePixelShader(&compile(s!("mask_main"), s!("ps_4_0"))?, None, Some(&mut mask_ps))?;
            device.CreateInputLayout(&elements, &vs_code, Some(&mut layout))?;
            device.CreateSamplerState(&sampler_desc, Some(&mut sampler))?;
        }
        let raster = [D3D11_CULL_NONE, D3D11_CULL_BACK].map(|cull| {
            let desc = D3D11_RASTERIZER_DESC {
                FillMode: D3D11_FILL_SOLID,
                CullMode: cull,
                DepthClipEnable: true.into(),
                ..Default::default()
            };
            let mut out = None;
            // SAFETY: initialised descriptor, valid out-param.
            unsafe { device.CreateRasterizerState(&desc, Some(&mut out)) }.and_then(|_| made(out))
        });
        let [r0, r1] = raster;

        let textures = model
            .textures
            .iter()
            .map(|img| {
                let desc = D3D11_TEXTURE2D_DESC {
                    Width: img.width,
                    Height: img.height,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_IMMUTABLE,
                    BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                    ..Default::default()
                };
                let init = D3D11_SUBRESOURCE_DATA {
                    pSysMem: img.frames[0].pixels.as_ptr().cast(),
                    SysMemPitch: img.stride() as u32,
                    SysMemSlicePitch: 0,
                };
                let (mut tex, mut srv) = (None, None);
                // SAFETY: the first frame holds width*height*4 bytes with the given pitch.
                unsafe {
                    device.CreateTexture2D(&desc, Some(&init), Some(&mut tex))?;
                    device.CreateShaderResourceView(&made(tex)?, None, Some(&mut srv))?;
                }
                made(srv)
            })
            .collect::<Result<Vec<_>>>()?;

        let moc = &model.moc;
        let meshes = moc
            .meshes
            .iter()
            .map(|m| {
                if m.indices.is_empty() {
                    return Ok(None);
                }
                Ok(Some(GpuMesh {
                    pos: buffer(device, as_bytes(&m.uvs), D3D11_BIND_VERTEX_BUFFER, true)?,
                    uv: buffer(device, as_bytes(&m.uvs), D3D11_BIND_VERTEX_BUFFER, false)?,
                    index: buffer(device, as_bytes(&m.indices), D3D11_BIND_INDEX_BUFFER, false)?,
                    count: m.indices.len() as u32,
                }))
            })
            .collect::<Result<Vec<_>>>()?;

        let mut mask_sets: Vec<Vec<usize>> = Vec::new();
        let mesh_mask = moc
            .meshes
            .iter()
            .map(|m| {
                if m.masks.is_empty() {
                    return None;
                }
                let mut set = m.masks.clone();
                set.sort_unstable();
                set.dedup();
                Some(mask_sets.iter().position(|s| *s == set).unwrap_or_else(|| {
                    mask_sets.push(set);
                    mask_sets.len() - 1
                }))
            })
            .collect();

        let atlas = if mask_sets.is_empty() {
            None
        } else {
            let desc = D3D11_TEXTURE2D_DESC {
                Width: MASK_ATLAS_SIZE,
                Height: MASK_ATLAS_SIZE,
                MipLevels: 1,
                ArraySize: 1,
                Format: DXGI_FORMAT_R8G8B8A8_UNORM,
                SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                ..Default::default()
            };
            let (mut tex, mut rtv, mut srv) = (None, None, None);
            // SAFETY: initialised descriptor; views are created on the texture just made.
            unsafe {
                device.CreateTexture2D(&desc, None, Some(&mut tex))?;
                let tex = made(tex)?;
                device.CreateRenderTargetView(&tex, None, Some(&mut rtv))?;
                device.CreateShaderResourceView(&tex, None, Some(&mut srv))?;
            }
            Some((made(rtv)?, made(srv)?))
        };

        let bounds = Bounds::canvas(moc)
            .or_else(|| Bounds::of(evaluate(moc, &[], &[]).positions.into_iter().flatten()))
            .unwrap_or(Bounds { min: [-1.0; 2], max: [1.0; 2] });

        Ok(Renderer {
            vs: made(vs)?,
            ps: made(ps)?,
            mask_ps: made(mask_ps)?,
            layout: made(layout)?,
            cb: buffer(device, &[0u8; std::mem::size_of::<Constants>()], D3D11_BIND_CONSTANT_BUFFER, true)?,
            sampler: made(sampler)?,
            blends: [
                blend_state(device, D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ONE, D3D11_BLEND_INV_SRC_ALPHA)?,
                blend_state(device, D3D11_BLEND_ONE, D3D11_BLEND_ONE, D3D11_BLEND_ZERO, D3D11_BLEND_ONE)?,
                blend_state(device, D3D11_BLEND_DEST_COLOR, D3D11_BLEND_INV_SRC_ALPHA, D3D11_BLEND_ZERO, D3D11_BLEND_ONE)?,
            ],
            mask_blend: blend_state(device, D3D11_BLEND_ONE, D3D11_BLEND_ONE, D3D11_BLEND_ONE, D3D11_BLEND_ONE)?,
            raster: [r0?, r1?],
            textures,
            meshes,
            atlas,
            mask_sets,
            mesh_mask,
            bounds,
        })
    }

    fn draw(&self, ctx: &ID3D11DeviceContext, mesh: &GpuMesh, texture: &ID3D11ShaderResourceView, c: &Constants) -> Result<()> {
        write(ctx, &self.cb, as_bytes(std::slice::from_ref(c)))?;
        let bufs = [Some(mesh.pos.clone()), Some(mesh.uv.clone())];
        let strides = [8u32, 8];
        let offsets = [0u32, 0];
        // SAFETY: arrays hold two entries as declared; all resources belong to this device.
        unsafe {
            ctx.IASetVertexBuffers(0, 2, Some(bufs.as_ptr()), Some(strides.as_ptr()), Some(offsets.as_ptr()));
            ctx.IASetIndexBuffer(&mesh.index, DXGI_FORMAT_R16_UINT, 0);
            ctx.PSSetShaderResources(0, Some(&[Some(texture.clone())]));
            ctx.DrawIndexed(mesh.count, 0, 0);
        }
        Ok(())
    }

    /// Draws `state` into `target` (`width × height` pixels). `clear`, if
    /// given, fills the target with an opaque colour first.
    pub fn render(
        &mut self,
        ctx: &ID3D11DeviceContext,
        state: &ModelState,
        target: &ID3D11RenderTargetView,
        width: u32,
        height: u32,
        clear: Option<[f32; 3]>,
    ) -> Result<()> {
        let moc = &state.model.moc;
        let snap = &state.snapshot;
        for (gpu, pos) in self.meshes.iter().zip(&snap.positions) {
            if let Some(g) = gpu {
                write(ctx, &g.pos, as_bytes(pos))?;
            }
        }
        // SAFETY: every bound object was created on the context's device.
        unsafe {
            ctx.IASetInputLayout(&self.layout);
            ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
            ctx.VSSetShader(&self.vs, None);
            ctx.VSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetConstantBuffers(0, Some(&[Some(self.cb.clone())]));
            ctx.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
            ctx.PSSetShaderResources(1, Some(&[None]));
        }

        // Mask pass: one atlas slot per distinct mask list.
        let slots = mask_slots(self.mask_sets.len());
        let mut set_info = Vec::with_capacity(slots.len());
        if let Some((rtv, _)) = &self.atlas {
            let vp = D3D11_VIEWPORT { Width: MASK_ATLAS_SIZE as f32, Height: MASK_ATLAS_SIZE as f32, MaxDepth: 1.0, ..Default::default() };
            // SAFETY: atlas views belong to this device; viewport is initialised.
            unsafe {
                ctx.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                ctx.RSSetViewports(Some(&[vp]));
                ctx.ClearRenderTargetView(rtv, &[0.0; 4]);
                ctx.OMSetBlendState(&self.mask_blend, None, u32::MAX);
                ctx.RSSetState(&self.raster[0]);
                ctx.PSSetShader(&self.mask_ps, None);
            }
            for (set, slot) in self.mask_sets.iter().zip(&slots) {
                let b = Bounds::of(set.iter().flat_map(|&m| snap.positions[m].iter().copied()))
                    .unwrap_or(Bounds { min: [0.0; 2], max: [0.0; 2] });
                let pad = |lo: f32, hi: f32| {
                    let m = ((hi - lo) * 0.02).max(1e-3);
                    (lo - m, hi + m)
                };
                let (x0, x1) = pad(b.min[0], b.max[0]);
                let (y0, y1) = pad(b.min[1], b.max[1]);
                let [rx, ry, rw, rh] = slot.rect;
                // model -> atlas UV (v down): u = a x + tx, v = d y + ty
                let (a, d) = (rw / (x1 - x0), -rh / (y1 - y0));
                let (tx, ty) = (rx - x0 * a, ry - y1 * d);
                let mut uv_m = IDENTITY;
                (uv_m[0], uv_m[5], uv_m[12], uv_m[13]) = (a, d, tx, ty);
                let mut clip_m = IDENTITY;
                (clip_m[0], clip_m[5], clip_m[12], clip_m[13]) = (2.0 * a, -2.0 * d, 2.0 * tx - 1.0, 1.0 - 2.0 * ty);
                let mut chan = [0.0; 4];
                chan[slot.channel] = 1.0;
                set_info.push((uv_m, chan, slot.rect));
                for &m in set {
                    let (Some(gpu), Some(tex)) = (&self.meshes[m], self.textures.get(moc.meshes[m].texture)) else { continue };
                    let c = Constants {
                        mvp: clip_m,
                        mask: IDENTITY,
                        multiply: [1.0; 4],
                        screen: [0.0; 4],
                        channel: chan,
                        rect: [0.0; 4],
                        flags: [0.0; 4],
                    };
                    self.draw(ctx, gpu, tex, &c)?;
                }
            }
        }

        let vp = D3D11_VIEWPORT { Width: width as f32, Height: height as f32, MaxDepth: 1.0, ..Default::default() };
        // SAFETY: caller's target view and our own objects; viewport initialised.
        unsafe {
            ctx.OMSetRenderTargets(Some(&[Some(target.clone())]), None);
            ctx.RSSetViewports(Some(&[vp]));
            if let Some([r, g, b]) = clear {
                ctx.ClearRenderTargetView(target, &[r, g, b, 1.0]);
            }
            ctx.PSSetShader(&self.ps, None);
            ctx.PSSetShaderResources(1, Some(&[self.atlas.as_ref().map(|a| a.1.clone())]));
        }
        let mvp = fit(self.bounds, width, height);
        for &i in &snap.order {
            let mesh = &moc.meshes[i];
            let alpha = snap.opacity[i] * state.opacity;
            let (Some(gpu), Some(tex)) = (&self.meshes[i], self.textures.get(mesh.texture)) else { continue };
            if alpha <= 1e-3 {
                continue;
            }
            let (mask, channel, rect, masked) = match self.mesh_mask[i] {
                Some(s) => (set_info[s].0, set_info[s].1, set_info[s].2, 1.0),
                None => (IDENTITY, [0.0; 4], [0.0; 4], 0.0),
            };
            let [r, g, b] = snap.multiply[i];
            let [sr, sg, sb] = snap.screen[i];
            let c = Constants {
                mvp,
                mask,
                multiply: [r, g, b, alpha],
                screen: [sr, sg, sb, 0.0],
                channel,
                rect,
                flags: [masked, if mesh.inverted_mask { 1.0 } else { 0.0 }, 0.0, 0.0],
            };
            // SAFETY: states were created on this device.
            unsafe {
                ctx.OMSetBlendState(&self.blends[mesh.blend.index()], None, u32::MAX);
                ctx.RSSetState(&self.raster[usize::from(!mesh.double_sided)]);
            }
            self.draw(ctx, gpu, tex, &c)?;
        }
        // SAFETY: unbinding is always valid; frees the atlas for next frame's mask pass.
        unsafe { ctx.PSSetShaderResources(1, Some(&[None])) };
        Ok(())
    }
}
