//! Renders a scene wallpaper to PNG files.
//!
//! `cargo run -p wf-render --example render_scene -- <wallpaper folder|scene.pkg> <out.png> [width height] [seconds] [frames]`
//! With several frames, `out.png` becomes `out-0.png`, `out-1.png`, ... spaced 1/30 s apart.
//! Further `key=value` arguments set wallpaper settings (values parse as JSON, else text);
//!

use std::time::Instant;
use wf_render::{FrameInputs, LoadOptions, SceneRenderer};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() < 2 {
        eprintln!("usage: render_scene <wallpaper> <out.png> [width height] [seconds] [frames]");
        std::process::exit(2);
    }
    let num = |i: usize, d: f32| args.get(i).and_then(|s| s.parse().ok()).unwrap_or(d);
    let (w, h) = (num(2, 1280.0) as u32, num(3, 720.0) as u32);
    let (seconds, frames) = (num(4, 0.0), num(5, 1.0) as usize);
    let (device, _) = wf_render::create_device().expect("Direct3D 11 device");
    let t = Instant::now();
    let mut user = wf_library::Manifest::load(args[0].as_ref()).map(|m| wf_scene::UserValues::from_manifest(&m)).unwrap_or_default();
    for kv in args.iter().skip(6) {
        let Some((k, v)) = kv.split_once('=') else { continue };
        user.set(k, serde_json::from_str(v).unwrap_or_else(|_| serde_json::Value::String(v.into())));
    }
    let opts = LoadOptions { width: w, height: h, user_values: Some(user), ..Default::default() };
    let mut r = match SceneRenderer::load(&device, args[0].as_ref(), opts) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("load failed: {e}");
            std::process::exit(1);
        }
    };
    eprintln!("loaded in {:.0} ms: {:#?}", t.elapsed().as_secs_f64() * 1000.0, r.report());
    r.update(seconds, &FrameInputs { cursor: Some([0.5, 0.5]), ..Default::default() });
    for i in 0..frames.max(1) {
        if i > 0 {
            r.update(1.0 / 30.0, &FrameInputs::default());
        }
        let t = Instant::now();
        let img = r.capture().expect("render");
        eprintln!("frame {i}: {:.2} ms", t.elapsed().as_secs_f64() * 1000.0);
        let out = if frames > 1 { args[1].replace(".png", &format!("-{i}.png")) } else { args[1].clone() };
        img.save_png(&out).expect("write png");
    }
}
