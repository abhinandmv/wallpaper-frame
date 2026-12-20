//! Turns parameter values into deformed meshes.

use crate::moc::{Binding, DeformerKind, DrawItem, Moc};

/// One evaluated frame of a model. Positions are in model units (y up).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Snapshot {
    /// Deformed vertices per art mesh.
    pub positions: Vec<Vec<[f32; 2]>>,
    /// Final opacity per art mesh (keyform × deformers × parts).
    pub opacity: Vec<f32>,
    /// Multiply colour per art mesh.
    pub multiply: Vec<[f32; 3]>,
    /// Screen colour per art mesh.
    pub screen: Vec<[f32; 3]>,
    /// Interpolated draw order per art mesh.
    pub draw_order: Vec<f32>,
    /// Art mesh indices back to front.
    pub order: Vec<usize>,
}

/// Keyform indices and weights for a binding at the given parameter values.
pub(crate) fn keyform_weights(binding: &Binding, params: &[f32]) -> Vec<(usize, f32)> {
    let mut out = vec![(0usize, 1.0f32)];
    let mut stride = 1;
    for axis in &binding.axes {
        let k = &axis.keys;
        let v = params.get(axis.parameter).copied().unwrap_or(0.0);
        let (i, t) = if k.len() == 1 || v <= k[0] {
            (0, 0.0)
        } else if v >= k[k.len() - 1] {
            (k.len() - 1, 0.0)
        } else {
            let i = k.partition_point(|&x| x <= v) - 1;
            let span = k[i + 1] - k[i];
            (i, if span > 0.0 { (v - k[i]) / span } else { 0.0 })
        };
        let mut next = Vec::with_capacity(out.len() * 2);
        for &(idx, w) in &out {
            next.push((idx + i * stride, w * (1.0 - t)));
            if t > 0.0 {
                next.push((idx + (i + 1) * stride, w * t));
            }
        }
        out = next;
        stride *= k.len();
    }
    out
}

fn mix<T>(w: &[(usize, f32)], f: impl Fn(usize) -> T) -> T
where
    T: Copy + Default + std::ops::Add<Output = T> + std::ops::Mul<f32, Output = T>,
{
    w.iter().fold(T::default(), |acc, &(i, wt)| acc + f(i) * wt)
}

fn mix2(w: &[(usize, f32)], f: impl Fn(usize) -> [f32; 2]) -> [f32; 2] {
    [mix(w, |i| f(i)[0]), mix(w, |i| f(i)[1])]
}

/// A deformer's evaluated mapping from child space to canvas pixels.
#[derive(Clone, Debug)]
enum Space {
    Canvas,
    Grid { rows: usize, cols: usize, quad: bool, pts: Vec<[f32; 2]> },
    /// 2x3 affine `[a, b, c, d, tx, ty]`: `x' = a x + c y + tx`.
    Affine([f32; 6]),
}

impl Space {
    fn map(&self, p: [f32; 2]) -> [f32; 2] {
        match self {
            Space::Canvas => p,
            Space::Affine(m) => [m[0] * p[0] + m[2] * p[1] + m[4], m[1] * p[0] + m[3] * p[1] + m[5]],
            Space::Grid { rows, cols, quad, pts } => {
                // Clamp to the edge cell; fractions outside [0,1] extrapolate linearly.
                let gx = p[0] * *cols as f32;
                let gy = p[1] * *rows as f32;
                let cx = (gx.floor().max(0.0) as usize).min(cols - 1);
                let cy = (gy.floor().max(0.0) as usize).min(rows - 1);
                let (fx, fy) = (gx - cx as f32, gy - cy as f32);
                let at = |x: usize, y: usize| pts[y * (cols + 1) + x];
                let (p00, p10, p01, p11) = (at(cx, cy), at(cx + 1, cy), at(cx, cy + 1), at(cx + 1, cy + 1));
                let inside = (0.0..=1.0).contains(&fx) && (0.0..=1.0).contains(&fy);
                let lerp = |a: [f32; 2], b: [f32; 2], c: [f32; 2], u: f32, v: f32| {
                    [a[0] + (b[0] - a[0]) * u + (c[0] - a[0]) * v, a[1] + (b[1] - a[1]) * u + (c[1] - a[1]) * v]
                };
                if *quad || !inside {
                    let top = [p00[0] + (p10[0] - p00[0]) * fx, p00[1] + (p10[1] - p00[1]) * fx];
                    let bot = [p01[0] + (p11[0] - p01[0]) * fx, p01[1] + (p11[1] - p01[1]) * fx];
                    [top[0] + (bot[0] - top[0]) * fy, top[1] + (bot[1] - top[1]) * fy]
                } else if fx + fy <= 1.0 {
                    lerp(p00, p10, p01, fx, fy)
                } else {
                    lerp(p11, p01, p10, 1.0 - fx, 1.0 - fy)
                }
            }
        }
    }
}

fn affine_mul(a: [f32; 6], b: [f32; 6]) -> [f32; 6] {
    [
        a[0] * b[0] + a[2] * b[1],
        a[1] * b[0] + a[3] * b[1],
        a[0] * b[2] + a[2] * b[3],
        a[1] * b[2] + a[3] * b[3],
        a[0] * b[4] + a[2] * b[5] + a[4],
        a[1] * b[4] + a[3] * b[5] + a[5],
    ]
}

fn rigid(origin: [f32; 2], degrees: f32, scale: f32, reflect: [bool; 2]) -> [f32; 6] {
    let (s, c) = degrees.to_radians().sin_cos();
    let fx = if reflect[0] { -scale } else { scale };
    let fy = if reflect[1] { -scale } else { scale };
    [c * fx, s * fx, -s * fy, c * fy, origin[0], origin[1]]
}

/// Evaluates the model. `part_opacity` holds the runtime opacity of each part
/// (pose); missing entries count as 1.
pub fn evaluate(moc: &Moc, params: &[f32], part_opacity: &[f32]) -> Snapshot {
    let weights: Vec<_> = moc.bindings.iter().map(|b| keyform_weights(b, params)).collect();

    let mut part_alpha = vec![1.0f32; moc.parts.len()];
    for &p in &moc.part_order {
        let part = &moc.parts[p];
        let own = part_opacity.get(p).copied().unwrap_or(1.0) * if part.enabled { 1.0 } else { 0.0 };
        part_alpha[p] = own * part.parent.map_or(1.0, |q| part_alpha[q]);
    }

    let mut spaces = vec![Space::Canvas; moc.deformers.len()];
    let mut def_alpha = vec![1.0f32; moc.deformers.len()];
    for &d in &moc.deformer_order {
        let def = &moc.deformers[d];
        let w = &weights[def.binding];
        let parent = def.parent.map_or(&Space::Canvas, |p| &spaces[p]);
        let inherited = def.parent.map_or(1.0, |p| def_alpha[p]) * if def.visible { 1.0 } else { 0.0 };
        let (space, opacity) = match &def.kind {
            DeformerKind::Warp { rows, cols, quad, keys } => {
                let pts = (0..keys[0].points.len()).map(|v| parent.map(mix2(w, |k| keys[k].points[v]))).collect();
                (Space::Grid { rows: *rows, cols: *cols, quad: *quad, pts }, mix(w, |k| keys[k].opacity))
            }
            DeformerKind::Rotation { keys } => {
                let origin = mix2(w, |k| keys[k].origin);
                let angle = mix(w, |k| keys[k].angle);
                let scale = mix(w, |k| keys[k].scale);
                let dominant = w.iter().max_by(|a, b| a.1.total_cmp(&b.1)).map_or(0, |x| x.0);
                let reflect = keys[dominant].reflect;
                let m = match parent {
                    Space::Canvas => rigid(origin, angle, scale, reflect),
                    Space::Affine(pm) => affine_mul(*pm, rigid(origin, angle, scale, reflect)),
                    Space::Grid { .. } => {
                        // Follow the grid's local rotation at the origin, keep pixel scale.
                        let eps = 0.01;
                        let o = parent.map(origin);
                        let up = parent.map([origin[0], origin[1] - eps]);
                        let turn = (up[0] - o[0]).atan2(-(up[1] - o[1])).to_degrees();
                        rigid(o, angle + turn, scale, reflect)
                    }
                };
                (Space::Affine(m), mix(w, |k| keys[k].opacity))
            }
        };
        spaces[d] = space;
        def_alpha[d] = opacity * inherited * def.part.map_or(1.0, |p| part_alpha[p]);
    }

    let c = moc.canvas;
    let to_model = |p: [f32; 2]| {
        [(p[0] - c.origin[0]) / c.pixels_per_unit, (c.origin[1] - p[1]) / c.pixels_per_unit]
    };
    let n = moc.meshes.len();
    let mut snap = Snapshot {
        positions: Vec::with_capacity(n),
        opacity: Vec::with_capacity(n),
        multiply: Vec::with_capacity(n),
        screen: Vec::with_capacity(n),
        draw_order: Vec::with_capacity(n),
        order: Vec::with_capacity(n),
    };
    for mesh in &moc.meshes {
        let w = &weights[mesh.binding];
        let space = mesh.parent.map_or(&Space::Canvas, |p| &spaces[p]);
        let keys = &mesh.keys;
        snap.positions.push(
            (0..mesh.uvs.len()).map(|v| to_model(space.map(mix2(w, |k| keys[k].positions[v])))).collect(),
        );
        let alpha = mix(w, |k| keys[k].opacity)
            * mesh.parent.map_or(1.0, |p| def_alpha[p])
            * mesh.part.map_or(1.0, |p| part_alpha[p])
            * if mesh.enabled { 1.0 } else { 0.0 };
        snap.opacity.push(alpha.clamp(0.0, 1.0));
        snap.multiply.push([0, 1, 2].map(|ch| mix(w, |k| keys[k].multiply[ch])));
        snap.screen.push([0, 1, 2].map(|ch| mix(w, |k| keys[k].screen[ch])));
        snap.draw_order.push(mix(w, |k| keys[k].draw_order));
    }

    if moc.draw_groups.is_empty() {
        snap.order = (0..n).collect();
        snap.order.sort_by(|&a, &b| snap.draw_order[a].total_cmp(&snap.draw_order[b]));
    } else {
        let part_order: Vec<f32> =
            moc.parts.iter().map(|p| mix(&weights[p.binding], |k| p.draw_orders[k])).collect();
        let mut visited = vec![false; moc.draw_groups.len()];
        emit_group(moc, 0, &snap.draw_order, &part_order, &mut visited, &mut snap.order);
    }
    snap
}

fn emit_group(moc: &Moc, g: usize, mesh_order: &[f32], part_order: &[f32], visited: &mut [bool], out: &mut Vec<usize>) {
    if visited[g] {
        return; // malformed self-referencing groups
    }
    visited[g] = true;
    let mut items = moc.draw_groups[g].clone();
    let key = |it: &DrawItem| match *it {
        DrawItem::Mesh(m) => mesh_order[m],
        DrawItem::Part { part, .. } => part_order[part],
    };
    items.sort_by(|a, b| key(a).total_cmp(&key(b)));
    for it in items {
        match it {
            DrawItem::Mesh(m) => out.push(m),
            DrawItem::Part { group: Some(cg), .. } => emit_group(moc, cg, mesh_order, part_order, visited, out),
            DrawItem::Part { group: None, .. } => {}
        }
    }
}

/// True when `p` lies inside any triangle of the mesh.
pub fn point_in_mesh(positions: &[[f32; 2]], indices: &[u16], p: [f32; 2]) -> bool {
    indices.as_chunks::<3>().0.iter().any(|t| {
        let [a, b, c] = t.map(|i| positions[i as usize]);
        let side = |u: [f32; 2], v: [f32; 2]| (v[0] - u[0]) * (p[1] - u[1]) - (v[1] - u[1]) * (p[0] - u[0]);
        let (d1, d2, d3) = (side(a, b), side(b, c), side(c, a));
        let neg = d1 < 0.0 || d2 < 0.0 || d3 < 0.0;
        let pos = d1 > 0.0 || d2 > 0.0 || d3 > 0.0;
        !(neg && pos)
    })
}
