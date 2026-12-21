//! A tiny synthetic Live2D model for tests and live runs: there is no real model on this
//! machine, so a minimal moc3 writer and PNG encoder (the approach of wf-live2d's own tests)
//! build one. Run `cargo test -p wallpaper-frame write_live2d_fixture -- --ignored` with
//! `WF_LIVE2D_FIXTURE` set to a folder to keep a copy for trying the app.
#![allow(dead_code)]

use std::path::{Path, PathBuf};

// ------------------------------------------------------------ moc3 writer

/// Knobs for the synthetic model.
struct Synth {
    version: u8,
    big_endian: bool,
    deformer_parents: [i32; 2],
    pixels_per_unit: f32,
}

impl Default for Synth {
    fn default() -> Self {
        Synth { version: 4, big_endian: false, deformer_parents: [-1, 0], pixels_per_unit: 100.0 }
    }
}

struct Writer {
    be: bool,
    sections: Vec<Vec<u8>>,
}

impl Writer {
    fn raw(&mut self, b: Vec<u8>) {
        self.sections.push(b);
    }
    fn skip(&mut self, n: usize) {
        for _ in 0..n {
            self.sections.push(Vec::new());
        }
    }
    fn word(&self, w: [u8; 4]) -> [u8; 4] {
        let mut w = w;
        if self.be {
            w.reverse();
        }
        w
    }
    fn f(&mut self, v: &[f32]) {
        let b = v.iter().flat_map(|x| self.word(x.to_le_bytes())).collect();
        self.raw(b);
    }
    fn i(&mut self, v: &[i32]) {
        let b = v.iter().flat_map(|x| self.word(x.to_le_bytes())).collect();
        self.raw(b);
    }
    fn h(&mut self, v: &[u16]) {
        let b = v.iter().flat_map(|x| if self.be { x.to_be_bytes() } else { x.to_le_bytes() }).collect();
        self.raw(b);
    }
    fn ids(&mut self, v: &[&str]) {
        let mut b = Vec::new();
        for s in v {
            let mut id = [0u8; 64];
            id[..s.len()].copy_from_slice(s.as_bytes());
            b.extend_from_slice(&id);
        }
        self.raw(b);
    }

    fn finish(self, version: u8) -> Vec<u8> {
        let mut out = vec![0u8; 64];
        out[..4].copy_from_slice(b"MOC3");
        out[4] = version;
        out[5] = self.be as u8;
        let table_at = out.len();
        out.resize(table_at + self.sections.len() * 4, 0);
        for (k, s) in self.sections.iter().enumerate() {
            if s.is_empty() {
                continue;
            }
            while !out.len().is_multiple_of(64) {
                out.push(0);
            }
            let at = (out.len() as u32).to_le_bytes();
            let at = if self.be { (out.len() as u32).to_be_bytes() } else { at };
            out[table_at + k * 4..table_at + k * 4 + 4].copy_from_slice(&at);
            out.extend_from_slice(s);
        }
        out
    }
}

/// Model: canvas 200×200 px (origin centre, 100 px/unit), parameters
/// AngleX/EyeLOpen/HairFront/Breath/AngleY, a warp deformer (moved by AngleX)
/// with a rotation deformer child (turned by AngleX), mesh "ArtBody" under
/// the warp and mesh "ArtFace" under the rotation, masked by ArtBody.
fn synth_moc(s: &Synth) -> Vec<u8> {
    let mut w = Writer { be: s.big_endian, sections: Vec::new() };
    let v42 = s.version >= 4;
    let mut counts = vec![3, 2, 1, 1, 2, 5, 3, 3, 2, 3, 48, 3, 4, 3, 7, 16, 12, 1, 1, 2, 0, 0, 0];
    if v42 {
        counts.extend([1, 1]);
    }
    w.i(&counts);
    w.f(&[s.pixels_per_unit, 100.0, 100.0, 200.0, 200.0]);
    // parts
    w.skip(1);
    w.ids(&["PartCore", "PartArmA", "PartArmB"]);
    w.i(&[0, 0, 0]);
    w.i(&[0, 1, 2]);
    w.i(&[1, 1, 1]);
    w.i(&[1, 1, 1]);
    w.i(&[1, 1, 1]);
    w.i(&[-1, 0, 0]);
    // deformers
    w.skip(1);
    w.ids(&["WarpBody", "RotHead"]);
    w.i(&[1, 2]);
    w.i(&[1, 1]);
    w.i(&[1, 1]);
    w.i(&[0, 0]);
    w.i(&s.deformer_parents);
    w.i(&[0, 1]);
    w.i(&[0, 0]);
    // warp
    w.i(&[1]);
    w.i(&[0]);
    w.i(&[3]);
    w.i(&[4]);
    w.i(&[1]);
    w.i(&[1]);
    // rotation
    w.i(&[2]);
    w.i(&[0]);
    w.i(&[2]);
    w.f(&[0.0]);
    // art meshes
    w.skip(4);
    w.ids(&["ArtBody", "ArtFace"]);
    w.i(&[0, 3]);
    w.i(&[0, 1]);
    w.i(&[1, 2]);
    w.i(&[1, 1]);
    w.i(&[1, 1]);
    w.i(&[0, 0]);
    w.i(&[0, 1]);
    w.i(&[0, 1]);
    w.raw(vec![0, 0]); // flags
    w.i(&[4, 4]);
    w.i(&[0, 8]);
    w.i(&[0, 6]);
    w.i(&[6, 6]);
    w.i(&[0, 0]);
    w.i(&[0, 1]);
    // parameters
    w.skip(1);
    w.ids(&["ParamAngleX", "ParamEyeLOpen", "ParamHairFront", "ParamBreath", "ParamAngleY"]);
    w.f(&[30.0, 1.0, 1.0, 1.0, 30.0]);
    w.f(&[-30.0, 0.0, -1.0, 0.0, -30.0]);
    w.f(&[0.0, 1.0, 0.0, 0.0, 0.0]);
    w.i(&[0; 5]);
    w.i(&[1; 5]);
    w.i(&[0, 2, 3, 3, 3]);
    w.i(&[2, 1, 0, 0, 0]);
    // part keyforms
    w.f(&[500.0, 500.0, 500.0]);
    // warp keyforms
    w.f(&[1.0, 1.0, 1.0]);
    w.i(&[0, 8, 16]);
    // rotation keyforms
    w.f(&[1.0, 1.0]);
    w.f(&[-10.0, 10.0]);
    w.f(&[0.5, 0.5]);
    w.f(&[0.5, 0.5]);
    w.f(&[1.0, 1.0]);
    w.i(&[0, 0]);
    w.i(&[0, 0]);
    // art mesh keyforms: body, face closed, face open
    w.f(&[1.0, 1.0, 1.0]);
    w.f(&[500.0, 600.0, 600.0]);
    w.i(&[24, 32, 40]);
    // keyform positions
    let mut pos = Vec::new();
    for shift in [-40.0, 0.0, 40.0] {
        pos.extend([20.0 + shift, 20.0, 180.0 + shift, 20.0, 20.0 + shift, 180.0, 180.0 + shift, 180.0]);
    }
    pos.extend([0.25, 0.25, 0.75, 0.25, 0.25, 0.75, 0.75, 0.75]);
    pos.extend([-60.0, -5.0, 60.0, -5.0, -60.0, 5.0, 60.0, 5.0]);
    pos.extend([-60.0, -20.0, 60.0, -20.0, -60.0, 20.0, 60.0, 20.0]);
    w.f(&pos);
    w.i(&[0, 1, 2]); // keyform binding -> parameter binding indices
    w.i(&[0, 0, 1, 2]);
    w.i(&[0, 1, 1, 1]);
    w.i(&[0, 3, 5]); // parameter binding -> keys
    w.i(&[3, 2, 2]);
    w.f(&[-30.0, 0.0, 30.0, -30.0, 30.0, 0.0, 1.0]);
    let uv = [0.0, 1.0, 1.0, 1.0, 0.0, 0.0, 1.0, 0.0];
    w.f(&[uv, uv].concat());
    w.h(&[0, 1, 2, 1, 3, 2, 0, 1, 2, 1, 3, 2]);
    w.i(&[0]); // masks
    w.i(&[0]); // draw group
    w.i(&[2]);
    w.skip(3);
    w.i(&[0, 0]); // group objects: face listed first, sorted by draw order
    w.i(&[1, 0]);
    w.i(&[-1, -1]);
    w.skip(12);
    if s.version >= 2 {
        w.i(&[1]); // bilinear warp
    }
    if v42 {
        w.skip(2);
        w.i(&[0, 0, 0]);
        for v in [1.0, 1.0, 1.0, 0.0, 0.0, 0.0] {
            w.f(&[v]);
        }
    }
    w.finish(s.version)
}

// -------------------------------------------------------------- PNG writer

fn crc32(data: &[u8]) -> u32 {
    let mut c = !0u32;
    for &b in data {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
        }
    }
    !c
}

/// Uncompressed (stored-deflate) RGBA PNG.
fn png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut raw = Vec::new();
    for row in rgba.chunks(w as usize * 4) {
        raw.push(0);
        raw.extend_from_slice(row);
    }
    let mut z = vec![0x78, 0x01];
    let chunks: Vec<&[u8]> = raw.chunks(65_535).collect();
    for (i, c) in chunks.iter().enumerate() {
        z.push((i + 1 == chunks.len()) as u8);
        z.extend_from_slice(&(c.len() as u16).to_le_bytes());
        z.extend_from_slice(&(!(c.len() as u16)).to_le_bytes());
        z.extend_from_slice(c);
    }
    let (mut a, mut b) = (1u32, 0u32);
    for &x in &raw {
        a = (a + x as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    z.extend_from_slice(&((b << 16) | a).to_be_bytes());
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    let mut chunk = |kind: &[u8], data: &[u8]| {
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        let mut body = kind.to_vec();
        body.extend_from_slice(data);
        out.extend_from_slice(&body);
        out.extend_from_slice(&crc32(&body).to_be_bytes());
    };
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&w.to_be_bytes());
    ihdr.extend_from_slice(&h.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    chunk(b"IHDR", &ihdr);
    chunk(b"IDAT", &z);
    chunk(b"IEND", &[]);
    out
}

fn solid(r: u8, g: u8, b: u8, a: u8) -> Vec<u8> {
    png(2, 2, &[r, g, b, a].repeat(4))
}

/// Writes the model (red body, blue face masked by the body, an idle sway) into `dir`.
pub fn write(dir: &Path) -> PathBuf {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    let files: [(&str, Vec<u8>); 5] = [
        ("m.moc3", synth_moc(&Synth::default())),
        ("body.png", solid(255, 0, 0, 255)),
        ("face.png", solid(0, 0, 255, 255)),
        (
            "idle.motion3.json",
            br#"{"Version":3,"Meta":{"Duration":2,"Loop":true},"Curves":[{"Target":"Parameter","Id":"ParamAngleX","Segments":[0,-30,0,1,30,0,2,-30]}]}"#.to_vec(),
        ),
        (
            "m.model3.json",
            br#"{"Version":3,"FileReferences":{"Moc":"m.moc3","Textures":["body.png","face.png"],"Motions":{"Idle":[{"File":"idle.motion3.json"}]}},"Groups":[{"Target":"Parameter","Name":"EyeBlink","Ids":["ParamEyeLOpen"]}],"HitAreas":[{"Id":"ArtBody","Name":"Body"}]}"#.to_vec(),
        ),
    ];
    for (name, bytes) in files {
        std::fs::write(dir.join(name), bytes).unwrap();
    }
    dir.to_path_buf()
}

#[test]
#[ignore = "writes a model for live runs"]
fn write_live2d_fixture() {
    let dir = std::env::var_os("WF_LIVE2D_FIXTURE").expect("set WF_LIVE2D_FIXTURE to a folder");
    write(Path::new(&dir));
}
