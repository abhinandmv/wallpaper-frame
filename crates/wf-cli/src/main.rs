//! `wallpaper-frame-cli`: inspect and test wallpapers from the command line.
//!
//! Exit codes: 0 success, 1 the command ran but failed, 2 bad arguments.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use serde_json::{Value as Json, json};
use wf_library::{Catalog, Item, Kind, Manifest};
use wf_pkg::{Archive, Model, Texture};
use wf_scene::{NodeKind, Prop, Scene, UserValues};

const USAGE: &str = "\
wallpaper-frame-cli - inspect and test wallpapers

Usage: wallpaper-frame-cli <command> [args]

Commands:
  list [--roots DIR...] [--json]         list wallpapers in the library
  info <id|title|path> [--json]          project.json details and settings
  pkg list <scene.pkg> [--json]          files inside a scene.pkg
  pkg extract <scene.pkg> <out_dir> [--filter GLOB]
  tex info <file.tex|pkg:entry> [--json] texture header
  tex png <tex> <out.png> [--mip N]      decode a texture to PNG
  mdl info <file.mdl|pkg:entry> [--json] model summary
  scene info <wallpaper> [--json]        scene node/effect/script counts
  shader check [--assets DIR] [<vert> <frag>] [--json]
  render <wallpaper> <out.png> [--size WxH] [--time S] [--frames N] [--warp] [--media-art IMG]
  compare <a.png> <b.png> [--diff out.png] [--json]
  scripts check <wallpaper> [--frames N] [--json]
  version

Run `wallpaper-frame-cli <command> --help` for details.
";

const LIST_HELP: &str = "\
Usage: wallpaper-frame-cli list [--roots DIR...] [--json]

Scans folders for wallpapers and prints id, kind, title and folder (tab separated).
Default roots: %USERPROFILE%\\Videos, %USERPROFILE%\\Pictures, installed Wallpaper Engine
workshop folders and %LOCALAPPDATA%\\wallpaper-frame\\downloads. Warnings go to stderr.
";

const INFO_HELP: &str = "\
Usage: wallpaper-frame-cli info <id|title|path> [--json]

Shows a wallpaper's project.json details, user properties with defaults, preview, entry
and size on disk. A path may be a wallpaper folder or file; anything else is looked up by
id, then title, in the default library.
";

const PKG_HELP: &str = "\
Usage: wallpaper-frame-cli pkg list <scene.pkg> [--json]
       wallpaper-frame-cli pkg extract <scene.pkg> <out_dir> [--filter GLOB]

`list` prints every entry and its size. `extract` writes entries below out_dir (entries
that would leave out_dir are refused). GLOB matches the entry path, `*` and `?`, case-insensitive.
";

const TEX_HELP: &str = "\
Usage: wallpaper-frame-cli tex info <file.tex|scene.pkg:entry> [--json]
       wallpaper-frame-cli tex png <file.tex|scene.pkg:entry> <out.png> [--mip N]

`info` prints the texture header. `png` decodes image 0 (mip N, default 0) to a PNG;
embedded PNG/JPEG/GIF images are decoded as they are.
";

const MDL_HELP: &str = "\
Usage: wallpaper-frame-cli mdl info <file.mdl|scene.pkg:entry> [--json]

Prints meshes, skeleton and animation clips of a model.
";

const SCENE_HELP: &str = "\
Usage: wallpaper-frame-cli scene info <wallpaper> [--json]

Counts nodes by kind, effects, particle systems and scripts, and lists fields the scene
model does not understand. <wallpaper> is a folder, scene.pkg, scene.json, id or title.
";

const SHADER_HELP: &str = "\
Usage: wallpaper-frame-cli shader check [--assets DIR] [<file.vert> <file.frag>] [--json]

Translates a shader pair to HLSL and compiles it. Without files, audits every stock shader
pair in <assets>\\shaders (the engine's native HLSL folder is skipped). DIR defaults to the Wallpaper Engine assets found through Steam.
Exits 1 when any shader fails.
";

const RENDER_HELP: &str = "\
Usage: wallpaper-frame-cli render <wallpaper> <out.png> [--size WxH] [--time SECONDS]
                              [--frames N] [--warp] [--media-art IMG]

Renders a scene offscreen to a PNG. The scene is stepped N frames (default 1) evenly up to
SECONDS (default 0). Size defaults to 1920x1080. --warp uses the software rasteriser.
--media-art feeds a made-up playing track with IMG (PNG/JPEG) as its cover before the
first frame, for scenes with a now-playing widget.
";

const COMPARE_HELP: &str = "\
Usage: wallpaper-frame-cli compare <a.png> <b.png> [--diff out.png] [--json]

Prints PSNR, SSIM, mean absolute error and largest channel difference of two same-sized
images; --diff writes the amplified difference image.
";

const SCRIPTS_HELP: &str = "\
Usage: wallpaper-frame-cli scripts check <wallpaper> [--frames N] [--json]

Loads every SceneScript of a scene and runs N frames (default 10). Exits 1 on any error.
";

const VERSION_HELP: &str = "Usage: wallpaper-frame-cli version\n";

#[derive(Debug, PartialEq)]
enum Cmd {
    Help(&'static str),
    Version,
    List { roots: Option<Vec<PathBuf>>, json: bool },
    Info { query: String, json: bool },
    PkgList { pkg: PathBuf, json: bool },
    PkgExtract { pkg: PathBuf, out: PathBuf, filter: Option<String> },
    TexInfo { src: String, json: bool },
    TexPng { src: String, out: PathBuf, mip: usize },
    MdlInfo { src: String, json: bool },
    SceneInfo { wallpaper: String, json: bool },
    ShaderCheck { assets: Option<PathBuf>, pair: Option<(PathBuf, PathBuf)>, json: bool },
    Render { wallpaper: String, out: PathBuf, size: (u32, u32), time: f32, frames: u32, warp: bool, media_art: Option<PathBuf> },
    Compare { a: PathBuf, b: PathBuf, diff: Option<PathBuf>, json: bool },
    ScriptsCheck { wallpaper: String, frames: u32, json: bool },
}

/// A bad command line: what went wrong and the usage text to show.
#[derive(Debug, PartialEq)]
struct UsageError {
    msg: String,
    usage: &'static str,
}

#[derive(Default)]
struct Flags {
    pos: Vec<String>,
    vals: HashMap<&'static str, Vec<String>>,
    on: HashSet<&'static str>,
}

impl Flags {
    fn one(&self, name: &str) -> Option<&str> {
        self.vals.get(name).and_then(|v| v.first()).map(String::as_str)
    }
}

/// Splits flags from positionals. `values` take one argument, `multi` take one or more.
fn flags(
    args: &[String],
    switches: &[&'static str],
    values: &[&'static str],
    multi: &[&'static str],
) -> Result<Flags, String> {
    let mut f = Flags::default();
    let mut it = args.iter().peekable();
    while let Some(a) = it.next() {
        if !a.starts_with("--") || a.len() == 2 {
            f.pos.push(a.clone());
        } else if let Some(&s) = switches.iter().find(|s| **s == a) {
            f.on.insert(s);
        } else if let Some(&v) = values.iter().find(|v| **v == a) {
            let val = it.next().ok_or_else(|| format!("{a} needs a value"))?;
            f.vals.insert(v, vec![val.clone()]);
        } else if let Some(&m) = multi.iter().find(|m| **m == a) {
            let mut got = Vec::new();
            while let Some(v) = it.next_if(|v| !v.starts_with("--")) {
                got.push(v.clone());
            }
            if got.is_empty() {
                return Err(format!("{a} needs at least one value"));
            }
            f.vals.entry(m).or_default().extend(got);
        } else {
            return Err(format!("unknown option {a}"));
        }
    }
    Ok(f)
}

fn num<T: std::str::FromStr>(f: &Flags, name: &str, default: T) -> Result<T, String> {
    match f.one(name) {
        None => Ok(default),
        Some(s) => s.parse().map_err(|_| format!("{name}: not a valid number: {s}")),
    }
}

fn parse(args: &[String]) -> Result<Cmd, UsageError> {
    let Some(cmd) = args.first() else {
        return Err(UsageError { msg: "missing command".into(), usage: USAGE });
    };
    let (sub, rest) = match cmd.as_str() {
        "pkg" | "tex" | "mdl" | "scene" | "shader" | "scripts" => match args.get(1) {
            Some(s) if !s.starts_with('-') => (Some(s.as_str()), &args[2..]),
            _ => (None, &args[1..]),
        },
        _ => (None, &args[1..]),
    };
    let usage = match cmd.as_str() {
        "help" | "--help" | "-h" => return Ok(Cmd::Help(USAGE)),
        "version" | "--version" | "-V" => VERSION_HELP,
        "list" => LIST_HELP,
        "info" => INFO_HELP,
        "pkg" => PKG_HELP,
        "tex" => TEX_HELP,
        "mdl" => MDL_HELP,
        "scene" => SCENE_HELP,
        "shader" => SHADER_HELP,
        "render" => RENDER_HELP,
        "compare" => COMPARE_HELP,
        "scripts" => SCRIPTS_HELP,
        other => return Err(UsageError { msg: format!("unknown command {other:?}"), usage: USAGE }),
    };
    if rest.iter().any(|a| a == "--help" || a == "-h") {
        return Ok(Cmd::Help(usage));
    }
    parse_cmd(cmd, sub, rest).map_err(|msg| UsageError { msg, usage })
}

fn parse_cmd(cmd: &str, sub: Option<&str>, rest: &[String]) -> Result<Cmd, String> {
    let json = ["--json"];
    let exact = |f: &Flags, n: usize| -> Result<(), String> {
        match f.pos.len().cmp(&n) {
            std::cmp::Ordering::Less => Err("missing argument".into()),
            std::cmp::Ordering::Greater => Err(format!("unexpected argument {:?}", f.pos[n])),
            std::cmp::Ordering::Equal => Ok(()),
        }
    };
    Ok(match (cmd, sub) {
        ("version" | "--version" | "-V", None) => {
            exact(&flags(rest, &[], &[], &[])?, 0)?;
            Cmd::Version
        }
        ("list", None) => {
            let f = flags(rest, &json, &[], &["--roots"])?;
            exact(&f, 0)?;
            let roots = f.vals.get("--roots").map(|r| r.iter().map(PathBuf::from).collect());
            Cmd::List { roots, json: f.on.contains("--json") }
        }
        ("info", None) => {
            let f = flags(rest, &json, &[], &[])?;
            exact(&f, 1)?;
            Cmd::Info { query: f.pos[0].clone(), json: f.on.contains("--json") }
        }
        ("pkg", Some("list")) => {
            let f = flags(rest, &json, &[], &[])?;
            exact(&f, 1)?;
            Cmd::PkgList { pkg: f.pos[0].clone().into(), json: f.on.contains("--json") }
        }
        ("pkg", Some("extract")) => {
            let f = flags(rest, &[], &["--filter"], &[])?;
            exact(&f, 2)?;
            Cmd::PkgExtract { pkg: f.pos[0].clone().into(), out: f.pos[1].clone().into(), filter: f.one("--filter").map(Into::into) }
        }
        ("tex", Some("info")) => {
            let f = flags(rest, &json, &[], &[])?;
            exact(&f, 1)?;
            Cmd::TexInfo { src: f.pos[0].clone(), json: f.on.contains("--json") }
        }
        ("tex", Some("png")) => {
            let f = flags(rest, &[], &["--mip"], &[])?;
            exact(&f, 2)?;
            Cmd::TexPng { src: f.pos[0].clone(), out: f.pos[1].clone().into(), mip: num(&f, "--mip", 0)? }
        }
        ("mdl", Some("info")) => {
            let f = flags(rest, &json, &[], &[])?;
            exact(&f, 1)?;
            Cmd::MdlInfo { src: f.pos[0].clone(), json: f.on.contains("--json") }
        }
        ("scene", Some("info")) => {
            let f = flags(rest, &json, &[], &[])?;
            exact(&f, 1)?;
            Cmd::SceneInfo { wallpaper: f.pos[0].clone(), json: f.on.contains("--json") }
        }
        ("shader", Some("check")) => {
            let f = flags(rest, &json, &["--assets"], &[])?;
            let pair = match f.pos.as_slice() {
                [] => None,
                [v, fr] => Some((v.into(), fr.into())),
                [_] => return Err("give both a .vert and a .frag file".into()),
                [_, _, x, ..] => return Err(format!("unexpected argument {x:?}")),
            };
            Cmd::ShaderCheck { assets: f.one("--assets").map(Into::into), pair, json: f.on.contains("--json") }
        }
        ("render", None) => {
            let f = flags(rest, &["--warp"], &["--size", "--time", "--frames", "--media-art"], &[])?;
            exact(&f, 2)?;
            let size = match f.one("--size") {
                None => (1920, 1080),
                Some(s) => parse_size(s).ok_or_else(|| format!("--size: expected WxH, got {s:?}"))?,
            };
            let time: f32 = num(&f, "--time", 0.0)?;
            if !time.is_finite() || time < 0.0 {
                return Err("--time must be 0 or more".into());
            }
            let frames: u32 = num(&f, "--frames", 1)?;
            if frames == 0 {
                return Err("--frames must be at least 1".into());
            }
            let media_art = f.one("--media-art").map(Into::into);
            Cmd::Render { wallpaper: f.pos[0].clone(), out: f.pos[1].clone().into(), size, time, frames, warp: f.on.contains("--warp"), media_art }
        }
        ("compare", None) => {
            let f = flags(rest, &json, &["--diff"], &[])?;
            exact(&f, 2)?;
            Cmd::Compare { a: f.pos[0].clone().into(), b: f.pos[1].clone().into(), diff: f.one("--diff").map(Into::into), json: f.on.contains("--json") }
        }
        ("scripts", Some("check")) => {
            let f = flags(rest, &json, &["--frames"], &[])?;
            exact(&f, 1)?;
            let frames: u32 = num(&f, "--frames", 10)?;
            Cmd::ScriptsCheck { wallpaper: f.pos[0].clone(), frames, json: f.on.contains("--json") }
        }
        (_, Some(s)) => return Err(format!("unknown subcommand {cmd} {s}")),
        (_, None) => return Err(format!("{cmd} needs a subcommand")),
    })
}

/// `1280x720` -> (1280, 720); both sides 1..=16384.
fn parse_size(s: &str) -> Option<(u32, u32)> {
    let (w, h) = s.split_once(['x', 'X'])?;
    let (w, h) = (w.trim().parse().ok()?, h.trim().parse().ok()?);
    let ok = |v: u32| (1..=16384).contains(&v);
    (ok(w) && ok(h)).then_some((w, h))
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse(&args) {
        Err(e) => {
            eprintln!("error: {}\n\n{}", e.msg, e.usage);
            ExitCode::from(2)
        }
        Ok(cmd) => match run(cmd) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                eprintln!("error: {e}");
                ExitCode::from(1)
            }
        },
    }
}

type Res = Result<(), String>;

fn run(cmd: Cmd) -> Res {
    match cmd {
        Cmd::Help(text) => {
            print!("{text}");
            Ok(())
        }
        Cmd::Version => {
            println!("wallpaper-frame-cli {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        Cmd::List { roots, json } => list(roots, json),
        Cmd::Info { query, json } => info(&query, json),
        Cmd::PkgList { pkg, json } => pkg_list(&pkg, json),
        Cmd::PkgExtract { pkg, out, filter } => pkg_extract(&pkg, &out, filter.as_deref()),
        Cmd::TexInfo { src, json } => tex_info(&src, json),
        Cmd::TexPng { src, out, mip } => tex_png(&src, &out, mip),
        Cmd::MdlInfo { src, json } => mdl_info(&src, json),
        Cmd::SceneInfo { wallpaper, json } => scene_info(&wallpaper, json),
        Cmd::ShaderCheck { assets, pair, json } => shader_check(assets, pair, json),
        Cmd::Render { wallpaper, out, size, time, frames, warp, media_art } => render(&wallpaper, &out, size, time, frames, warp, media_art.as_deref()),
        Cmd::Compare { a, b, diff, json } => compare(&a, &b, diff.as_deref(), json),
        Cmd::ScriptsCheck { wallpaper, frames, json } => scripts_check(&wallpaper, frames, json),
    }
}

fn print_json(v: &Json) {
    println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
}

fn kind_name(k: Kind) -> String {
    serde_json::to_value(k).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

// ---------------------------------------------------------------- library

/// Videos, Pictures, workshop folders and our downloads; missing folders left out.
fn default_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .map(|h| vec![h.join("Videos"), h.join("Pictures")])
        .unwrap_or_default();
    roots.extend(wf_library::installed_workshop_dirs());
    if let Some(local) = std::env::var_os("LOCALAPPDATA").filter(|v| !v.is_empty()) {
        roots.push(PathBuf::from(local).join("wallpaper-frame").join("downloads"));
    }
    roots.retain(|r| r.is_dir());
    roots
}

fn list(roots: Option<Vec<PathBuf>>, json: bool) -> Res {
    let cat = Catalog::scan(&roots.unwrap_or_else(default_roots));
    for w in &cat.warnings {
        eprintln!("warning: {w}");
    }
    if json {
        let items: Vec<Json> = cat
            .items
            .iter()
            .map(|i| json!({ "id": i.id, "kind": i.kind, "title": i.title, "path": i.folder, "entry": i.entry }))
            .collect();
        print_json(&Json::Array(items));
    } else {
        for i in &cat.items {
            println!("{}\t{}\t{}\t{}", i.id, kind_name(i.kind), i.title, i.folder.display());
        }
        eprintln!("{} wallpapers", cat.items.len());
    }
    Ok(())
}

fn same(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

/// A path (folder, project.json, loose file), else an id or title in the default library.
fn resolve_item(query: &str) -> Result<Item, String> {
    let p = Path::new(query);
    if p.exists() {
        let p = if p.file_name().is_some_and(|n| n.eq_ignore_ascii_case("project.json")) { p.parent().unwrap_or(p) } else { p };
        let (root, file) = if p.is_dir() { (p, None) } else { (p.parent().unwrap_or(Path::new(".")), Some(p)) };
        let cat = Catalog::scan(&[root]);
        return cat
            .items
            .into_iter()
            .find(|i| match file {
                Some(f) => i.entry.as_deref().is_some_and(|e| same(e, f)),
                None => same(&i.folder, root),
            })
            .ok_or_else(|| format!("{query}: not a wallpaper"));
    }
    Catalog::scan(&default_roots()).find(query).cloned().ok_or_else(|| format!("no wallpaper matches {query:?}"))
}

fn disk_size(p: &Path) -> u64 {
    match std::fs::symlink_metadata(p) {
        Ok(m) if m.is_dir() => std::fs::read_dir(p).map(|rd| rd.flatten().map(|e| disk_size(&e.path())).sum()).unwrap_or(0),
        Ok(m) => m.len(),
        Err(_) => 0,
    }
}

fn human(bytes: u64) -> String {
    let mut v = bytes as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if v < 1024.0 || unit == "GB" {
            return if unit == "B" { format!("{bytes} B") } else { format!("{v:.1} {unit}") };
        }
        v /= 1024.0;
    }
    unreachable!()
}

fn info(query: &str, json: bool) -> Res {
    let item = resolve_item(query)?;
    let loose = item.manifest.is_none();
    let size = match (&item.entry, loose) {
        (Some(e), true) => disk_size(e),
        _ => disk_size(&item.folder),
    };
    if json {
        print_json(&json!({ "item": item, "size": size }));
        return Ok(());
    }
    println!("title:   {}", item.title);
    println!("id:      {}", item.id);
    println!("kind:    {}", kind_name(item.kind));
    println!("folder:  {}", item.folder.display());
    let opt = |p: &Option<PathBuf>| p.as_ref().map_or("-".into(), |p| p.display().to_string());
    println!("entry:   {}", opt(&item.entry));
    println!("preview: {}", opt(&item.preview));
    println!("size:    {} ({size} bytes)", human(size));
    if let Some(m) = &item.manifest {
        if let Some(w) = &m.workshop_id {
            println!("workshop id: {w}");
        }
        if let Some(d) = &m.depends_on {
            println!("depends on:  {d}");
        }
        if let Some(r) = &m.rating {
            println!("rating:  {r}");
        }
        if !m.tags.is_empty() {
            println!("tags:    {}", m.tags.join(", "));
        }
        println!("properties: {}", m.settings.len());
        for s in &m.settings {
            println!("  {} ({}) = {}  {:?}", s.key, s.control, s.default, s.label);
        }
        for (k, v) in &m.overrides {
            println!("  override {k} = {v}");
        }
    }
    Ok(())
}

// ---------------------------------------------------------------- assets

fn glob(pat: &str, name: &str) -> bool {
    fn go(p: &[char], n: &[char]) -> bool {
        match p.split_first() {
            None => n.is_empty(),
            Some(('*', rest)) => (0..=n.len()).any(|i| go(rest, &n[i..])),
            Some(('?', rest)) => !n.is_empty() && go(rest, &n[1..]),
            Some((c, rest)) => n.first() == Some(c) && go(rest, &n[1..]),
        }
    }
    let norm = |s: &str| s.replace('\\', "/").to_lowercase().chars().collect::<Vec<_>>();
    go(&norm(pat), &norm(name))
}

fn open_pkg(p: &Path) -> Result<Archive, String> {
    Archive::open(p).map_err(|e| format!("{}: {e}", p.display()))
}

fn pkg_list(pkg: &Path, json: bool) -> Res {
    let a = open_pkg(pkg)?;
    if json {
        let entries: Vec<Json> = a.entries().iter().map(|e| json!({ "name": e.name, "size": e.size })).collect();
        print_json(&json!({ "version": a.version, "entries": entries }));
    } else {
        println!("PKGV{:04}, {} entries", a.version, a.entries().len());
        for e in a.entries() {
            println!("{:>10}  {}", e.size, e.name);
        }
    }
    Ok(())
}

fn pkg_extract(pkg: &Path, out: &Path, filter: Option<&str>) -> Res {
    let a = open_pkg(pkg)?;
    let mut n = 0;
    for e in a.entries().iter().filter(|e| filter.is_none_or(|f| glob(f, &e.name))) {
        let dest = wf_library::join_inside(out, &e.name).map_err(|err| format!("{}: {err}", e.name))?;
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|err| format!("{}: {err}", parent.display()))?;
        }
        std::fs::write(&dest, a.bytes_of(e)).map_err(|err| format!("{}: {err}", dest.display()))?;
        n += 1;
    }
    println!("extracted {n} of {} entries to {}", a.entries().len(), out.display());
    Ok(())
}

/// A file, or `archive.pkg:entry/inside.tex`.
fn load_bytes(src: &str) -> Result<Vec<u8>, String> {
    if let Some(i) = src.to_ascii_lowercase().find(".pkg:") {
        let (pkg, entry) = (&src[..i + 4], &src[i + 5..]);
        let a = open_pkg(Path::new(pkg))?;
        return a.get(entry).map(<[u8]>::to_vec).ok_or_else(|| format!("{pkg}: no entry {entry:?}"));
    }
    std::fs::read(src).map_err(|e| format!("{src}: {e}"))
}

fn tex_info(src: &str, json: bool) -> Res {
    let t = Texture::parse(&load_bytes(src)?).map_err(|e| format!("{src}: {e}"))?;
    let format = t.format.map_or_else(|| format!("unknown ({})", t.format_id), |f| format!("{f:?}"));
    let mips: Vec<Vec<[u32; 2]>> = t.images.iter().map(|i| i.iter().map(|m| [m.width, m.height]).collect()).collect();
    let embedded = t.embedded_file().map(|(k, d)| format!("{k:?} ({} bytes)", d.len()));
    let sprites = t.sprites.as_ref().map(|s| (s.frames.len(), s.total_seconds()));
    if json {
        print_json(&json!({
            "container_version": t.container_version, "format": format, "format_id": t.format_id,
            "flags": t.flags.0, "texture_size": [t.texture_size.0, t.texture_size.1],
            "image_size": [t.image_size.0, t.image_size.1], "is_video": t.is_video,
            "images": mips, "embedded": embedded,
            "sprite_frames": sprites.map(|s| s.0), "sprite_seconds": sprites.map(|s| s.1),
        }));
        return Ok(());
    }
    println!("container:    TEXV{:04}", t.container_version);
    println!("format:       {format}");
    println!("flags:        {:#x}", t.flags.0);
    println!("texture size: {}x{}", t.texture_size.0, t.texture_size.1);
    println!("image size:   {}x{}", t.image_size.0, t.image_size.1);
    println!("images:       {} ({} mips in the first)", t.images.len(), mips.first().map_or(0, Vec::len));
    if let Some(e) = embedded {
        println!("embedded:     {e}");
    }
    if let Some((n, secs)) = sprites {
        println!("sprite sheet: {n} frames, {secs:.2}s");
    }
    Ok(())
}

fn tex_png(src: &str, out: &Path, mip: usize) -> Res {
    let t = Texture::parse(&load_bytes(src)?).map_err(|e| format!("{src}: {e}"))?;
    let img = match t.embedded_file() {
        Some((wf_pkg::tex::FileKind::Png | wf_pkg::tex::FileKind::Jpeg | wf_pkg::tex::FileKind::Gif, bytes)) => {
            wf_render::decode_image(bytes).map_err(|e| e.to_string())?
        }
        Some((k, _)) => return Err(format!("{src}: embedded {k:?} cannot be decoded to PNG")),
        None => {
            let p = if mip == 0 { t.picture() } else { t.decode(0, mip) }.map_err(|e| format!("{src}: {e}"))?;
            wf_render::Rgba { width: p.width, height: p.height, pixels: p.pixels }
        }
    };
    img.save_png(out).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("wrote {}x{} to {}", img.width, img.height, out.display());
    Ok(())
}

fn mdl_info(src: &str, json: bool) -> Res {
    let m = Model::parse(&load_bytes(src)?).map_err(|e| format!("{src}: {e}"))?;
    let meshes: Vec<Json> = m
        .meshes
        .iter()
        .map(|me| json!({ "material": me.material(), "vertices": me.vertices.len(), "triangles": me.indices.len() / 3, "skinned": me.is_skinned(), "morph_targets": me.morph_targets.len() }))
        .collect();
    let bones = m.skeleton.as_ref().map_or(0, |s| s.bones.len());
    let clips: Vec<Json> = m.clips.iter().map(|c| json!({ "name": c.name, "frames": c.frames, "fps": c.fps, "seconds": c.seconds() })).collect();
    if json {
        print_json(&json!({ "version": m.version, "flags": m.flags, "meshes": meshes, "bones": bones, "clips": clips }));
        return Ok(());
    }
    println!("version: {}, flags {:#x}", m.version, m.flags);
    println!("meshes:  {}", meshes.len());
    for me in &meshes {
        println!("  {} : {} vertices, {} triangles{}", me["material"].as_str().unwrap_or(""), me["vertices"], me["triangles"], if me["skinned"] == true { ", skinned" } else { "" });
    }
    println!("bones:   {bones}");
    println!("clips:   {}", clips.len());
    for c in &m.clips {
        println!("  {} : {} frames at {} fps", c.name, c.frames, c.fps);
    }
    Ok(())
}

// ---------------------------------------------------------------- scenes

/// A path as given, else the folder of a library item.
fn resolve_wallpaper(arg: &str) -> Result<PathBuf, String> {
    let p = Path::new(arg);
    if p.exists() {
        return Ok(p.to_path_buf());
    }
    let item = resolve_item(arg)?;
    if item.kind != Kind::Scene {
        return Err(format!("{} is a {} wallpaper, not a scene", item.title, kind_name(item.kind)));
    }
    Ok(item.folder)
}

/// scene.json text from a folder (loose or inside scene.pkg), a scene.pkg or a .json file,
/// plus the wallpaper folder when there is one.
fn load_scene(target: &Path) -> Result<(Scene, Option<PathBuf>), String> {
    let err = |e: &dyn std::fmt::Display| format!("{}: {e}", target.display());
    let (text, folder) = if target.is_dir() {
        let entry = Manifest::load(target).ok().and_then(|m| m.entry).unwrap_or_else(|| "scene.json".into());
        let loose = wf_library::join_inside(target, &entry).map_err(|e| err(&e))?;
        let text = if loose.is_file() {
            std::fs::read_to_string(&loose).map_err(|e| err(&e))?
        } else {
            let a = open_pkg(&target.join("scene.pkg"))?;
            let bytes = a.get(&entry).ok_or_else(|| format!("{}: no {entry} on disk or in scene.pkg", target.display()))?;
            String::from_utf8_lossy(bytes).into_owned()
        };
        (text, Some(target.to_path_buf()))
    } else if target.extension().is_some_and(|e| e.eq_ignore_ascii_case("pkg")) {
        let a = open_pkg(target)?;
        let bytes = a.get("scene.json").ok_or_else(|| format!("{}: no scene.json inside", target.display()))?;
        (String::from_utf8_lossy(bytes).into_owned(), target.parent().map(Path::to_path_buf))
    } else {
        (std::fs::read_to_string(target).map_err(|e| err(&e))?, target.parent().map(Path::to_path_buf))
    };
    let scene = Scene::parse(&text).map_err(|e| err(&e))?;
    Ok((scene, folder))
}

/// Script-driven properties of a node, named as the renderer names them.
fn node_props(n: &wf_scene::Node) -> Vec<(&'static str, &Prop)> {
    let mut v = vec![("origin", &n.origin), ("scale", &n.scale), ("angles", &n.angles), ("visible", &n.visible)];
    match &n.kind {
        NodeKind::Image(l) => v.extend([("alpha", &l.alpha), ("color", &l.color), ("brightness", &l.brightness)]),
        NodeKind::Text(t) => v.extend([("text", &t.text), ("color", &t.color), ("alpha", &t.alpha), ("pointsize", &t.point_size)]),
        NodeKind::Light(l) => v.extend([("color", &l.color), ("intensity", &l.intensity)]),
        NodeKind::Sound(s) => v.push(("volume", &s.volume)),
        _ => {}
    }
    v
}

/// Every (layer, property, prop) that carries a script, including effect constants.
fn scripted(scene: &Scene) -> Vec<(&str, String, &Prop)> {
    let mut out = Vec::new();
    for n in &scene.nodes {
        for (name, p) in node_props(n) {
            if p.script.is_some() {
                out.push((n.name.as_str(), name.to_owned(), p));
            }
        }
        for e in &n.effects {
            for pass in &e.passes {
                for (k, p) in &pass.constants {
                    if p.script.is_some() {
                        out.push((n.name.as_str(), k.clone(), p));
                    }
                }
            }
        }
    }
    out
}

fn scene_info(wallpaper: &str, json: bool) -> Res {
    let (scene, _) = load_scene(&resolve_wallpaper(wallpaper)?)?;
    let mut kinds: std::collections::BTreeMap<&str, usize> = Default::default();
    for n in &scene.nodes {
        let k = match n.kind {
            NodeKind::Image(_) => "image",
            NodeKind::Particles(_) => "particles",
            NodeKind::Text(_) => "text",
            NodeKind::Sound(_) => "sound",
            NodeKind::Light(_) => "light",
            NodeKind::Model { .. } => "model",
            NodeKind::Group => "group",
        };
        *kinds.entry(k).or_default() += 1;
    }
    let effects: usize = scene.nodes.iter().map(|n| n.effects.len()).sum();
    let passes: usize = scene.nodes.iter().flat_map(|n| &n.effects).map(|e| e.passes.len()).sum();
    let scripts = scripted(&scene).len();
    let unknown = scene.unknown_fields();
    let ortho = scene.general.ortho_size.map(|[w, h]| format!("{w}x{h}"));
    if json {
        print_json(&json!({
            "version": scene.version, "ortho_size": ortho, "nodes": scene.nodes.len(), "kinds": kinds,
            "effects": effects, "effect_passes": passes, "particles": kinds.get("particles").copied().unwrap_or(0),
            "scripts": scripts, "unknown_fields": unknown, "warnings": scene.warnings,
        }));
        return Ok(());
    }
    println!("version:   {}", scene.version.map_or("-".into(), |v| v.to_string()));
    println!("projection: {}", ortho.unwrap_or_else(|| "perspective".into()));
    println!("nodes:     {}", scene.nodes.len());
    for (k, n) in &kinds {
        println!("  {k}: {n}");
    }
    println!("effects:   {effects} ({passes} passes)");
    println!("particles: {}", kinds.get("particles").copied().unwrap_or(0));
    println!("scripts:   {scripts}");
    println!("unknown fields: {}", unknown.len());
    for u in &unknown {
        println!("  {u}");
    }
    for w in &scene.warnings {
        eprintln!("warning: {w}");
    }
    Ok(())
}

fn render(wallpaper: &str, out: &Path, size: (u32, u32), time: f32, frames: u32, warp: bool, media_art: Option<&Path>) -> Res {
    let src = resolve_wallpaper(wallpaper)?;
    if warp {
        // SAFETY: single-threaded here; nothing else reads the environment concurrently.
        unsafe { std::env::set_var("WF_RENDER_WARP", "1") };
    }
    let es = |e: wf_render::RenderError| e.to_string();
    let (device, _ctx) = wf_render::create_device().map_err(es)?;
    let opts = wf_render::LoadOptions { width: size.0, height: size.1, ..Default::default() };
    let mut r = wf_render::SceneRenderer::load(&device, &src, opts).map_err(es)?;
    let rep = r.report();
    for w in rep.warnings.iter().chain(&rep.skipped) {
        eprintln!("warning: {w}");
    }
    eprintln!(
        "loaded: {} nodes, {} image layers, {} effects, {} programs, {} scripts, {} fallback materials",
        rep.nodes, rep.image_layers, rep.effects_loaded, rep.programs_compiled, rep.scripts_loaded, rep.fallback_materials
    );
    let mut media = Vec::new();
    if let Some(p) = media_art {
        use wf_render::MediaEvent as M;
        let image = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
        let title = wf_render::MediaProperties { title: "Test Track".into(), artist: "Test Artist".into(), album_title: "Test Album".into(), ..Default::default() };
        let (c, w) = ([0.5; 3], [1.0; 3]);
        media = vec![
            M::Status { enabled: true },
            M::Properties(title),
            M::Thumbnail { has_thumbnail: true, primary: c, secondary: c, tertiary: c, text: w, high_contrast: w, image: Some(image.into()) },
            M::Playback(wf_render::PlaybackState::Playing),
            M::Timeline { position: 60.0, duration: 180.0 },
        ];
    }
    let dt = time / frames as f32;
    for _ in 0..frames {
        r.update(dt, &wf_render::FrameInputs { media: &std::mem::take(&mut media), ..Default::default() });
    }
    let img = r.capture().map_err(es)?;
    img.save_png(out).map_err(|e| format!("{}: {e}", out.display()))?;
    println!("rendered {}x{} at {:.2}s ({frames} frames) to {}", img.width, img.height, r.time(), out.display());
    Ok(())
}

fn read_image(p: &Path) -> Result<wf_render::Rgba, String> {
    let bytes = std::fs::read(p).map_err(|e| format!("{}: {e}", p.display()))?;
    wf_render::decode_image(&bytes).map_err(|e| format!("{}: {e}", p.display()))
}

fn compare(a: &Path, b: &Path, diff: Option<&Path>, json: bool) -> Res {
    let (ia, ib) = (read_image(a)?, read_image(b)?);
    let c = wf_render::compare(&ia, &ib)
        .ok_or_else(|| format!("sizes differ: {}x{} vs {}x{}", ia.width, ia.height, ib.width, ib.height))?;
    if let Some(d) = diff {
        c.diff.save_png(d).map_err(|e| format!("{}: {e}", d.display()))?;
    }
    if json {
        // JSON has no infinity: identical images report psnr null.
        print_json(&json!({ "psnr": c.psnr.is_finite().then_some(c.psnr), "ssim": c.ssim, "mae": c.mae, "max_diff": c.max_diff, "identical": c.max_diff == 0 }));
    } else {
        println!("psnr:     {}", if c.psnr.is_finite() { format!("{:.2} dB", c.psnr) } else { "inf (identical)".into() });
        println!("ssim:     {:.4}", c.ssim);
        println!("mae:      {:.3}", c.mae);
        println!("max diff: {}", c.max_diff);
    }
    Ok(())
}

// ---------------------------------------------------------------- shaders

fn check_pair(vert: &Path, frag: &Path, shaders: Option<&Path>) -> Result<(), String> {
    let read = |p: &Path| std::fs::read_to_string(p).map_err(|e| format!("{}: {e}", p.display()));
    let (vs, fs) = (read(vert)?, read(frag)?);
    let mut opts = wf_shader::TranslateOptions::default();
    opts.include_dirs.extend(vert.parent().map(Path::to_path_buf));
    opts.include_dirs.extend(shaders.map(Path::to_path_buf));
    let t = wf_shader::translate(&vs, &fs, &opts).map_err(|e| e.to_string())?;
    wf_shader::compile(&t).map(drop).map_err(|e| e.to_string())
}

fn vert_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p.is_dir() {
            // `HLSL` holds the engine's own native shaders, not the GLSL dialect we translate.
            if !e.file_name().eq_ignore_ascii_case("hlsl") {
                vert_files(&p, out);
            }
        } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("vert")) && p.with_extension("frag").is_file() {
            out.push(p);
        }
    }
}

fn first_lines(s: &str, n: usize) -> String {
    s.lines().filter(|l| !l.trim().is_empty()).take(n).collect::<Vec<_>>().join("\n    ")
}

fn shader_check(assets: Option<PathBuf>, pair: Option<(PathBuf, PathBuf)>, json: bool) -> Res {
    let assets = assets.or_else(wf_render::find_stock_assets);
    let shaders = assets.as_ref().map(|a| a.join("shaders"));
    let pairs = match pair {
        Some((v, f)) => vec![(v, f)],
        None => {
            let dir = shaders.as_ref().filter(|d| d.is_dir()).ok_or("no stock shaders found; pass --assets DIR")?;
            let mut v = Vec::new();
            vert_files(dir, &mut v);
            v.sort();
            v.into_iter().map(|p| (p.clone(), p.with_extension("frag"))).collect()
        }
    };
    let mut failures = Vec::new();
    for (v, f) in &pairs {
        if let Err(e) = check_pair(v, f, shaders.as_deref()) {
            let name = v.with_extension("");
            let name = shaders.as_deref().and_then(|s| name.strip_prefix(s).ok()).unwrap_or(&name);
            failures.push((name.display().to_string(), e));
        }
    }
    let passed = pairs.len() - failures.len();
    if json {
        let fails: Vec<Json> = failures.iter().map(|(n, e)| json!({ "shader": n, "error": e })).collect();
        print_json(&json!({ "total": pairs.len(), "passed": passed, "failed": fails }));
    } else {
        for (n, e) in &failures {
            println!("FAIL {n}\n    {}", first_lines(e, 3));
        }
        println!("{passed} passed, {} failed, {} total", failures.len(), pairs.len());
    }
    if failures.is_empty() { Ok(()) } else { Err(format!("{} shader(s) failed", failures.len())) }
}

// ---------------------------------------------------------------- scripts

fn script_value(v: &Json, text: bool) -> wf_script::Value {
    use wf_script::Value as V;
    if let Json::Bool(b) = v {
        return V::Bool(*b);
    }
    if text {
        return V::Text(wf_scene::text(v).unwrap_or_default());
    }
    let d: Vec<f64> = wf_scene::numbers(v).into_iter().map(f64::from).collect();
    match d.as_slice() {
        [x] => V::Number(*x),
        [x, y] => V::Vec2([*x, *y]),
        [x, y, z] => V::Vec3([*x, *y, *z]),
        [x, y, z, w, ..] => V::Vec4([*x, *y, *z, *w]),
        [] => wf_scene::text(v).map_or(V::Null, V::Text),
    }
}

fn scripts_check(wallpaper: &str, frames: u32, json: bool) -> Res {
    let (scene, folder) = load_scene(&resolve_wallpaper(wallpaper)?)?;
    let manifest = folder.as_deref().and_then(|f| Manifest::load(f).ok());
    let user = manifest.as_ref().map(UserValues::from_manifest).unwrap_or_default();
    let opts = wf_script::HostOptions { user_properties: user.0.iter().map(|(k, v)| (k.clone(), v.clone())).collect(), ..Default::default() };
    let mut host = wf_script::ScriptHost::new(opts)?;
    for n in &scene.nodes {
        let v3 = |p: &Prop, f: [f32; 3]| p.vec3(&user).unwrap_or(f).map(f64::from);
        host.register_layer(&wf_script::LayerState {
            name: n.name.clone(),
            origin: v3(&n.origin, [0.0; 3]),
            scale: v3(&n.scale, [1.0; 3]),
            angles: v3(&n.angles, [0.0; 3]),
            visible: n.visible.flag(&user).unwrap_or(true),
            parallax_depth: n.parallax_depth.map(f64::from),
            parent: n.parent.and_then(|id| scene.node(id)).map(|p| p.name.clone()),
            ..Default::default()
        });
    }
    let mut errors = Vec::new();
    let mut ids = Vec::new();
    let targets = scripted(&scene);
    for (layer, prop, p) in &targets {
        let s = p.script.as_ref().expect("scripted() keeps scripted props only");
        let initial = script_value(&p.resolve(&user), prop == "text");
        match host.add_script(layer, prop, &s.source, initial, Some(&Json::Object(s.settings.clone()))) {
            Ok(id) => ids.push((id, format!("{layer}.{prop}"))),
            Err(e) => errors.push(format!("load {e}")),
        }
    }
    for f in 0..frames {
        let input = wf_script::FrameInput { frametime: 1.0 / 60.0, runtime: f64::from(f) / 60.0, ..Default::default() };
        host.update(&input);
    }
    for (id, name) in &ids {
        if let Some(e) = host.error(*id) {
            errors.push(format!("run {name}: {e}"));
        }
    }
    if json {
        print_json(&json!({ "scripts": targets.len(), "loaded": ids.len(), "frames": frames, "errors": errors }));
    } else {
        for e in &errors {
            println!("ERROR {}", first_lines(e, 3));
        }
        println!("{} scripts, {} loaded, {frames} frames, {} errors", targets.len(), ids.len(), errors.len());
    }
    if errors.is_empty() { Ok(()) } else { Err(format!("{} script error(s)", errors.len())) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Result<Cmd, UsageError> {
        parse(&s.split_whitespace().map(String::from).collect::<Vec<_>>())
    }

    fn bad(s: &str) -> &'static str {
        match p(s) {
            Err(e) => e.usage,
            Ok(c) => panic!("{s:?} parsed as {c:?}"),
        }
    }

    #[test]
    fn top_level_help_and_errors() {
        assert_eq!(p("--help"), Ok(Cmd::Help(USAGE)));
        assert_eq!(p("help"), Ok(Cmd::Help(USAGE)));
        assert_eq!(bad(""), USAGE);
        assert_eq!(bad("frobnicate"), USAGE);
        assert_eq!(p("version"), Ok(Cmd::Version));
        assert_eq!(bad("version extra"), VERSION_HELP);
    }

    #[test]
    fn every_command_has_help() {
        for (cmd, text) in [
            ("list", LIST_HELP),
            ("info", INFO_HELP),
            ("pkg list", PKG_HELP),
            ("pkg", PKG_HELP),
            ("tex png", TEX_HELP),
            ("mdl info", MDL_HELP),
            ("scene info", SCENE_HELP),
            ("shader check", SHADER_HELP),
            ("render", RENDER_HELP),
            ("compare", COMPARE_HELP),
            ("scripts check", SCRIPTS_HELP),
        ] {
            assert_eq!(p(&format!("{cmd} --help")), Ok(Cmd::Help(text)), "{cmd}");
            assert_eq!(p(&format!("{cmd} -h")), Ok(Cmd::Help(text)), "{cmd}");
        }
    }

    #[test]
    fn list_args() {
        assert_eq!(p("list"), Ok(Cmd::List { roots: None, json: false }));
        assert_eq!(p("list --roots a b --json"), Ok(Cmd::List { roots: Some(vec!["a".into(), "b".into()]), json: true }));
        assert_eq!(bad("list --roots"), LIST_HELP);
        assert_eq!(bad("list stray"), LIST_HELP);
        assert_eq!(bad("list --bogus"), LIST_HELP);
    }

    #[test]
    fn info_args() {
        assert_eq!(p("info 123 --json"), Ok(Cmd::Info { query: "123".into(), json: true }));
        assert_eq!(bad("info"), INFO_HELP);
        assert_eq!(bad("info a b"), INFO_HELP);
    }

    #[test]
    fn pkg_args() {
        assert_eq!(p("pkg list x.pkg"), Ok(Cmd::PkgList { pkg: "x.pkg".into(), json: false }));
        assert_eq!(
            p("pkg extract x.pkg out --filter *.tex"),
            Ok(Cmd::PkgExtract { pkg: "x.pkg".into(), out: "out".into(), filter: Some("*.tex".into()) })
        );
        assert_eq!(bad("pkg"), PKG_HELP);
        assert_eq!(bad("pkg extract x.pkg"), PKG_HELP);
        assert_eq!(bad("pkg extract x.pkg out --filter"), PKG_HELP);
        assert_eq!(bad("pkg nuke x.pkg"), PKG_HELP);
    }

    #[test]
    fn tex_and_mdl_args() {
        assert_eq!(p("tex info a.tex --json"), Ok(Cmd::TexInfo { src: "a.tex".into(), json: true }));
        assert_eq!(p("tex png a.tex o.png --mip 2"), Ok(Cmd::TexPng { src: "a.tex".into(), out: "o.png".into(), mip: 2 }));
        assert_eq!(bad("tex png a.tex o.png --mip two"), TEX_HELP);
        assert_eq!(bad("tex png a.tex"), TEX_HELP);
        assert_eq!(p("mdl info m.mdl"), Ok(Cmd::MdlInfo { src: "m.mdl".into(), json: false }));
        assert_eq!(bad("mdl info"), MDL_HELP);
    }

    #[test]
    fn scene_shader_scripts_args() {
        assert_eq!(p("scene info w --json"), Ok(Cmd::SceneInfo { wallpaper: "w".into(), json: true }));
        assert_eq!(bad("scene info"), SCENE_HELP);
        assert_eq!(p("shader check"), Ok(Cmd::ShaderCheck { assets: None, pair: None, json: false }));
        assert_eq!(
            p("shader check --assets A v.vert f.frag"),
            Ok(Cmd::ShaderCheck { assets: Some("A".into()), pair: Some(("v.vert".into(), "f.frag".into())), json: false })
        );
        assert_eq!(bad("shader check v.vert"), SHADER_HELP);
        assert_eq!(bad("shader check a b c"), SHADER_HELP);
        assert_eq!(p("scripts check w --frames 3"), Ok(Cmd::ScriptsCheck { wallpaper: "w".into(), frames: 3, json: false }));
        assert_eq!(bad("scripts check"), SCRIPTS_HELP);
        assert_eq!(bad("scripts check w --frames -1"), SCRIPTS_HELP);
    }

    #[test]
    fn render_args() {
        assert_eq!(
            p("render w o.png"),
            Ok(Cmd::Render { wallpaper: "w".into(), out: "o.png".into(), size: (1920, 1080), time: 0.0, frames: 1, warp: false, media_art: None })
        );
        assert_eq!(
            p("render w o.png --size 320x180 --time 2.5 --frames 5 --warp"),
            Ok(Cmd::Render { wallpaper: "w".into(), out: "o.png".into(), size: (320, 180), time: 2.5, frames: 5, warp: true, media_art: None })
        );
        for b in ["render w", "render w o.png --size 0x10", "render w o.png --size big", "render w o.png --frames 0", "render w o.png --time -1"] {
            assert_eq!(bad(b), RENDER_HELP, "{b}");
        }
    }

    #[test]
    fn compare_args() {
        assert_eq!(
            p("compare a.png b.png --diff d.png --json"),
            Ok(Cmd::Compare { a: "a.png".into(), b: "b.png".into(), diff: Some("d.png".into()), json: true })
        );
        assert_eq!(bad("compare a.png"), COMPARE_HELP);
    }

    #[test]
    fn glob_matches() {
        assert!(glob("*.tex", "materials/a.TEX"));
        assert!(glob("materials/*", "materials\\x\\y.json"));
        assert!(glob("a?c", "abc"));
        assert!(!glob("*.tex", "a.tex.json"));
        assert!(!glob("a?c", "ac"));
    }

    #[test]
    fn sizes_and_values() {
        assert_eq!(parse_size("1280x720"), Some((1280, 720)));
        assert_eq!(parse_size("99999x1"), None);
        assert_eq!(human(512), "512 B");
        assert_eq!(human(2048), "2.0 KB");
        assert_eq!(script_value(&json!("1 2 3"), false), wf_script::Value::Vec3([1.0, 2.0, 3.0]));
        assert_eq!(script_value(&json!("12"), true), wf_script::Value::Text("12".into()));
        assert_eq!(script_value(&json!(true), false), wf_script::Value::Bool(true));
    }
}
