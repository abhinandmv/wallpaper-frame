// Shared by build scripts: embeds `assets/logo.ico` as icon resource 1 (and optionally an
// application manifest). Uses the Windows SDK's rc.exe; without it the build goes on iconless.

use std::path::{Path, PathBuf};
use std::process::Command;

/// Embeds the icon, plus `manifest` (XML) as the exe's manifest when given.
fn embed(manifest: Option<&str>) {
    let crate_dir = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap());
    let ico = crate_dir.join("../../assets/logo.ico");
    println!("cargo:rerun-if-changed={}", ico.display());
    println!("cargo:rerun-if-env-changed=RC");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let Some(rc) = find_rc() else {
        println!("cargo:warning=rc.exe not found (Windows SDK); building without the app icon");
        return;
    };
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let script = out.join("app.rc");
    let ico = ico.canonicalize().unwrap_or(ico);
    // .rc strings take forward slashes, which also avoids escaping backslashes.
    let ico = ico.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    let mut rc_text = format!("1 ICON \"{ico}\"\n");
    if let Some(m) = manifest {
        let path = out.join("app.manifest");
        std::fs::write(&path, m).unwrap();
        // resource type 24 is RT_MANIFEST; id 1 is the exe's own manifest
        rc_text.push_str(&format!("1 24 \"{}\"\n", path.to_string_lossy().replace('\\', "/")));
    }
    std::fs::write(&script, rc_text).unwrap();
    let res = out.join("app.res");
    let status = Command::new(&rc).arg("/nologo").arg("/fo").arg(&res).arg(&script).status();
    match status {
        // link.exe takes compiled .res files as plain inputs.
        Ok(s) if s.success() => println!("cargo:rustc-link-arg-bins={}", res.display()),
        other => println!("cargo:warning=rc.exe failed ({other:?}); building without the app icon"),
    }
}

/// `RC` if set, else the newest x64 rc.exe under the Windows Kits root from the registry.
fn find_rc() -> Option<PathBuf> {
    if let Some(rc) = std::env::var_os("RC") {
        return Some(rc.into());
    }
    // The registry root may lack the tools (they can sit under the x86 Program Files copy).
    let roots = kits_root().into_iter().chain([PathBuf::from(r"C:\Program Files (x86)\Windows Kits\10")]);
    let mut found: Vec<PathBuf> = roots
        .filter_map(|root| std::fs::read_dir(root.join("bin")).ok())
        .flat_map(|dir| dir.flatten().map(|e| e.path().join("x64").join("rc.exe")))
        .filter(|p| p.is_file())
        .collect();
    // By version folder (bin\10.0.x.y\x64\rc.exe): sorts well enough as text, newest last.
    found.sort_by_key(|p| p.ancestors().nth(2).and_then(Path::file_name).map(ToOwned::to_owned));
    found.pop()
}

fn kits_root() -> Option<PathBuf> {
    let out = Command::new("reg")
        .args(["query", r"HKLM\SOFTWARE\Microsoft\Windows Kits\Installed Roots", "/v", "KitsRoot10"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|l| l.contains("KitsRoot10"))?;
    let path = line.split("REG_SZ").nth(1)?.trim();
    Some(Path::new(path).to_path_buf()).filter(|p| p.is_dir())
}
