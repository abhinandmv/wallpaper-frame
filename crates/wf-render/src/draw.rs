//! One draw: a material pass (program + textures + constants) applied to a mesh.

use crate::RenderError;
use crate::extend::BoneMatrix;
use crate::gpu::{Blend, States, Tex, as_bytes, buffer, viewport, write_buffer};
use crate::math::Mat4;
use crate::program::{Program, Vertex, VERTEX_STRIDE, write_field, annotation_default, INSTANCE_STRIDE, INSTANCE_SLOT};
use crate::texture::{GpuTexture, SpriteFrameUv};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::rc::Rc;
use wf_scene::{Prop, UserValues};
use wf_shader::ConstantBuffer;
use windows::Win32::Graphics::Direct3D::D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_R16_UINT, DXGI_FORMAT_R32_UINT};

pub const MAX_SLOTS: usize = 16;

#[derive(Clone)]
pub enum TexRef {
    Asset(Rc<GpuTexture>),
    /// A render target by name (`_rt_FullFrameBuffer`, effect buffers, `previous`).
    Target(String),
}

pub struct Mesh {
    pub vb: ID3D11Buffer,
    pub ib: ID3D11Buffer,
    pub count: u32,
    /// 32-bit indices (models past 65 535 vertices).
    pub wide: bool,
}

impl Mesh {
    pub fn new(device: &ID3D11Device, verts: &[Vertex], indices: &[u16]) -> Result<Mesh, RenderError> {
        Ok(Mesh {
            vb: buffer(device, as_bytes(verts), D3D11_BIND_VERTEX_BUFFER, false)?,
            ib: buffer(device, as_bytes(indices), D3D11_BIND_INDEX_BUFFER, false)?,
            count: indices.len() as u32,
            wide: false,
        })
    }

    /// Empty dynamic buffers for geometry rewritten every frame.
    pub fn dynamic(device: &ID3D11Device, verts: usize, indices: usize) -> Result<Mesh, RenderError> {
        Ok(Mesh {
            vb: buffer(device, &vec![0u8; verts * VERTEX_STRIDE as usize], D3D11_BIND_VERTEX_BUFFER, true)?,
            ib: buffer(device, &vec![0u8; indices * 2], D3D11_BIND_INDEX_BUFFER, true)?,
            count: 0,
            wide: false,
        })
    }

    /// A quad from (x0,y0) to (x1,y1) facing +z, uv (0,0) at the top-left.
    pub fn quad(device: &ID3D11Device, x0: f32, y0: f32, x1: f32, y1: f32, uv_max: [f32; 2]) -> Result<Mesh, RenderError> {
        let v = |x, y, u, w| Vertex { position: [x, y, 0.0], uv: [u, w], normal: [0.0, 0.0, 1.0], tangent: [1.0, 0.0, 0.0, 1.0], weights: [1.0, 0.0, 0.0, 0.0], ..Default::default() };
        let verts = [v(x0, y1, 0.0, 0.0), v(x1, y1, uv_max[0], 0.0), v(x1, y0, uv_max[0], uv_max[1]), v(x0, y0, 0.0, uv_max[1])];
        Mesh::new(device, &verts, &[0, 3, 2, 0, 2, 1])
    }
}

/// A material pass ready to draw. Rebuilds its program when extra combos are needed.
pub struct Pass {
    pub program: Rc<Program>,
    pub blend: Blend,
    pub depth_test: bool,
    pub depth_write: bool,
    pub cull: bool,
    pub textures: [Option<TexRef>; MAX_SLOTS],
    /// Material + instance constants by material key or uniform name.
    pub constants: Vec<(String, Prop)>,
    /// Script outputs for constants, by key.
    pub scripted: BTreeMap<String, Vec<f32>>,
    pub user_shader_values: BTreeMap<String, String>,
    vcb: Option<ID3D11Buffer>,
    pcb: Option<ID3D11Buffer>,
    last_v: Vec<u8>,
    last_p: Vec<u8>,
    /// Constant uploads skipped because nothing changed (diagnostics).
    pub skipped_uploads: u64,
}

impl Pass {
    pub fn new(program: Rc<Program>, blend: Blend) -> Pass {
        Pass {
            program,
            blend,
            depth_test: false,
            depth_write: false,
            cull: false,
            textures: Default::default(),
            constants: Vec::new(),
            scripted: BTreeMap::new(),
            user_shader_values: BTreeMap::new(),
            vcb: None,
            pcb: None,
            last_v: Vec::new(),
            last_p: Vec::new(),
            skipped_uploads: 0,
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Light {
    pub position: [f32; 3],
    pub color: [f32; 3],
    pub radius: f32,
}

/// Per-frame values every draw can read.
pub struct Frame<'a> {
    pub ctx: &'a ID3D11DeviceContext,
    pub states: &'a States,
    pub time: f32,
    pub dt: f32,
    pub daytime: f32,
    /// 0..1, y down.
    pub pointer: [f32; 2],
    pub pointer_last: [f32; 2],
    /// 64 left bins then 64 right bins.
    pub audio: &'a [f32; 128],
    pub view: Mat4,
    pub proj: Mat4,
    pub eye: [f32; 3],
    pub lights: &'a [Light],
    pub ambient: [f32; 3],
    pub skylight: [f32; 3],
    pub canvas: &'a Tex,
    /// Effect layers' latest results by node id.
    pub composites: &'a std::collections::HashMap<i64, Tex>,
    /// Read for a layer composite that does not exist yet.
    pub transparent: &'a GpuTexture,
    pub frame_copy: &'a Tex,
    pub copy_dirty: &'a Cell<bool>,
    pub white: &'a GpuTexture,
    pub defaults_float: &'a ID3D11Buffer,
    pub defaults_int: &'a ID3D11Buffer,
    pub user: &'a UserValues,
}

impl Frame<'_> {
    /// Makes `frame_copy` match the canvas before something samples it.
    pub fn refresh_copy(&self) {
        if self.copy_dirty.replace(false) {
            // SAFETY: both textures share size and format (created together).
            unsafe { self.ctx.CopyResource(&self.frame_copy.texture, &self.canvas.texture) };
        }
    }
}

/// Where a draw goes.
pub struct Output<'a> {
    pub rtv: &'a ID3D11RenderTargetView,
    pub dsv: Option<&'a ID3D11DepthStencilView>,
    pub size: (u32, u32),
    pub is_canvas: bool,
}

impl Output<'_> {
    /// An offscreen render target.
    pub fn of(t: &Tex) -> Output<'_> {
        Output { rtv: t.rtv.as_ref().expect("render targets have a view"), dsv: None, size: (t.width, t.height), is_canvas: false }
    }
}

/// Layer values a base pass exposes as `g_Color4`, `g_UserAlpha`, ...
#[derive(Clone, Copy, Debug)]
pub struct LayerValues {
    pub color: [f32; 3],
    pub alpha: f32,
    pub brightness: f32,
}

pub struct DrawArgs<'a> {
    pub model: Mat4,
    /// Overrides `model × view × proj` (fbo passes).
    pub mvp: Option<Mat4>,
    pub layer: Option<LayerValues>,
    /// What `previous` and empty slot 0 read.
    pub previous: Option<&'a Tex>,
    /// Effect-local render targets by name.
    pub named: &'a [(String, &'a Tex)],
    pub sprite: Option<SpriteFrameUv>,
    pub bones: &'a [BoneMatrix],
    pub instances: Option<(&'a ID3D11Buffer, u32)>,
    /// Extra values by uniform name (bloom parameters, particle sheet, ...).
    pub extra: &'a [(&'a str, Vec<f32>)],
    /// The node whose effects are drawing: its own `_rt_imageLayerComposite_<id>_*` is the
    /// layer as drawn so far (`previous`), not a stored result.
    pub own_layer: Option<i64>,
}

impl Default for DrawArgs<'_> {
    fn default() -> Self {
        DrawArgs { model: Mat4::IDENTITY, mvp: None, layer: None, previous: None, named: &[], sprite: None, bones: &[], instances: None, extra: &[], own_layer: None }
    }
}

/// A texture view plus its sampling details.
struct Bound<'a> {
    srv: &'a ID3D11ShaderResourceView,
    res: [f32; 4],
    clamp: bool,
    nearest: bool,
    mips: f32,
}

fn resolve<'a>(r: Option<&'a TexRef>, slot: usize, f: &'a Frame, a: &'a DrawArgs, out_is_canvas: bool) -> Option<Bound<'a>> {
    let target = |t: &'a Tex| Bound { srv: &t.srv, res: [t.width as f32, t.height as f32, t.width as f32, t.height as f32], clamp: true, nearest: false, mips: 1.0 };
    match r {
        Some(TexRef::Asset(t)) => {
            let page = if slot == 0 { a.sprite.map_or(0, |s| s.page) } else { 0 };
            Some(Bound { srv: t.srv(page), res: t.resolution(), clamp: t.clamp, nearest: t.nearest, mips: 1.0 })
        }
        Some(TexRef::Target(name)) => {
            if name == "previous" {
                return a.previous.map(target);
            }
            if let Some((_, t)) = a.named.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)) {
                return Some(target(t));
            }
            if let Some(id) = composite_id(name) {
                if a.own_layer == Some(id) {
                    return a.previous.map(target);
                }
                // a layer's own result only; before it was ever drawn, nothing (not the frame)
                return Some(match f.composites.get(&id) {
                    Some(t) => target(t),
                    None => Bound { srv: f.transparent.srv(0), res: [1.0; 4], clamp: true, nearest: false, mips: 1.0 },
                });
            }
            let frame = ["_rt_FullFrameBuffer", "_rt_MipMappedFrameBuffer", "_rt_Default"];
            if frame.iter().any(|p| name.starts_with(p)) {
                // the canvas is never sampled while bound: draws read a copy refreshed on demand
                let _ = out_is_canvas;
                f.refresh_copy();
                return Some(target(f.frame_copy));
            }
            None
        }
        None if slot == 0 => a.previous.map(target),
        None => None,
    }
}

/// The node id in `_rt_imageLayerComposite_<id>_<a|b>`.
pub fn composite_id(name: &str) -> Option<i64> {
    let rest = name.strip_prefix("_rt_imageLayerComposite_")?;
    let id: String = rest.chars().take_while(|c| c.is_ascii_digit() || *c == '-').collect();
    id.parse().ok()
}

fn floats_of(v: &serde_json::Value) -> Vec<f32> {
    match v {
        serde_json::Value::Bool(b) => vec![f32::from(u8::from(*b))],
        other => wf_scene::numbers(other),
    }
}

/// The current value of a constant property (user binding, then keyframes).
pub fn prop_floats(p: &Prop, user: &UserValues, time: f32) -> Vec<f32> {
    let mut v = floats_of(&p.resolve(user));
    if v.is_empty() {
        v = floats_of(&p.value);
    }
    if let Some(tl) = &p.animation {
        let mut base = [0f32; 4];
        for (i, x) in v.iter().take(4).enumerate() {
            base[i] = *x;
        }
        let s = tl.sample(time, base);
        let n = v.len().clamp(1, 4).max(tl.channels.iter().rposition(|c| !c.is_empty()).map_or(0, |i| i + 1));
        v = s[..n].to_vec();
    }
    v
}

fn key_matches(field: &wf_shader::UniformField, key: &str) -> bool {
    field.material.as_deref().is_some_and(|m| m.eq_ignore_ascii_case(key))
        // some scenes key constants by the uniform's editor label (`ui_editor_properties_scale`)
        || field.label.as_deref().is_some_and(|l| l.eq_ignore_ascii_case(key))
        || field.name == key
        || field.name.strip_prefix("g_").is_some_and(|n| n.eq_ignore_ascii_case(key))
}

fn audio_bins(audio: &[f32; 128], right: bool, n: usize) -> Vec<f32> {
    let src = if right { &audio[64..] } else { &audio[..64] };
    let group = 64 / n;
    (0..n).map(|i| src[i * group..(i + 1) * group].iter().sum::<f32>() / group as f32).collect()
}

/// Engine-provided uniform values by name.
fn engine_value(name: &str, f: &Frame, a: &DrawArgs, bound: &[Option<Bound>], out: (u32, u32)) -> Option<Vec<f32>> {
    let vp = f.view * f.proj;
    let mvp = a.mvp.unwrap_or(a.model * vp);
    let inv_view = f.view.inverse();
    let right = [inv_view.0[0][0], inv_view.0[0][1], inv_view.0[0][2]];
    let up = [inv_view.0[1][0], inv_view.0[1][1], inv_view.0[1][2]];
    if let Some(rest) = name.strip_prefix("g_Texture") {
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        let slot: usize = digits.parse().ok()?;
        let b = bound.get(slot)?.as_ref();
        return match &rest[digits.len()..] {
            "Resolution" => Some(b.map_or(vec![1.0; 4], |b| b.res.to_vec())),
            "Texel" | "TexelSize" => Some(b.map_or(vec![1.0; 4], |b| vec![1.0 / b.res[0].max(1.0), 1.0 / b.res[1].max(1.0), b.res[0], b.res[1]])),
            "MipMapInfo" => Some(vec![b.map_or(1.0, |b| b.mips)]),
            "Rotation" if slot == 0 => a.sprite.map(|s| s.rotation.to_vec()).or(Some(vec![1.0, 0.0, 0.0, 1.0])),
            "Translation" if slot == 0 => a.sprite.map(|s| s.translation.to_vec()).or(Some(vec![0.0, 0.0])),
            _ => None,
        };
    }
    if let Some(rest) = name.strip_prefix("g_AudioSpectrum") {
        let n: usize = rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()?;
        if ![16, 32, 64].contains(&n) {
            return None;
        }
        return Some(audio_bins(f.audio, rest.ends_with("Right"), n));
    }
    let l = a.layer;
    let light = |i: usize| f.lights.get(i);
    Some(match name {
        "g_ModelViewProjectionMatrix" => mvp.flat().to_vec(),
        "g_ModelViewProjectionMatrixInverse" => mvp.inverse().flat().to_vec(),
        "g_ModelMatrix" | "g_AltModelMatrix" => a.model.flat().to_vec(),
        "g_ModelMatrixInverse" => a.model.inverse().flat().to_vec(),
        "g_NormalModelMatrix" | "g_AltNormalModelMatrix" => a.model.inverse().upper3_transposed().to_vec(),
        "g_ViewProjectionMatrix" | "g_AltViewProjectionMatrix" => vp.flat().to_vec(),
        "g_ViewProjectionMatrixInverse" => vp.inverse().flat().to_vec(),
        "g_ViewMatrix" => f.view.flat().to_vec(),
        "g_ProjectionMatrix" => f.proj.flat().to_vec(),
        "g_ModelViewMatrix" => (a.model * f.view).flat().to_vec(),
        "g_EffectTextureProjectionMatrix" | "g_EffectTextureProjectionMatrixInverse" | "g_EffectModelMatrix" => Mat4::IDENTITY.flat().to_vec(),
        "g_EffectModelViewProjectionMatrix" => a.mvp.unwrap_or(Mat4::IDENTITY).flat().to_vec(),
        "g_Time" => vec![f.time],
        "g_Frametime" => vec![f.dt],
        "g_Daytime" => vec![f.daytime],
        "g_PointerPosition" => f.pointer.to_vec(),
        "g_PointerPositionLast" => f.pointer_last.to_vec(),
        "g_TexelSize" => vec![1.0 / out.0.max(1) as f32, 1.0 / out.1.max(1) as f32],
        "g_TexelSizeHalf" => vec![0.5 / out.0.max(1) as f32, 0.5 / out.1.max(1) as f32],
        "g_Screen" => vec![out.0 as f32, out.1 as f32, out.0 as f32 / out.1.max(1) as f32],
        "g_EyePosition" => f.eye.to_vec(),
        "g_ViewRight" => right.to_vec(),
        "g_ViewUp" => up.to_vec(),
        "g_Color4" => l.map_or(vec![1.0; 4], |l| vec![l.color[0] * l.brightness, l.color[1] * l.brightness, l.color[2] * l.brightness, l.alpha]),
        "g_Color" if l.is_some() => l?.color.to_vec(),
        "g_UserAlpha" | "g_Alpha" if l.is_some() => vec![l?.alpha],
        "g_Brightness" if l.is_some() => vec![l?.brightness],
        "g_LightAmbientColor" => f.ambient.to_vec(),
        "g_LightSkylightColor" => f.skylight.to_vec(),
        "g_LightsPosition" => (0..4).flat_map(|i| light(i).map_or([0.0; 3], |l| l.position)).collect(),
        "g_LightsColorPremultiplied" | "g_LightsColor" => {
            // three vec4s: rgb of lights 0..2, with light 3's r/g/b in their w
            let c = |i| light(i).map_or([0.0; 3], |l: &Light| l.color);
            (0..3).flat_map(|i| [c(i)[0], c(i)[1], c(i)[2], c(3)[i]]).collect()
        }
        "g_LightsColorRadius" => (0..4).flat_map(|i| light(i).map_or([0.0; 4], |l| [l.color[0], l.color[1], l.color[2], l.radius])).collect(),
        "g_WfLightCount" => vec![f.lights.len().min(4) as f32],
        "g_WfLightPositionRadius" => (0..4).flat_map(|i| light(i).map_or([0.0; 4], |l| [l.position[0], l.position[1], l.position[2], l.radius])).collect(),
        "g_WfLightColor" => (0..4).flat_map(|i| light(i).map_or([0.0; 4], |l| [l.color[0], l.color[1], l.color[2], 1.0])).collect(),
        "g_Bones" => {
            if a.bones.is_empty() {
                return None;
            }
            a.bones.iter().flatten().copied().collect()
        }
        _ => return None,
    })
}

fn fill(cb: &ConstantBuffer, pass: &Pass, f: &Frame, a: &DrawArgs, bound: &[Option<Bound>], out: (u32, u32)) -> Vec<u8> {
    let mut buf = vec![0u8; cb.size as usize];
    let mut user_consts = BTreeMap::new();
    wf_scene::bind_user_settings(&pass.user_shader_values, f.user, &mut user_consts);
    for field in &cb.fields {
        if let Some(v) = annotation_default(field) {
            write_field(&mut buf, field, &v);
        }
        for (k, p) in &pass.constants {
            if key_matches(field, k) {
                let v = pass.scripted.get(k).cloned().unwrap_or_else(|| prop_floats(p, f.user, f.time));
                write_field(&mut buf, field, &v);
            }
        }
        for (k, v) in &user_consts {
            if key_matches(field, k) {
                write_field(&mut buf, field, &floats_of(v));
            }
        }
        if let Some(v) = engine_value(&field.name, f, a, bound, out) {
            write_field(&mut buf, field, &v);
        }
        if let Some((_, v)) = a.extra.iter().find(|(n, _)| *n == field.name) {
            write_field(&mut buf, field, v);
        }
    }
    buf
}

fn upload_cb(device_ctx: &ID3D11DeviceContext, slot: &mut Option<ID3D11Buffer>, last: &mut Vec<u8>, bytes: Vec<u8>, skipped: &mut u64) -> Result<(), RenderError> {
    if bytes.is_empty() {
        return Ok(());
    }
    if slot.is_none() {
        // SAFETY: GetDevice returns the context's live device.
        let device = unsafe { device_ctx.GetDevice()? };
        *slot = Some(buffer(&device, &bytes, D3D11_BIND_CONSTANT_BUFFER, true)?);
        *last = bytes;
        return Ok(());
    }
    if *last == bytes {
        *skipped += 1;
        return Ok(());
    }
    write_buffer(device_ctx, slot.as_ref().expect("created above"), &bytes)?;
    *last = bytes;
    Ok(())
}

/// Draws `mesh` with `pass` into `out`.
pub fn draw(pass: &mut Pass, f: &Frame, out: &Output, mesh: &Mesh, a: &DrawArgs) -> Result<(), RenderError> {
    let program = pass.program.clone();
    let mut bound: Vec<Option<Bound>> = Vec::with_capacity(MAX_SLOTS);
    for (slot, tex) in pass.textures.iter().enumerate() {
        let declared = program.texture(slot as u32).is_some();
        let b = if declared { resolve(tex.as_ref(), slot, f, a, out.is_canvas) } else { None };
        bound.push(b.or_else(|| declared.then(|| Bound { srv: f.white.srv(0), res: [1.0; 4], clamp: false, nearest: false, mips: 1.0 })));
    }
    let vbytes = fill(&program.vertex_cb, pass, f, a, &bound, out.size);
    let pbytes = fill(&program.pixel_cb, pass, f, a, &bound, out.size);
    upload_cb(f.ctx, &mut pass.vcb, &mut pass.last_v, vbytes, &mut pass.skipped_uploads)?;
    upload_cb(f.ctx, &mut pass.pcb, &mut pass.last_p, pbytes, &mut pass.skipped_uploads)?;

    let srvs: Vec<Option<ID3D11ShaderResourceView>> = bound.iter().map(|b| b.as_ref().map(|b| b.srv.clone())).collect();
    let samplers: Vec<Option<ID3D11SamplerState>> = bound
        .iter()
        .map(|b| {
            Some(match b {
                Some(b) if b.nearest => f.states.sampler_point.clone(),
                Some(b) if b.clamp => f.states.sampler_clamp.clone(),
                _ => f.states.sampler_wrap.clone(),
            })
        })
        .collect();
    let s = f.states;
    let depth = match (out.dsv.is_some() && pass.depth_test, pass.depth_write) {
        (true, true) => &s.depth_test_write,
        (true, false) => &s.depth_test,
        _ => &s.depth_off,
    };
    let bufs = [Some(mesh.vb.clone()), Some(f.defaults_float.clone()), Some(f.defaults_int.clone()), a.instances.map(|i| i.0.clone())];
    let strides = [VERTEX_STRIDE, 0, 0, INSTANCE_STRIDE];
    let offsets = [0u32; 4];
    let _ = INSTANCE_SLOT;
    // SAFETY: every bound object is alive for the duration of the calls; the arrays passed by
    // pointer hold 4 entries as the counts say.
    unsafe {
        let ctx = f.ctx;
        ctx.OMSetRenderTargets(Some(&[Some(out.rtv.clone())]), if pass.depth_test { out.dsv } else { None });
        ctx.RSSetViewports(Some(&[viewport(out.size.0, out.size.1)]));
        ctx.RSSetState(if pass.cull { &s.raster_back } else { &s.raster });
        ctx.OMSetBlendState(s.blend(pass.blend), None, u32::MAX);
        ctx.OMSetDepthStencilState(depth, 0);
        ctx.IASetInputLayout(&program.layout);
        ctx.IASetPrimitiveTopology(D3D11_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
        ctx.IASetVertexBuffers(0, 4, Some(bufs.as_ptr()), Some(strides.as_ptr()), Some(offsets.as_ptr()));
        ctx.IASetIndexBuffer(&mesh.ib, if mesh.wide { DXGI_FORMAT_R32_UINT } else { DXGI_FORMAT_R16_UINT }, 0);
        ctx.VSSetShader(&program.vs, None);
        ctx.PSSetShader(&program.ps, None);
        ctx.VSSetConstantBuffers(0, Some(std::slice::from_ref(&pass.vcb)));
        ctx.PSSetConstantBuffers(0, Some(std::slice::from_ref(&pass.pcb)));
        ctx.VSSetShaderResources(0, Some(&srvs));
        ctx.PSSetShaderResources(0, Some(&srvs));
        ctx.VSSetSamplers(0, Some(&samplers));
        ctx.PSSetSamplers(0, Some(&samplers));
        match a.instances {
            Some((_, n)) => ctx.DrawIndexedInstanced(mesh.count, n, 0, 0, 0),
            None => ctx.DrawIndexed(mesh.count, 0, 0),
        }
        let none: Vec<Option<ID3D11ShaderResourceView>> = vec![None; MAX_SLOTS];
        ctx.VSSetShaderResources(0, Some(&none));
        ctx.PSSetShaderResources(0, Some(&none));
    }
    if out.is_canvas && pass.blend != Blend::Disabled {
        f.copy_dirty.set(true);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn constants_match_by_material_name_uniform_name_or_label() {
        let field = wf_shader::UniformField {
            name: "g_Scale".into(),
            hlsl_type: "float".into(),
            array_len: None,
            offset: 0,
            size: 4,
            material: Some("scale".into()),
            label: Some("ui_editor_properties_scale".into()),
            default: None,
            range: None,
            annotation: None,
        };
        for key in ["scale", "g_Scale", "Scale", "ui_editor_properties_scale"] {
            assert!(key_matches(&field, key), "{key}");
        }
        assert!(!key_matches(&field, "ui_editor_properties_strength"));
    }
}
