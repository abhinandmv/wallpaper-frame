//! Tiny hand-built scenes rendered offscreen; pixel colours are asserted.

use wf_render::{FrameInputs, LoadOptions, ParticleInstance, ParticleRequest, ParticleSimulator, Rgba, SceneRenderer, compare};
use wf_scene::UserValues;

fn tex(w: u32, h: u32, pixels: &[u8], frames: &[(u32, f32, [f32; 6])]) -> Vec<u8> {
    let mut o = b"TEXV0005\0TEXI0001\0".to_vec();
    for v in [0u32, 0, w, h, w, h, 0] {
        o.extend(v.to_le_bytes());
    }
    o.extend(b"TEXB0003\0");
    o.extend(1u32.to_le_bytes());
    o.extend((-1i32).to_le_bytes());
    o.extend(1u32.to_le_bytes());
    for v in [w, h, 0, 0, pixels.len() as u32] {
        o.extend(v.to_le_bytes());
    }
    o.extend(pixels);
    if !frames.is_empty() {
        o.extend(b"TEXS0003\0");
        for v in [frames.len() as u32, w, h] {
            o.extend(v.to_le_bytes());
        }
        for (image, secs, r) in frames {
            o.extend(image.to_le_bytes());
            o.extend(secs.to_le_bytes());
            for x in r {
                o.extend(x.to_le_bytes());
            }
        }
    }
    o
}

fn solid(w: u32, h: u32, c: [u8; 4]) -> Vec<u8> {
    tex(w, h, &c.repeat((w * h) as usize), &[])
}

const VS: &str = "
// [COMBO] {\"combo\":\"SPRITESHEET\",\"default\":0}
uniform mat4 g_ModelViewProjectionMatrix;
uniform vec4 g_Texture0Rotation;
uniform vec2 g_Texture0Translation;
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
    gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix);
#if SPRITESHEET
    v_TexCoord = g_Texture0Translation + a_TexCoord.x * g_Texture0Rotation.xy + a_TexCoord.y * g_Texture0Rotation.zw;
#else
    v_TexCoord = a_TexCoord;
#endif
}
";

const FS: &str = "
uniform sampler2D g_Texture0;
uniform float g_UserAlpha; // {\"material\":\"alpha\",\"default\":1}
uniform vec3 g_Tint; // {\"material\":\"tint\",\"default\":\"1 1 1\"}
varying vec2 v_TexCoord;
void main() {
    vec4 c = texSample2D(g_Texture0, v_TexCoord);
    gl_FragColor = vec4(c.rgb * g_Tint, c.a * g_UserAlpha);
}
";

struct Pkg(Vec<(String, Vec<u8>)>);

impl Pkg {
    fn new(scene: &str) -> Pkg {
        Pkg(vec![("scene.json".into(), scene.as_bytes().to_vec()), ("shaders/img.vert".into(), VS.into()), ("shaders/img.frag".into(), FS.into())])
    }
    fn add(mut self, name: &str, body: impl Into<Vec<u8>>) -> Pkg {
        self.0.push((name.into(), body.into()));
        self
    }
    /// models/<n>.json → materials/<n>.json (shader img, given blending) → materials/<n>.tex
    fn layer(self, n: &str, blending: &str, texture: Vec<u8>) -> Pkg {
        self.add(&format!("models/{n}.json"), format!(r#"{{"material":"materials/{n}.json"}}"#))
            .add(&format!("materials/{n}.json"), format!(r#"{{"passes":[{{"shader":"img","blending":"{blending}","textures":["{n}"]}}]}}"#))
            .add(&format!("materials/{n}.tex"), texture)
    }
    fn load(self, w: u32, h: u32, user: Option<UserValues>) -> SceneRenderer {
        self.load_with(w, h, user, |_| {})
    }
    fn load_with(self, w: u32, h: u32, user: Option<UserValues>, tweak: impl FnOnce(&mut LoadOptions)) -> SceneRenderer {
        let mut b = wf_pkg::ArchiveBuilder::new();
        for (n, d) in self.0 {
            b = b.file(&n, d);
        }
        let archive = wf_pkg::Archive::parse(b.build(2)).unwrap();
        let (device, _) = wf_render::create_device().unwrap();
        let opts = LoadOptions {
            width: w,
            height: h,
            user_values: user,
            no_stock_assets: true,
            shader_cache_dir: Some(std::env::temp_dir().join("wf-render-test-shaders")),
            ..Default::default()
        };
        let mut opts = opts;
        tweak(&mut opts);
        let r = SceneRenderer::load_archive(&device, archive, opts).unwrap();
        assert!(r.report().skipped.is_empty(), "{:?}", r.report());
        r
    }
}

fn near(px: [u8; 4], want: [u8; 3], tol: i32) -> bool {
    (0..3).all(|i| (i32::from(px[i]) - i32::from(want[i])).abs() <= tol)
}

fn at(img: &Rgba, x: u32, y: u32) -> [u8; 4] {
    img.pixel(x, y)
}

fn ortho(w: u32, h: u32, objects: &str) -> String {
    format!(r#"{{"general":{{"orthogonalprojection":{{"width":{w},"height":{h}}},"clearcolor":"0 0 0"}},"objects":[{objects}]}}"#)
}

#[test]
fn single_textured_layer_and_translucent_overlay() {
    // a blue backdrop with a quarter-opaque yellow card on its left third
    let scene = ortho(
        48,
        48,
        r#"{"id":10,"name":"Backdrop","image":"models/back.json","origin":"24 24 0","size":"48 48"},
           {"id":11,"name":"Card","image":"models/card.json","origin":"14 30 0","size":"20 12","alpha":0.25}"#,
    );
    let mut r = Pkg::new(&scene)
        .layer("back", "normal", solid(2, 2, [30, 60, 180, 255]))
        .layer("card", "translucent", solid(2, 2, [240, 220, 0, 255]))
        .load(48, 48, None);
    assert_eq!(r.report().image_layers, 2);
    let img = r.capture().unwrap();
    assert!(near(at(&img, 40, 40), [30, 60, 180], 3), "backdrop: {:?}", at(&img, 40, 40));
    // card centre: y=30 up from the bottom is row 18; 0.25·card + 0.75·backdrop
    assert!(near(at(&img, 14, 18), [83, 100, 135], 3), "card: {:?}", at(&img, 14, 18));
    // card spans rows 12..24 and columns 4..24
    assert!(near(at(&img, 14, 9), [30, 60, 180], 3) && near(at(&img, 27, 18), [30, 60, 180], 3));
}

#[test]
fn blend_modes_combine_with_what_is_below() {
    let scene = ortho(
        30,
        10,
        r#"{"id":1,"name":"BG","image":"models/bg.json","origin":"15 5 0","size":"30 10"},
           {"id":2,"name":"Add","image":"models/add.json","origin":"5 5 0","size":"10 10"},
           {"id":3,"name":"Mul","image":"models/mul.json","origin":"15 5 0","size":"10 10"},
           {"id":4,"name":"Scr","image":"models/scr.json","origin":"25 5 0","size":"10 10"}"#,
    );
    let mut r = Pkg::new(&scene)
        .layer("bg", "normal", solid(2, 2, [100, 100, 100, 255]))
        .layer("add", "additive", solid(2, 2, [100, 0, 0, 255]))
        .layer("mul", "multiply", solid(2, 2, [128, 255, 0, 255]))
        .layer("scr", "screen", solid(2, 2, [128, 128, 128, 255]))
        .load(30, 10, None);
    let img = r.capture().unwrap();
    assert!(near(at(&img, 5, 5), [200, 100, 100], 3), "additive {:?}", at(&img, 5, 5));
    assert!(near(at(&img, 15, 5), [50, 100, 0], 3), "multiply {:?}", at(&img, 15, 5));
    // screen: 1-(1-a)(1-b) = 1 - (155/255)(127/255) → ≈ 178
    assert!(near(at(&img, 25, 5), [178, 178, 178], 4), "screen {:?}", at(&img, 25, 5));
}

#[test]
fn two_pass_effect_ping_pongs_and_animates() {
    // pass 1 lifts green by `lift·|cos(time)|` into a quarter-size buffer; pass 2 takes green
    // from that buffer and red/blue from the untouched layer
    let scene = ortho(
        40,
        40,
        r#"{"id":21,"name":"Panel","image":"models/panel.json","origin":"20 20 0","size":"40 40",
            "effects":[{"file":"effects/lift/effect.json","passes":[{"constantshadervalues":{"lift":0.4}},{}]}]}"#,
    );
    let effect = r#"{"passes":[
        {"material":"materials/raise.json","target":"_rt_Small","bind":[{"name":"previous","index":0}]},
        {"material":"materials/merge.json","bind":[{"name":"previous","index":0},{"name":"_rt_Small","index":3}]}],
        "fbos":[{"name":"_rt_Small","scale":4}]}"#;
    let raise_fs = "uniform sampler2D g_Texture0; uniform float g_Time; uniform float g_Lift; // {\"material\":\"lift\",\"default\":0.1}
        varying vec2 v_TexCoord;
        void main() { vec4 c = texSample2D(g_Texture0, v_TexCoord); c.g = saturate(c.g + g_Lift * abs(cos(g_Time))); gl_FragColor = c; }";
    let merge_fs = "uniform sampler2D g_Texture0; uniform sampler2D g_Texture3; varying vec2 v_TexCoord;
        void main() { vec4 base = texSample2D(g_Texture0, v_TexCoord); vec4 lifted = texSample2D(g_Texture3, v_TexCoord);
                      gl_FragColor = vec4(base.r, lifted.g, base.b, 1.0); }";
    let mut r = Pkg::new(&scene)
        .layer("panel", "normal", solid(4, 4, [80, 120, 160, 255]))
        .add("effects/lift/effect.json", effect)
        .add("effects/lift/materials/raise.json", r#"{"passes":[{"shader":"raise"}]}"#)
        .add("effects/lift/materials/merge.json", r#"{"passes":[{"shader":"merge"}]}"#)
        .add("effects/lift/shaders/raise.vert", FX_VS)
        .add("effects/lift/shaders/raise.frag", raise_fs)
        .add("effects/lift/shaders/merge.vert", VS)
        .add("effects/lift/shaders/merge.frag", merge_fs)
        .load(40, 40, None);
    assert_eq!((r.report().effects_loaded, r.report().effect_passes), (1, 2));
    let a = r.capture().unwrap();
    // time 0: cos = 1 → green 120 + 0.4·255 = 222
    assert!(near(at(&a, 20, 20), [80, 222, 160], 3), "{:?}", at(&a, 20, 20));
    r.update(std::f32::consts::FRAC_PI_2, &FrameInputs::default());
    let b = r.capture().unwrap();
    // cos(π/2) = 0 → back to the layer's own colour
    assert!(near(at(&b, 20, 20), [80, 120, 160], 3), "{:?}", at(&b, 20, 20));
    let c = compare(&a, &b).unwrap();
    assert!(c.mae > 25.0 && c.psnr.is_finite());
}

#[test]
fn timeline_moves_a_layer() {
    let scene = ortho(
        64,
        16,
        r#"{"id":1,"name":"Dot","image":"models/dot.json","size":"16 16",
            "origin":{"value":"8 8 0","animation":{"c0":[{"frame":0,"value":8},{"frame":10,"value":56}],"options":{"fps":10,"length":10,"mode":"single"}}}}"#,
    );
    let mut r = Pkg::new(&scene).layer("dot", "normal", solid(2, 2, [255, 255, 255, 255])).load(64, 16, None);
    let a = r.capture().unwrap();
    assert!(at(&a, 8, 8)[0] > 250 && at(&a, 56, 8)[0] < 5);
    r.update(1.0, &FrameInputs::default());
    let b = r.capture().unwrap();
    assert!(at(&b, 8, 8)[0] < 5 && at(&b, 56, 8)[0] > 250);
    r.update(-5.0, &FrameInputs::default());
    r.seek(0.5);
    let c = r.capture().unwrap();
    assert!(at(&c, 32, 8)[0] > 250 && at(&c, 8, 8)[0] < 5, "halfway");
}

#[test]
fn user_setting_toggles_visibility_and_feeds_shader_values() {
    let scene = ortho(16, 16, r#"{"id":1,"name":"Q","image":"models/q.json","origin":"8 8 0","size":"16 16","visible":{"user":"show","value":true}}"#);
    let mut user = UserValues::default();
    user.set("show", serde_json::json!(false));
    user.set("tintsetting", serde_json::json!("0 1 0"));
    let pkg = Pkg::new(&scene)
        .add("models/q.json", r#"{"material":"materials/q.json"}"#)
        .add("materials/q.json", r#"{"passes":[{"shader":"img","textures":["q"],"usershadervalues":{"tintsetting":"tint"}}]}"#)
        .add("materials/q.tex", solid(2, 2, [255, 255, 255, 255]));
    let mut r = pkg.load(16, 16, Some(user.clone()));
    assert!(near(at(&r.capture().unwrap(), 8, 8), [0, 0, 0], 1), "hidden");
    user.set("show", serde_json::json!(true));
    r.set_user_values(user);
    assert!(near(at(&r.capture().unwrap(), 8, 8), [0, 255, 0], 2), "shown with user tint");
}

#[test]
fn text_redraws_after_its_script_swaps_the_string() {
    let scene = ortho(
        200,
        80,
        r#"{"id":31,"name":"Ticker","origin":"100 40 0","size":"180 60","pointsize":8,"color":"0.2 1 0.4",
            "text":{"value":"--","script":"export function update(v) { return engine.runtime > 0.4 ? 'LIVE 7' : 'HOLD'; }"}}"#,
    );
    let mut r = Pkg::new(&scene).load(200, 80, None);
    assert_eq!((r.report().text_layers, r.report().scripts_loaded), (1, 1));
    r.update(0.2, &FrameInputs::default());
    let wait = r.capture().unwrap();
    r.update(0.5, &FrameInputs::default());
    let go = r.capture().unwrap();
    let green = |i: &Rgba| i.pixels.as_chunks::<4>().0.iter().filter(|p| p[1] > 150 && p[0] < 120).count();
    assert!(green(&wait) > 40 && green(&go) > 40, "{} {}", green(&wait), green(&go));
    // glyphs stay inside the 180×60 box centred on the canvas
    let outside = |i: &Rgba| (0..80).any(|y| i.pixel(3, y)[1] > 60 || i.pixel(196, y)[1] > 60);
    assert!(!outside(&wait) && !outside(&go));
    assert!(compare(&wait, &go).unwrap().mae > 0.5, "text changed");
}

#[test]
fn text_point_size_maps_to_canvas_pixels_at_any_target() {
    // 12 pt at 300 dpi = 50 px em; Arial's "H" is 0.716 em tall → ~35.8 canvas px.
    // The left-aligned layer's saved size is too small: it grows rightwards from its left edge.
    let scene = ortho(
        400,
        200,
        r#"{"id":1,"name":"T","origin":"200 100 0","size":"10 10","pointsize":12,"font":"systemfont_arial","text":"HHHH","padding":4,"horizontalalign":"left"}"#,
    );
    for k in [1, 2] {
        let img = Pkg::new(&scene).load(400 * k, 200 * k, None).capture().unwrap();
        let lit: Vec<(u32, u32)> = (0..img.height).flat_map(|y| (0..img.width).map(move |x| (x, y))).filter(|&(x, y)| img.pixel(x, y)[0] > 128).collect();
        let rows = lit.iter().map(|p| p.1).max().unwrap() - lit.iter().map(|p| p.1).min().unwrap() + 1;
        let want = 35.8 * k as f32;
        assert!((rows as f32 - want).abs() <= 2.0 * k as f32, "target ×{k}: glyphs {rows} px tall, want ~{want}");
        // left-aligned text starts at the origin, plus the H's side bearing
        let left = lit.iter().map(|p| p.0).min().unwrap() as f32 / k as f32;
        assert!((200.0..206.0).contains(&left), "target ×{k}: left edge {left}");
        // rasterised at the target density: glyph edges stay about a pixel wide, not smeared
        let mid = img.pixels.as_chunks::<4>().0.iter().filter(|p| (40..216).contains(&p[0])).count() as f32;
        let full = img.pixels.as_chunks::<4>().0.iter().filter(|p| p[0] >= 216).count() as f32;
        assert!(mid / full < 0.25, "target ×{k}: {mid} edge pixels for {full} solid ones");
    }
}

#[test]
fn sprite_sheet_advances_frames() {
    // 4×2 texture: left half red, right half blue; two 2×2 frames of 0.5 s
    let mut px = Vec::new();
    for _ in 0..2 {
        px.extend([255, 0, 0, 255, 255, 0, 0, 255, 0, 0, 255, 255, 0, 0, 255, 255]);
    }
    let sheet = tex(4, 2, &px, &[(0, 0.5, [0.0, 0.0, 2.0, 0.0, 0.0, 2.0]), (0, 0.5, [2.0, 0.0, 2.0, 0.0, 0.0, 2.0])]);
    let scene = ortho(8, 8, r#"{"id":1,"name":"S","image":"models/s.json","origin":"4 4 0"}"#);
    let mut r = Pkg::new(&scene).add("models/s.json", r#"{"material":"materials/s.json","autosize":true}"#)
        .add("materials/s.json", r#"{"passes":[{"shader":"img","textures":["s"]}]}"#)
        .add("materials/s.tex", sheet)
        .load(8, 8, None);
    let a = r.capture().unwrap();
    assert!(near(at(&a, 4, 4), [255, 0, 0], 2), "{:?}", at(&a, 4, 4));
    // autosize uses the frame size (2×2 scene px of an 8×8 scene)
    assert!(near(at(&a, 0, 0), [0, 0, 0], 1));
    r.update(0.6, &FrameInputs::default());
    assert!(near(at(&r.capture().unwrap(), 4, 4), [0, 0, 255], 2));
}

#[test]
fn perspective_camera_uses_depth() {
    // the small magenta tile sits in front of the large cyan wall although it is drawn first
    let scene = r#"{"camera":{"eye":"0 10 80","center":"0 10 0","up":"0 1 0"},
        "general":{"orthogonalprojection":null,"fov":45,"nearz":1,"farz":500,"clearcolor":"0 0 0"},
        "objects":[
          {"id":41,"name":"Tile","image":"models/tile.json","origin":"0 10 30","size":"16 16"},
          {"id":42,"name":"Wall","image":"models/wall.json","origin":"0 10 -40","size":"300 300"},
          {"id":43,"name":"Sun","light":"point","origin":"5 40 20","color":"1 0.9 0.7","radius":120},
          {"id":44,"name":"Rain","sound":["audio/rain.ogg"],"volume":0.4,"playbackmode":"random","mintime":2,"maxtime":5}]}"#;
    let mat = |n: &str| format!(r#"{{"passes":[{{"shader":"img","depthtest":"enabled","depthwrite":"enabled","textures":["{n}"]}}]}}"#);
    let mut r = Pkg::new(scene)
        .add("models/tile.json", r#"{"material":"materials/tile.json"}"#)
        .add("models/wall.json", r#"{"material":"materials/wall.json"}"#)
        .add("materials/tile.json", mat("tile"))
        .add("materials/wall.json", mat("wall"))
        .add("materials/tile.tex", solid(2, 2, [230, 20, 200, 255]))
        .add("materials/wall.tex", solid(2, 2, [20, 210, 230, 255]))
        .add("audio/rain.ogg", b"OggS-test".to_vec())
        .load(50, 50, None);
    assert_eq!((r.report().lights, r.report().sounds), (1, 1));
    let s = &r.sounds()[0];
    assert_eq!((s.name.as_str(), s.mode.as_str(), s.min_time, s.max_time), ("Rain", "random", 2.0, 5.0));
    assert!((s.volume - 0.4).abs() < 1e-4 && s.files[0].1.as_deref() == Some(&b"OggS-test"[..]));
    let img = r.capture().unwrap();
    assert!(near(at(&img, 25, 25), [230, 20, 200], 2), "tile in front: {:?}", at(&img, 25, 25));
    assert!(near(at(&img, 3, 46), [20, 210, 230], 2), "wall behind: {:?}", at(&img, 3, 46));
}

/// An app-side simulator: one orange square sliding down and right from the node.
struct Slider;

impl ParticleSimulator for Slider {
    fn simulate(&mut self, req: &ParticleRequest, out: &mut Vec<ParticleInstance>) {
        let (x, y) = (req.transform[12] + req.time * 6.0, req.transform[13] - req.time * 2.0);
        out.push(ParticleInstance { position: [x, y, 0.0], size: 6.0, color: [1.0, 0.5, 0.0, 1.0], ..Default::default() });
    }
}

#[test]
fn app_simulators_replace_the_built_in_one() {
    // the preset has no emitter: the built-in simulation would draw nothing
    let scene = ortho(60, 30, r#"{"id":51,"name":"Embers","particle":"particles/embers.json","origin":"10 20 0"}"#);
    let mut r = Pkg::new(&scene)
        .add("particles/embers.json", r#"{"material":"materials/ember.json","maxcount":5,"emitter":[],"renderer":[{"name":"sprite"}]}"#)
        .add("materials/ember.json", r#"{"passes":[{"shader":"genericparticle","blending":"translucent","textures":["ember"]}]}"#)
        .add("materials/ember.tex", solid(2, 2, [255, 255, 255, 255]))
        .load(60, 30, None);
    assert_eq!(r.report().particle_systems, 1, "{:?}", r.report());
    assert!(near(at(&r.capture().unwrap(), 10, 10), [0, 0, 0], 1), "built-in: no emitter, nothing drawn");
    r.set_particle_simulator(Box::new(Slider));
    r.update(5.0, &FrameInputs::default());
    let img = r.capture().unwrap();
    // (10 + 30, 20 − 10) = (40, 10) in scene space → row 30 − 10 = 20
    assert!(near(at(&img, 40, 20), [255, 128, 0], 3), "{:?}", at(&img, 40, 20));
    assert!(near(at(&img, 10, 10), [0, 0, 0], 1));
}

#[test]
fn missing_shaders_fall_back_to_a_plain_textured_quad() {
    let scene = ortho(16, 16, r#"{"id":1,"name":"Q","image":"models/q.json","origin":"8 8 0","size":"16 16","color":"1 0 0"}"#);
    let mut r = Pkg::new(&scene)
        .add("models/q.json", r#"{"material":"materials/q.json"}"#)
        .add("materials/q.json", r#"{"passes":[{"shader":"does_not_exist","textures":["q"]}]}"#)
        .add("materials/q.tex", solid(2, 2, [255, 255, 255, 255]))
        .load(16, 16, None);
    assert_eq!(r.report().fallback_materials, 1);
    assert!(near(at(&r.capture().unwrap(), 8, 8), [255, 0, 0], 2));
}

#[test]
fn renders_into_a_caller_bgra_texture_of_another_size() {
    use windows::Win32::Graphics::Direct3D11::*;
    use windows::Win32::Graphics::Dxgi::Common::*;
    let scene = ortho(16, 16, r#"{"id":1,"name":"Q","image":"models/q.json","origin":"8 8 0","size":"16 16"}"#);
    let mut r = Pkg::new(&scene).layer("q", "normal", solid(2, 2, [10, 20, 30, 255])).load(16, 16, None);
    let device = r.device().clone();
    let desc = D3D11_TEXTURE2D_DESC {
        Width: 40,
        Height: 20,
        MipLevels: 1,
        ArraySize: 1,
        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Usage: D3D11_USAGE_DEFAULT,
        BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
        CPUAccessFlags: 0,
        MiscFlags: 0,
    };
    let mut tex = None;
    // SAFETY: valid descriptor and out slot.
    unsafe { device.CreateTexture2D(&desc, None, Some(&mut tex)).unwrap() };
    let tex = tex.unwrap();
    r.render_to_texture(&tex).unwrap();
    assert_eq!(r.size(), (40, 20));
    let img = wf_render::read_texture(&device, &tex).unwrap();
    assert_eq!((img.width, img.height), (40, 20));
    // cover-fit: the square scene fills the wide output, cropped top and bottom
    assert!(near(at(&img, 1, 10), [10, 20, 30], 2) && near(at(&img, 38, 1), [10, 20, 30], 2), "{:?}", at(&img, 1, 10));
}

const FX_VS: &str = "attribute vec3 a_Position; attribute vec2 a_TexCoord; varying vec2 v_TexCoord;
    void main() { gl_Position = vec4(a_Position, 1.0); v_TexCoord = a_TexCoord; }";

#[test]
fn effect_passes_honour_their_material_blending() {
    let scene = ortho(16, 16, r#"{"id":1,"name":"L","image":"models/bg.json","origin":"8 8 0","size":"16 16","effects":[{"file":"effects/glow/effect.json"}]}"#);
    let fs = "void main() { gl_FragColor = vec4(0.2, 0.0, 0.0, 1.0); }";
    let mut r = Pkg::new(&scene)
        .layer("bg", "normal", solid(2, 2, [100, 100, 100, 255]))
        .add("effects/glow/effect.json", r#"{"passes":[{"material":"materials/glow.json"}]}"#)
        .add("effects/glow/materials/glow.json", r#"{"passes":[{"shader":"glow","blending":"additive"}]}"#)
        .add("effects/glow/shaders/glow.vert", FX_VS)
        .add("effects/glow/shaders/glow.frag", fs)
        .load(16, 16, None);
    let px = at(&r.capture().unwrap(), 8, 8);
    assert!(near(px, [151, 100, 100], 3), "additive pass adds onto the layer: {px:?}");
}

#[test]
fn media_thumbnail_textures_show_cover_art() {
    use wf_render::MediaEvent;
    // Now shows `$mediaThumbnail` (its material's own texture is a white placeholder), Prev
    // overrides that slot with `$mediaPreviousThumbnail`, Swatch takes the primary colour.
    let scene = ortho(
        48,
        16,
        r#"{"id":1,"name":"BG","image":"models/bg.json","origin":"24 8 0","size":"48 16"},
           {"id":2,"name":"Now","image":"models/now.json","origin":"8 8 0","size":"16 16"},
           {"id":3,"name":"Prev","image":"models/now.json","origin":"24 8 0","size":"16 16",
            "instance":{"usertextures":[{"name":"$mediaPreviousThumbnail","type":"system"}]}},
           {"id":4,"name":"Swatch","image":"models/swatch.json","origin":"40 8 0","size":"16 16",
            "color":{"value":"0 0 0","script":"let c = new Vec3(0, 0, 0); export function mediaThumbnailChanged(e) { c = e.primaryColor; } export function update() { return c; }"}}"#,
    );
    let mut r = Pkg::new(&scene)
        .layer("bg", "normal", solid(2, 2, [60, 60, 60, 255]))
        .add("models/now.json", r#"{"material":"materials/now.json"}"#)
        .add("materials/now.json", r#"{"passes":[{"shader":"img","blending":"translucent","textures":["ph"],"usertextures":[{"name":"$mediaThumbnail","type":"system"}]}]}"#)
        .add("materials/ph.tex", solid(2, 2, [255, 255, 255, 255]))
        .add("models/swatch.json", r#"{"material":"materials/swatch.json"}"#)
        .add("materials/swatch.json", r#"{"passes":[{"shader":"swatch"}]}"#)
        .add("shaders/swatch.vert", VS)
        .add("shaders/swatch.frag", "uniform vec4 g_Color4; void main() { gl_FragColor = vec4(g_Color4.rgb, 1.0); }")
        .load(48, 16, None);
    assert!(r.report().media_textures >= 2, "{:?}", r.report());
    let png = |w, px: &[u8]| Some(wf_render::encode_png(&Rgba { width: w, height: 1, pixels: px.to_vec() }).into());
    let thumb = |image| MediaEvent::Thumbnail { has_thumbnail: true, primary: [0.0; 3], secondary: [0.0; 3], tertiary: [0.0; 3], text: [0.0; 3], high_contrast: [0.0; 3], image };
    let step = |r: &mut SceneRenderer, media: &[MediaEvent]| {
        r.update(0.1, &FrameInputs { media, ..Default::default() });
        r.capture().unwrap()
    };

    let img = step(&mut r, &[]);
    assert!(near(at(&img, 8, 8), [60, 60, 60], 2), "nothing playing: placeholder is clear, not white: {:?}", at(&img, 8, 8));

    let img = step(&mut r, &[MediaEvent::Status { enabled: true }, thumb(png(8, &[[255, 0, 0, 255]; 4].concat().into_iter().chain([[0, 0, 255, 255]; 4].concat()).collect::<Vec<u8>>()))]);
    assert!(near(at(&img, 1, 8), [255, 0, 0], 3) && near(at(&img, 14, 8), [0, 0, 255], 3), "cover: {:?} {:?}", at(&img, 1, 8), at(&img, 14, 8));
    assert!(near(at(&img, 24, 8), [60, 60, 60], 2), "no previous cover yet: {:?}", at(&img, 24, 8));
    assert!(near(at(&img, 40, 8), [128, 0, 128], 3), "primary colour from the cover: {:?}", at(&img, 40, 8));

    let img = step(&mut r, &[thumb(png(1, &[0, 200, 0, 255]))]);
    assert!(near(at(&img, 8, 8), [0, 200, 0], 3) && near(at(&img, 17, 8), [255, 0, 0], 3), "{:?} {:?}", at(&img, 8, 8), at(&img, 17, 8));

    let img = step(&mut r, &[MediaEvent::Status { enabled: false }]);
    assert!(near(at(&img, 8, 8), [60, 60, 60], 2), "session gone: {:?}", at(&img, 8, 8));
}

#[test]
fn layer_composites_hold_only_that_layer() {
    // Layer 5 (red, left half) has an effect, so it gets its own composite; layer 6 on the right
    // samples `_rt_imageLayerComposite_5_a` and must show red, not the green background below it.
    let scene = ortho(
        32,
        16,
        r#"{"id":1,"name":"BG","image":"models/bg.json","origin":"16 8 0","size":"32 16"},
           {"id":5,"name":"A","image":"models/a.json","origin":"8 8 0","size":"16 16","effects":[{"file":"effects/copy/effect.json"}]},
           {"id":6,"name":"B","image":"models/b.json","origin":"24 8 0","size":"16 16"}"#,
    );
    let copy_fs = "uniform sampler2D g_Texture0; varying vec2 v_TexCoord; void main() { gl_FragColor = texSample2D(g_Texture0, v_TexCoord); }";
    let mut r = Pkg::new(&scene)
        .layer("bg", "normal", solid(2, 2, [0, 200, 0, 255]))
        .layer("a", "normal", solid(2, 2, [220, 0, 0, 255]))
        .add("models/b.json", r#"{"material":"materials/b.json"}"#)
        .add("materials/b.json", r#"{"passes":[{"shader":"img","textures":["_rt_imageLayerComposite_5_a"]}]}"#)
        .add("effects/copy/effect.json", r#"{"passes":[{"material":"materials/copy.json"}]}"#)
        .add("effects/copy/materials/copy.json", r#"{"passes":[{"shader":"copy"}]}"#)
        .add("effects/copy/shaders/copy.vert", FX_VS)
        .add("effects/copy/shaders/copy.frag", copy_fs)
        .load(32, 16, None);
    let img = r.capture().unwrap();
    assert!(near(at(&img, 8, 8), [220, 0, 0], 3), "{:?}", at(&img, 8, 8));
    assert!(near(at(&img, 24, 8), [220, 0, 0], 3), "B shows A's composite: {:?}", at(&img, 24, 8));
}

#[test]
fn keyframes_keep_running_on_fields_a_script_does_not_touch() {
    let scene = ortho(
        64,
        16,
        r#"{"id":1,"name":"Dot","image":"models/dot.json","size":"16 16",
            "angles":{"value":"0 0 0","script":"export function update(v) { thisLayer.alpha = 0.5; return v; }"},
            "origin":{"value":"8 8 0","animation":{"c0":[{"frame":0,"value":8},{"frame":10,"value":56}],"options":{"fps":10,"length":10,"mode":"single"}}}}"#,
    );
    let mut r = Pkg::new(&scene).layer("dot", "translucent", solid(2, 2, [255, 255, 255, 255])).load(64, 16, None);
    r.update(0.1, &FrameInputs::default());
    r.update(0.9, &FrameInputs::default());
    let img = r.capture().unwrap();
    assert!(near(at(&img, 56, 8), [128, 128, 128], 3), "moved by keyframes, faded by the script: {:?}", at(&img, 56, 8));
    assert!(near(at(&img, 8, 8), [0, 0, 0], 1));
}

/// A one-bone puppet: a 16×16 quad around the origin fully weighted to bone 0, and clip 7
/// moving that bone from x=0 to x=`dx` over one second (held at the end). With `morph_dx`, the
/// mesh also carries a blend shape shifting every vertex by that much, which clip 7 fades in.
fn puppet_mdl(dx: f32, morph_dx: Option<f32>) -> Vec<u8> {
    let mut o = Vec::new();
    let u = |o: &mut Vec<u8>, v: u32| o.extend(v.to_le_bytes());
    let f = |o: &mut Vec<u8>, vs: &[f32]| vs.iter().for_each(|v| o.extend(v.to_le_bytes()));
    let s = |o: &mut Vec<u8>, t: &str| {
        o.extend(t.as_bytes());
        o.push(0);
    };
    const FLAGS: u32 = 0x1 | 0x2 | 0x4 | 0x0080_0000 | 0x0100_0000 | 0x8;
    s(&mut o, if morph_dx.is_some() { "MDLV0023" } else { "MDLV0019" });
    for v in [FLAGS, 1, 1] {
        u(&mut o, v);
    }
    s(&mut o, "materials/p.json");
    u(&mut o, 0);
    f(&mut o, &[-8.0, -8.0, 0.0, 8.0, 8.0, 0.0]);
    u(&mut o, FLAGS);
    u(&mut o, 4 * 80);
    for (x, y, uu, vv) in [(-8.0, 8.0, 0.0, 0.0), (8.0, 8.0, 1.0, 0.0), (8.0, -8.0, 1.0, 1.0), (-8.0, -8.0, 0.0, 1.0)] {
        f(&mut o, &[x, y, 0.0, 0.0, 0.0, 1.0, 1.0, 0.0, 0.0, 1.0]);
        for _ in 0..4 {
            u(&mut o, 0);
        }
        f(&mut o, &[1.0, 0.0, 0.0, 0.0, uu, vv]);
    }
    u(&mut o, 12);
    for i in [0u16, 1, 2, 0, 2, 3] {
        o.extend(i.to_le_bytes());
    }
    if let Some(m) = morph_dx {
        o.push(1);
        u(&mut o, 1);
        u(&mut o, 4 * 12);
        for _ in 0..4 {
            f(&mut o, &[m, 0.0, 0.0]);
        }
        o.push(0); // no index groups
        u(&mut o, 0); // no masks
    }
    let section = |o: &mut Vec<u8>, tag: &str| {
        o.extend(tag.as_bytes());
        o.push(0);
        o.extend(0u32.to_le_bytes());
        o.len() - 4
    };
    let close = |o: &mut Vec<u8>, at: usize| {
        let end = o.len() as u32;
        o[at..at + 4].copy_from_slice(&end.to_le_bytes());
    };
    let at = section(&mut o, "MDLS0001");
    u(&mut o, 1);
    s(&mut o, "root");
    u(&mut o, 1);
    u(&mut o, u32::MAX);
    u(&mut o, 64);
    f(&mut o, &[1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0, 1.0]);
    s(&mut o, "");
    close(&mut o, at);
    let at = section(&mut o, "MDLA0005");
    for v in [1, 7, 0] {
        u(&mut o, v);
    }
    s(&mut o, "Slide");
    s(&mut o, "single");
    f(&mut o, &[1.0]);
    for v in [1, 0, 1, 0, 72] {
        u(&mut o, v);
    }
    for x in [0.0, dx] {
        f(&mut o, &[x, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 1.0, 1.0]);
    }
    u(&mut o, 0);
    o.push(0); // no bone alpha
    match morph_dx {
        Some(_) => {
            o.push(1);
            for v in [1, 0, 0, 8] {
                u(&mut o, v);
            }
            f(&mut o, &[0.0, 1.0]);
        }
        None => o.push(0),
    }
    f(&mut o, &[0.0; 6]);
    u(&mut o, 0);
    close(&mut o, at);
    o.push(0);
    o
}

const SKIN_VS: &str = "
// [COMBO] {\"combo\":\"SKINNING\",\"default\":0}
// [COMBO] {\"combo\":\"BONECOUNT\",\"default\":1}
uniform mat4 g_ModelViewProjectionMatrix;
#if SKINNING
uniform mat4x3 g_Bones[BONECOUNT];
attribute uvec4 a_BlendIndices;
attribute vec4 a_BlendWeights;
#endif
attribute vec3 a_Position;
attribute vec2 a_TexCoord;
varying vec2 v_TexCoord;
void main() {
    vec3 p = a_Position;
#if SKINNING
    p = mul(vec4(p, 1.0), g_Bones[a_BlendIndices.x] * a_BlendWeights.x);
#endif
    gl_Position = mul(vec4(p, 1.0), g_ModelViewProjectionMatrix);
    v_TexCoord = a_TexCoord;
}
";

#[test]
fn skinned_puppet_follows_its_animation_layer() {
    let scene = ortho(64, 16, r#"{"id":1,"name":"Puppet","image":"models/p.json","origin":"16 8 0","size":"16 16",
        "animationlayers":[{"id":1,"name":"slide","animation":7,"rate":1,"blend":1,"visible":true}]}"#);
    let mut r = Pkg::new(&scene)
        .add("models/p.json", r#"{"material":"materials/p.json","puppet":"models/p.mdl"}"#)
        .add("models/p.mdl", puppet_mdl(24.0, None))
        .add("materials/p.json", r#"{"passes":[{"shader":"skin","textures":["p"]}]}"#)
        .add("materials/p.tex", solid(2, 2, [255, 255, 255, 255]))
        .add("shaders/skin.vert", SKIN_VS)
        .add("shaders/skin.frag", FS)
        .load(64, 16, None);
    assert_eq!(r.report().skinned, 1, "{:?}", r.report());
    let a = r.capture().unwrap();
    assert!(at(&a, 16, 8)[0] > 250 && at(&a, 40, 8)[0] < 5, "rest: {:?} {:?}", at(&a, 16, 8), at(&a, 40, 8));
    r.update(0.5, &FrameInputs::default());
    let b = r.capture().unwrap();
    assert!(at(&b, 28, 8)[0] > 250 && at(&b, 10, 8)[0] < 5, "halfway: {:?}", at(&b, 28, 8));
    r.update(1.0, &FrameInputs::default());
    let c = r.capture().unwrap();
    assert!(at(&c, 40, 8)[0] > 250 && at(&c, 16, 8)[0] < 5, "end: {:?} {:?}", at(&c, 40, 8), at(&c, 16, 8));
}

/// A particle node at (8, 8) whose preset fires one 8-px white particle moving right at 40 px/s.
fn particle_scene(renderer: &str) -> SceneRenderer {
    let scene = ortho(64, 16, r#"{"id":3,"name":"P","particle":"particles/p.json","origin":"8 8 0"}"#);
    let preset = format!(
        r#"{{"material":"materials/spark.json","maxcount":4,
            "emitter":[{{"name":"sphererandom","rate":0,"instantaneous":1,"distancemax":0}}],
            "initializer":[{{"name":"lifetimerandom","min":30,"max":30}},{{"name":"sizerandom","min":8,"max":8}},
                           {{"name":"velocityrandom","min":"40 0 0","max":"40 0 0"}}],
            "operator":[{{"name":"movement"}}],
            "renderer":[{renderer}]}}"#
    );
    Pkg::new(&scene)
        .add("particles/p.json", preset)
        .add("materials/spark.json", r#"{"passes":[{"shader":"genericparticle","blending":"translucent","textures":["spark"]}]}"#)
        .add("materials/spark.tex", solid(2, 2, [255, 255, 255, 255]))
        .load(64, 16, None)
}

fn lit(img: &Rgba, x: u32, y: u32) -> bool {
    at(img, x, y)[0] > 128
}

#[test]
fn built_in_particle_simulation_moves_particles_over_time() {
    let mut r = particle_scene(r#"{"name":"sprite"}"#);
    for _ in 0..10 {
        r.update(0.1, &FrameInputs::default());
    }
    let img = r.capture().unwrap();
    assert!(lit(&img, 48, 8), "particle travelled 40 px: {:?}", at(&img, 48, 8));
    assert!(!lit(&img, 8, 8) && !lit(&img, 48, 2));
}

#[test]
fn sprite_trails_stretch_along_travel() {
    let mut r = particle_scene(r#"{"name":"spritetrail","length":0.0625,"maxlength":100}"#);
    for _ in 0..10 {
        r.update(0.1, &FrameInputs::default());
    }
    let img = r.capture().unwrap();
    // the trail is the 8 px size times speed (40) x length: 20 px long along x, 8 px tall
    assert!(lit(&img, 48 - 8, 8) && lit(&img, 48 + 8, 8), "{:?} {:?}", at(&img, 40, 8), at(&img, 56, 8));
    assert!(!lit(&img, 48, 8 - 6) && !lit(&img, 48 - 14, 8));
}

#[test]
fn rope_trails_draw_strips_behind_particles() {
    let mut r = particle_scene(r#"{"name":"ropetrail","length":0.5,"segments":5}"#);
    for _ in 0..10 {
        r.update(0.1, &FrameInputs::default());
    }
    let img = r.capture().unwrap();
    // head at 48; the strip trails back about 20 px, fading towards its tail, and nothing is
    // drawn ahead of the particle or off the strip
    let (near, far) = (at(&img, 40, 8)[0], at(&img, 34, 8)[0]);
    assert!(near > 60 && far > 15 && near > far, "{near} {far}");
    assert!(at(&img, 56, 8)[0] < 5 && at(&img, 40, 2)[0] < 5);
}

/// Encodes `frames` solid BGRA colours (64×64, 30 fps) to an H.264 MP4 with Media Foundation.
/// `None` when this machine has no H.264 encoder.
fn write_test_mp4(path: &std::path::Path, frames: &[[u8; 4]]) -> Option<()> {
    use windows::Win32::Media::MediaFoundation::*;
    const W: u32 = 64;
    const H: u32 = 64;
    let fps: u64 = 30;
    // SAFETY: Media Foundation calls on objects created here; the sample buffer is locked only
    // while we fill exactly its length.
    unsafe {
        MFStartup(MF_VERSION, MFSTARTUP_LITE).ok()?;
        let url = windows::core::HSTRING::from(path.as_os_str());
        let writer = MFCreateSinkWriterFromURL(&url, None, None).ok()?;
        let video = |sub: &windows::core::GUID| -> Option<IMFMediaType> {
            let t = MFCreateMediaType().ok()?;
            t.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).ok()?;
            t.SetGUID(&MF_MT_SUBTYPE, sub).ok()?;
            t.SetUINT64(&MF_MT_FRAME_SIZE, (u64::from(W) << 32) | u64::from(H)).ok()?;
            t.SetUINT64(&MF_MT_FRAME_RATE, (fps << 32) | 1).ok()?;
            t.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, (1 << 32) | 1).ok()?;
            t.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32).ok()?;
            Some(t)
        };
        let out = video(&MFVideoFormat_H264)?;
        out.SetUINT32(&MF_MT_AVG_BITRATE, 400_000).ok()?;
        let stream = writer.AddStream(&out).ok()?;
        writer.SetInputMediaType(stream, &video(&MFVideoFormat_RGB32)?, None).ok()?;
        writer.BeginWriting().ok()?;
        let frame_100ns = 10_000_000 / fps as i64;
        for (i, c) in frames.iter().enumerate() {
            let len = W * H * 4;
            let buf = MFCreateMemoryBuffer(len).ok()?;
            let mut ptr = std::ptr::null_mut();
            buf.Lock(&mut ptr, None, None).ok()?;
            std::slice::from_raw_parts_mut(ptr, len as usize).copy_from_slice(&c.repeat((W * H) as usize));
            buf.Unlock().ok()?;
            buf.SetCurrentLength(len).ok()?;
            let sample = MFCreateSample().ok()?;
            sample.AddBuffer(&buf).ok()?;
            sample.SetSampleTime(i as i64 * frame_100ns).ok()?;
            sample.SetSampleDuration(frame_100ns).ok()?;
            writer.WriteSample(stream, &sample).ok()?;
        }
        writer.Finalize().ok()?;
    }
    Some(())
}

/// Half a second of teal then half a second of amber (BGRA), encoded here; `None` when this
/// machine has no H.264 encoder.
fn teal_amber_clip() -> Option<Vec<u8>> {
    let dir = std::env::temp_dir().join(format!("wf-render-video-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("clip.mp4");
    let mut frames = vec![[200u8, 180, 0, 255]; 15];
    frames.extend(vec![[0u8, 150, 240, 255]; 15]);
    let made = write_test_mp4(&path, &frames).and_then(|()| std::fs::read(&path).ok());
    let _ = std::fs::remove_dir_all(&dir);
    made
}

fn is_teal(p: [u8; 4]) -> bool {
    p[1] > 140 && p[2] > 150 && p[0] < 60
}

fn is_amber(p: [u8; 4]) -> bool {
    p[0] > 200 && p[1] > 110 && p[2] < 60
}

/// A 20×20 scene whose single layer shows `mp4`, with an optional script (on `angles`, which
/// it leaves alone, so `thisLayer` changes are not overridden by the script's return value).
fn video_scene(mp4: &[u8], script: Option<&str>) -> SceneRenderer {
    video_scene_with(mp4, script, false)
}

fn video_scene_with(mp4: &[u8], script: Option<&str>, software: bool) -> SceneRenderer {
    let angles = match script {
        Some(src) => format!(r#"{{"value":"0 0 0","script":{}}}"#, serde_json::to_string(src).unwrap()),
        None => r#""0 0 0""#.into(),
    };
    let scene = ortho(20, 20, &format!(r#"{{"id":61,"name":"Screen","image":"models/screen.json","origin":"10 10 0","size":"20 20","angles":{angles}}}"#));
    Pkg::new(&scene)
        .add("models/screen.json", r#"{"material":"materials/screen.json"}"#)
        .add("materials/screen.json", r#"{"passes":[{"shader":"img","textures":["screen"]}]}"#)
        .add("materials/screen.tex", tex(64, 64, mp4, &[]))
        .load_with(20, 20, None, |o| o.software_video = software)
}

#[test]
fn video_textures_play_loop_and_pause_with_the_scene() {
    let clip = teal_amber_clip();
    eprintln!("test clip encoded here: {}", clip.is_some());
    let Some(mp4) = clip.or_else(|| {
        // no H.264 encoder here: fall back to a local workshop video, read-only
        std::fs::read(r"B:\Games\Steam\steamapps\workshop\content\431960\3720719051\Mijn video.mp4").ok()
    }) else {
        eprintln!("no H.264 encoder and no fallback video; skipping");
        return;
    };
    let ours = is_teal(at(&video_scene(&mp4, None).capture().unwrap(), 10, 10));
    let mut r = video_scene(&mp4, None);
    assert_eq!(r.report().videos, 1, "{:?}", r.report());
    let first = r.capture().unwrap();
    r.update(0.7, &FrameInputs::default());
    let later = r.capture().unwrap();
    assert!(compare(&first, &later).unwrap().mae > 10.0, "the picture changes as the video plays");
    r.pause(true);
    r.update(0.3, &FrameInputs::default());
    assert_eq!(r.capture().unwrap(), later, "paused scenes hold the video frame");
    if ours {
        assert!(is_teal(at(&first, 10, 10)) && is_amber(at(&later, 10, 10)), "{:?} {:?}", at(&first, 10, 10), at(&later, 10, 10));
        r.pause(false);
        r.update(0.5, &FrameInputs::default());
        let looped = at(&r.capture().unwrap(), 10, 10);
        assert!(is_teal(looped), "looped back to teal: {looped:?}");
    }
}

#[test]
fn scripts_pause_seek_and_hear_the_end_of_videos() {
    let Some(mp4) = teal_amber_clip() else {
        eprintln!("no H.264 encoder; skipping");
        return;
    };
    // paused from init; after 0.5 s the script jumps to 0.7 s (amber) while still paused
    let seek = "export function init(v) { thisLayer.getVideoTexture().pause(); return v; }
        export function update(v) { if (engine.runtime > 0.5) thisLayer.getVideoTexture().setCurrentTime(0.7); return v; }";
    let mut r = video_scene(&mp4, Some(seek));
    assert_eq!(r.report().scripts_loaded, 1, "{:?}", r.report());
    r.update(0.3, &FrameInputs::default());
    assert!(is_teal(at(&r.capture().unwrap(), 10, 10)), "paused by script at the first frame");
    r.update(0.3, &FrameInputs::default());
    let jumped = at(&r.capture().unwrap(), 10, 10);
    assert!(is_amber(jumped), "seeked to 0.7 s: {jumped:?}");
    r.update(1.0, &FrameInputs::default());
    assert!(is_amber(at(&r.capture().unwrap(), 10, 10)), "still paused after the seek");

    // an ended callback hides the layer once the clip finishes
    let ended = "export function init(v) { thisLayer.getVideoTexture().addEndedCallback(() => { thisLayer.visible = false; }); return v; }
        export function update(v) { return v; }";
    let mut r = video_scene(&mp4, Some(ended));
    r.update(0.5, &FrameInputs::default());
    assert!(!near(at(&r.capture().unwrap(), 10, 10), [0, 0, 0], 2), "playing");
    for _ in 0..8 {
        r.update(0.1, &FrameInputs::default());
    }
    assert!(near(at(&r.capture().unwrap(), 10, 10), [0, 0, 0], 2), "hidden by the ended callback: {:?}", at(&r.capture().unwrap(), 10, 10));
}

#[test]
fn refracting_particles_bend_the_frame_instead_of_painting_their_mask() {
    // left half teal, right half plum; one 20-px refracting particle at the seam
    let mut px = Vec::new();
    for _ in 0..2 {
        for x in 0..40 {
            px.extend(if x < 20 { [0, 140, 140, 255] } else { [150, 40, 120, 255] });
        }
    }
    let scene = ortho(
        40,
        20,
        r#"{"id":71,"name":"Back","image":"models/back.json","origin":"20 10 0","size":"40 20"},
           {"id":72,"name":"Lens","particle":"particles/lens.json","origin":"20 10 0"}"#,
    );
    let lens = r#"{"material":"materials/lens.json","maxcount":1,
        "emitter":[{"name":"sphererandom","rate":0,"instantaneous":1,"distancemax":0}],
        "initializer":[{"name":"lifetimerandom","min":50,"max":50},{"name":"sizerandom","min":20,"max":20}]}"#;
    let material = |amount: f32| {
        format!(r#"{{"passes":[{{"shader":"genericparticle","blending":"translucent","combos":{{"REFRACT":1}},
            "constantshadervalues":{{"ui_editor_properties_refract_amount":{amount}}},"textures":["mask","bend"]}}]}}"#)
    };
    let build = |amount: f32| {
        let mut r = Pkg::new(&scene)
            .layer("back", "normal", tex(40, 2, &px, &[]))
            .add("particles/lens.json", lens)
            .add("materials/lens.json", material(amount))
            .add("materials/mask.tex", solid(2, 2, [255, 255, 255, 255]))
            // normal pointing +x: samples land to the right of where they are drawn
            .add("materials/bend.tex", solid(2, 2, [255, 128, 128, 255]))
            .load(40, 20, None);
        r.update(0.05, &FrameInputs::default());
        r.capture().unwrap()
    };
    let still = build(0.0);
    assert!(near(at(&still, 17, 10), [0, 140, 140], 4), "no bend: the frame shows through, not white: {:?}", at(&still, 17, 10));
    let bent = build(0.2);
    // 3 px left of the seam now reads from the right (plum) half
    assert!(near(at(&bent, 17, 10), [150, 40, 120], 6), "bent: {:?}", at(&bent, 17, 10));
    assert!(near(at(&bent, 3, 10), [0, 140, 140], 4), "outside the particle nothing moves");
}

#[test]
fn refracting_particles_tint_with_the_frame_instead_of_adding_it() {
    // flat background, one 20-px refracting particle without a normal map in the middle
    let scene = ortho(
        40,
        20,
        r#"{"id":73,"name":"Back","image":"models/back.json","origin":"20 10 0","size":"40 20"},
           {"id":74,"name":"Lens","particle":"particles/lens.json","origin":"20 10 0"}"#,
    );
    let lens = r#"{"material":"materials/lens.json","maxcount":1,
        "emitter":[{"name":"sphererandom","rate":0,"instantaneous":1,"distancemax":0}],
        "initializer":[{"name":"lifetimerandom","min":50,"max":50},{"name":"sizerandom","min":20,"max":20}]}"#;
    let build = |blending: &str, color: [u8; 4]| {
        let material = format!(r#"{{"passes":[{{"shader":"genericparticle","blending":"{blending}","combos":{{"REFRACT":1}},"textures":["dim"]}}]}}"#);
        let mut r = Pkg::new(&scene)
            .layer("back", "normal", solid(2, 2, [100, 60, 40, 255]))
            .add("particles/lens.json", lens)
            .add("materials/lens.json", material)
            .add("materials/dim.tex", solid(2, 2, color))
            .load(40, 20, None);
        r.update(0.05, &FrameInputs::default());
        at(&r.capture().unwrap(), 20, 10)
    };
    // additive: background + half-grey × background, not background doubled
    let added = build("additive", [128, 128, 128, 255]);
    assert!(near(added, [150, 90, 60], 6), "additive refraction: {added:?}");
    // translucent: the particle colour multiplies the frame, staying within the background's range
    let tinted = build("translucent", [255, 0, 255, 255]);
    assert!(near(tinted, [100, 0, 40], 4), "tinted refraction: {tinted:?}");
}

#[test]
fn refraction_bends_along_the_sprite_by_the_refract_amount() {
    // red ramps 0..234 left to right; a 20-px particle at the centre bends samples by 0.25 of the screen
    let mut px = Vec::new();
    for _ in 0..2 {
        for x in 0..40u8 {
            px.extend([x * 6, 0, 0, 255]);
        }
    }
    let scene = ortho(
        40,
        20,
        r#"{"id":75,"name":"Back","image":"models/back.json","origin":"20 10 0","size":"40 20"},
           {"id":76,"name":"Lens","particle":"particles/lens.json","origin":"20 10 0"}"#,
    );
    let build = |angle: f32| {
        let lens = format!(
            r#"{{"material":"materials/lens.json","maxcount":1,
            "emitter":[{{"name":"sphererandom","rate":0,"instantaneous":1,"distancemax":0}}],
            "initializer":[{{"name":"lifetimerandom","min":50,"max":50}},{{"name":"sizerandom","min":20,"max":20}},
                           {{"name":"rotationrandom","min":"0 0 {angle}","max":"0 0 {angle}"}}]}}"#
        );
        let mut r = Pkg::new(&scene)
            .layer("back", "normal", tex(40, 2, &px, &[]))
            .add("particles/lens.json", lens)
            .add(
                "materials/lens.json",
                r#"{"passes":[{"shader":"genericparticle","blending":"translucent","combos":{"REFRACT":1},
                   "constantshadervalues":{"ui_editor_properties_refract_amount":0.25},"textures":["mask","bend"]}]}"#,
            )
            .add("materials/mask.tex", solid(2, 2, [255, 255, 255, 255]))
            // four-channel layout: bend mask in red, x in alpha (+x), y in green (flat)
            .add("materials/bend.tex", solid(2, 2, [255, 128, 128, 255]))
            .load(40, 20, None);
        r.update(0.05, &FrameInputs::default());
        at(&r.capture().unwrap(), 20, 10)[0]
    };
    // 10 px to the right (x = 30, red 180), and 10 px to the left once the sprite is turned around
    let straight = build(0.0);
    assert!((170..=190).contains(&straight), "unrotated bend: {straight}");
    let turned = build(std::f32::consts::PI);
    assert!((50..=70).contains(&turned), "rotated bend: {turned}");
}

#[test]
fn audio_drives_reactive_particle_emitters() {
    // 40 particles/s of 3-px dots scattered over the scene, scaled from 0 at silence to 1 at full bass
    let scene = ortho(40, 40, r#"{"id":81,"name":"Beat","particle":"particles/beat.json","origin":"20 20 0"}"#);
    let preset = r#"{"material":"materials/dot.json","maxcount":500,
        "emitter":[{"name":"boxrandom","rate":40,"distancemax":"18 18 0","audioprocessingmode":3,"audioprocessingbounds":"0 1",
                    "audioprocessingfrequencystart":0,"audioprocessingfrequencyend":3}],
        "initializer":[{"name":"lifetimerandom","min":100,"max":100},{"name":"sizerandom","min":3,"max":3}]}"#;
    let build = || {
        Pkg::new(&scene)
            .add("particles/beat.json", preset)
            .add("materials/dot.json", r#"{"passes":[{"shader":"genericparticle","blending":"additive","textures":["dot"]}]}"#)
            .add("materials/dot.tex", solid(2, 2, [255, 255, 255, 255]))
            .load(40, 40, None)
    };
    let lit = |i: &Rgba| i.pixels.as_chunks::<4>().0.iter().filter(|p| p[0] > 100).count();
    let mut silent = build();
    let mut loud = build();
    let quiet = [0.0f32; 128];
    let mut bass = [0.0f32; 128];
    bass[..16].fill(1.0);
    bass[64..80].fill(1.0);
    for _ in 0..10 {
        silent.update(0.1, &FrameInputs { audio: Some(&quiet), ..Default::default() });
        loud.update(0.1, &FrameInputs { audio: Some(&bass), ..Default::default() });
    }
    let (s, l) = (lit(&silent.capture().unwrap()), lit(&loud.capture().unwrap()));
    assert_eq!(s, 0, "silence emits nothing");
    assert!(l > 150, "full bass emits about 40 dots: {l} lit pixels");
}

#[test]
fn blend_shapes_follow_their_clip_weights() {
    // the bone stays put; the clip fades in a blend shape that moves the quad 24 px right
    let scene = ortho(64, 16, r#"{"id":91,"name":"Face","image":"models/face.json","origin":"16 8 0","size":"16 16",
        "animationlayers":[{"id":1,"name":"smile","animation":7,"rate":1,"blend":1,"visible":true}]}"#);
    let mut r = Pkg::new(&scene)
        .add("models/face.json", r#"{"material":"materials/face.json","puppet":"models/face.mdl"}"#)
        .add("models/face.mdl", puppet_mdl(0.0, Some(24.0)))
        .add("materials/face.json", r#"{"passes":[{"shader":"skin","textures":["face"]}]}"#)
        .add("materials/face.tex", solid(2, 2, [90, 200, 255, 255]))
        .add("shaders/skin.vert", SKIN_VS)
        .add("shaders/skin.frag", FS)
        .load(64, 16, None);
    assert_eq!(r.report().skinned, 1, "{:?}", r.report());
    let rest = r.capture().unwrap();
    assert!(near(at(&rest, 16, 8), [90, 200, 255], 3) && at(&rest, 40, 8)[2] < 5, "weight 0");
    r.update(0.5, &FrameInputs::default());
    let half = r.capture().unwrap();
    assert!(near(at(&half, 28, 8), [90, 200, 255], 3) && at(&half, 12, 8)[2] < 5, "weight 0.5: {:?}", at(&half, 28, 8));
    r.update(1.0, &FrameInputs::default());
    let full = r.capture().unwrap();
    assert!(near(at(&full, 40, 8), [90, 200, 255], 3) && at(&full, 16, 8)[2] < 5, "weight 1: {:?}", at(&full, 40, 8));
}

#[test]
fn hardware_and_software_video_decoding_agree() {
    let Some(mp4) = teal_amber_clip() else {
        eprintln!("no H.264 encoder; skipping");
        return;
    };
    let mut frames = Vec::new();
    for software in [false, true] {
        let mut r = video_scene_with(&mp4, None, software);
        let hw = r.report().videos_hardware;
        eprintln!("software={software}: hardware-decoded videos = {hw}");
        if software {
            assert_eq!(hw, 0);
        }
        let a = r.capture().unwrap();
        r.update(0.7, &FrameInputs::default());
        let b = r.capture().unwrap();
        assert!(is_teal(at(&a, 10, 10)) && is_amber(at(&b, 10, 10)), "software={software}: {:?} {:?}", at(&a, 10, 10), at(&b, 10, 10));
        frames.push((a, b));
    }
    // the two decoders and our colour conversion land within a few levels of each other
    for k in 0..2 {
        let (x, y) = if k == 0 { (&frames[0].0, &frames[1].0) } else { (&frames[0].1, &frames[1].1) };
        let c = compare(x, y).unwrap();
        assert!(c.max_diff <= 12, "frame {k}: max diff {}", c.max_diff);
    }
}

#[test]
fn scripts_set_video_rate_and_loop_and_read_its_progress() {
    let Some(mp4) = teal_amber_clip() else {
        eprintln!("no H.264 encoder; skipping");
        return;
    };
    // double speed: 0.3 s of scene time is 0.6 s of clip, already amber
    let fast = "export function init(v) { thisLayer.getVideoTexture().rate = 2; return v; }
        export function update(v) { return v; }";
    let mut r = video_scene(&mp4, Some(fast));
    r.update(0.3, &FrameInputs::default());
    assert!(is_amber(at(&r.capture().unwrap(), 10, 10)), "rate 2: {:?}", at(&r.capture().unwrap(), 10, 10));

    // no loop: the clip holds its last (amber) frame, then the script restarts it after 2 s
    let once = "let video;
        export function init(v) { video = thisLayer.getVideoTexture(); video.loop = false; return v; }
        export function update(v) { if (engine.runtime > 2 && !video.isPlaying()) video.play(); return v; }";
    let mut r = video_scene(&mp4, Some(once));
    for _ in 0..13 {
        r.update(0.1, &FrameInputs::default());
    }
    assert!(is_amber(at(&r.capture().unwrap(), 10, 10)), "held the last frame at 1.3 s");
    for _ in 0..9 {
        r.update(0.1, &FrameInputs::default());
    }
    assert!(is_teal(at(&r.capture().unwrap(), 10, 10)), "play() after the end restarts: {:?}", at(&r.capture().unwrap(), 10, 10));

    // scripts see the real clip length and position: fade the layer to position / duration
    let progress = "export function update(v) {
            const video = thisLayer.getVideoTexture();
            thisLayer.alpha = video.duration > 0 ? video.getCurrentTime() / video.duration : 0;
            return v;
        }";
    let scene = ortho(20, 20, &format!(
        r#"{{"id":62,"name":"Fader","image":"models/screen.json","origin":"10 10 0","size":"20 20","angles":{{"value":"0 0 0","script":{}}}}}"#,
        serde_json::to_string(progress).unwrap()
    ));
    let mut r = Pkg::new(&scene)
        .add("models/screen.json", r#"{"material":"materials/screen.json"}"#)
        .add("materials/screen.json", r#"{"passes":[{"shader":"img","blending":"translucent","textures":["screen"]}]}"#)
        .add("materials/screen.tex", tex(64, 64, &mp4, &[]))
        .load(20, 20, None);
    r.update(0.25, &FrameInputs::default());
    r.update(0.0, &FrameInputs::default());
    r.update(0.05, &FrameInputs::default());
    // a quarter of a one-second clip in: teal at about 30% opacity over black
    let px = at(&r.capture().unwrap(), 10, 10);
    assert!(px[2] > 20 && px[2] < 110, "faded by progress: {px:?}");
}

/// A pass-through effect: `effects/copy/...` copies `previous`.
fn with_copy_effect(p: Pkg) -> Pkg {
    let copy_fs = "uniform sampler2D g_Texture0; varying vec2 v_TexCoord; void main() { gl_FragColor = texSample2D(g_Texture0, v_TexCoord); }";
    p.add("effects/copy/effect.json", r#"{"passes":[{"material":"materials/copy.json"}]}"#)
        .add("effects/copy/materials/copy.json", r#"{"passes":[{"shader":"copy"}]}"#)
        .add("effects/copy/shaders/copy.vert", FX_VS)
        .add("effects/copy/shaders/copy.frag", copy_fs)
}

#[test]
fn hidden_layers_still_feed_the_composites_other_layers_read() {
    // the mask layer (12) is hidden, as masks usually are; the visible layer reads its composite
    let scene = ortho(
        32,
        16,
        r#"{"id":11,"name":"Back","image":"models/back.json","origin":"16 8 0","size":"32 16"},
           {"id":12,"name":"Mask","image":"models/mask.json","origin":"8 8 0","size":"16 16","visible":false,"effects":[{"file":"effects/copy/effect.json"}]},
           {"id":13,"name":"Reader","image":"models/reader.json","origin":"24 8 0","size":"16 16"}"#,
    );
    let mut r = with_copy_effect(Pkg::new(&scene))
        .layer("back", "normal", solid(2, 2, [0, 160, 0, 255]))
        .layer("mask", "normal", solid(2, 2, [40, 90, 230, 255]))
        .add("models/reader.json", r#"{"material":"materials/reader.json"}"#)
        .add("materials/reader.json", r#"{"passes":[{"shader":"img","textures":["_rt_imageLayerComposite_12_a"]}]}"#)
        .load(32, 16, None);
    let img = r.capture().unwrap();
    assert!(near(at(&img, 8, 8), [0, 160, 0], 3), "the mask itself stays hidden: {:?}", at(&img, 8, 8));
    assert!(near(at(&img, 24, 8), [40, 90, 230], 3), "the reader shows the hidden mask, not the frame: {:?}", at(&img, 24, 8));
}

#[test]
fn composites_that_do_not_exist_read_as_nothing_not_the_frame() {
    // an opaque reader of a composite nobody produces shows black, not the green frame below it
    let scene = ortho(16, 16, r#"{"id":21,"name":"Back","image":"models/back.json","origin":"8 8 0","size":"16 16"},
        {"id":22,"name":"Reader","image":"models/reader.json","origin":"8 8 0","size":"8 8"}"#);
    let mut r = Pkg::new(&scene)
        .layer("back", "normal", solid(2, 2, [0, 160, 0, 255]))
        .add("models/reader.json", r#"{"material":"materials/reader.json"}"#)
        .add("materials/reader.json", r#"{"passes":[{"shader":"img","blending":"normal","textures":["_rt_imageLayerComposite_999_a"]}]}"#)
        .load(16, 16, None);
    let img = r.capture().unwrap();
    assert!(near(at(&img, 8, 8), [0, 0, 0], 2), "{:?}", at(&img, 8, 8));
    assert!(near(at(&img, 1, 1), [0, 160, 0], 3));
}

#[test]
fn zero_sized_layers_draw_nothing() {
    // script-controller layers are authored at 0×0 and must not fill the screen
    let scene = ortho(16, 16, r#"{"id":31,"name":"Back","image":"models/back.json","origin":"8 8 0","size":"16 16"},
        {"id":32,"name":"Controller","image":"models/ctl.json","origin":"8 8 0","size":"0 0","scale":"1.4 1.4 1.4"}"#);
    let mut r = Pkg::new(&scene)
        .layer("back", "normal", solid(2, 2, [0, 160, 0, 255]))
        .layer("ctl", "normal", solid(2, 2, [255, 255, 255, 255]))
        .load(16, 16, None);
    let img = r.capture().unwrap();
    assert!(near(at(&img, 8, 8), [0, 160, 0], 3) && near(at(&img, 1, 1), [0, 160, 0], 3), "{:?}", at(&img, 8, 8));
}

#[test]
fn scripts_move_only_their_own_layer_when_names_repeat() {
    // two layers named "Twin"; a script on the second moves it, the first stays where it is
    let script = "export function update(v) { thisLayer.origin = new Vec3(40, 8, 0); return v; }";
    let scene = ortho(64, 16, &format!(
        r#"{{"id":41,"name":"Twin","image":"models/red.json","origin":"8 8 0","size":"8 8"}},
           {{"id":42,"name":"Twin","image":"models/blue.json","origin":"56 8 0","size":"8 8","angles":{{"value":"0 0 0","script":{}}}}}"#,
        serde_json::to_string(script).unwrap()
    ));
    let mut r = Pkg::new(&scene)
        .layer("red", "normal", solid(2, 2, [220, 30, 30, 255]))
        .layer("blue", "normal", solid(2, 2, [30, 30, 220, 255]))
        .load(64, 16, None);
    r.update(0.1, &FrameInputs::default());
    let img = r.capture().unwrap();
    assert!(near(at(&img, 8, 8), [220, 30, 30], 3), "the other Twin did not move: {:?}", at(&img, 8, 8));
    assert!(near(at(&img, 40, 8), [30, 30, 220], 3), "the scripted Twin moved: {:?}", at(&img, 40, 8));
    assert!(near(at(&img, 56, 8), [0, 0, 0], 1));
}

#[test]
fn a_layers_own_composite_name_means_its_image_so_far() {
    // a post-process layer's effect reads `_rt_imageLayerComposite_<its own id>_b`: that is the
    // layer itself, not a stored result from before the scene was drawn
    let scene = ortho(16, 16, r#"{"id":51,"name":"Back","image":"models/back.json","origin":"8 8 0","size":"16 16"},
        {"id":52,"name":"Post","image":"models/post.json","origin":"8 8 0","size":"16 16",
         "effects":[{"file":"effects/copy/effect.json","passes":[{"textures":["_rt_imageLayerComposite_52_b"]}]}]}"#);
    let mut r = with_copy_effect(Pkg::new(&scene))
        .layer("back", "normal", solid(2, 2, [0, 160, 0, 255]))
        .layer("post", "normal", solid(2, 2, [200, 120, 0, 255]))
        .load(16, 16, None);
    let img = r.capture().unwrap();
    assert!(near(at(&img, 8, 8), [200, 120, 0], 3), "{:?}", at(&img, 8, 8));
}

#[test]
fn scripted_children_of_hidden_parents_stay_hidden() {
    // a widget subtree is hidden at its root; the child's script moves it and even asks to be
    // visible, but a hidden parent hides everything below it
    let script = "export function update(v) { thisLayer.origin = new Vec3(4, 0, 0); thisLayer.visible = true; return v; }";
    let scene = ortho(32, 16, &format!(
        r#"{{"id":61,"name":"Holder","image":"models/holder.json","origin":"8 8 0","size":"4 4","visible":false}},
           {{"id":62,"name":"Clock","image":"models/dot.json","origin":"8 0 0","size":"8 8","parent":61,"angles":{{"value":"0 0 0","script":{}}}}}"#,
        serde_json::to_string(script).unwrap()
    ));
    let mut r = Pkg::new(&scene)
        .layer("holder", "normal", solid(2, 2, [90, 90, 90, 255]))
        .layer("dot", "normal", solid(2, 2, [255, 255, 255, 255]))
        .load(32, 16, None);
    r.update(0.1, &FrameInputs::default());
    let img = r.capture().unwrap();
    let lit = img.pixels.as_chunks::<4>().0.iter().filter(|p| p[0] > 50).count();
    assert_eq!(lit, 0, "nothing of the hidden subtree draws");
}
