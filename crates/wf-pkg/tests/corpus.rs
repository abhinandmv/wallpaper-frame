//! Runs the readers over locally installed Wallpaper Engine content.
//!
//! Nothing proprietary lives in the repo: the test looks for the Steam folders at runtime
//! (override with `WF_WORKSHOP_DIR` / `WF_WE_ASSETS`) and passes with a note when absent.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};

use wf_pkg::{AssetError, Archive, Model, Texture};

#[derive(Default)]
struct Tally {
    ok: usize,
    unsupported: usize,
    failed: Vec<String>,
}

impl Tally {
    fn record(&mut self, label: &str, run: impl FnOnce() -> Result<(), AssetError>) {
        match catch_unwind(AssertUnwindSafe(run)) {
            Ok(Ok(())) => self.ok += 1,
            Ok(Err(AssetError::UnsupportedFormat(id))) => {
                self.unsupported += 1;
                println!("  unsupported format {id}: {label}");
            }
            Ok(Err(e)) => self.failed.push(format!("{label}: {e}")),
            Err(_) => self.failed.push(format!("{label}: PANIC")),
        }
    }

    fn report(&self, what: &str) {
        println!("{what}: {} parsed, {} unsupported, {} failed", self.ok, self.unsupported, self.failed.len());
        for f in &self.failed {
            println!("  FAILED {f}");
        }
    }

    fn total(&self) -> usize {
        self.ok + self.unsupported + self.failed.len()
    }
}

fn dir(var: &str, default: &str) -> Option<PathBuf> {
    let p = std::env::var_os(var).map(PathBuf::from).unwrap_or_else(|| default.into());
    p.is_dir().then_some(p)
}

fn check_texture(bytes: &[u8]) -> Result<(), AssetError> {
    let t = Texture::parse(bytes)?;
    if t.format.is_some() {
        // Decode the smallest mip to exercise the pixel paths without slowing the run down.
        let mips = t.images.first().map_or(0, Vec::len);
        if mips > 0 {
            t.decode(0, mips - 1)?;
        }
    } else if t.embedded_file().is_none() {
        return Err(AssetError::Invalid("no pixels and no embedded file".into()));
    }
    Ok(())
}

fn check_model(bytes: &[u8]) -> Result<(), AssetError> {
    Model::parse(bytes).map(|_| ())
}

fn walk(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

fn ext(name: &str) -> String {
    name.rsplit('.').next().unwrap_or("").to_ascii_lowercase()
}

#[test]
fn local_wallpaper_engine_content_parses() {
    let workshop = dir("WF_WORKSHOP_DIR", r"B:\Games\Steam\steamapps\workshop\content\431960");
    let assets = dir("WF_WE_ASSETS", r"B:\Games\Steam\steamapps\common\wallpaper_engine\assets");
    if workshop.is_none() && assets.is_none() {
        println!("NOTE: no Wallpaper Engine install found; corpus test skipped");
        return;
    }

    let (mut pkgs, mut texs, mut mdls) = (Tally::default(), Tally::default(), Tally::default());
    let mut lz4_mips = 0;
    if let Some(root) = &workshop {
        for item in std::fs::read_dir(root).unwrap().flatten() {
            let pkg = item.path().join("scene.pkg");
            if !pkg.is_file() {
                continue;
            }
            let label = pkg.display().to_string();
            let mut archive = None;
            pkgs.record(&label, || {
                archive = Some(Archive::open(&pkg)?);
                Ok(())
            });
            let Some(a) = archive else { continue };
            for e in a.entries() {
                let bytes = a.bytes_of(e);
                let label = format!("{label}!{}", e.name);
                match ext(&e.name).as_str() {
                    "tex" => {
                        if let Ok(t) = Texture::parse(bytes) {
                            lz4_mips += t.images.iter().flatten().filter(|m| m.was_lz4).count();
                        }
                        texs.record(&label, || check_texture(bytes));
                    }
                    "mdl" => mdls.record(&label, || check_model(bytes)),
                    _ => {}
                }
            }
        }
    }
    if let Some(root) = &assets {
        let mut files = Vec::new();
        walk(root, &mut files);
        for f in files {
            let label = f.display().to_string();
            match ext(&label).as_str() {
                "tex" => texs.record(&label, || check_texture(&std::fs::read(&f)?)),
                "mdl" => mdls.record(&label, || check_model(&std::fs::read(&f)?)),
                _ => {}
            }
        }
    }

    pkgs.report("scene.pkg");
    texs.report(".tex");
    mdls.report(".mdl");
    println!("lz4-compressed mips seen: {lz4_mips}");

    for t in [&pkgs, &texs, &mdls] {
        assert!(t.failed.iter().all(|f| !f.ends_with("PANIC")), "a reader panicked");
        if t.total() > 0 {
            let rate = t.ok as f64 / t.total() as f64;
            assert!(rate >= 0.98, "parse rate {rate:.3} too low");
        }
    }
}
