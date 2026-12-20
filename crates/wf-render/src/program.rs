//! Shader programs: wf-shader translation + D3D11 objects, input layouts and constant packing.

use crate::RenderError;
use crate::gpu::made;
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use wf_shader::{AlphaOutput, ConstantBuffer, ShaderCache, TextureBinding, TranslateOptions, UniformField};
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::core::PCSTR;

/// The one vertex format every mesh uses (quads, models, particles' corners).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Vertex {
    pub position: [f32; 3],
    pub uv: [f32; 2],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub bones: [u32; 4],
    pub weights: [f32; 4],
}

pub const VERTEX_STRIDE: u32 = std::mem::size_of::<Vertex>() as u32;

/// Per-particle instance data (slot 3), see [`crate::ParticleInstance`].
pub const INSTANCE_STRIDE: u32 = std::mem::size_of::<crate::ParticleInstance>() as u32;

/// Slot 1 feeds float inputs no mesh provides (all ones); slot 2 feeds integer ones (zeros).
pub const DEFAULTS_SLOT_FLOAT: u32 = 1;
pub const DEFAULTS_SLOT_INT: u32 = 2;
pub const INSTANCE_SLOT: u32 = 3;

pub struct Program {
    pub vs: ID3D11VertexShader,
    pub ps: ID3D11PixelShader,
    pub layout: ID3D11InputLayout,
    pub vertex_cb: ConstantBuffer,
    pub pixel_cb: ConstantBuffer,
    pub textures: Vec<TextureBinding>,
}

impl Program {
    pub fn texture(&self, slot: u32) -> Option<&TextureBinding> {
        self.textures.iter().find(|t| t.slot == slot)
    }
}

/// Number type and shape of an HLSL type name like `float3`, `float4x4`, `uint`.
fn shape(t: &str) -> (char, usize, usize) {
    let (kind, rest) = [("float", 'f'), ("half", 'f'), ("double", 'f'), ("uint", 'u'), ("dword", 'u'), ("int", 'i'), ("bool", 'i')]
        .iter()
        .find_map(|(p, k)| t.strip_prefix(p).map(|r| (*k, r)))
        .unwrap_or(('f', ""));
    match rest.split_once('x') {
        Some((r, c)) => (kind, r.parse().unwrap_or(1), c.parse().unwrap_or(1)),
        None => (kind, 1, rest.parse().unwrap_or(1)),
    }
}

/// Packs `values` into `buf` at the field's offsets (row_major matrices, 16-byte array stride).
pub fn write_field(buf: &mut [u8], f: &UniformField, values: &[f32]) {
    let (kind, rows, cols) = shape(&f.hlsl_type);
    let matrix = rows > 1;
    let count = f.array_len.unwrap_or(1).max(1) as usize;
    let elem_stride = if f.array_len.is_some() || matrix { 16 * rows } else { 0 };
    let per_elem = rows * cols;
    for e in 0..count {
        for r in 0..rows {
            for c in 0..cols {
                let Some(&v) = values.get(e * per_elem + r * cols + c) else { return };
                let at = f.offset as usize + e * elem_stride + if matrix { r * 16 } else { 0 } + c * 4;
                let bytes = match kind {
                    'u' => (v.max(0.0) as u32).to_le_bytes(),
                    'i' => (v as i32).to_le_bytes(),
                    _ => v.to_le_bytes(),
                };
                if let Some(dst) = buf.get_mut(at..at + 4) {
                    dst.copy_from_slice(&bytes);
                }
            }
        }
    }
}

/// Values from a uniform's annotation `default` ("1 1 1", 0.5, [..]).
pub fn annotation_default(f: &UniformField) -> Option<Vec<f32>> {
    let v = wf_scene::numbers(f.default.as_ref()?);
    (!v.is_empty()).then_some(v)
}

fn format_for(ty: &str) -> DXGI_FORMAT {
    match shape(ty) {
        ('u', _, _) => DXGI_FORMAT_R32G32B32A32_UINT,
        ('i', _, _) => DXGI_FORMAT_R32G32B32A32_SINT,
        _ => DXGI_FORMAT_R32G32B32A32_FLOAT,
    }
}

/// Builds and caches programs by source + options.
pub struct Programs {
    device: ID3D11Device,
    cache: ShaderCache,
    built: HashMap<String, Result<Rc<Program>, String>>,
    pub compiled: usize,
}

pub struct Source<'a> {
    pub key: &'a str,
    pub vertex: &'a str,
    pub fragment: &'a str,
}

impl Programs {
    pub fn new(device: &ID3D11Device, cache: ShaderCache) -> Programs {
        Programs { device: device.clone(), cache, built: HashMap::new(), compiled: 0 }
    }

    pub fn get(
        &mut self,
        src: &Source,
        combos: &BTreeMap<String, i64>,
        alpha: AlphaOutput,
        include_dirs: &[std::path::PathBuf],
        instanced: bool,
    ) -> Result<Rc<Program>, RenderError> {
        let key = format!("{}|{combos:?}|{alpha:?}|{instanced}", src.key);
        if let Some(r) = self.built.get(&key) {
            return r.clone().map_err(RenderError::Shader);
        }
        let opts = TranslateOptions { combos: combos.clone(), include_dirs: include_dirs.to_vec(), alpha_output: alpha, ..Default::default() };
        let r = self.build(src, &opts, instanced).map_err(|e| format!("{}: {e}", src.key));
        self.built.insert(key, r.clone());
        r.map_err(RenderError::Shader)
    }

    fn build(&mut self, src: &Source, opts: &TranslateOptions, instanced: bool) -> Result<Rc<Program>, String> {
        let p = self.cache.program(src.vertex, src.fragment, opts).map_err(|e| e.to_string())?;
        let t = &p.translated;
        let names: Vec<std::ffi::CString> = t.inputs.iter().map(|i| std::ffi::CString::new(i.semantic.as_str()).unwrap_or_default()).collect();
        let mut elems = Vec::new();
        for (i, name) in t.inputs.iter().zip(&names) {
            let at = |slot: u32, offset: u32, format: DXGI_FORMAT, inst: bool| D3D11_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(name.as_ptr().cast()),
                SemanticIndex: i.semantic_index,
                Format: format,
                InputSlot: slot,
                AlignedByteOffset: offset,
                InputSlotClass: if inst { D3D11_INPUT_PER_INSTANCE_DATA } else { D3D11_INPUT_PER_VERTEX_DATA },
                InstanceDataStepRate: u32::from(inst),
            };
            let e = match (i.semantic.as_str(), i.semantic_index) {
                ("POSITION", 0) => at(0, 0, DXGI_FORMAT_R32G32B32_FLOAT, false),
                ("TEXCOORD", 0) => at(0, 12, DXGI_FORMAT_R32G32_FLOAT, false),
                ("NORMAL", 0) => at(0, 20, DXGI_FORMAT_R32G32B32_FLOAT, false),
                ("TANGENT", 0) => at(0, 32, DXGI_FORMAT_R32G32B32A32_FLOAT, false),
                ("BLENDINDICES", 0) => at(0, 48, DXGI_FORMAT_R32G32B32A32_UINT, false),
                ("BLENDWEIGHT", 0) => at(0, 64, DXGI_FORMAT_R32G32B32A32_FLOAT, false),
                // particle instance stream: position+size, rotation+frame+pad, colour
                ("TEXCOORD", 5) if instanced => at(INSTANCE_SLOT, 0, DXGI_FORMAT_R32G32B32A32_FLOAT, true),
                ("TEXCOORD", 6) if instanced => at(INSTANCE_SLOT, 16, DXGI_FORMAT_R32G32B32A32_FLOAT, true),
                ("TEXCOORD", 7) if instanced => at(INSTANCE_SLOT, 32, DXGI_FORMAT_R32G32B32A32_FLOAT, true),
                _ => {
                    let f = format_for(&i.hlsl_type);
                    let slot = if f == DXGI_FORMAT_R32G32B32A32_FLOAT { DEFAULTS_SLOT_FLOAT } else { DEFAULTS_SLOT_INT };
                    at(slot, 0, f, false)
                }
            };
            elems.push(e);
        }
        let device = &self.device;
        let (mut vs, mut ps, mut layout) = (None, None, None);
        // SAFETY: bytecode slices come from D3DCompile; `elems` point at CStrings alive in `names`.
        unsafe {
            device.CreateVertexShader(&p.bytecode.vertex, None, Some(&mut vs)).map_err(|e| e.to_string())?;
            device.CreatePixelShader(&p.bytecode.pixel, None, Some(&mut ps)).map_err(|e| e.to_string())?;
            if !elems.is_empty() {
                device.CreateInputLayout(&elems, &p.bytecode.vertex, Some(&mut layout)).map_err(|e| e.to_string())?;
            }
        }
        if layout.is_none() {
            // A shader without inputs still needs some layout bound; one harmless float stream.
            let n = std::ffi::CString::new("WFUNUSED").unwrap_or_default();
            let e = D3D11_INPUT_ELEMENT_DESC {
                SemanticName: PCSTR(n.as_ptr().cast()),
                SemanticIndex: 0,
                Format: DXGI_FORMAT_R32G32B32_FLOAT,
                InputSlot: 0,
                AlignedByteOffset: 0,
                InputSlotClass: D3D11_INPUT_PER_VERTEX_DATA,
                InstanceDataStepRate: 0,
            };
            // SAFETY: as above; an element the shader does not read is allowed.
            unsafe { device.CreateInputLayout(&[e], &p.bytecode.vertex, Some(&mut layout)).map_err(|e| e.to_string())? };
        }
        self.compiled += 1;
        Ok(Rc::new(Program {
            vs: made(vs).map_err(|e| e.to_string())?,
            ps: made(ps).map_err(|e| e.to_string())?,
            layout: made(layout).map_err(|e| e.to_string())?,
            vertex_cb: t.vertex_constants.clone(),
            pixel_cb: t.pixel_constants.clone(),
            textures: t.textures.clone(),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field(ty: &str, offset: u32, array: Option<u32>) -> UniformField {
        UniformField {
            name: "x".into(),
            hlsl_type: ty.into(),
            array_len: array,
            offset,
            size: 0,
            material: None,
            label: None,
            default: None,
            range: None,
            annotation: None,
        }
    }

    fn floats(b: &[u8]) -> Vec<f32> {
        b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
    }

    #[test]
    fn packs_vectors_matrices_and_arrays_like_hlsl() {
        let mut b = vec![0u8; 128];
        write_field(&mut b, &field("float3", 4, None), &[1.0, 2.0, 3.0]);
        assert_eq!(&floats(&b)[..4], [0.0, 1.0, 2.0, 3.0]);
        let mut b = vec![0u8; 128];
        write_field(&mut b, &field("float3x3", 0, None), &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]);
        assert_eq!(&floats(&b)[..12], [1.0, 2.0, 3.0, 0.0, 4.0, 5.0, 6.0, 0.0, 7.0, 8.0, 9.0, 0.0]);
        let mut b = vec![0u8; 128];
        write_field(&mut b, &field("float2", 0, Some(3)), &[1.0, 2.0, 3.0, 4.0, 5.0, 6.0]);
        assert_eq!(&floats(&b)[..12], [1.0, 2.0, 0.0, 0.0, 3.0, 4.0, 0.0, 0.0, 5.0, 6.0, 0.0, 0.0]);
        let mut b = vec![0u8; 16];
        write_field(&mut b, &field("int", 0, None), &[7.0]);
        assert_eq!(i32::from_le_bytes(b[..4].try_into().unwrap()), 7);
        // never writes past the buffer
        write_field(&mut b, &field("float4x4", 0, None), &[1.0; 16]);
    }
}
