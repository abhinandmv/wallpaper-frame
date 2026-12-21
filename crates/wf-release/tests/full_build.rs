//! Full release build. Slow (a complete `cargo build --release`), so it runs only with
//! `WF_RELEASE_FULL=1`. `WF_RELEASE_TARGET_DIR` is passed as `--target-dir` when set.

use std::process::Command;

#[test]
fn full_build_produces_zip_and_sums() {
    if std::env::var("WF_RELEASE_FULL").as_deref() != Ok("1") {
        eprintln!("skipped: set WF_RELEASE_FULL=1 to run the full release build");
        return;
    }
    let out = std::env::temp_dir().join(format!("wf-release-full-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out);
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_wf-release"));
    cmd.args(["build", "--allow-dirty", "--out"]).arg(&out);
    if let Some(t) = std::env::var_os("WF_RELEASE_TARGET_DIR") {
        cmd.arg("--target-dir").arg(t);
    }
    let status = cmd.status().unwrap();
    assert!(status.success());
    let v = env!("CARGO_PKG_VERSION");
    let zip = out.join(format!("wallpaper-frame-{v}-win64.zip"));
    let sums = std::fs::read_to_string(out.join("SHA256SUMS")).unwrap();
    assert!(sums.ends_with(&format!("  wallpaper-frame-{v}-win64.zip\n")));
    for f in ["wallpaper-frame.exe", "wallpaper-frame-cli.exe", "README.md"] {
        assert!(out.join(format!("wallpaper-frame-{v}")).join(f).is_file(), "{f}");
    }
    println!("zip: {} ({} bytes)", zip.display(), std::fs::metadata(&zip).unwrap().len());
}
