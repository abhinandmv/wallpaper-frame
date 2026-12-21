//! Release packaging for wallpaper frame: builds the portable zip, signs it, checks it the way
//! the app's updater does, and prints release notes. It never publishes, tags or uploads; it
//! only prints the `gh release create` command for the owner to run.
//!
//! ```text
//! cargo release-pack build  [--version X.Y.Z] [--out DIR] [--allow-dirty] [--target-dir DIR]
//! cargo release-pack sign   --key <private key file outside the repo> [--version X.Y.Z] [--out DIR]
//! cargo release-pack verify <zip> [--public-key HEX]
//! cargo release-pack notes  [--since TAG]
//! ```

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use wf_update::{Version, zip_name};

type Res<T> = Result<T, Box<dyn std::error::Error>>;

const USAGE: &str = "usage:
  wf-release build  [--version X.Y.Z] [--out DIR] [--allow-dirty] [--target-dir DIR]
  wf-release sign   --key <private key file outside the repo> [--version X.Y.Z] [--out DIR]
  wf-release verify <zip> [--public-key HEX]
  wf-release notes  [--since TAG]
--out defaults to <repo>\\dist, --target-dir to <repo>\\target (use another one while
target\\release\\wallpaper-frame.exe is running); the version defaults to the workspace version.";

fn main() {
    if let Err(e) = run(std::env::args().skip(1).collect()) {
        eprintln!("wf-release: {e}");
        std::process::exit(1);
    }
}

fn run(mut args: Vec<String>) -> Res<()> {
    if args.is_empty() {
        return Err(USAGE.into());
    }
    let cmd = args.remove(0);
    let root = repo_root();
    let out = take(&mut args, "--out")?
        .map(PathBuf::from)
        .unwrap_or_else(|| root.join("dist"));
    let workspace = Version::parse(env!("CARGO_PKG_VERSION"))?;
    match cmd.as_str() {
        "build" => {
            let v = pick_version(take(&mut args, "--version")?.as_deref(), &workspace)?;
            let allow_dirty = flag(&mut args, "--allow-dirty");
            let target = take(&mut args, "--target-dir")?
                .map(PathBuf::from)
                .unwrap_or_else(|| root.join("target"));
            no_extra(&args)?;
            build(&root, &out, &target, &v, allow_dirty)
        }
        "sign" => {
            let key = take(&mut args, "--key")?.ok_or("sign needs --key <file>")?;
            let v = pick_version(take(&mut args, "--version")?.as_deref(), &workspace)?;
            no_extra(&args)?;
            sign(&out, &v, Path::new(&key))
        }
        "verify" => {
            let key = take(&mut args, "--public-key")?;
            let [zip] = &args[..] else {
                return Err("verify needs exactly one zip path".into());
            };
            verify_release(Path::new(zip), key.as_deref())?;
            println!("OK: {zip} matches SHA256SUMS and its signature");
            Ok(())
        }
        "notes" => {
            let since = take(&mut args, "--since")?;
            no_extra(&args)?;
            print!("{}", notes(&root, since.as_deref())?);
            Ok(())
        }
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(())
        }
        other => Err(format!("unknown command {other:?}\n{USAGE}").into()),
    }
}

fn take(args: &mut Vec<String>, name: &str) -> Res<Option<String>> {
    let Some(i) = args.iter().position(|a| a == name) else {
        return Ok(None);
    };
    if i + 1 >= args.len() {
        return Err(format!("{name} needs a value").into());
    }
    let v = args.remove(i + 1);
    args.remove(i);
    Ok(Some(v))
}

fn flag(args: &mut Vec<String>, name: &str) -> bool {
    let n = args.len();
    args.retain(|a| a != name);
    args.len() != n
}

fn no_extra(args: &[String]) -> Res<()> {
    match args {
        [] => Ok(()),
        _ => Err(format!("unexpected arguments: {}\n{USAGE}", args.join(" ")).into()),
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .expect("crates/wf-release sits two levels below the repo root")
        .to_path_buf()
}

/// The release version. It must equal the workspace version: the built exe reports that
/// version, and if the release were tagged higher the updater would offer it forever.
fn pick_version(arg: Option<&str>, workspace: &Version) -> Res<Version> {
    let Some(arg) = arg else {
        return Ok(workspace.clone());
    };
    let v = Version::parse(arg)?;
    if v != *workspace {
        return Err(format!(
            "--version {v} differs from the workspace version {workspace}; the exe would report \
             {workspace} and the updater would keep offering {v}. Change [workspace.package] \
             version in Cargo.toml instead"
        )
        .into());
    }
    Ok(v)
}

fn git(root: &Path, args: &[&str]) -> Result<String, String> {
    // --no-optional-locks: `status` must not even refresh the index; this tool never writes to git.
    let o = Command::new("git")
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .map_err(|e| format!("cannot run git: {e}"))?;
    if !o.status.success() {
        return Err(String::from_utf8_lossy(&o.stderr).trim().to_owned());
    }
    Ok(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Paths `git status --porcelain` reports as changed, ignoring this tool's own `dist/` output.
// shortcut: only the default `dist/` is ignored; a custom --out inside the repo counts as dirty.
fn dirty_paths(status: &str) -> Vec<&str> {
    status
        .lines()
        .filter_map(|l| l.get(3..))
        .filter(|p| !p.trim_matches('"').starts_with("dist/"))
        .collect()
}

fn check_tree(status: Result<String, String>, allow_dirty: bool) -> Res<()> {
    let status = match status {
        Ok(s) => s,
        Err(e) if allow_dirty => {
            eprintln!("warning: cannot read git status ({e}); packaging anyway (--allow-dirty)");
            return Ok(());
        }
        Err(e) => {
            return Err(format!(
                "cannot read git status ({e}); pass --allow-dirty to package anyway"
            )
            .into());
        }
    };
    let dirty = dirty_paths(&status);
    if dirty.is_empty() {
        return Ok(());
    }
    let list = dirty.join("\n  ");
    if allow_dirty {
        eprintln!("warning: packaging with uncommitted changes (--allow-dirty):\n  {list}");
        return Ok(());
    }
    Err(format!(
        "uncommitted changes; commit them first or pass --allow-dirty:\n  {list}"
    )
    .into())
}

fn is_license(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    n.starts_with("LICENSE") || n.starts_with("LICENCE") || n.starts_with("COPYING")
}

fn build(root: &Path, out: &Path, target: &Path, v: &Version, allow_dirty: bool) -> Res<()> {
    check_tree(git(root, &["status", "--porcelain"]), allow_dirty)?;

    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    println!("building release binaries (cargo build --release -p wallpaper-frame -p wf-cli -p wf-installer)...");
    let ok = Command::new(cargo)
        .current_dir(root)
        .args(["build", "--release", "-p", "wallpaper-frame", "-p", "wf-cli", "-p", "wf-installer", "--target-dir"])
        .arg(target) // explicit, so a CARGO_TARGET_DIR in the environment is not picked up
        .status()?
        .success();
    if !ok {
        return Err("cargo build --release failed (if it could not replace wallpaper-frame.exe, \
                    the app is running from there: close it or pass --target-dir)"
            .into());
    }

    let bin = target.join("release");
    let mut files = vec![
        bin.join("wallpaper-frame.exe"),
        bin.join("wallpaper-frame-cli.exe"),
        root.join("README.md"),
    ];
    let mut licenses: Vec<PathBuf> = fs::read_dir(root)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file() && p.file_name().is_some_and(|n| is_license(&n.to_string_lossy())))
        .collect();
    if licenses.is_empty() {
        println!("note: the repo has no LICENSE file, so the zip ships without one");
    }
    files.append(&mut licenses);

    let top = format!("wallpaper-frame-{v}");
    let stage = out.join(&top);
    if stage.exists() {
        fs::remove_dir_all(&stage)?; // our own staging folder from an earlier run
    }
    fs::create_dir_all(&stage)?;
    let mut entries = Vec::new();
    for f in &files {
        let name = f.file_name().ok_or("odd file path")?.to_string_lossy().into_owned();
        let data = fs::read(f).map_err(|e| format!("{}: {e}", f.display()))?;
        fs::write(stage.join(&name), &data)?;
        entries.push((format!("{top}/{name}"), data));
    }
    entries.sort();

    let zip = out.join(zip_name(v));
    fs::write(&zip, write_zip(&entries)?)?;
    let _ = fs::remove_file(sig_path(&zip)); // a signature from an earlier build no longer matches
    let hash = wf_update::sha256_file(&zip)?;
    // the one-file installer: the installer program with this zip attached
    let installer = out.join(INSTALLER);
    let stub = fs::read(bin.join(INSTALLER)).map_err(|e| format!("{INSTALLER}: {e}"))?;
    fs::write(&installer, wf_installer::payload::attach(&stub, &fs::read(&zip)?))?;
    let installer_hash = wf_update::sha256_file(&installer)?;
    fs::write(out.join("SHA256SUMS"), sums_line(&hash, &zip_name(v)) + &sums_line(&installer_hash, INSTALLER))?;
    match notes(root, None) {
        Ok(n) => fs::write(out.join("notes.md"), n)?,
        Err(e) => eprintln!("warning: no release notes written: {e}"),
    }

    println!("staged  {}", stage.display());
    for (name, data) in &entries {
        println!("  {name}  ({} bytes)", data.len());
    }
    println!("zip     {}  ({} bytes)", zip.display(), fs::metadata(&zip)?.len());
    println!("sha256  {hash}");
    println!("setup   {}  ({} bytes)", installer.display(), fs::metadata(&installer)?.len());
    println!("notes   {}", out.join("notes.md").display());
    println!("next:   cargo release-pack sign --key <private key file outside the repo>");
    Ok(())
}

fn sig_path(zip: &Path) -> PathBuf {
    let mut s = zip.as_os_str().to_owned();
    s.push(".sig");
    PathBuf::from(s)
}

/// File name of the one-file installer (also the installer crate's binary name).
const INSTALLER: &str = "wallpaperframe_installer.exe";

fn sums_line(hash: &str, name: &str) -> String {
    format!("{hash}  {name}\n")
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

/// A plain zip (no ZIP64: the updater's extractor does not read it). Entries are deflated
/// when that helps, else stored; every timestamp is 1980-01-01 so rebuilds are byte-identical.
fn write_zip(entries: &[(String, Vec<u8>)]) -> Result<Vec<u8>, String> {
    const DOS_DATE: u16 = (1 << 5) | 1;
    let big = |what: &str, n: usize| u32::try_from(n).map_err(|_| format!("{what} is over 4 GiB"));
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in entries {
        let deflated = miniz_oxide::deflate::compress_to_vec(data, 9);
        let (method, body) = if deflated.len() < data.len() {
            (8u16, &deflated[..])
        } else {
            (0u16, &data[..])
        };
        let (crc, packed, size, offset) = (
            crc32(data),
            big(name, body.len())?,
            big(name, data.len())?,
            big("zip", out.len())?,
        );
        let name_len = u16::try_from(name.len()).map_err(|_| format!("{name}: name too long"))?;
        // Fields shared by the local and central headers, from "version needed" to "extra length".
        let common = |b: &mut Vec<u8>| {
            for v in [20u16, 0, method, 0, DOS_DATE] {
                b.extend(v.to_le_bytes());
            }
            for v in [crc, packed, size] {
                b.extend(v.to_le_bytes());
            }
            b.extend(name_len.to_le_bytes());
            b.extend(0u16.to_le_bytes());
        };
        out.extend(0x0403_4b50u32.to_le_bytes());
        common(&mut out);
        out.extend(name.as_bytes());
        out.extend(body);

        central.extend(0x0201_4b50u32.to_le_bytes());
        central.extend(20u16.to_le_bytes()); // made by: MS-DOS, spec 2.0
        common(&mut central);
        central.extend([0u8; 10]); // comment length, disk, internal and external attributes
        central.extend(offset.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let count = u16::try_from(entries.len()).map_err(|_| "too many entries".to_owned())?;
    let (cd_size, cd_off) = (big("directory", central.len())?, big("zip", out.len())?);
    out.extend(central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]); // disk numbers
    out.extend(count.to_le_bytes());
    out.extend(count.to_le_bytes());
    out.extend(cd_size.to_le_bytes());
    out.extend(cd_off.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    big("zip", out.len())?;
    Ok(out)
}

fn unhex32(s: &str) -> Option<[u8; 32]> {
    let s = s.trim();
    if s.len() != 64 || !s.is_ascii() {
        return None;
    }
    let mut out = [0u8; 32];
    for (i, b) in out.iter_mut().enumerate() {
        *b = u8::from_str_radix(&s[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(out)
}

/// The checks `wf_update::Updater::download` makes on a downloaded release, in the same order
/// and with the same functions: asset name, SHA256SUMS entry, SHA-256, Ed25519 signature.
/// `key_hex` falls back to the built-in `RELEASE_PUBLIC_KEY`.
fn verify_release(zip: &Path, key_hex: Option<&str>) -> Res<()> {
    let key = match key_hex {
        Some(h) => Some(unhex32(h).ok_or("public key must be 64 hex characters")?),
        None => wf_update::RELEASE_PUBLIC_KEY,
    };
    let name = zip
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or("zip path has no file name")?;
    let named_ok = name
        .strip_prefix("wallpaper-frame-")
        .and_then(|r| r.strip_suffix("-win64.zip"))
        .and_then(|v| Version::parse(v).ok())
        .is_some_and(|v| zip_name(&v) == name);
    if !named_ok {
        return Err(format!(
            "{name} is not named wallpaper-frame-<version>-win64.zip; the updater would not find it"
        )
        .into());
    }
    let sums = fs::read_to_string(zip.with_file_name("SHA256SUMS"))
        .map_err(|e| format!("SHA256SUMS beside the zip: {e}"))?;
    let want = wf_update::sum_for(&sums, name).ok_or_else(|| format!("{name} not in SHA256SUMS"))?;
    if !wf_update::sha256_file(zip)?.eq_ignore_ascii_case(want) {
        return Err("SHA-256 mismatch".into());
    }
    let sig = fs::read_to_string(sig_path(zip))
        .map_err(|e| format!("{}: {e}", sig_path(zip).display()))?;
    wf_update::verify_signature(&fs::read(zip)?, &sig, key)?;
    Ok(())
}

fn sign(out: &Path, v: &Version, key: &Path) -> Res<()> {
    let zip = out.join(zip_name(v));
    if !zip.is_file() {
        return Err(format!("{} not found; run `build` first", zip.display()).into());
    }
    let sig = wf_update::sign_file(&zip, key)?; // refuses keys inside a git checkout
    let pk = wf_update::public_key_hex(key)?;
    verify_release(&zip, Some(&pk))?;
    println!("signature   {}", sig.display());
    println!("public key  {pk}");
    match wf_update::RELEASE_PUBLIC_KEY {
        Some(k) if unhex32(&pk) == Some(k) => {
            println!("RELEASE_PUBLIC_KEY in crates/wf-update/src/lib.rs matches this key.")
        }
        Some(_) => println!(
            "WARNING: RELEASE_PUBLIC_KEY in crates/wf-update/src/lib.rs is a DIFFERENT key; \
             installed copies will reject this release."
        ),
        None => println!(
            "reminder: RELEASE_PUBLIC_KEY in crates/wf-update/src/lib.rs is None; set it to these \
             32 bytes (and ship that build) or the updater refuses every download."
        ),
    }
    println!("\nto publish (you run this; wf-release never does):\n  {}", gh_command(out, v));
    Ok(())
}

fn gh_command(out: &Path, v: &Version) -> String {
    let zip = out.join(zip_name(v));
    format!(
        "gh release create v{v} \"{}\" \"{}\" \"{}\" \"{}\" --title \"wallpaper frame {v}\" --notes-file \"{}\"{}",
        out.join(INSTALLER).display(),
        zip.display(),
        sig_path(&zip).display(),
        out.join("SHA256SUMS").display(),
        out.join("notes.md").display(),
        if v.is_prerelease() { " --prerelease" } else { "" },
    )
}

fn notes(root: &Path, since: Option<&str>) -> Res<String> {
    let since = match since {
        Some(s) if s.starts_with('-') => return Err(format!("odd tag {s:?}").into()),
        Some(s) => Some(s.to_owned()),
        None => git(root, &["describe", "--tags", "--abbrev=0"])
            .ok()
            .map(|t| t.trim().to_owned()),
    };
    let range = since.map_or_else(|| "HEAD".to_owned(), |t| format!("{t}..HEAD"));
    Ok(format_notes(&git(root, &["log", "--format=%s", &range])?))
}

fn format_notes(log: &str) -> String {
    log.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| format!("- {l}\n"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh folder under the system temp dir, which is outside the repo.
    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wf-release-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        assert!(!d.ancestors().any(|a| a.join(".git").exists()), "temp dir is inside a git checkout");
        d
    }

    fn sample_entries() -> Vec<(String, Vec<u8>)> {
        let mut noise = Vec::new();
        let mut x = 0x1234_5678u32;
        for _ in 0..5000 {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            noise.push(x as u8);
        }
        vec![
            ("pkg/app.exe".into(), noise),
            ("pkg/README.md".into(), b"wallpaper frame ".repeat(500)),
            ("pkg/empty.txt".into(), Vec::new()),
        ]
    }

    fn u16_at(b: &[u8], i: usize) -> u16 {
        u16::from_le_bytes([b[i], b[i + 1]])
    }
    fn u32_at(b: &[u8], i: usize) -> u32 {
        u32::from_le_bytes(b[i..i + 4].try_into().unwrap())
    }

    #[test]
    fn crc32_matches_reference() {
        assert_eq!(crc32(b"123456789"), 0xCBF4_3926);
        assert_eq!(crc32(b""), 0);
    }

    #[test]
    fn zip_reads_back_with_wf_import() {
        let dir = temp("zip");
        let entries = sample_entries();
        let zip = dir.join("pkg.zip");
        fs::write(&zip, write_zip(&entries).unwrap()).unwrap();
        // wf-import checks each entry's CRC-32 and size against the central directory.
        let opts = wf_import::ImportOptions {
            library: dir.join("lib"),
            limits: Default::default(),
        };
        let report = wf_import::import(&zip, &opts).unwrap();
        for (name, data) in &entries {
            let rel = name.strip_prefix("pkg/").unwrap();
            assert_eq!(&fs::read(report.folder.join(rel)).unwrap(), data, "{name}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn zip_headers_hold_crc_sizes_and_fixed_time() {
        let entries = sample_entries();
        let z = write_zip(&entries).unwrap();
        let eocd = z.len() - 22;
        assert_eq!(u32_at(&z, eocd), 0x0605_4b50);
        assert_eq!(usize::from(u16_at(&z, eocd + 10)), entries.len());
        let mut p = u32_at(&z, eocd + 16) as usize;
        for (name, data) in &entries {
            assert_eq!(u32_at(&z, p), 0x0201_4b50);
            let method = u16_at(&z, p + 10);
            assert_eq!((u16_at(&z, p + 12), u16_at(&z, p + 14)), (0, 0x21), "1980-01-01 00:00");
            assert_eq!(u32_at(&z, p + 16), crc32(data), "{name} crc");
            assert_eq!(u32_at(&z, p + 24) as usize, data.len(), "{name} size");
            let nlen = usize::from(u16_at(&z, p + 28));
            assert_eq!(&z[p + 46..p + 46 + nlen], name.as_bytes());
            let local = u32_at(&z, p + 42) as usize;
            assert_eq!(u32_at(&z, local), 0x0403_4b50);
            assert_eq!(u32_at(&z, local + 14), crc32(data));
            let expect = match name.as_str() {
                "pkg/README.md" => 8,
                _ => 0, // noise and empty files are stored
            };
            assert_eq!(method, expect, "{name} method");
            p += 46 + nlen;
        }
    }

    #[test]
    fn zip_is_deterministic() {
        assert_eq!(write_zip(&sample_entries()).unwrap(), write_zip(&sample_entries()).unwrap());
    }

    #[test]
    fn sums_line_format_matches_updater_lookup() {
        let hash = wf_update::sha256_hex(b"x");
        let line = sums_line(&hash, "wallpaper-frame-1.2.3-win64.zip");
        assert_eq!(line, format!("{hash}  wallpaper-frame-1.2.3-win64.zip\n"));
        assert_eq!(hash.len(), 64);
        assert!(hash.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
        assert_eq!(wf_update::sum_for(&line, "wallpaper-frame-1.2.3-win64.zip"), Some(&hash[..]));
    }

    #[test]
    fn version_defaults_to_workspace_and_must_match_it() {
        let ws = Version::parse("0.2.0").unwrap();
        assert_eq!(pick_version(None, &ws).unwrap(), ws);
        assert_eq!(pick_version(Some("v0.2.0"), &ws).unwrap(), ws);
        assert!(pick_version(Some("0.3.0"), &ws).is_err());
        assert!(pick_version(Some("0.2"), &ws).is_err());
        assert!(pick_version(Some("0.2.0-beta.1"), &ws).is_err());
        let beta = Version::parse("1.0.0-beta.2").unwrap();
        assert_eq!(zip_name(&beta), "wallpaper-frame-1.0.0-beta.2-win64.zip");
        assert!(gh_command(Path::new("dist"), &beta).ends_with(" --prerelease"));
        assert!(gh_command(Path::new("dist"), &ws).starts_with("gh release create v0.2.0 "));
        // The running crate's own version is what `build` uses by default.
        assert!(Version::parse(env!("CARGO_PKG_VERSION")).is_ok());
    }

    #[test]
    fn dirty_tree_is_refused_unless_allowed() {
        assert!(check_tree(Ok(String::new()), false).is_ok());
        assert!(check_tree(Ok("?? dist/\n".into()), false).is_ok(), "own output ignored");
        let dirty = " M crates/app/src/main.rs\n?? scratch.txt\n";
        let e = check_tree(Ok(dirty.into()), false).unwrap_err().to_string();
        assert!(e.contains("crates/app/src/main.rs") && e.contains("scratch.txt"), "{e}");
        assert!(check_tree(Ok(dirty.into()), true).is_ok());
        assert!(check_tree(Err("not a git repository".into()), false).is_err());
        assert!(check_tree(Err("not a git repository".into()), true).is_ok());
    }

    #[test]
    fn notes_are_bullets() {
        assert_eq!(format_notes("Add X\n\n  Fix Y \n"), "- Add X\n- Fix Y\n");
    }

    /// Builds a signed-ready release folder: zip + SHA256SUMS, and a throwaway key.
    fn release_dir(name: &str) -> (PathBuf, PathBuf, Version, String) {
        let dir = temp(name);
        let v = Version::parse("9.8.7").unwrap();
        let zip = dir.join(zip_name(&v));
        fs::write(&zip, write_zip(&sample_entries()).unwrap()).unwrap();
        let hash = wf_update::sha256_file(&zip).unwrap();
        fs::write(dir.join("SHA256SUMS"), sums_line(&hash, &zip_name(&v))).unwrap();
        let key = dir.join("throwaway.key");
        fs::write(&key, [7u8; 32]).unwrap();
        let pk = wf_update::public_key_hex(&key).unwrap();
        (dir, zip, v, pk)
    }

    #[test]
    fn sign_then_verify_round_trip() {
        let (dir, zip, v, pk) = release_dir("sign");
        sign(&dir, &v, &dir.join("throwaway.key")).unwrap();
        assert!(sig_path(&zip).is_file());
        verify_release(&zip, Some(&pk)).unwrap();
        // A different public key is rejected.
        let other = dir.join("other.key");
        fs::write(&other, [9u8; 32]).unwrap();
        let other_pk = wf_update::public_key_hex(&other).unwrap();
        assert!(verify_release(&zip, Some(&other_pk)).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn verify_fails_on_tampered_zip() {
        let (dir, zip, v, pk) = release_dir("tamper");
        sign(&dir, &v, &dir.join("throwaway.key")).unwrap();
        let mut bytes = fs::read(&zip).unwrap();
        bytes[40] ^= 1;
        fs::write(&zip, &bytes).unwrap();
        let e = verify_release(&zip, Some(&pk)).unwrap_err().to_string();
        assert!(e.contains("SHA-256"), "{e}");
        // Even with SHA256SUMS rewritten to match, the signature still catches it.
        let hash = wf_update::sha256_file(&zip).unwrap();
        fs::write(dir.join("SHA256SUMS"), sums_line(&hash, &zip_name(&v))).unwrap();
        let e = verify_release(&zip, Some(&pk)).unwrap_err().to_string();
        assert!(e.contains("bad signature"), "{e}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn verify_rejects_names_the_updater_would_not_find() {
        let (dir, zip, _, pk) = release_dir("name");
        let renamed = dir.join("release.zip");
        fs::rename(&zip, &renamed).unwrap();
        assert!(verify_release(&renamed, Some(&pk)).unwrap_err().to_string().contains("named"));
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn sign_refuses_key_inside_a_git_checkout() {
        let (dir, _, v, _) = release_dir("gitkey");
        let checkout = dir.join("checkout");
        fs::create_dir_all(checkout.join(".git")).unwrap();
        fs::write(checkout.join("k.key"), [7u8; 32]).unwrap();
        let e = sign(&dir, &v, &checkout.join("k.key")).unwrap_err().to_string();
        assert!(e.contains("git"), "{e}");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unknown_arguments_are_refused() {
        assert!(run(vec!["build".into(), "--bogus".into()]).is_err());
        assert!(run(vec!["nope".into()]).is_err());
        assert!(run(vec!["sign".into()]).is_err());
    }
}
