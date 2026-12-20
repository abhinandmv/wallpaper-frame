//! Reader for the binary `.moc3` file.
//!
//! Layout as understood from public community notes on the format:
//!
//! * 64-byte header: `"MOC3"`, version byte, endianness byte (0 = little).
//! * At 0x40 a table of `u32` section offsets. Entry 0 points at the count
//!   table, entry 1 at the canvas block, then one entry per data array in a
//!   fixed order (see [`parse`]). Newer format versions append entries at the
//!   end, so older readers stay valid.
//! * Data arrays are plain packed `f32`/`i32`/`i16`/`u8` values; ids are
//!   64-byte NUL-padded strings; booleans are 32-bit.
//!
//! Every offset, count and cross-reference is checked against the buffer, so
//! corrupt files produce [`MocError`] rather than panics or huge allocations.
//!
//! shortcut: glue, blend shapes and deformer multiply/screen colours are
//! skipped; upgrade if real models show visible differences there.

use std::fmt;

/// Moc3 format revision.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum MocVersion {
    /// Cubism 3.0
    V3_0 = 1,
    /// Cubism 3.3 (adds bilinear "quad" warp deformers)
    V3_3 = 2,
    /// Cubism 4.0
    V4_0 = 3,
    /// Cubism 4.2 (adds multiply/screen colours)
    V4_2 = 4,
    /// Cubism 5.0
    V5_0 = 5,
}

/// Why a moc3 buffer was rejected.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MocError(pub String);

impl fmt::Display for MocError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "invalid moc3: {}", self.0)
    }
}

impl std::error::Error for MocError {}

fn bad<T>(msg: impl Into<String>) -> Result<T, MocError> {
    Err(MocError(msg.into()))
}

/// Canvas placement: positions are converted to model units with these.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Canvas {
    /// Canvas pixels per model unit.
    pub pixels_per_unit: f32,
    /// Model origin in canvas pixels.
    pub origin: [f32; 2],
    /// Canvas size in pixels.
    pub size: [f32; 2],
}

/// How a drawable is composited.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum BlendMode {
    /// Premultiplied "over".
    #[default]
    Normal,
    /// `dst + src`.
    Additive,
    /// `dst * src`.
    Multiplicative,
}

/// One parameter driving a keyform grid, with the parameter values at which
/// keyforms exist (ascending).
#[derive(Clone, Debug, PartialEq)]
pub struct Axis {
    /// Index into [`Moc::parameters`].
    pub parameter: usize,
    /// Key positions along the parameter.
    pub keys: Vec<f32>,
}

/// Keyform grid description shared by objects. Keyform `i` of an object sits
/// at grid coordinates where the first axis varies fastest.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Binding {
    /// Axes of the grid; empty means a single keyform.
    pub axes: Vec<Axis>,
}

impl Binding {
    /// Number of keyforms an object bound to this grid must have.
    pub fn keyform_count(&self) -> usize {
        // Saturates so corrupt files fail the count check instead of overflowing.
        self.axes.iter().try_fold(1usize, |n, a| n.checked_mul(a.keys.len())).unwrap_or(usize::MAX)
    }
}

/// A model parameter.
#[derive(Clone, Debug, PartialEq)]
pub struct Parameter {
    pub id: String,
    pub min: f32,
    pub max: f32,
    pub default: f32,
    /// Values wrap around instead of clamping.
    pub repeat: bool,
}

/// A part (group of drawables with a shared opacity and draw order).
#[derive(Clone, Debug, PartialEq)]
pub struct Part {
    pub id: String,
    pub parent: Option<usize>,
    pub binding: usize,
    /// Draw order per keyform.
    pub draw_orders: Vec<f32>,
    pub enabled: bool,
}

/// Rotation deformer keyform.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RotationKey {
    pub opacity: f32,
    /// Degrees.
    pub angle: f32,
    pub origin: [f32; 2],
    pub scale: f32,
    pub reflect: [bool; 2],
}

/// Warp deformer keyform: opacity plus `(rows+1)*(cols+1)` grid points,
/// row-major.
#[derive(Clone, Debug, PartialEq)]
pub struct WarpKey {
    pub opacity: f32,
    pub points: Vec<[f32; 2]>,
}

/// Deformer flavour.
#[derive(Clone, Debug, PartialEq)]
pub enum DeformerKind {
    /// Grid deformer; children are in its normalised `[0,1]²` space.
    Warp {
        rows: usize,
        cols: usize,
        /// Bilinear cells; otherwise each cell is two triangles.
        quad: bool,
        keys: Vec<WarpKey>,
    },
    /// Rigid deformer; children are in pixel offsets from its origin.
    Rotation { keys: Vec<RotationKey> },
}

/// A deformer node.
#[derive(Clone, Debug, PartialEq)]
pub struct Deformer {
    pub id: String,
    pub parent: Option<usize>,
    pub part: Option<usize>,
    pub binding: usize,
    pub visible: bool,
    pub kind: DeformerKind,
}

/// Art mesh keyform.
#[derive(Clone, Debug, PartialEq)]
pub struct MeshKey {
    pub opacity: f32,
    pub draw_order: f32,
    pub positions: Vec<[f32; 2]>,
    pub multiply: [f32; 3],
    pub screen: [f32; 3],
}

/// A textured triangle mesh.
#[derive(Clone, Debug, PartialEq)]
pub struct ArtMesh {
    pub id: String,
    pub parent: Option<usize>,
    pub part: Option<usize>,
    pub binding: usize,
    pub texture: usize,
    pub blend: BlendMode,
    pub double_sided: bool,
    pub inverted_mask: bool,
    pub enabled: bool,
    pub uvs: Vec<[f32; 2]>,
    pub indices: Vec<u16>,
    /// Art meshes whose coverage clips this one.
    pub masks: Vec<usize>,
    pub keys: Vec<MeshKey>,
}

/// Entry of a draw-order group.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawItem {
    Mesh(usize),
    /// A part, drawn as a unit through its own group (if any).
    Part { part: usize, group: Option<usize> },
}

/// Parsed model.
#[derive(Clone, Debug, PartialEq)]
pub struct Moc {
    pub version: MocVersion,
    pub canvas: Canvas,
    pub parameters: Vec<Parameter>,
    pub parts: Vec<Part>,
    pub deformers: Vec<Deformer>,
    pub meshes: Vec<ArtMesh>,
    pub bindings: Vec<Binding>,
    /// Group 0 is the root; empty means "sort meshes by draw order".
    pub draw_groups: Vec<Vec<DrawItem>>,
    /// Deformer indices with parents before children.
    pub deformer_order: Vec<usize>,
    /// Part indices with parents before children.
    pub part_order: Vec<usize>,
}

const SECTION_TABLE: usize = 0x40;
const ID_LEN: usize = 64;
const COUNTS: usize = 23;

struct Src<'a> {
    buf: &'a [u8],
    big: bool,
    table_end: usize,
    entry: usize,
}

impl<'a> Src<'a> {
    fn u32_at(&self, at: usize) -> Result<u32, MocError> {
        let b: [u8; 4] = self.bytes(at, 4)?.try_into().unwrap();
        Ok(if self.big { u32::from_be_bytes(b) } else { u32::from_le_bytes(b) })
    }

    fn bytes(&self, at: usize, len: usize) -> Result<&'a [u8], MocError> {
        match at.checked_add(len) {
            Some(end) if end <= self.buf.len() => Ok(&self.buf[at..end]),
            _ => bad(format!("data at {at:#x}+{len} runs past end of file")),
        }
    }

    /// Next section's bytes, `n` elements of `size` bytes each.
    fn section(&mut self, n: usize, size: usize) -> Result<&'a [u8], MocError> {
        let slot = SECTION_TABLE + self.entry * 4;
        if slot + 4 > self.table_end {
            return bad(format!("section table too short for entry {}", self.entry));
        }
        self.entry += 1;
        let len = n.checked_mul(size).ok_or_else(|| MocError("count overflow".into()))?;
        if len == 0 {
            return Ok(&[]);
        }
        let at = self.u32_at(slot)? as usize;
        self.bytes(at, len)
    }

    fn skip(&mut self, n: usize) {
        self.entry += n;
    }

    fn words(&mut self, n: usize) -> Result<Vec<[u8; 4]>, MocError> {
        let big = self.big;
        Ok(self
            .section(n, 4)?
            .as_chunks::<4>()
            .0
            .iter()
            .map(|&c| {
                let mut w = c;
                if big {
                    w.reverse();
                }
                w
            })
            .collect())
    }

    fn f32s(&mut self, n: usize) -> Result<Vec<f32>, MocError> {
        let v: Vec<f32> = self.words(n)?.into_iter().map(f32::from_le_bytes).collect();
        if v.iter().any(|x| !x.is_finite()) {
            return bad("non-finite float");
        }
        Ok(v)
    }

    fn i32s(&mut self, n: usize) -> Result<Vec<i32>, MocError> {
        Ok(self.words(n)?.into_iter().map(i32::from_le_bytes).collect())
    }

    fn bools(&mut self, n: usize) -> Result<Vec<bool>, MocError> {
        Ok(self.i32s(n)?.into_iter().map(|v| v != 0).collect())
    }

    fn u16s(&mut self, n: usize) -> Result<Vec<u16>, MocError> {
        let big = self.big;
        Ok(self
            .section(n, 2)?
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&b| {
                if big { u16::from_be_bytes(b) } else { u16::from_le_bytes(b) }
            })
            .collect())
    }

    fn u8s(&mut self, n: usize) -> Result<Vec<u8>, MocError> {
        Ok(self.section(n, 1)?.to_vec())
    }

    fn ids(&mut self, n: usize) -> Result<Vec<String>, MocError> {
        Ok(self
            .section(n, ID_LEN)?
            .as_chunks::<ID_LEN>()
            .0
            .iter()
            .map(|c| {
                let end = c.iter().position(|&b| b == 0).unwrap_or(ID_LEN);
                String::from_utf8_lossy(&c[..end]).into_owned()
            })
            .collect())
    }
}

/// `begin..begin+count` as a checked range inside `len`.
fn range(begin: i32, count: i32, len: usize, what: &str) -> Result<std::ops::Range<usize>, MocError> {
    if begin < 0 || count < 0 {
        return bad(format!("negative {what} range"));
    }
    let (b, c) = (begin as usize, count as usize);
    match b.checked_add(c) {
        Some(e) if e <= len => Ok(b..e),
        _ => bad(format!("{what} range {b}+{c} exceeds {len}")),
    }
}

fn opt_index(v: i32, len: usize, what: &str) -> Result<Option<usize>, MocError> {
    match v {
        v if v < 0 => Ok(None),
        v if (v as usize) < len => Ok(Some(v as usize)),
        v => bad(format!("{what} index {v} out of range {len}")),
    }
}

fn index(v: i32, len: usize, what: &str) -> Result<usize, MocError> {
    opt_index(v, len, what)?.ok_or_else(|| MocError(format!("missing {what} index")))
}

fn pairs(flat: &[f32], at: usize, n: usize, what: &str) -> Result<Vec<[f32; 2]>, MocError> {
    let r = range(at as i32, (n * 2) as i32, flat.len(), what)?;
    Ok(flat[r].as_chunks::<2>().0.to_vec())
}

/// Parents-before-children order; rejects cycles.
pub(crate) fn topo_order(parents: &[Option<usize>], what: &str) -> Result<Vec<usize>, MocError> {
    let mut state = vec![0u8; parents.len()]; // 0 new, 1 visiting, 2 done
    let mut order = Vec::with_capacity(parents.len());
    for start in 0..parents.len() {
        let mut chain = Vec::new();
        let mut cur = Some(start);
        while let Some(i) = cur {
            match state[i] {
                2 => break,
                1 => return bad(format!("{what} parent cycle")),
                _ => {}
            }
            state[i] = 1;
            chain.push(i);
            cur = parents[i];
        }
        for &i in chain.iter().rev() {
            state[i] = 2;
            order.push(i);
        }
    }
    Ok(order)
}

/// Parses a moc3 file.
pub fn parse(buf: &[u8]) -> Result<Moc, MocError> {
    if buf.len() < SECTION_TABLE + 8 || &buf[..4] != b"MOC3" {
        return bad("missing MOC3 header");
    }
    let version = match buf[4] {
        1 => MocVersion::V3_0,
        2 => MocVersion::V3_3,
        3 => MocVersion::V4_0,
        4 => MocVersion::V4_2,
        5 => MocVersion::V5_0,
        v => return bad(format!("unsupported version {v}")),
    };
    let mut s = Src { buf, big: buf[5] != 0, table_end: buf.len(), entry: 0 };
    // The count table follows the section table, which bounds the latter.
    let counts_at = s.u32_at(SECTION_TABLE)? as usize;
    if counts_at < SECTION_TABLE + 8 {
        return bad("count table overlaps section table");
    }
    s.table_end = counts_at.min(buf.len());
    let n_counts = if version >= MocVersion::V4_2 { COUNTS + 2 } else { COUNTS };
    let c: Vec<usize> = s.words(n_counts)?.into_iter().map(|w| u32::from_le_bytes(w) as usize).collect();
    let cv = s.f32s(5)?;
    let canvas = Canvas { pixels_per_unit: cv[0], origin: [cv[1], cv[2]], size: [cv[3], cv[4]] };
    if canvas.pixels_per_unit <= 0.0 {
        return bad("pixels per unit must be positive");
    }
    let (np, nd, nw, nr, nm, npar) = (c[0], c[1], c[2], c[3], c[4], c[5]);

    // Parts.
    s.skip(1);
    let part_ids = s.ids(np)?;
    let part_binding = s.i32s(np)?;
    let part_kf_begin = s.i32s(np)?;
    let part_kf_count = s.i32s(np)?;
    s.skip(1); // visible
    let part_enabled = s.bools(np)?;
    let part_parent = s.i32s(np)?;

    // Deformers.
    s.skip(1);
    let def_ids = s.ids(nd)?;
    s.skip(1); // binding (repeated in the typed tables)
    let def_visible = s.bools(nd)?;
    s.skip(1); // enabled
    let def_part = s.i32s(nd)?;
    let def_parent = s.i32s(nd)?;
    let def_type = s.i32s(nd)?;
    let def_specific = s.i32s(nd)?;

    let warp_binding = s.i32s(nw)?;
    let warp_kf_begin = s.i32s(nw)?;
    let warp_kf_count = s.i32s(nw)?;
    let warp_vertices = s.i32s(nw)?;
    let warp_rows = s.i32s(nw)?;
    let warp_cols = s.i32s(nw)?;

    let rot_binding = s.i32s(nr)?;
    let rot_kf_begin = s.i32s(nr)?;
    let rot_kf_count = s.i32s(nr)?;
    s.skip(1); // base angles

    // Art meshes.
    s.skip(4);
    let mesh_ids = s.ids(nm)?;
    let mesh_binding = s.i32s(nm)?;
    let mesh_kf_begin = s.i32s(nm)?;
    let mesh_kf_count = s.i32s(nm)?;
    s.skip(1); // visible
    let mesh_enabled = s.bools(nm)?;
    let mesh_part = s.i32s(nm)?;
    let mesh_parent = s.i32s(nm)?;
    let mesh_texture = s.i32s(nm)?;
    let mesh_flags = s.u8s(nm)?;
    let mesh_vertices = s.i32s(nm)?;
    let mesh_uv_begin = s.i32s(nm)?;
    let mesh_idx_begin = s.i32s(nm)?;
    let mesh_idx_count = s.i32s(nm)?;
    let mesh_mask_begin = s.i32s(nm)?;
    let mesh_mask_count = s.i32s(nm)?;

    // Parameters.
    s.skip(1);
    let par_ids = s.ids(npar)?;
    let par_max = s.f32s(npar)?;
    let par_min = s.f32s(npar)?;
    let par_def = s.f32s(npar)?;
    let par_repeat = s.bools(npar)?;
    s.skip(1); // decimal places
    let par_pb_begin = s.i32s(npar)?;
    let par_pb_count = s.i32s(npar)?;

    let part_kf_order = s.f32s(c[6])?;
    let warp_kf_opacity = s.f32s(c[7])?;
    let warp_kf_pos = s.i32s(c[7])?;
    let rot_kf_opacity = s.f32s(c[8])?;
    let rot_kf_angle = s.f32s(c[8])?;
    let rot_kf_ox = s.f32s(c[8])?;
    let rot_kf_oy = s.f32s(c[8])?;
    let rot_kf_scale = s.f32s(c[8])?;
    let rot_kf_rx = s.bools(c[8])?;
    let rot_kf_ry = s.bools(c[8])?;
    let mesh_kf_opacity = s.f32s(c[9])?;
    let mesh_kf_order = s.f32s(c[9])?;
    let mesh_kf_pos = s.i32s(c[9])?;
    let positions = s.f32s(c[10])?;
    let kb_indices = s.i32s(c[11])?;
    let kb_begin = s.i32s(c[12])?;
    let kb_count = s.i32s(c[12])?;
    let pb_key_begin = s.i32s(c[13])?;
    let pb_key_count = s.i32s(c[13])?;
    let keys = s.f32s(c[14])?;
    let uvs = s.f32s(c[15])?;
    let tri = s.u16s(c[16])?;
    let mask_list = s.i32s(c[17])?;
    let grp_begin = s.i32s(c[18])?;
    let grp_count = s.i32s(c[18])?;
    s.skip(3); // total counts, max/min draw orders
    let obj_type = s.i32s(c[19])?;
    let obj_index = s.i32s(c[19])?;
    let obj_self = s.i32s(c[19])?;
    s.skip(12); // glue, glue info, glue keyforms
    let warp_quad = if version >= MocVersion::V3_3 { s.bools(nw)? } else { vec![false; nw] };
    let mut colors = None;
    if version >= MocVersion::V4_2 {
        s.skip(2); // deformer keyform colour indices
        let idx = s.i32s(c[9])?;
        let (nmul, nscr) = (c[23], c[24]);
        let mul = [s.f32s(nmul)?, s.f32s(nmul)?, s.f32s(nmul)?];
        let scr = [s.f32s(nscr)?, s.f32s(nscr)?, s.f32s(nscr)?];
        colors = Some((idx, mul, scr));
    }

    // Parameters and the parameter binding -> parameter map.
    let mut pb_owner = vec![None; c[13]];
    let mut parameters = Vec::with_capacity(npar);
    for i in 0..npar {
        let (min, max) = (par_min[i], par_max[i]);
        if min > max {
            return bad(format!("parameter {} has min > max", par_ids[i]));
        }
        for pb in range(par_pb_begin[i], par_pb_count[i], c[13], "parameter binding")? {
            pb_owner[pb] = Some(i);
        }
        parameters.push(Parameter {
            id: par_ids[i].clone(),
            min,
            max,
            default: par_def[i].clamp(min, max),
            repeat: par_repeat[i],
        });
    }

    let mut bindings = Vec::with_capacity(c[12]);
    for b in 0..c[12] {
        let mut axes = Vec::new();
        for &pb in &kb_indices[range(kb_begin[b], kb_count[b], c[11], "keyform binding")?] {
            let pb = index(pb, c[13], "parameter binding")?;
            let parameter = pb_owner[pb].ok_or_else(|| MocError("parameter binding without parameter".into()))?;
            let k = keys[range(pb_key_begin[pb], pb_key_count[pb], keys.len(), "keys")?].to_vec();
            if k.is_empty() || k.windows(2).any(|w| w[0] > w[1]) {
                return bad("parameter keys must be non-empty and ascending");
            }
            axes.push(Axis { parameter, keys: k });
        }
        bindings.push(Binding { axes });
    }
    let nb = bindings.len();
    let check_binding = |b: i32, kf: usize, what: &str| -> Result<usize, MocError> {
        let b = index(b, nb, what)?;
        if bindings[b].keyform_count() != kf {
            return bad(format!("{what} keyform count {kf} does not match its binding"));
        }
        Ok(b)
    };

    let mut parts = Vec::with_capacity(np);
    for i in 0..np {
        let r = range(part_kf_begin[i], part_kf_count[i], part_kf_order.len(), "part keyforms")?;
        parts.push(Part {
            id: part_ids[i].clone(),
            parent: opt_index(part_parent[i], np, "part parent")?,
            binding: check_binding(part_binding[i], r.len(), "part")?,
            draw_orders: part_kf_order[r].to_vec(),
            enabled: part_enabled[i],
        });
    }

    let mut deformers = Vec::with_capacity(nd);
    for i in 0..nd {
        let (binding, kind) = match def_type[i] {
            0 => {
                let w = index(def_specific[i], nw, "warp deformer")?;
                let (rows, cols) = (warp_rows[w], warp_cols[w]);
                if rows <= 0 || cols <= 0 || rows > 1024 || cols > 1024 {
                    return bad("warp grid size out of range");
                }
                let (rows, cols) = (rows as usize, cols as usize);
                let n = (rows + 1) * (cols + 1);
                if warp_vertices[w] as usize != n {
                    return bad("warp vertex count does not match grid");
                }
                let r = range(warp_kf_begin[w], warp_kf_count[w], c[7], "warp keyforms")?;
                let binding = check_binding(warp_binding[w], r.len(), "warp deformer")?;
                let keys = r
                    .map(|k| {
                        Ok(WarpKey {
                            opacity: warp_kf_opacity[k],
                            points: pairs(&positions, warp_kf_pos[k].max(-1) as usize, n, "warp points")?,
                        })
                    })
                    .collect::<Result<_, MocError>>()?;
                (binding, DeformerKind::Warp { rows, cols, quad: warp_quad[w], keys })
            }
            1 => {
                let rd = index(def_specific[i], nr, "rotation deformer")?;
                let r = range(rot_kf_begin[rd], rot_kf_count[rd], c[8], "rotation keyforms")?;
                let binding = check_binding(rot_binding[rd], r.len(), "rotation deformer")?;
                let keys = r
                    .map(|k| RotationKey {
                        opacity: rot_kf_opacity[k],
                        angle: rot_kf_angle[k],
                        origin: [rot_kf_ox[k], rot_kf_oy[k]],
                        scale: rot_kf_scale[k],
                        reflect: [rot_kf_rx[k], rot_kf_ry[k]],
                    })
                    .collect();
                (binding, DeformerKind::Rotation { keys })
            }
            t => return bad(format!("unknown deformer type {t}")),
        };
        deformers.push(Deformer {
            id: def_ids[i].clone(),
            parent: opt_index(def_parent[i], nd, "deformer parent")?,
            part: opt_index(def_part[i], np, "deformer part")?,
            binding,
            visible: def_visible[i],
            kind,
        });
    }

    let mut meshes = Vec::with_capacity(nm);
    for i in 0..nm {
        let nv = usize::try_from(mesh_vertices[i]).map_err(|_| MocError("negative vertex count".into()))?;
        let indices = tri[range(mesh_idx_begin[i], mesh_idx_count[i], tri.len(), "indices")?].to_vec();
        if indices.len() % 3 != 0 || indices.iter().any(|&v| v as usize >= nv) {
            return bad(format!("art mesh {} has bad triangle indices", mesh_ids[i]));
        }
        let masks = mask_list[range(mesh_mask_begin[i], mesh_mask_count[i], mask_list.len(), "masks")?]
            .iter()
            .filter_map(|&m| opt_index(m, nm, "mask").transpose())
            .collect::<Result<Vec<_>, _>>()?;
        let r = range(mesh_kf_begin[i], mesh_kf_count[i], c[9], "art mesh keyforms")?;
        let binding = check_binding(mesh_binding[i], r.len(), "art mesh")?;
        let keys = r
            .map(|k| {
                let (mut multiply, mut screen) = ([1.0; 3], [0.0; 3]);
                if let Some((idx, mul, scr)) = &colors {
                    let ci = index(idx[k], mul[0].len().min(scr[0].len()), "keyform colour")?;
                    multiply = [mul[0][ci], mul[1][ci], mul[2][ci]];
                    screen = [scr[0][ci], scr[1][ci], scr[2][ci]];
                }
                Ok(MeshKey {
                    opacity: mesh_kf_opacity[k],
                    draw_order: mesh_kf_order[k],
                    positions: pairs(&positions, mesh_kf_pos[k].max(-1) as usize, nv, "mesh positions")?,
                    multiply,
                    screen,
                })
            })
            .collect::<Result<_, MocError>>()?;
        let flags = mesh_flags[i];
        meshes.push(ArtMesh {
            id: mesh_ids[i].clone(),
            parent: opt_index(mesh_parent[i], nd, "mesh deformer")?,
            part: opt_index(mesh_part[i], np, "mesh part")?,
            binding,
            texture: usize::try_from(mesh_texture[i]).map_err(|_| MocError("negative texture index".into()))?,
            blend: match flags & 3 {
                1 => BlendMode::Additive,
                2 => BlendMode::Multiplicative,
                _ => BlendMode::Normal,
            },
            double_sided: flags & 4 != 0,
            inverted_mask: flags & 8 != 0,
            enabled: mesh_enabled[i],
            uvs: pairs(&uvs, mesh_uv_begin[i].max(-1) as usize, nv, "uvs")?,
            indices,
            masks,
            keys,
        });
    }

    let mut draw_groups = Vec::with_capacity(c[18]);
    for g in 0..c[18] {
        let items = range(grp_begin[g], grp_count[g], c[19], "draw group objects")?
            .map(|o| match obj_type[o] {
                0 => Ok(DrawItem::Mesh(index(obj_index[o], nm, "draw mesh")?)),
                1 => Ok(DrawItem::Part {
                    part: index(obj_index[o], np, "draw part")?,
                    group: opt_index(obj_self[o], c[18], "draw group")?,
                }),
                t => bad(format!("unknown draw object type {t}")),
            })
            .collect::<Result<_, _>>()?;
        draw_groups.push(items);
    }

    let deformer_order = topo_order(&deformers.iter().map(|d| d.parent).collect::<Vec<_>>(), "deformer")?;
    let part_order = topo_order(&parts.iter().map(|p| p.parent).collect::<Vec<_>>(), "part")?;
    Ok(Moc {
        version,
        canvas,
        parameters,
        parts,
        deformers,
        meshes,
        bindings,
        draw_groups,
        deformer_order,
        part_order,
    })
}
