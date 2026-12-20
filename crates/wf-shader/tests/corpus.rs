//! Compiles every real Wallpaper Engine shader pair found on this machine with default combos.
//! Skips (passes) when Wallpaper Engine isn't installed. Run with `-- --nocapture` for the report.

use std::path::{Path, PathBuf};
use wf_shader::{ShaderCache, TranslateOptions, compile, translate};

const WE_ROOT: &str = r"B:\Games\Steam\steamapps\common\wallpaper_engine";
const WORKSHOP: &str = r"B:\Games\Steam\steamapps\workshop\content\431960";

struct Pair {
    label: String,
    vert: PathBuf,
    frag: PathBuf,
    include_dirs: Vec<PathBuf>,
}

fn pairs_in(dir: &Path, recursive: bool, extra_includes: &[PathBuf], out: &mut Vec<Pair>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            if recursive {
                pairs_in(&p, true, extra_includes, out);
            }
        } else if p.extension().is_some_and(|e| e == "frag") {
            let vert = p.with_extension("vert");
            if vert.is_file() {
                // effect shaders live under `<root>/shaders/effects/`; their includes resolve from `<root>/shaders`
                let mut include_dirs: Vec<PathBuf> = p.ancestors().find(|a| a.ends_with("shaders")).map(Path::to_path_buf).into_iter().collect();
                include_dirs.extend(extra_includes.iter().cloned());
                out.push(Pair { label: p.display().to_string(), vert, frag: p.clone(), include_dirs });
            }
        }
    }
}

/// Minimal private `.pkg` reader: length-prefixed version, entry count, (name, offset, length) entries, data.
fn read_pkg(path: &Path) -> Option<Vec<(String, Vec<u8>)>> {
    let d = std::fs::read(path).ok()?;
    let u32_at = |i: usize| Some(u32::from_le_bytes(d.get(i..i + 4)?.try_into().ok()?) as usize);
    let mut i = 4 + u32_at(0)?;
    let count = u32_at(i)?;
    i += 4;
    let mut entries = Vec::new();
    for _ in 0..count {
        let n = u32_at(i)?;
        let name = String::from_utf8_lossy(d.get(i + 4..i + 4 + n)?).into_owned();
        i += 4 + n;
        entries.push((name, u32_at(i)?, u32_at(i + 4)?));
        i += 8;
    }
    entries.into_iter().map(|(name, off, len)| Some((name, d.get(i + off..i + off + len)?.to_vec()))).collect()
}

fn workshop_pairs(stock_shaders: &Path, scratch: &Path, out: &mut Vec<Pair>) {
    let Ok(rd) = std::fs::read_dir(WORKSHOP) else { return };
    for item in rd.flatten() {
        let Ok(files) = std::fs::read_dir(item.path()) else { continue };
        for pkg in files.flatten().map(|f| f.path()).filter(|p| p.extension().is_some_and(|e| e == "pkg")) {
            let Some(entries) = read_pkg(&pkg) else { continue };
            // extracted to a temp folder only so #include can resolve wallpaper-local headers
            let root = scratch.join(item.file_name());
            for (name, data) in entries {
                if [".frag", ".vert", ".h"].iter().any(|e| name.ends_with(e)) {
                    let dst = root.join(&name);
                    let _ = std::fs::create_dir_all(dst.parent().unwrap());
                    let _ = std::fs::write(&dst, data);
                }
            }
            let before = out.len();
            pairs_in(&root, true, &[stock_shaders.to_path_buf()], out);
            for p in &mut out[before..] {
                p.label = format!("workshop {}: {}", item.file_name().to_string_lossy(), p.frag.strip_prefix(&root).unwrap_or(&p.frag).display());
            }
        }
    }
}

fn run(name: &str, pairs: &[Pair], shader_version: i64) -> (usize, usize) {
    let mut ok = 0;
    let mut failures = Vec::new();
    for p in pairs {
        let vert = String::from_utf8_lossy(&std::fs::read(&p.vert).unwrap()).into_owned();
        let frag = String::from_utf8_lossy(&std::fs::read(&p.frag).unwrap()).into_owned();
        let opts = TranslateOptions { include_dirs: p.include_dirs.clone(), shader_version, ..Default::default() };
        let translated = translate(&vert, &frag, &opts);
        match translated.as_ref().map_err(|e| wf_shader::ShaderError::Translate(e.to_string())).and_then(compile) {
            Ok(_) => ok += 1,
            Err(e) => {
                // set WF_SHADER_DUMP=<dir> to inspect the generated HLSL of failures
                if let (Some(dir), Ok(t)) = (std::env::var_os("WF_SHADER_DUMP"), &translated) {
                    let stem = p.frag.file_stem().unwrap().to_string_lossy();
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::fs::write(Path::new(&dir).join(format!("{stem}.vs.hlsl")), &t.vertex_hlsl);
                    let _ = std::fs::write(Path::new(&dir).join(format!("{stem}.ps.hlsl")), &t.pixel_hlsl);
                }
                let msg = e.to_string();
                let first = msg.lines().find(|l| l.contains("error")).unwrap_or(msg.lines().next().unwrap_or("")).to_owned();
                failures.push(format!("  {}: {first}", p.label));
            }
        }
    }
    println!("[{name}, SHADERVERSION {shader_version}] {ok}/{} shader pairs compiled", pairs.len());
    for f in &failures {
        println!("{f}");
    }
    (ok, pairs.len())
}

#[test]
fn compiles_stock_and_workshop_shaders() {
    let shaders = Path::new(WE_ROOT).join("assets").join("shaders");
    if !shaders.is_dir() {
        println!("Wallpaper Engine not installed; skipping corpus test");
        return;
    }
    let mut stock = Vec::new();
    pairs_in(&shaders, false, &[], &mut stock);
    pairs_in(&shaders.join("editor"), false, std::slice::from_ref(&shaders), &mut stock);
    let mut effects = Vec::new();
    pairs_in(&Path::new(WE_ROOT).join("assets").join("effects"), true, std::slice::from_ref(&shaders), &mut effects);
    let scratch = std::env::temp_dir().join(format!("wf-shader-corpus-{}", std::process::id()));
    let mut workshop = Vec::new();
    workshop_pairs(&shaders, &scratch, &mut workshop);

    let mut total = (0, 0);
    for v in [62, 70] {
        for (name, pairs) in [("stock", &stock), ("effects", &effects), ("workshop", &workshop)] {
            let (ok, n) = run(name, pairs, v);
            total.0 += ok;
            total.1 += n;
        }
    }
    let _ = std::fs::remove_dir_all(&scratch);
    let rate = total.0 as f64 / total.1.max(1) as f64;
    println!("TOTAL {}/{} ({:.1}%)", total.0, total.1, rate * 100.0);
    assert!(rate >= 0.99, "corpus compile rate {:.1}% fell below 99%", rate * 100.0);
}

#[test]
fn stock_shaders_cache_round_trip() {
    let shaders = Path::new(WE_ROOT).join("assets").join("shaders");
    let Ok(vert) = std::fs::read_to_string(shaders.join("genericimage2.vert")) else { return };
    let frag = std::fs::read_to_string(shaders.join("genericimage2.frag")).unwrap();
    let dir = std::env::temp_dir().join(format!("wf-shader-corpus-cache-{}", std::process::id()));
    let cache = ShaderCache::new(&dir);
    let opts = TranslateOptions { include_dirs: vec![shaders], ..Default::default() };
    assert!(!cache.program(&vert, &frag, &opts).unwrap().from_cache);
    assert!(cache.program(&vert, &frag, &opts).unwrap().from_cache);
    let _ = std::fs::remove_dir_all(dir);
}

/// Flips every combo (and texture combo) of each stock/effect shader one at a time.
#[test]
fn compiles_stock_shaders_with_each_combo_flipped() {
    let shaders = Path::new(WE_ROOT).join("assets").join("shaders");
    if !shaders.is_dir() {
        return;
    }
    let mut pairs = Vec::new();
    pairs_in(&shaders, false, &[], &mut pairs);
    pairs_in(&Path::new(WE_ROOT).join("assets").join("effects"), true, std::slice::from_ref(&shaders), &mut pairs);
    let (mut ok, mut total) = (0, 0);
    for p in &pairs {
        let vert = String::from_utf8_lossy(&std::fs::read(&p.vert).unwrap()).into_owned();
        let frag = String::from_utf8_lossy(&std::fs::read(&p.frag).unwrap()).into_owned();
        let base = TranslateOptions { include_dirs: p.include_dirs.clone(), ..Default::default() };
        let Ok(t) = translate(&vert, &frag, &base) else { continue };
        let mut flips: Vec<(String, i64)> = t.combos.iter().map(|c| (c.name.clone(), i64::from(c.default == 0))).collect();
        flips.extend(t.textures.iter().filter_map(|x| x.combo.clone()).map(|c| (c, 1)));
        for (name, value) in flips {
            let mut opts = base.clone();
            opts.combos.insert(name.clone(), value);
            total += 1;
            match translate(&vert, &frag, &opts).and_then(|t| compile(&t)) {
                Ok(_) => ok += 1,
                Err(e) => {
                    let msg = e.to_string();
                    let first = msg.lines().find(|l| l.contains("error")).unwrap_or(msg.lines().next().unwrap_or("")).to_owned();
                    println!("  {} {name}={value}: {first}", p.frag.file_name().unwrap().to_string_lossy());
                }
            }
        }
    }
    let rate = ok as f64 / total.max(1) as f64;
    println!("[combo flips] {ok}/{total} ({:.1}%)", rate * 100.0);
    assert!(rate >= 0.97, "combo-flip compile rate {:.1}% fell below 97%", rate * 100.0);
}
