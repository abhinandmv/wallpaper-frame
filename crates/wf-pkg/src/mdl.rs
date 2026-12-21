//! `.mdl` meshes, skeletons and animation clips.
//!
//! A file is a chain of tagged sections:
//! * `MDLVnnnn` (always first) — header `flags, material count, mesh count`, then meshes.
//!   Each mesh: material paths, a kind word, [v17+: bounds], [v16+: its own vertex flags],
//!   interleaved vertices, triangle indices (`u16`, or `u32` past 65 535 vertices),
//!   [v23+: morph targets, index groups, masks].
//! * `MDLSnnnn` — skeleton: bones with parent and local bind matrix (+ v2 rest pose).
//! * `MDLAnnnn` — animation clips with per-bone keyframes and auxiliary tracks.
//! * Anything else tagged `MD..nnnn` (`MDAT`, `MDLE`, …) is kept as raw bytes.
//!
//! Sections after `MDLV` start with the absolute offset of their end, which lets us skip
//! parts we do not model.

use crate::read::{expect_tag, show, split_tag, Bytes};
use crate::{AssetError, Result};

pub const NEWEST_MESH_VERSION: u32 = 26;
pub const NEWEST_SKELETON_VERSION: u32 = 4;
pub const NEWEST_ANIMATION_VERSION: u32 = 6;

/// Vertex attribute bits, in the order attributes are interleaved.
pub mod attr {
    pub const POSITION: u32 = 0x0000_0001;
    pub const POSITION4: u32 = 0x0001_0000;
    pub const NORMAL: u32 = 0x0000_0002;
    pub const TANGENT: u32 = 0x0000_0004;
    pub const BONES: u32 = 0x0080_0000;
    pub const WEIGHTS: u32 = 0x0100_0000;
    pub const UV: u32 = 0x0000_0008;
    pub const UV4: u32 = 0x0000_0020;
    pub const KNOWN: u32 = POSITION | POSITION4 | NORMAL | TANGENT | BONES | WEIGHTS | UV | UV4;
}

/// Bytes per vertex for a flag set, or an error naming the bits we cannot size.
pub fn vertex_stride(flags: u32) -> Result<usize> {
    let unknown = flags & !attr::KNOWN;
    if unknown != 0 {
        return Err(AssetError::UnknownVertexFlags { flags, unknown });
    }
    if flags & attr::POSITION != 0 && flags & attr::POSITION4 != 0 {
        return Err(AssetError::Invalid(format!("vertex flags {flags:#x} hold two positions")));
    }
    let sizes = [
        (attr::POSITION, 12),
        (attr::POSITION4, 16),
        (attr::NORMAL, 12),
        (attr::TANGENT, 16),
        (attr::BONES, 16),
        (attr::WEIGHTS, 16),
        (attr::UV, 8),
        (attr::UV4, 16),
    ];
    Ok(sizes.iter().filter(|(bit, _)| flags & bit != 0).map(|(_, n)| n).sum())
}

/// One vertex; attributes missing from the mesh's flags keep their defaults.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Vertex {
    /// `w` is 1 unless the mesh stores 4-component positions.
    pub position: [f32; 4],
    pub normal: [f32; 3],
    pub tangent: [f32; 4],
    pub bones: [u32; 4],
    pub weights: [f32; 4],
    pub uv: [f32; 2],
    /// Second UV pair, from 4-component texture coordinates.
    pub uv2: [f32; 2],
}

impl Default for Vertex {
    fn default() -> Self {
        Self {
            position: [0.0, 0.0, 0.0, 1.0],
            normal: [0.0, 0.0, 1.0],
            tangent: [1.0, 0.0, 0.0, 1.0],
            bones: [0; 4],
            weights: [1.0, 0.0, 0.0, 0.0],
            uv: [0.0; 2],
            uv2: [0.0; 2],
        }
    }
}

/// A run of indices that belongs to one puppet layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexGroup {
    pub id: u32,
    pub reserved: u32,
    pub first: u32,
    pub count: u32,
}

/// A clipping-mask texture bound to a mesh.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaskBinding {
    pub header: [u32; 2],
    pub texture: String,
    pub params: [u32; 6],
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mesh {
    /// Material paths; index 0 is the one to render with.
    pub materials: Vec<String>,
    pub kind: u32,
    /// Extra word stored by kind-2 (channel blend) meshes.
    pub kind_param: Option<u32>,
    pub bounds: Option<([f32; 3], [f32; 3])>,
    pub vertex_flags: u32,
    pub vertices: Vec<Vertex>,
    /// Triangle list; stored as `u16` unless the mesh has more than 65 535 vertices.
    pub indices: Vec<u32>,
    /// Blend shapes: one position delta per vertex.
    pub morph_targets: Vec<Vec<[f32; 3]>>,
    pub index_groups: Vec<IndexGroup>,
    pub masks: Vec<MaskBinding>,
}

impl Mesh {
    pub fn material(&self) -> &str {
        self.materials.first().map_or("", String::as_str)
    }

    pub fn is_skinned(&self) -> bool {
        self.vertex_flags & (attr::BONES | attr::WEIGHTS) == attr::BONES | attr::WEIGHTS
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Bone {
    pub name: String,
    pub flags: u32,
    pub parent: Option<usize>,
    /// Column-major local bind matrix (translation in 12..15).
    pub local: [f32; 16],
    /// Raw JSON with physics/constraint settings (may be empty).
    pub constraints: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Skeleton {
    pub version: u32,
    pub bones: Vec<Bone>,
    /// Assembled rest pose, one local matrix per bone, when stored.
    pub rest_pose: Option<Vec<[f32; 16]>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayMode {
    Loop,
    /// Ping-pong.
    Mirror,
    /// Play once and hold the last frame.
    Single,
    Other(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Key {
    pub position: [f32; 3],
    /// Euler angles in radians.
    pub rotation: [f32; 3],
    pub scale: [f32; 3],
}

/// An animated blend-shape weight track.
#[derive(Debug, Clone, PartialEq)]
pub struct MorphTrack {
    pub id: u32,
    pub reserved: u32,
    pub values: Vec<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Clip {
    pub id: u32,
    pub name: String,
    pub mode: PlayMode,
    pub fps: f32,
    /// Number of frame intervals; tracks hold `frames + 1` samples.
    pub frames: u32,
    /// `bone_keys[bone][sample]`.
    pub bone_keys: Vec<Vec<Key>>,
    pub extra_tracks: Vec<Vec<f32>>,
    /// Per-bone opacity tracks (empty when absent).
    pub bone_alpha: Vec<Vec<f32>>,
    pub morph_tracks: Vec<MorphTrack>,
    /// Opaque v6 block we keep but do not interpret.
    pub extra_block: Option<Vec<u8>>,
}

impl Clip {
    pub fn seconds(&self) -> f32 {
        if self.fps > 0.0 { self.frames as f32 / self.fps } else { 0.0 }
    }
}

/// A section we do not interpret.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawSection {
    pub tag: String,
    pub bytes: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Model {
    pub version: u32,
    pub flags: u32,
    pub meshes: Vec<Mesh>,
    pub skeleton: Option<Skeleton>,
    pub animation_version: Option<u32>,
    pub clips: Vec<Clip>,
    pub other_sections: Vec<RawSection>,
}

impl Model {
    pub fn parse(data: &[u8]) -> Result<Model> {
        let mut b = Bytes::new(data);
        let version = expect_tag(&mut b, "MDLV", NEWEST_MESH_VERSION)?;
        let flags = b.u32("model flags")?;
        let material_count = b.u32("material count")? as usize;
        let mesh_count = b.u32("mesh count")? as usize;
        if material_count > 256 || mesh_count > b.left() / 8 {
            return Err(AssetError::Invalid(format!("{mesh_count} meshes with {material_count} materials each")));
        }
        let mut meshes = Vec::with_capacity(mesh_count);
        for _ in 0..mesh_count {
            meshes.push(parse_mesh(&mut b, version, flags, material_count.max(1))?);
        }

        let mut model = Model {
            version,
            flags,
            meshes,
            skeleton: None,
            animation_version: None,
            clips: Vec::new(),
            other_sections: Vec::new(),
        };
        // Follow the section chain; whatever follows the last tag (a NUL, padding) is ignored.
        while let Some(tag) = b.peek_tag() {
            let Some((family, v)) = split_tag(&tag) else { break };
            if !family.starts_with(b"MD") {
                break;
            }
            let start = b.pos;
            b.pos += 9;
            let end = b.u32("section end")? as usize;
            if end < b.pos || end > data.len() {
                return Err(AssetError::Invalid(format!("{} ends at {end}, outside {}..{}", show(&tag), b.pos, data.len())));
            }
            let mut body = Bytes::at(&data[..end], b.pos);
            match family {
                b"MDLS" => {
                    check_version(&tag, v, NEWEST_SKELETON_VERSION)?;
                    model.skeleton = Some(parse_skeleton(&mut body, v)?);
                }
                b"MDLA" => {
                    check_version(&tag, v, NEWEST_ANIMATION_VERSION)?;
                    model.animation_version = Some(v);
                    model.clips = parse_clips(&mut body, v)?;
                }
                _ => model.other_sections.push(RawSection { tag: show(&tag), bytes: data[start..end].to_vec() }),
            }
            b.pos = end;
        }
        Ok(model)
    }
}

fn check_version(tag: &[u8; 8], v: u32, newest: u32) -> Result<()> {
    if v == 0 || v > newest { Err(AssetError::UnsupportedVersion { tag: show(tag) }) } else { Ok(()) }
}

fn flag(b: &mut Bytes, what: &'static str) -> Result<bool> {
    Ok(b.u8(what)? != 0)
}

fn floats(b: &mut Bytes, len: usize, what: &'static str) -> Result<Vec<f32>> {
    if !len.is_multiple_of(4) {
        return Err(AssetError::Invalid(format!("{what}: {len} bytes is not whole floats")));
    }
    (0..len / 4).map(|_| b.f32(what)).collect()
}

fn parse_mesh(b: &mut Bytes, version: u32, model_flags: u32, materials: usize) -> Result<Mesh> {
    let materials = (0..materials).map(|_| b.cstr("material path")).collect::<Result<Vec<_>>>()?;
    let kind = b.u32("mesh kind")?;
    let kind_param = if kind == 2 { Some(b.u32("mesh kind parameter")?) } else { None };
    let bounds = if version >= 17 { Some((b.floats::<3>("bounds")?, b.floats::<3>("bounds")?)) } else { None };
    // v16 already stores per-mesh vertex flags, just without bounds.
    let vertex_flags = if version >= 16 { b.u32("vertex flags")? } else { model_flags };
    let stride = vertex_stride(vertex_flags)?;
    let vbytes = b.len("vertex data size")?;
    if stride == 0 || !vbytes.is_multiple_of(stride) {
        return Err(AssetError::Invalid(format!("{vbytes} vertex bytes do not fit stride {stride}")));
    }
    let mut vertices = Vec::with_capacity(vbytes / stride);
    for _ in 0..vbytes / stride {
        vertices.push(read_vertex(b, vertex_flags)?);
    }
    // Meshes too big for 16-bit indices store 32-bit ones.
    let wide = vertices.len() > usize::from(u16::MAX);
    let isize = if wide { 4 } else { 2 };
    let ibytes = b.len("index data size")?;
    if !ibytes.is_multiple_of(isize) {
        return Err(AssetError::Invalid(format!("{ibytes} index bytes do not fit {isize}-byte indices")));
    }
    let indices = (0..ibytes / isize)
        .map(|_| if wide { b.u32("index") } else { b.u16("index").map(u32::from) })
        .collect::<Result<Vec<_>>>()?;
    if let Some(&bad) = indices.iter().find(|&&i| i as usize >= vertices.len()) {
        return Err(AssetError::Invalid(format!("index {bad} past {} vertices", vertices.len())));
    }

    let mut mesh = Mesh {
        materials,
        kind,
        kind_param,
        bounds,
        vertex_flags,
        vertices,
        indices,
        morph_targets: Vec::new(),
        index_groups: Vec::new(),
        masks: Vec::new(),
    };
    if version >= 23 {
        if flag(b, "morph flag")? {
            let n = b.u32("morph count")? as usize;
            for _ in 0..n {
                let len = b.len("morph size")?;
                if !len.is_multiple_of(12) {
                    return Err(AssetError::Invalid(format!("morph target of {len} bytes")));
                }
                mesh.morph_targets.push((0..len / 12).map(|_| b.floats::<3>("morph delta")).collect::<Result<_>>()?);
            }
        }
        if flag(b, "index group flag")? {
            let len = b.len("index group size")?;
            if !len.is_multiple_of(16) {
                return Err(AssetError::Invalid(format!("index groups of {len} bytes")));
            }
            for _ in 0..len / 16 {
                let g = IndexGroup {
                    id: b.u32("group")?,
                    reserved: b.u32("group")?,
                    first: b.u32("group")?,
                    count: b.u32("group")?,
                };
                if g.first as usize + g.count as usize > mesh.indices.len() {
                    return Err(AssetError::Invalid(format!("index group {} past the index list", g.id)));
                }
                mesh.index_groups.push(g);
            }
        }
        let masks = b.u32("mask count")? as usize;
        if masks > b.left() / 33 {
            return Err(AssetError::Truncated { what: "mask list", offset: b.pos + b.left() });
        }
        for _ in 0..masks {
            let header = [b.u32("mask")?, b.u32("mask")?];
            let texture = b.cstr("mask texture")?;
            let mut params = [0; 6];
            for p in &mut params {
                *p = b.u32("mask")?;
            }
            mesh.masks.push(MaskBinding { header, texture, params });
        }
    }
    Ok(mesh)
}

fn read_vertex(b: &mut Bytes, f: u32) -> Result<Vertex> {
    let mut v = Vertex::default();
    if f & attr::POSITION != 0 {
        let p = b.floats::<3>("position")?;
        v.position = [p[0], p[1], p[2], 1.0];
    }
    if f & attr::POSITION4 != 0 {
        v.position = b.floats::<4>("position")?;
    }
    if f & attr::NORMAL != 0 {
        v.normal = b.floats::<3>("normal")?;
    }
    if f & attr::TANGENT != 0 {
        v.tangent = b.floats::<4>("tangent")?;
    }
    if f & attr::BONES != 0 {
        for i in &mut v.bones {
            *i = b.u32("bone index")?;
        }
    }
    if f & attr::WEIGHTS != 0 {
        v.weights = b.floats::<4>("bone weight")?;
    }
    if f & attr::UV != 0 {
        v.uv = b.floats::<2>("uv")?;
    }
    if f & attr::UV4 != 0 {
        let t = b.floats::<4>("uv")?;
        v.uv = [t[0], t[1]];
        v.uv2 = [t[2], t[3]];
    }
    Ok(v)
}

fn parse_skeleton(b: &mut Bytes, version: u32) -> Result<Skeleton> {
    let count = b.u32("bone count")? as usize;
    if count > b.left() / 78 {
        return Err(AssetError::Truncated { what: "bone list", offset: b.pos + b.left() });
    }
    let mut bones = Vec::with_capacity(count);
    for i in 0..count {
        let name = b.cstr("bone name")?;
        let flags = b.u32("bone flags")?;
        let parent = b.i32("bone parent")?;
        let matrix_bytes = b.u32("bone matrix size")?;
        if matrix_bytes != 64 {
            return Err(AssetError::Invalid(format!("bone {i} matrix of {matrix_bytes} bytes")));
        }
        let local = b.floats::<16>("bone matrix")?;
        let constraints = b.cstr("bone constraints")?;
        let parent = match parent {
            -1 => None,
            p if p >= 0 && (p as usize) < count && p as usize != i => Some(p as usize),
            p => return Err(AssetError::Invalid(format!("bone {i} has parent {p} of {count}"))),
        };
        bones.push(Bone { name, flags, parent, local, constraints });
    }
    let mut rest_pose = None;
    if version == 2 && b.left() >= 3 {
        b.take(2, "skeleton flags")?;
        if flag(b, "rest pose flag")? && b.left() >= 64 * count {
            rest_pose = Some((0..count).map(|_| b.floats::<16>("rest pose")).collect::<Result<_>>()?);
        }
    }
    Ok(Skeleton { version, bones, rest_pose })
}

fn parse_clips(b: &mut Bytes, version: u32) -> Result<Vec<Clip>> {
    let count = b.u32("clip count")? as usize;
    if count > b.left() / 30 {
        return Err(AssetError::Truncated { what: "clip list", offset: b.pos + b.left() });
    }
    let mut clips = Vec::with_capacity(count);
    for _ in 0..count {
        let id = b.u32("clip id")?;
        b.u32("clip header")?;
        let name = b.cstr("clip name")?;
        let mode = match b.cstr("clip mode")?.as_str() {
            "loop" => PlayMode::Loop,
            "mirror" => PlayMode::Mirror,
            "single" => PlayMode::Single,
            other => PlayMode::Other(other.to_string()),
        };
        let fps = b.f32("clip fps")?;
        let frames = b.u32("clip length")?;
        b.u32("clip header")?;
        let bones = b.u32("bone track count")? as usize;
        if bones > b.left() / 8 {
            return Err(AssetError::Truncated { what: "bone tracks", offset: b.pos + b.left() });
        }
        let mut bone_keys = Vec::with_capacity(bones);
        for _ in 0..bones {
            b.u32("bone track header")?;
            let len = b.len("bone track size")?;
            if !len.is_multiple_of(36) {
                return Err(AssetError::Invalid(format!("bone track of {len} bytes")));
            }
            let keys = (0..len / 36)
                .map(|_| {
                    Ok(Key {
                        position: b.floats("key position")?,
                        rotation: b.floats("key rotation")?,
                        scale: b.floats("key scale")?,
                    })
                })
                .collect::<Result<Vec<_>>>()?;
            bone_keys.push(keys);
        }
        let tracks = |b: &mut Bytes, n: usize, what: &'static str| -> Result<Vec<Vec<f32>>> {
            if n > b.left() / 8 {
                return Err(AssetError::Truncated { what, offset: b.pos + b.left() });
            }
            (0..n)
                .map(|_| {
                    b.u32(what)?;
                    let len = b.len(what)?;
                    floats(b, len, what)
                })
                .collect()
        };
        let n = b.u32("extra track count")? as usize;
        let extra_tracks = tracks(b, n, "extra track")?;
        let mut clip = Clip {
            id,
            name,
            mode,
            fps,
            frames,
            bone_keys,
            extra_tracks,
            bone_alpha: Vec::new(),
            morph_tracks: Vec::new(),
            extra_block: None,
        };
        if version >= 4 {
            if flag(b, "bone alpha flag")? {
                clip.bone_alpha = tracks(b, bones, "bone alpha track")?;
            }
            if flag(b, "morph flag")? {
                let n = b.u32("morph track count")? as usize;
                for _ in 0..n {
                    let id = b.u32("morph track id")?;
                    let reserved = b.u32("morph track")?;
                    let len = b.len("morph track size")?;
                    clip.morph_tracks.push(MorphTrack { id, reserved, values: floats(b, len, "morph track")? });
                }
            }
        }
        if version >= 5 {
            b.take(24, "clip reserved")?;
        }
        if version >= 6 && flag(b, "extra block flag")? {
            b.u32("extra block")?;
            let len = b.len("extra block size")?;
            clip.extra_block = Some(b.take(len, "extra block")?.to_vec());
        }
        if version >= 4 {
            b.u32("clip trailer")?;
        }
        clips.push(clip);
    }
    Ok(clips)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Little helper to assemble model bytes in tests.
    #[derive(Default)]
    struct W(Vec<u8>);

    impl W {
        fn u8(&mut self, v: u8) -> &mut Self {
            self.0.push(v);
            self
        }
        fn u32(&mut self, v: u32) -> &mut Self {
            self.0.extend(v.to_le_bytes());
            self
        }
        fn f(&mut self, vs: &[f32]) -> &mut Self {
            for v in vs {
                self.0.extend(v.to_le_bytes());
            }
            self
        }
        fn s(&mut self, s: &str) -> &mut Self {
            self.0.extend(s.as_bytes());
            self.0.push(0);
            self
        }
        /// Opens a section and returns where to patch its end offset.
        fn section(&mut self, tag: &str) -> usize {
            self.s(tag);
            self.u32(0);
            self.0.len() - 4
        }
        fn close(&mut self, at: usize) {
            let end = self.0.len() as u32;
            self.0[at..at + 4].copy_from_slice(&end.to_le_bytes());
        }
    }

    fn translate(x: f32, y: f32) -> [f32; 16] {
        let mut m = [0.0; 16];
        m[0] = 1.0;
        m[5] = 1.0;
        m[10] = 1.0;
        m[15] = 1.0;
        m[12] = x;
        m[13] = y;
        m
    }

    const PUPPET: u32 = attr::POSITION | attr::NORMAL | attr::TANGENT | attr::BONES | attr::WEIGHTS | attr::UV;

    fn puppet_vertex(w: &mut W, x: f32, bones: [u32; 4], weights: [f32; 4], uv: [f32; 2]) {
        w.f(&[x, 3.0, 0.0]).f(&[0.0, 0.0, 1.0]).f(&[1.0, 0.0, 0.0, 1.0]);
        for i in bones {
            w.u32(i);
        }
        w.f(&weights).f(&uv);
    }

    fn skeleton(w: &mut W, version: u32, bones: &[(&str, i32, [f32; 16])], rest: Option<&[[f32; 16]]>) {
        let at = w.section(&format!("MDLS{version:04}"));
        w.u32(bones.len() as u32);
        for (name, parent, m) in bones {
            w.s(name).u32(1).u32(*parent as u32).u32(64).f(m).s("{\"lim\":45.5}");
        }
        if version == 2 {
            w.u8(0).u8(0).u8(rest.is_some() as u8);
            for m in rest.unwrap_or(&[]) {
                w.f(m);
            }
            w.u32(0xDEAD); // unmodelled tail, skipped via the end offset
        }
        w.close(at);
    }

    #[test]
    fn rigged_quad_reads_bone_chain_rest_pose_and_loop_clip() {
        let mut w = W::default();
        w.s("MDLV0019").u32(PUPPET).u32(1).u32(1).s("materials/scarecrow_cloth.json").u32(0).f(&[0.0; 6]).u32(PUPPET);
        // A quad made of two triangles; each corner leans on one or two bones of a three-bone chain.
        type Corner = (f32, [u32; 4], [f32; 4], [f32; 2]); // x, bones, weights, uv
        let corners: [Corner; 4] = [
            (-5.0, [0, 0, 0, 0], [1.0, 0.0, 0.0, 0.0], [0.0, 0.0]),
            (5.0, [1, 0, 0, 0], [0.75, 0.25, 0.0, 0.0], [1.0, 0.0]),
            (5.5, [2, 1, 0, 0], [0.5, 0.5, 0.0, 0.0], [1.0, 1.0]),
            (-4.5, [2, 0, 0, 0], [0.375, 0.625, 0.0, 0.0], [0.0, 1.0]),
        ];
        w.u32(corners.len() as u32 * 80);
        for (x, bones, weights, uv) in corners {
            puppet_vertex(&mut w, x, bones, weights, uv);
        }
        let tris = [0u16, 1, 2, 2, 3, 0];
        w.u32(tris.len() as u32 * 2);
        for i in tris {
            w.0.extend(i.to_le_bytes());
        }
        skeleton(
            &mut w,
            2,
            &[("spine", -1, translate(0.0, 10.0)), ("neck", 0, translate(0.0, 6.0)), ("hat", 1, translate(1.5, 3.0))],
            Some(&[translate(0.0, -10.0), translate(0.0, -16.0), translate(-1.5, -19.0)]),
        );
        let at = w.section("MDLA0005");
        w.u32(1).u32(4242).u32(0).s("Bounce").s("loop").f(&[30.0]).u32(2).u32(0).u32(3);
        for bone in 0..3u8 {
            w.u32(0).u32(3 * 36);
            for frame in 0..3u8 {
                let lift = f32::from(bone) + f32::from(frame) * 0.5;
                w.f(&[0.0, lift, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0 + f32::from(frame) * 0.25, 1.0]);
            }
        }
        w.u32(0).u8(0).u8(0).f(&[0.0; 6]).u32(0);
        w.close(at);
        w.u8(0);

        let m = Model::parse(&w.0).unwrap();

        assert_eq!(m.animation_version, Some(5));
        let clip = &m.clips[0];
        assert_eq!((clip.id, clip.name.as_str(), &clip.mode, clip.frames), (4242, "Bounce", &PlayMode::Loop, 2));
        assert!((clip.seconds() - 2.0 / 30.0).abs() < 1e-6);
        assert_eq!(clip.bone_keys.iter().map(Vec::len).collect::<Vec<_>>(), [3, 3, 3]);
        assert_eq!(clip.bone_keys[2][1].position[1], 2.5);
        assert_eq!(clip.bone_keys[0][2].scale[1], 1.5);

        let s = m.skeleton.as_ref().unwrap();
        assert_eq!(s.version, 2);
        assert_eq!(s.bones.iter().map(|b| b.parent).collect::<Vec<_>>(), [None, Some(0), Some(1)]);
        assert_eq!((s.bones[2].name.as_str(), s.bones[2].local[12]), ("hat", 1.5));
        assert!(s.bones.iter().all(|b| b.constraints == "{\"lim\":45.5}"));
        let rest = s.rest_pose.as_ref().unwrap();
        assert_eq!(rest.iter().map(|r| r[13]).collect::<Vec<_>>(), [-10.0, -16.0, -19.0]);

        assert_eq!(m.version, 19);
        let mesh = &m.meshes[0];
        assert!(mesh.is_skinned());
        assert_eq!(mesh.material(), "materials/scarecrow_cloth.json");
        assert_eq!(mesh.indices, [0, 1, 2, 2, 3, 0]);
        assert_eq!(mesh.vertices.len(), 4);
        assert_eq!(mesh.vertices[2].bones, [2, 1, 0, 0]);
        assert_eq!(mesh.vertices[3].weights[1], 0.625);
        assert_eq!(mesh.vertices[1].uv, [1.0, 0.0]);
        assert_eq!(mesh.vertices[3].position, [-4.5, 3.0, 0.0, 1.0]);
    }

    #[test]
    fn rejects_unknown_vertex_bits_bad_magic_and_new_versions() {
        assert!(matches!(Model::parse(b"NOTAMDL!\0"), Err(AssetError::BadMagic { .. })));
        assert!(matches!(Model::parse(b"MDLV0099\0"), Err(AssetError::UnsupportedVersion { .. })));
        let mut w = W::default();
        w.s("MDLV0019").u32(1).u32(1).u32(1).s("mat.json").u32(0).f(&[0.0; 6]).u32(0x1001).u32(0);
        assert!(matches!(
            Model::parse(&w.0),
            Err(AssetError::UnknownVertexFlags { flags: 0x1001, unknown: 0x1000 })
        ));
        // Legacy files take vertex flags from the header.
        let mut w = W::default();
        w.s("MDLV0013").u32(0x4000_0001).u32(1).u32(1).s("m").u32(0).u32(0).u32(0);
        assert!(matches!(Model::parse(&w.0), Err(AssetError::UnknownVertexFlags { unknown: 0x4000_0000, .. })));
    }

    #[test]
    fn legacy_v14_and_multi_mesh_v23() {
        let flags = attr::POSITION | attr::NORMAL | attr::TANGENT | attr::UV;
        let mut w = W::default();
        w.s("MDLV0014").u32(flags).u32(2).u32(1).s("materials/hull.json").s("materials/hull_damaged.json").u32(0).u32(3 * 48);
        for i in 0..3 {
            w.f(&[i as f32 * 1.5, -3.0, 4.0, 0.0, 0.0, 1.0, 0.0, 1.0, 0.0, 1.0, 0.125, 0.875]);
        }
        w.u32(6);
        for i in [0u16, 1, 2] {
            w.0.extend(i.to_le_bytes());
        }
        w.u8(0);
        let m = Model::parse(&w.0).unwrap();
        assert_eq!(m.version, 14);
        let mesh = &m.meshes[0];
        assert_eq!(mesh.materials, ["materials/hull.json", "materials/hull_damaged.json"]);
        assert_eq!(mesh.bounds, None);
        assert_eq!(mesh.vertices[2].position, [3.0, -3.0, 4.0, 1.0]);
        assert_eq!(mesh.vertices[2].normal, [0.0, 0.0, 1.0]);
        assert_eq!(mesh.vertices[2].uv, [0.125, 0.875]);
        assert!(!mesh.is_skinned());

        let mut w = W::default();
        w.s("MDLV0023").u32(flags).u32(1).u32(2);
        for mat in ["materials/lantern_glass.json", "materials/lantern_frame.json"] {
            w.s(mat).u32(0).f(&[-2.5, 0.0, -0.5, 2.5, 4.0, 0.5]).u32(flags).u32(3 * 48);
            for _ in 0..3 {
                w.f(&[0.0; 12]);
            }
            w.u32(6);
            for i in [1u16, 2, 0] {
                w.0.extend(i.to_le_bytes());
            }
            w.u8(0).u8(0).u32(0); // no morphs, no groups, no masks
        }
        w.u8(0);
        let m = Model::parse(&w.0).unwrap();
        assert_eq!(m.meshes.len(), 2);
        assert_eq!(m.meshes[1].material(), "materials/lantern_frame.json");
        assert_eq!(m.meshes[0].bounds, Some(([-2.5, 0.0, -0.5], [2.5, 4.0, 0.5])));
        assert_eq!(m.meshes[1].indices, [1, 2, 0]);
    }

    #[test]
    fn v16_has_per_mesh_vertex_flags_without_bounds() {
        // Header flags say POSITION only; the mesh's own flags (no bounds before them) add normal, tangent and uv.
        let flags = attr::POSITION | attr::NORMAL | attr::TANGENT | attr::UV;
        let mut w = W::default();
        w.s("MDLV0016").u32(flags).u32(1).u32(1).s("materials/hollow.json").u32(0).u32(flags).u32(3 * 48);
        for i in 0..3 {
            w.f(&[i as f32, -1.9, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.5, 0.25]);
        }
        w.u32(6);
        for i in [0u16, 1, 2] {
            w.0.extend(i.to_le_bytes());
        }
        w.u8(0);
        let m = Model::parse(&w.0).unwrap();
        let mesh = &m.meshes[0];
        assert_eq!((mesh.bounds, mesh.vertex_flags, mesh.vertices.len()), (None, flags, 3));
        assert_eq!(mesh.vertices[2].position, [2.0, -1.9, 0.0, 1.0]);
        assert_eq!(mesh.vertices[1].uv, [0.5, 0.25]);
    }

    #[test]
    fn meshes_past_65535_vertices_use_32_bit_indices() {
        let n = 65_540u32;
        let mut w = W::default();
        w.s("MDLV0023").u32(attr::POSITION).u32(1).u32(1).s("m").u32(0).f(&[0.0; 6]).u32(attr::POSITION).u32(n * 12);
        for i in 0..n {
            w.f(&[i as f32, 0.0, 0.0]);
        }
        let tri = [0u32, n - 1, 65_536]; // the last two only fit 32 bits
        w.u32(12);
        for i in tri {
            w.u32(i);
        }
        w.u8(0).u8(0).u32(0);
        let m = Model::parse(&w.0).unwrap();
        assert_eq!(m.meshes[0].indices, tri);
        assert_eq!(m.meshes[0].vertices[n as usize - 1].position[0], (n - 1) as f32);
    }

    #[test]
    fn v23_position4_puppet_with_morphs_groups_masks_and_skeleton() {
        let flags = attr::POSITION4 | attr::NORMAL | attr::TANGENT | attr::BONES | attr::WEIGHTS | attr::UV;
        assert_eq!(flags, 0x0181_000E);
        assert_eq!(vertex_stride(flags).unwrap(), 84);
        let mut w = W::default();
        w.s("MDLV0023").u32(flags).u32(1).u32(1).s("materials/sl.json").u32(0).f(&[0.0; 6]).u32(flags).u32(3 * 84);
        for i in 0..3 {
            w.f(&[i as f32 * 10.0, 5.0, -1.0, 1.0]).f(&[0.0, 0.0, 1.0]).f(&[1.0, 0.0, 0.0, 1.0]);
            w.u32(0).u32(0).u32(0).u32(0).f(&[1.0, 0.0, 0.0, 0.0]).f(&[0.25, 0.75]);
        }
        w.u32(6);
        for i in [0u16, 1, 2] {
            w.0.extend(i.to_le_bytes());
        }
        // One blend shape moving every vertex up by its index.
        w.u8(1).u32(1).u32(3 * 12);
        for i in 0..3 {
            w.f(&[0.0, i as f32, 0.0]);
        }
        // Two layers sharing the triangle list.
        w.u8(1).u32(32).u32(3).u32(0).u32(0).u32(3).u32(4).u32(0).u32(3).u32(0);
        w.u32(1).u32(0x104).u32(0).s("masks/clip_a").u32(0).u32(1).u32(2).u32(2).u32(0).u32(1);
        skeleton(&mut w, 4, &[("root", -1, translate(12.0, -4.0))], None);
        w.u8(0);

        let m = Model::parse(&w.0).unwrap();
        let mesh = &m.meshes[0];
        assert!(mesh.is_skinned());
        assert_eq!(mesh.vertices[2].position, [20.0, 5.0, -1.0, 1.0]);
        assert_eq!(mesh.vertices[2].uv, [0.25, 0.75]);
        assert_eq!(mesh.morph_targets.len(), 1);
        assert_eq!(mesh.morph_targets[0][2], [0.0, 2.0, 0.0]);
        assert_eq!(mesh.index_groups[1], IndexGroup { id: 4, reserved: 0, first: 3, count: 0 });
        assert_eq!(mesh.masks[0].texture, "masks/clip_a");
        assert_eq!(mesh.masks[0].params[2], 2);
        let s = m.skeleton.unwrap();
        assert_eq!(s.version, 4);
        assert_eq!(s.bones[0].name, "root");
        assert_eq!(s.bones[0].local[12], 12.0);
        assert_eq!(s.rest_pose, None);
    }

    fn one_bone_puppet() -> W {
        let mut w = W::default();
        w.s("MDLV0023").u32(PUPPET).u32(1).u32(1).s("materials/solo.json").u32(0).f(&[0.0; 6]).u32(PUPPET).u32(80);
        puppet_vertex(&mut w, 0.0, [0; 4], [1.0, 0.0, 0.0, 0.0], [0.0, 0.0]);
        w.u32(6);
        w.0.extend([0u8; 6]);
        w.u8(0).u8(0).u32(0);
        skeleton(&mut w, 4, &[("", -1, translate(0.0, 0.0))], None);
        w
    }

    #[test]
    fn v6_clips_with_bone_alpha_morph_tracks_and_extra_block() {
        let mut w = one_bone_puppet();
        let at = w.section("MDLA0006");
        w.u32(2);
        for (id, name, rich, alpha) in [(5150u32, "wave", true, 0.4f32), (731, "nod", false, 0.85)] {
            w.u32(id).u32(0).s(name).s("single").f(&[12.0]).u32(1).u32(0).u32(1);
            w.u32(0).u32(72).f(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]).f(&[3.5, 0.0, 0.0, 0.0, 0.0, 0.6, 2.0, 2.0, 2.0]);
            if rich {
                w.u32(1).u32(0).u32(8).f(&[0.15, 0.95]); // one extra track
            } else {
                w.u32(0);
            }
            w.u8(1).u32(0).u32(8).f(&[1.0, alpha]); // bone alpha
            if rich {
                w.u8(1).u32(1).u32(0x51A7_0C3E).u32(0).u32(8).f(&[0.3, 0.7]);
            } else {
                w.u8(0);
            }
            w.f(&[0.0; 6]); // 24 reserved bytes
            if rich {
                w.u8(1).u32(0).u32(3).u8(21).u8(34).u8(55);
            } else {
                w.u8(0);
            }
            w.u32(0);
        }
        w.close(at);
        let at = w.section("MDLE0002");
        w.u32(4242);
        w.close(at);
        w.0.extend([0u8; 16]); // trailing padding

        let m = Model::parse(&w.0).unwrap();
        assert_eq!(m.clips.len(), 2);
        let (a, b) = (&m.clips[0], &m.clips[1]);
        assert_eq!((a.id, a.name.as_str(), &a.mode), (5150, "wave", &PlayMode::Single));
        assert_eq!(a.extra_tracks, [vec![0.15, 0.95]]);
        assert_eq!(a.bone_alpha, [vec![1.0, 0.4]]);
        assert_eq!(a.morph_tracks[0].id, 0x51A7_0C3E);
        assert_eq!(a.morph_tracks[0].values, [0.3, 0.7]);
        assert_eq!(a.extra_block.as_deref(), Some(&[21u8, 34, 55][..]));
        assert_eq!(a.bone_keys[0][1].position[0], 3.5);
        assert_eq!(b.id, 731);
        assert_eq!(b.bone_alpha[0][1], 0.85);
        assert!(b.morph_tracks.is_empty() && b.extra_block.is_none());
        assert_eq!(m.other_sections.len(), 1);
        assert_eq!(m.other_sections[0].tag, "MDLE0002");
    }

    #[test]
    fn v1_clips_have_no_trailer() {
        let mut w = one_bone_puppet();
        let at = w.section("MDLA0001");
        w.u32(2);
        for id in [1u32, 2] {
            w.u32(id).u32(0).s("a").s("single").f(&[10.0]).u32(0).u32(0).u32(1).u32(0).u32(36);
            w.f(&[0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]).u32(0);
        }
        w.close(at);
        let m = Model::parse(&w.0).unwrap();
        assert_eq!(m.clips.iter().map(|c| c.id).collect::<Vec<_>>(), [1, 2]);
        assert_eq!(m.clips[1].mode, PlayMode::Single);
    }

    #[test]
    fn rejects_structural_lies() {
        // Index past the vertex list.
        let mut w = W::default();
        w.s("MDLV0017").u32(1).u32(1).u32(1).s("m").u32(0).f(&[0.0; 6]).u32(1).u32(12).f(&[0.0; 3]).u32(2);
        w.0.extend(5u16.to_le_bytes());
        assert!(matches!(Model::parse(&w.0), Err(AssetError::Invalid(_))));
        // Vertex bytes not a multiple of the stride.
        let mut w = W::default();
        w.s("MDLV0017").u32(1).u32(1).u32(1).s("m").u32(0).f(&[0.0; 6]).u32(1).u32(10).f(&[0.0; 3]);
        assert!(matches!(Model::parse(&w.0), Err(AssetError::Invalid(_))));
        // Bone whose parent does not exist.
        let mut w2 = one_bone_puppet();
        let at = w2.0.windows(4).rposition(|s| s == (-1i32).to_le_bytes()).unwrap();
        w2.0[at..at + 4].copy_from_slice(&5u32.to_le_bytes());
        assert!(matches!(Model::parse(&w2.0), Err(AssetError::Invalid(_))));
        // Section end offset beyond the file.
        let mut w = one_bone_puppet();
        let at = w.section("MDLA0006");
        w.0[at..at + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(matches!(Model::parse(&w.0), Err(AssetError::Invalid(_))));
    }
}
