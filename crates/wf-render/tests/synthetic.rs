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
    let scene = ortho(
        64,
        64,
        r#"{"id":1,"name":"BG","image":"models/bg.json","origin":"32 32 0","size":"64 64"},
           {"id":2,"name":"FG","image":"models/fg.json","origin":"32 32 0","size":"32 32","alpha":0.5}"#,
    );
    let mut r = Pkg::new(&scene).layer("bg", "normal", solid(4, 4, [0, 200, 0, 255])).layer("fg", "translucent", solid(4, 4, [200, 0, 0, 255])).load(64, 64, None);
    assert_eq!(r.report().image_layers, 2);
    let img = r.capture().unwrap();
    assert!(near(at(&img, 2, 2), [0, 200, 0], 3), "{:?}", at(&img, 2, 2));
    assert!(near(at(&img, 32, 32), [100, 100, 0], 3), "{:?}", at(&img, 32, 32));
    // overlay is 32 px: 20 px from the centre is background again
    assert!(near(at(&img, 32, 54), [0, 200, 0], 3));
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
    let scene = ortho(
        64,
        64,
        r#"{"id":1,"name":"L","image":"models/bg.json","origin":"32 32 0","size":"64 64",
            "effects":[{"file":"effects/pulse/effect.json","passes":[{"constantshadervalues":{"boost":0.5}},{}]}]}"#,
    );
    let effect = r#"{"passes":[
        {"material":"materials/p0.json","target":"_rt_Half","bind":[{"name":"previous","index":0}]},
        {"material":"materials/p1.json","bind":[{"name":"_rt_Half","index":0},{"name":"previous","index":1}]}],
        "fbos":[{"name":"_rt_Half","scale":2}]}"#;
    let p0v = "attribute vec3 a_Position; attribute vec2 a_TexCoord; varying vec2 v_TexCoord;
        void main() { gl_Position = vec4(a_Position, 1.0); v_TexCoord = a_TexCoord; }";
    let p0f = "uniform sampler2D g_Texture0; uniform float g_Time; uniform float g_Boost; // {\"material\":\"boost\",\"default\":0.2}
        varying vec2 v_TexCoord;
        void main() { vec4 c = texSample2D(g_Texture0, v_TexCoord); c.r = saturate(c.r + g_Boost * abs(sin(g_Time))); gl_FragColor = c; }";
    let p1f = "uniform sampler2D g_Texture0; uniform sampler2D g_Texture1; varying vec2 v_TexCoord;
        void main() { vec4 fx = texSample2D(g_Texture0, v_TexCoord); vec4 o = texSample2D(g_Texture1, v_TexCoord); gl_FragColor = vec4(fx.r, o.g, fx.b, 1.0); }";
    let mut r = Pkg::new(&scene)
        .layer("bg", "normal", solid(4, 4, [100, 100, 100, 255]))
        .add("effects/pulse/effect.json", effect)
        .add("effects/pulse/materials/p0.json", r#"{"passes":[{"shader":"p0"}]}"#)
        .add("effects/pulse/materials/p1.json", r#"{"passes":[{"shader":"p1"}]}"#)
        .add("effects/pulse/shaders/p0.vert", p0v)
        .add("effects/pulse/shaders/p0.frag", p0f)
        .add("effects/pulse/shaders/p1.vert", VS)
        .add("effects/pulse/shaders/p1.frag", p1f)
        .load(64, 64, None);
    assert_eq!((r.report().effects_loaded, r.report().effect_passes), (1, 2));
    let a = r.capture().unwrap();
    r.update(std::f32::consts::FRAC_PI_2, &FrameInputs::default());
    let b = r.capture().unwrap();
    assert!(near(at(&a, 32, 32), [100, 100, 100], 3), "{:?}", at(&a, 32, 32));
    assert!(at(&b, 32, 32)[0] > 215 && near(at(&b, 32, 32), [at(&b, 32, 32)[0], 100, 100], 3), "{:?}", at(&b, 32, 32));
    let c = compare(&a, &b).unwrap();
    assert!(c.mae > 30.0 && c.psnr.is_finite());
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
fn scripted_text_layer_updates_when_the_script_changes_it() {
    let scene = ortho(
        256,
        128,
        r#"{"id":1,"name":"Clock","origin":"128 64 0","size":"240 100","pointsize":36,"color":"1 1 1",
            "text":{"value":"00:00","script":"export function update(v) { return engine.runtime < 0.5 ? '11:11' : '88:88'; }"}}"#,
    );
    let mut r = Pkg::new(&scene).load(256, 128, None);
    assert_eq!((r.report().text_layers, r.report().scripts_loaded), (1, 1));
    r.update(0.1, &FrameInputs::default());
    let a = r.capture().unwrap();
    r.update(0.9, &FrameInputs::default());
    let b = r.capture().unwrap();
    let lit = |i: &Rgba| i.pixels.as_chunks::<4>().0.iter().filter(|p| p[0] > 128).count();
    assert!(lit(&a) > 50 && lit(&b) > 50, "{} {}", lit(&a), lit(&b));
    assert_ne!(a, b);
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
    let scene = r#"{"camera":{"eye":"0 0 100","center":"0 0 0","up":"0 1 0"},
        "general":{"orthogonalprojection":null,"fov":60,"nearz":0.1,"farz":1000,"clearcolor":"0 0 0"},
        "objects":[
          {"id":1,"name":"Near","image":"models/near.json","origin":"0 0 20","size":"20 20"},
          {"id":2,"name":"Far","image":"models/far.json","origin":"0 0 -20","size":"200 200"},
          {"id":3,"name":"Lamp","light":"point","origin":"0 0 50","color":"1 0.5 0","radius":50},
          {"id":4,"name":"Music","sound":["sounds/a.wav"],"volume":0.65,"playbackmode":"loop"}]}"#;
    let mat = |n: &str| format!(r#"{{"passes":[{{"shader":"img","depthtest":"enabled","depthwrite":"enabled","textures":["{n}"]}}]}}"#);
    let mut r = Pkg::new(scene)
        .add("models/near.json", r#"{"material":"materials/near.json"}"#)
        .add("models/far.json", r#"{"material":"materials/far.json"}"#)
        .add("materials/near.json", mat("near"))
        .add("materials/far.json", mat("far"))
        .add("materials/near.tex", solid(2, 2, [255, 0, 0, 255]))
        .add("materials/far.tex", solid(2, 2, [0, 0, 255, 255]))
        .add("sounds/a.wav", b"RIFFfake".to_vec())
        .load(64, 64, None);
    assert_eq!((r.report().lights, r.report().sounds), (1, 1));
    let s = &r.sounds()[0];
    assert_eq!((s.name.as_str(), s.mode.as_str()), ("Music", "loop"));
    assert!((s.volume - 0.65).abs() < 1e-4 && s.files[0].1.as_deref() == Some(&b"RIFFfake"[..]));
    let img = r.capture().unwrap();
    assert!(near(at(&img, 32, 32), [255, 0, 0], 2), "near quad occludes: {:?}", at(&img, 32, 32));
    assert!(near(at(&img, 2, 2), [0, 0, 255], 2), "far quad around it: {:?}", at(&img, 2, 2));
}

struct Fountain;

impl ParticleSimulator for Fountain {
    fn simulate(&mut self, req: &ParticleRequest, out: &mut Vec<ParticleInstance>) {
        let x = req.transform[12] + req.time * 10.0;
        out.push(ParticleInstance { position: [x, req.transform[13], 0.0], size: 8.0, color: [1.0, 1.0, 0.0, 1.0], ..Default::default() });
    }
}

#[test]
fn particles_draw_simulator_instances_with_the_preset_material() {
    let scene = ortho(64, 16, r#"{"id":1,"name":"P","particle":"particles/p.json","origin":"8 8 0"}"#);
    let mut r = Pkg::new(&scene)
        .add("particles/p.json", r#"{"material":"materials/spark.json","maxcount":10,"emitter":[],"renderer":[{"name":"sprite"}]}"#)
        .add("materials/spark.json", r#"{"passes":[{"shader":"genericparticle","blending":"translucent","textures":["spark"]}]}"#)
        .add("materials/spark.tex", solid(2, 2, [255, 255, 255, 255]))
        .load(64, 16, None);
    assert_eq!(r.report().particle_systems, 1, "{:?}", r.report());
    assert!(near(at(&r.capture().unwrap(), 8, 8), [0, 0, 0], 1), "no simulator → nothing drawn");
    r.set_particle_simulator(Box::new(Fountain));
    r.update(4.0, &FrameInputs::default());
    let img = r.capture().unwrap();
    assert!(near(at(&img, 48, 8), [255, 255, 0], 2), "{:?}", at(&img, 48, 8));
    assert!(near(at(&img, 8, 8), [0, 0, 0], 1));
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
