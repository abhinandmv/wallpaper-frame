//! Runs the built binary against synthetic data in temp folders, plus read-only checks
//! against a local Wallpaper Engine install that skip when it is absent.

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_wallpaper-frame-cli");
const WORKSHOP: &str = r"B:\Games\Steam\steamapps\workshop\content\431960";
const ASSETS: &str = r"B:\Games\Steam\steamapps\common\wallpaper_engine\assets";

/// A unique temp folder, removed on drop.
struct Tmp(PathBuf);

impl Tmp {
    fn new(tag: &str) -> Tmp {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let d = std::env::temp_dir().join(format!("wf-cli-{tag}-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        Tmp(d)
    }

    fn put(&self, rel: &str, body: impl AsRef<[u8]>) -> PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        p
    }
}

impl Drop for Tmp {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn run(args: &[&str]) -> Output {
    Command::new(BIN).args(args).output().expect("binary runs")
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn ok(args: &[&str]) -> String {
    let o = run(args);
    assert!(o.status.success(), "{args:?} failed: {}\n{}", out(&o), err(&o));
    out(&o)
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// 2x1 R8 texture: pixels 10 and 250.
fn r8_tex() -> Vec<u8> {
    let mut b = b"TEXV0005\0TEXI0001\0".to_vec();
    for v in [9u32, 0, 2, 1, 2, 1, 0] {
        b.extend(v.to_le_bytes());
    }
    b.extend(b"TEXB0002\0");
    for v in [1u32, 1, 2, 1, 0, 0, 2] {
        b.extend(v.to_le_bytes());
    }
    b.extend([10, 250]);
    b
}

const SCENE: &str = r#"{
  "camera": { "center": "0 0 -1", "eye": "0 0 0", "up": "0 1 0" },
  "general": { "orthogonalprojection": { "width": 64, "height": 32 }, "mysteryflag": 1 },
  "objects": [
    { "id": 1, "name": "Mover", "origin": { "value": "1 2 3", "script": "export function update(v) { v.x += 1; return v; }" } },
    { "id": 2, "name": "Group" }
  ]
}"#;

/// A scene wallpaper folder: project.json + scene.pkg holding scene.json and a texture.
fn scene_wallpaper(t: &Tmp, scene: &str) -> PathBuf {
    let dir = t.0.join("wall");
    t.put(
        "wall/project.json",
        r#"{ "title": "Synthetic Scene", "type": "scene", "file": "scene.json", "preview": "preview.png",
             "general": { "properties": { "speed": { "type": "slider", "text": "Speed", "value": 0.5, "order": 1 } } } }"#,
    );
    let pkg = wf_pkg::ArchiveBuilder::new().file("scene.json", scene).file("materials/dot.tex", r8_tex()).build(1);
    t.put("wall/scene.pkg", pkg);
    dir
}

fn png(t: &Tmp, name: &str, pixels: Vec<u8>) -> PathBuf {
    t.put(name, wf_render::encode_png(&wf_render::Rgba { width: 2, height: 2, pixels }))
}

#[test]
fn usage_errors_exit_2_and_help_exits_0() {
    for bad in [&[][..], &["nope"], &["pkg"], &["pkg", "list"], &["render", "w"], &["list", "--bogus"], &["tex", "png", "a"]] {
        let o = run(bad);
        assert_eq!(o.status.code(), Some(2), "{bad:?}");
        assert!(err(&o).contains("Usage:"), "{bad:?}: {}", err(&o));
    }
    assert!(ok(&["--help"]).contains("Commands:"));
    assert!(ok(&["render", "--help"]).contains("--frames"));
    assert!(ok(&["version"]).starts_with("wallpaper-frame-cli "));
}

#[test]
fn missing_files_exit_1() {
    let o = run(&["pkg", "list", r"Z:\definitely\not\here.pkg"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(err(&o).starts_with("error:"));
}

#[test]
fn list_and_info_on_a_synthetic_library() {
    let t = Tmp::new("lib");
    let wall = scene_wallpaper(&t, SCENE);
    let listed = ok(&["list", "--roots", s(&t.0)]);
    assert!(listed.contains("scene\tSynthetic Scene"), "{listed}");
    let json: serde_json::Value = serde_json::from_str(&ok(&["list", "--roots", s(&t.0), "--json"])).unwrap();
    assert_eq!(json[0]["title"], "Synthetic Scene");
    assert_eq!(json[0]["kind"], "scene");

    let info = ok(&["info", s(&wall)]);
    assert!(info.contains("title:   Synthetic Scene"), "{info}");
    assert!(info.contains("speed (slider) = 0.5"), "{info}");
    let info: serde_json::Value = serde_json::from_str(&ok(&["info", s(&wall), "--json"])).unwrap();
    assert!(info["size"].as_u64().unwrap() > 0);
    assert_eq!(info["item"]["manifest"]["settings"][0]["key"], "speed");

    // a missing root is a warning, not a failure
    let o = run(&["list", "--roots", s(&t.0.join("missing"))]);
    assert!(o.status.success());
    assert!(err(&o).contains("warning:"));
}

#[test]
fn default_list_scans_only_the_wallpaper_folder() {
    let t = Tmp::new("defaults");
    let home = t.0.join("home");
    t.put("home/Pictures/holiday.png", b"x");
    t.put("home/Videos/family.mp4", b"x");
    // the default wallpaper folder sits next to the program
    let walls = std::path::Path::new(BIN).parent().unwrap().join("wallpapers");
    let sea = format!("sea{}", std::process::id());
    std::fs::create_dir_all(&walls).unwrap();
    std::fs::write(walls.join(format!("{sea}.mp4")), b"x").unwrap();
    t.put("home/Pictures/wallpaper frame/old.mp4", b"x");
    t.put("chosen/dunes.png", b"x");
    let list = || {
        let o = Command::new(BIN)
            .arg("list")
            .env("USERPROFILE", &home)
            .env("APPDATA", t.0.join("appdata"))
            .env("WF_STEAM_ROOT", t.0.join("no-steam"))
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", err(&o));
        out(&o)
    };
    let listed = list();
    let _ = std::fs::remove_file(walls.join(format!("{sea}.mp4")));
    assert!(listed.contains(&format!("\t{sea}\t")) && !listed.contains("holiday") && !listed.contains("family"), "{listed}");
    assert!(!listed.contains("\told\t"), "the old Pictures default is not scanned: {listed}");
    // A folder picked in settings replaces the default.
    let chosen = t.0.join("chosen").to_string_lossy().replace('\\', "\\\\");
    t.put("appdata/wallpaper-frame/settings.json", format!(r#"{{ "library_folder": "{chosen}" }}"#));
    let listed = list();
    assert!(listed.contains("\tdunes\t") && !listed.contains(&sea), "{listed}");
}

#[test]
fn pkg_list_extract_and_textures() {
    let t = Tmp::new("pkg");
    let wall = scene_wallpaper(&t, SCENE);
    let pkg = wall.join("scene.pkg");
    let listed = ok(&["pkg", "list", s(&pkg)]);
    assert!(listed.starts_with("PKGV0001, 2 entries"), "{listed}");
    assert!(listed.contains("materials/dot.tex"));

    let dest = t.0.join("out");
    ok(&["pkg", "extract", s(&pkg), s(&dest), "--filter", "*.TEX"]);
    assert_eq!(std::fs::read(dest.join("materials/dot.tex")).unwrap(), r8_tex());
    assert!(!dest.join("scene.json").exists(), "filter ignored");

    let entry = format!("{}:materials/dot.tex", s(&pkg));
    let info = ok(&["tex", "info", &entry]);
    assert!(info.contains("format:       R8") && info.contains("image size:   2x1"), "{info}");
    let png_out = t.0.join("dot.png");
    ok(&["tex", "png", &entry, s(&png_out)]);
    let img = wf_render::decode_image(&std::fs::read(&png_out).unwrap()).unwrap();
    assert_eq!((img.width, img.height, &img.pixels[..]), (2, 1, &[10, 10, 10, 255, 250, 250, 250, 255][..]));
    assert_eq!(run(&["tex", "png", &entry, s(&png_out), "--mip", "5"]).status.code(), Some(1));
    assert_eq!(run(&["mdl", "info", &entry]).status.code(), Some(1), "a texture is not a model");
}

#[test]
fn pkg_extract_refuses_escaping_entries() {
    let t = Tmp::new("evil");
    let evil = t.put("evil.pkg", wf_pkg::ArchiveBuilder::new().file("../escaped.txt", "x").build(1));
    let o = run(&["pkg", "extract", s(&evil), s(&t.0.join("out"))]);
    assert_eq!(o.status.code(), Some(1), "{}", out(&o));
    assert!(!t.0.join("escaped.txt").exists());
}

#[test]
fn scene_info_counts_and_unknown_fields() {
    let t = Tmp::new("scene");
    let wall = scene_wallpaper(&t, SCENE);
    let text = ok(&["scene", "info", s(&wall)]);
    assert!(text.contains("nodes:     2") && text.contains("scripts:   1"), "{text}");
    let j: serde_json::Value = serde_json::from_str(&ok(&["scene", "info", s(&wall), "--json"])).unwrap();
    assert_eq!(j["nodes"], 2);
    assert_eq!(j["kinds"]["group"], 2);
    assert_eq!(j["scripts"], 1);
    assert!(j["unknown_fields"].as_array().unwrap().iter().any(|f| f == "general.mysteryflag"), "{j}");
    // a scene.pkg path works too
    assert!(ok(&["scene", "info", s(&wall.join("scene.pkg"))]).contains("nodes:     2"));
}

#[test]
fn scripts_check_passes_and_reports_errors() {
    let t = Tmp::new("scripts");
    let wall = scene_wallpaper(&t, SCENE);
    let text = ok(&["scripts", "check", s(&wall), "--frames", "3"]);
    assert!(text.contains("1 scripts, 1 loaded, 3 frames, 0 errors"), "{text}");

    let broken = SCENE.replace("v.x += 1; return v;", "return undefinedThing.x;");
    let t2 = Tmp::new("scripts-bad");
    let wall = scene_wallpaper(&t2, &broken);
    let o = run(&["scripts", "check", s(&wall), "--json"]);
    assert_eq!(o.status.code(), Some(1), "{}", out(&o));
    let j: serde_json::Value = serde_json::from_str(&out(&o)).unwrap();
    assert!(j["errors"][0].as_str().unwrap().contains("undefinedThing"), "{j}");
}

#[test]
fn compare_reports_identical_and_different_images() {
    let t = Tmp::new("cmp");
    let a = png(&t, "a.png", vec![0, 0, 0, 255, 255, 255, 255, 255, 10, 20, 30, 255, 40, 50, 60, 255]);
    let b = png(&t, "b.png", vec![0, 0, 0, 255, 255, 255, 255, 255, 10, 20, 30, 255, 40, 50, 160, 255]);
    assert!(ok(&["compare", s(&a), s(&a)]).contains("inf (identical)"));
    let diff = t.0.join("diff.png");
    let j: serde_json::Value = serde_json::from_str(&ok(&["compare", s(&a), s(&b), "--diff", s(&diff), "--json"])).unwrap();
    assert_eq!(j["max_diff"], 100);
    assert_eq!(j["identical"], false);
    assert!(j["psnr"].as_f64().unwrap() < 30.0);
    assert!(diff.is_file());

    let small = t.put("small.png", wf_render::encode_png(&wf_render::Rgba { width: 1, height: 1, pixels: vec![0; 4] }));
    assert_eq!(run(&["compare", s(&a), s(&small)]).status.code(), Some(1));
}

#[test]
fn shader_check_on_synthetic_pairs() {
    let t = Tmp::new("shader");
    let vs = t.put(
        "ok.vert",
        "uniform mat4 g_ModelViewProjectionMatrix;\nattribute vec3 a_Position;\nattribute vec2 a_TexCoord;\nvarying vec2 v_TexCoord;\n\
         void main() { gl_Position = mul(vec4(a_Position, 1.0), g_ModelViewProjectionMatrix); v_TexCoord = a_TexCoord; }\n",
    );
    let fs = t.put("ok.frag", "uniform sampler2D g_Texture0;\nvarying vec2 v_TexCoord;\nvoid main() { gl_FragColor = texSample2D(g_Texture0, v_TexCoord); }\n");
    let bad = t.put("bad.frag", "void main() { gl_FragColor = undefined_thing; }\n");
    assert!(ok(&["shader", "check", "--assets", s(&t.0), s(&vs), s(&fs)]).contains("1 passed, 0 failed"));
    let o = run(&["shader", "check", "--assets", s(&t.0), s(&vs), s(&bad)]);
    assert_eq!(o.status.code(), Some(1));
    assert!(out(&o).contains("undefined_thing"), "{}", out(&o));
}

// ---------------------------------------------------------------- local install (read-only)

fn local_scene() -> Option<PathBuf> {
    let mut dirs: Vec<PathBuf> = std::fs::read_dir(WORKSHOP).ok()?.flatten().map(|e| e.path()).collect();
    dirs.sort();
    dirs.into_iter().find(|d| d.join("scene.pkg").is_file() && wf_library::Manifest::load(d).is_ok_and(|m| m.kind == wf_library::Kind::Scene))
}

#[test]
fn local_list_pkg_and_scene_info() {
    let Some(scene) = local_scene() else {
        eprintln!("no local workshop scenes; skipping");
        return;
    };
    let listed = ok(&["list", "--roots", WORKSHOP]);
    assert!(listed.lines().count() > 0);
    let pkg = ok(&["pkg", "list", s(&scene.join("scene.pkg"))]);
    assert!(pkg.contains("scene.json"), "{pkg}");
    let j: serde_json::Value = serde_json::from_str(&ok(&["scene", "info", s(&scene), "--json"])).unwrap();
    assert!(j["nodes"].as_u64().unwrap() > 0, "{j}");
}

#[test]
fn local_render_to_png() {
    let Some(scene) = local_scene() else {
        eprintln!("no local workshop scenes; skipping");
        return;
    };
    if !Path::new(ASSETS).is_dir() {
        eprintln!("no stock assets; skipping");
        return;
    }
    let t = Tmp::new("render");
    let png_out = t.0.join("frame.png");
    ok(&["render", s(&scene), s(&png_out), "--size", "320x180", "--time", "0.5", "--frames", "2"]);
    let img = wf_render::decode_image(&std::fs::read(&png_out).unwrap()).unwrap();
    assert_eq!((img.width, img.height), (320, 180));
    assert!(img.pixels.chunks(4).any(|p| p[..3] != [0, 0, 0]), "frame is all black");
}
