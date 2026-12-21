use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use ed25519_dalek::{Signer, SigningKey};

use super::*;
use crate::unzip::{crc32, extract, hoist};
use crate::url::follow_redirect;

fn v(s: &str) -> Version {
    Version::parse(s).unwrap()
}

fn temp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("wf-update-test-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

// ---- versions ----

#[test]
fn version_parses_prefix_pre_and_build() {
    let x = v("v1.2.3-beta.2+build.7");
    assert_eq!((x.major, x.minor, x.patch), (1, 2, 3));
    assert_eq!(x.pre, ["beta", "2"]);
    assert_eq!(x.build, "build.7");
    assert_eq!(x.to_string(), "1.2.3-beta.2");
    assert!(!v("1.2.3").is_prerelease());
    for bad in [
        "",
        "1.2",
        "1.2.3.4",
        "01.2.3",
        "1.2.x",
        "1.2.3-",
        "1.2.3+",
        "1.2.3-a..b",
        "v",
        "1.2.3-ü",
    ] {
        assert!(Version::parse(bad).is_err(), "{bad:?} should fail");
    }
}

#[test]
fn version_ordering_table() {
    let chain = [
        "1.0.0-alpha",
        "1.0.0-alpha.1",
        "1.0.0-alpha.beta",
        "1.0.0-beta",
        "1.0.0-beta.2",
        "1.0.0-beta.11",
        "1.0.0-rc.1",
        "1.0.0",
        "1.0.1",
        "1.1.0",
        "2.0.0",
        "10.0.0",
    ];
    for pair in chain.windows(2) {
        assert!(v(pair[0]) < v(pair[1]), "{} < {}", pair[0], pair[1]);
    }
    assert_eq!(v("1.0.0+a"), v("v1.0.0+b"));
}

// ---- release selection ----

fn release(tag: &str, pre: bool, draft: bool, files: &[&str]) -> String {
    let assets: Vec<String> = files
        .iter()
        .enumerate()
        .map(|(i, f)| {
            format!(
                r#"{{"name":"{f}","url":"https://api.github.com/repos/o/r/releases/assets/{i}","size":10,"browser_download_url":"https://github.com/x"}}"#
            )
        })
        .collect();
    format!(
        r#"{{"tag_name":"{tag}","name":"Release {tag}","body":"notes","draft":{draft},"prerelease":{pre},"html_url":"https://github.com/o/r/releases/tag/{tag}","assets":[{}]}}"#,
        assets.join(",")
    )
}

fn full(ver: &str) -> Vec<String> {
    let zip = format!("wallpaper-frame-{ver}-win64.zip");
    vec![
        format!("{zip}.sig"),
        "SHA256SUMS".into(),
        "source.tar.gz".into(),
        zip,
    ]
}

fn rel_json(tag: &str, pre: bool, draft: bool, files: Vec<String>) -> String {
    release(
        tag,
        pre,
        draft,
        &files.iter().map(String::as_str).collect::<Vec<_>>(),
    )
}

#[test]
fn picks_newer_stable_release_with_all_assets() {
    let json = rel_json("v0.3.0", false, false, full("0.3.0"));
    let info = pick_release(&json, &v("0.2.0"), Channel::Stable)
        .unwrap()
        .unwrap();
    assert_eq!(info.version, v("0.3.0"));
    assert_eq!(info.zip.name, "wallpaper-frame-0.3.0-win64.zip");
    assert_eq!(info.sig.name, "wallpaper-frame-0.3.0-win64.zip.sig");
    assert_eq!(info.sums.name, "SHA256SUMS");
    assert_eq!(info.title, "Release v0.3.0");
    // Same or older is not offered.
    assert!(
        pick_release(&json, &v("0.3.0"), Channel::Stable)
            .unwrap()
            .is_none()
    );
    assert!(
        pick_release(&json, &v("0.4.0"), Channel::Stable)
            .unwrap()
            .is_none()
    );
}

#[test]
fn channel_drafts_and_missing_assets() {
    let mut no_sig = full("0.9.0");
    no_sig.remove(0);
    let list = format!(
        "[{},{},{},{},{}]",
        rel_json("v0.3.0", false, false, full("0.3.0")),
        rel_json("v0.4.0-beta.1", true, false, full("0.4.0-beta.1")),
        rel_json("v0.5.0", false, true, full("0.5.0")),
        rel_json("v0.9.0", false, false, no_sig),
        rel_json("not-a-version", false, false, full("x")),
    );
    let cur = v("0.2.0");
    let stable = pick_release(&list, &cur, Channel::Stable).unwrap().unwrap();
    assert_eq!(stable.version, v("0.3.0"));
    let beta = pick_release(&list, &cur, Channel::Beta).unwrap().unwrap();
    assert_eq!(beta.version, v("0.4.0-beta.1"));
    // A release whose tag says pre-release is never stable, even if the flag is off.
    let sneaky = rel_json("v0.6.0-rc.1", false, false, full("0.6.0-rc.1"));
    assert!(
        pick_release(&sneaky, &cur, Channel::Stable)
            .unwrap()
            .is_none()
    );
    assert!(matches!(
        pick_release("{nope", &cur, Channel::Stable),
        Err(Error::BadRelease(_))
    ));
}

#[test]
fn sha256sums_lookup() {
    let sums = "aa11  other.zip\nBB22 *wallpaper-frame-1.0.0-win64.zip\n";
    assert_eq!(
        sum_for(sums, "wallpaper-frame-1.0.0-win64.zip"),
        Some("BB22")
    );
    assert_eq!(sum_for(sums, "missing.zip"), None);
}

// ---- URLs ----

#[test]
fn host_allow_list() {
    for ok in [
        "https://api.github.com/repos/o/r/releases/latest",
        "HTTPS://API.GitHub.com:443/x",
        "https://objects.githubusercontent.com/a?b=c",
        "https://release-assets.githubusercontent.com/a",
        "https://github.com/o/r",
    ] {
        assert!(check_url(ok).is_ok(), "{ok}");
    }
    for bad in [
        "http://api.github.com/x",
        "https://api.github.com.evil.com/x",
        "https://evil.com/api.github.com",
        "https://api.github.com@evil.com/x",
        "https://user:pw@api.github.com/x",
        "https://api.github.com:8443/x",
        "https://gist.github.com/x",
        "https://githubusercontent.com/x",
        "https://evilgithub.com/x",
        "https://api.githuƅ.com/x",
        "https://api.github.com\\@evil.com/",
        "ftp://github.com/x",
        "https://api.github.com /x",
    ] {
        assert!(matches!(check_url(bad), Err(Error::Blocked(_))), "{bad}");
    }
}

#[test]
fn redirects_are_rechecked() {
    let from = check_url("https://api.github.com/repos/o/r/releases/assets/1").unwrap();
    let t = follow_redirect(&from, "https://objects.githubusercontent.com/f?sig=1", 0).unwrap();
    assert_eq!(t.host, "objects.githubusercontent.com");
    assert_eq!(
        follow_redirect(&from, "/other", 0).unwrap().host,
        "api.github.com"
    );
    assert!(follow_redirect(&from, "https://evil.com/f", 0).is_err());
    assert!(follow_redirect(&from, "//evil.com/f", 0).is_err());
    assert!(follow_redirect(&from, "http://github.com/f", 0).is_err());
    assert!(follow_redirect(&from, "https://github.com/f", url::MAX_REDIRECTS).is_err());
}

#[test]
fn user_agent_and_token_privacy() {
    assert_eq!(
        USER_AGENT,
        concat!("wallpaper-frame-updater/", env!("CARGO_PKG_VERSION"))
    );
    let cfg = UpdateConfig {
        token: Some("ghp_secret123".into()),
        ..UpdateConfig::default()
    };
    let dbg = format!("{cfg:?}");
    assert!(!dbg.contains("ghp_secret123") && dbg.contains("redacted"));
}

// ---- hashing and signatures ----

#[test]
fn sha256_known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let d = temp("sha");
    let f = d.join("x");
    fs::write(&f, vec![b'a'; 1_000_000]).unwrap();
    assert_eq!(
        sha256_file(&f).unwrap(),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
    fs::remove_dir_all(d).unwrap();
}

fn key(seed: u8) -> SigningKey {
    SigningKey::from_bytes(&[seed; 32])
}

fn sig_hex(k: &SigningKey, data: &[u8]) -> String {
    k.sign(data)
        .to_bytes()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[test]
fn signature_checks() {
    let k = key(7);
    let pubkey = Some(k.verifying_key().to_bytes());
    let data = b"zip bytes".to_vec();
    let sig = sig_hex(&k, &data);
    verify_signature(&data, &sig, pubkey).unwrap();
    let mut tampered = data.clone();
    tampered[0] ^= 1;
    assert!(matches!(
        verify_signature(&tampered, &sig, pubkey),
        Err(Error::Integrity(_))
    ));
    let wrong = Some(key(8).verifying_key().to_bytes());
    assert!(matches!(
        verify_signature(&data, &sig, wrong),
        Err(Error::Integrity(_))
    ));
    assert!(matches!(
        verify_signature(&data, "zz", pubkey),
        Err(Error::Integrity(_))
    ));
    assert!(matches!(
        verify_signature(&data, &sig, None),
        Err(Error::NotConfigured)
    ));
}

#[test]
fn placeholder_key_fails_closed_before_any_download() {
    assert!(RELEASE_PUBLIC_KEY.is_none(), "set only by the owner");
    let d = temp("placeholder");
    let up = Updater::new(UpdateConfig {
        updates_dir: d.join("updates"),
        ..UpdateConfig::default()
    });
    let info = pick_release(
        &rel_json("v9.0.0", false, false, full("9.0.0")),
        &v("0.1.0"),
        Channel::Stable,
    )
    .unwrap()
    .unwrap();
    let r = up.download(&info, &mut |_, _| {}, &AtomicBool::new(false));
    assert!(matches!(r, Err(Error::NotConfigured)));
    assert!(
        r.unwrap_err()
            .to_string()
            .contains("updater not configured")
    );
    assert!(!d.join("updates").exists());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn sign_file_roundtrip_and_refuses_keys_in_repos() {
    let d = temp("sign");
    let keyfile = d.join("release.key");
    fs::write(&keyfile, [9u8; 32]).unwrap();
    let zip = d.join("wallpaper-frame-1.0.0-win64.zip");
    fs::write(&zip, b"payload").unwrap();
    let sig = sign_file(&zip, &keyfile).unwrap();
    assert_eq!(sig, d.join("wallpaper-frame-1.0.0-win64.zip.sig"));
    let pubkey = key(9).verifying_key().to_bytes();
    let hexkey: String = pubkey.iter().map(|b| format!("{b:02x}")).collect();
    assert_eq!(public_key_hex(&keyfile).unwrap(), hexkey);
    verify_signature(b"payload", &fs::read_to_string(&sig).unwrap(), Some(pubkey)).unwrap();
    // Hex key files work too.
    fs::write(&keyfile, format!("{}\n", "09".repeat(32))).unwrap();
    assert_eq!(public_key_hex(&keyfile).unwrap(), hexkey);

    let repo = d.join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir_all(repo.join("keys")).unwrap();
    fs::write(repo.join("keys").join("k"), [9u8; 32]).unwrap();
    assert!(sign_file(&zip, &repo.join("keys").join("k")).is_err());
    fs::remove_dir_all(d).unwrap();
}

// ---- zip ----

/// Builds a zip in memory: (name, data, deflate?).
fn make_zip(entries: &[(&str, &[u8], bool)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut cd = Vec::new();
    for (name, data, deflate) in entries {
        let packed = if *deflate {
            miniz_oxide::deflate::compress_to_vec(data, 6)
        } else {
            data.to_vec()
        };
        let method: u16 = if *deflate { 8 } else { 0 };
        let crc = crc32(data);
        let off = out.len() as u32;
        let head = |sig: u32, central: bool| {
            let mut h = Vec::new();
            h.extend(sig.to_le_bytes());
            if central {
                h.extend(20u16.to_le_bytes());
            }
            h.extend(20u16.to_le_bytes());
            h.extend(0u16.to_le_bytes());
            h.extend(method.to_le_bytes());
            h.extend([0u8; 4]);
            h.extend(crc.to_le_bytes());
            h.extend((packed.len() as u32).to_le_bytes());
            h.extend((data.len() as u32).to_le_bytes());
            h.extend((name.len() as u16).to_le_bytes());
            h.extend(0u16.to_le_bytes());
            if central {
                h.extend([0u8; 10]); // comment len, disk, internal and external attrs
                h.extend(off.to_le_bytes());
            }
            h.extend(name.as_bytes());
            h
        };
        out.extend(head(0x0403_4b50, false));
        out.extend(&packed);
        cd.extend(head(0x0201_4b50, true));
    }
    let cd_off = out.len() as u32;
    out.extend(&cd);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0u8; 4]);
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((entries.len() as u16).to_le_bytes());
    out.extend((cd.len() as u32).to_le_bytes());
    out.extend(cd_off.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

#[test]
fn zip_extracts_stored_and_deflate_and_hoists() {
    let d = temp("zip");
    let zip = d.join("u.zip");
    let big = b"wallpaper ".repeat(500);
    fs::write(
        &zip,
        make_zip(&[
            ("wf-1.0/", b"", false),
            ("wf-1.0/app.exe", b"MZ new", false),
            ("wf-1.0/shaders/a.hlsl", &big, true),
            ("__MACOSX/._junk", b"x", false),
        ]),
    )
    .unwrap();
    let out = d.join("out");
    extract(&zip, &out).unwrap();
    let root = hoist(&out).unwrap();
    assert_eq!(root, out.join("wf-1.0"));
    assert_eq!(fs::read(root.join("app.exe")).unwrap(), b"MZ new");
    assert_eq!(fs::read(root.join("shaders").join("a.hlsl")).unwrap(), big);
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn zip_rejects_slip_dupes_and_bad_crc() {
    let d = temp("zipbad");
    let zip = d.join("u.zip");
    for (i, (entries, why)) in [
        (vec![("../evil.exe", &b"x"[..], false)], "unsafe path"),
        (vec![("C:/evil.exe", &b"x"[..], false)], "unsafe path"),
        (vec![("a/../../evil.exe", &b"x"[..], false)], "unsafe path"),
        (
            vec![("a.exe", &b"1"[..], false), ("A.EXE", &b"2"[..], false)],
            "A.EXE",
        ),
    ]
    .iter()
    .enumerate()
    {
        fs::write(&zip, make_zip(entries)).unwrap();
        let out = d.join(format!("out{i}"));
        match extract(&zip, &out) {
            Err(Error::Archive(m)) => assert!(m.contains(why), "case {i}: {m}"),
            r => panic!("case {i}: {r:?}"),
        }
        assert!(!d.join("evil.exe").exists());
    }
    let mut bytes = make_zip(&[("a.exe", b"hello", false)]);
    bytes[30 + 5] ^= 0xFF; // flip a data byte
    fs::write(&zip, bytes).unwrap();
    match extract(&zip, &d.join("crc")) {
        Err(Error::Archive(m)) => assert!(m.contains("CRC"), "{m}"),
        r => panic!("{r:?}"),
    }
    fs::remove_dir_all(d).unwrap();
}

// ---- end-to-end verification against a fake release on disk ----

#[test]
fn verify_then_extract_like_download_does() {
    let k = key(3);
    let zip_bytes = make_zip(&[("wallpaper-frame.exe", b"MZ v2", false)]);
    let sums = format!(
        "{}  wallpaper-frame-2.0.0-win64.zip\n",
        sha256_hex(&zip_bytes)
    );
    let want = sum_for(&sums, "wallpaper-frame-2.0.0-win64.zip").unwrap();
    assert_eq!(want, sha256_hex(&zip_bytes));
    verify_signature(
        &zip_bytes,
        &sig_hex(&k, &zip_bytes),
        Some(k.verifying_key().to_bytes()),
    )
    .unwrap();
}

// ---- swap ----

fn write(p: &Path, s: &str) {
    fs::create_dir_all(p.parent().unwrap()).unwrap();
    fs::write(p, s).unwrap();
}

fn read(p: &Path) -> String {
    fs::read_to_string(p).unwrap()
}

fn setup_swap(name: &str) -> (PathBuf, PathBuf, PathBuf) {
    let d = temp(name);
    let inst = d.join("install");
    let staged = d.join("staged");
    write(&inst.join("app.exe"), "old exe");
    write(&inst.join("keep.txt"), "user file");
    write(&inst.join("lib").join("x.dll"), "old dll");
    write(&staged.join("app.exe"), "new exe");
    write(&staged.join("lib").join("x.dll"), "new dll");
    write(&staged.join("lib").join("y.dll"), "added");
    (d, inst, staged)
}

#[test]
fn swap_confirm_and_cleanup() {
    let (d, inst, staged) = setup_swap("swapok");
    install(&staged, &inst).unwrap();
    assert_eq!(read(&inst.join("app.exe")), "new exe");
    assert_eq!(read(&inst.join("app.exe.old")), "old exe");
    assert_eq!(read(&inst.join("lib").join("x.dll.old")), "old dll");
    assert_eq!(read(&inst.join("lib").join("y.dll")), "added");
    // Not confirmed yet: cleanup must keep the old files.
    assert!(!cleanup(&inst).unwrap());
    assert!(inst.join("app.exe.old").exists());
    // A second install is refused while one is pending.
    assert!(install(&staged, &inst).is_err());

    let up = Updater::new(UpdateConfig {
        install_dir: inst.clone(),
        updates_dir: d.join("updates"),
        ..UpdateConfig::default()
    });
    fs::create_dir_all(d.join("updates").join("2.0.0")).unwrap();
    assert_eq!(
        watch(&inst, Duration::from_secs(5), || {
            up.finish_after_restart().unwrap();
            true
        }),
        Outcome::Started
    );
    assert!(!inst.join("app.exe.old").exists());
    assert!(!inst.join("lib").join("x.dll.old").exists());
    assert!(!inst.join("wf-update.journal").exists() && !inst.join("wf-update.ok").exists());
    assert!(!d.join("updates").exists());
    assert_eq!(read(&inst.join("keep.txt")), "user file");
    // Nothing pending: harmless.
    up.finish_after_restart().unwrap();
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn swap_rolls_back_when_new_exe_does_not_start() {
    let (d, inst, staged) = setup_swap("swaprb");
    install(&staged, &inst).unwrap();
    assert_eq!(
        watch(&inst, Duration::from_secs(5), || false),
        Outcome::Exited
    );
    assert_eq!(
        watch(&inst, Duration::from_millis(250), || true),
        Outcome::TimedOut
    );
    rollback(&inst).unwrap();
    assert_eq!(read(&inst.join("app.exe")), "old exe");
    assert_eq!(read(&inst.join("lib").join("x.dll")), "old dll");
    assert!(!inst.join("lib").join("y.dll").exists());
    assert!(!inst.join("app.exe.old").exists());
    assert!(!inst.join("wf-update.journal").exists());
    assert!(cleanup(&inst).unwrap());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn failed_install_undoes_itself() {
    let (d, inst, staged) = setup_swap("swapfail");
    write(&staged.join("wf-update.ok"), "sneaky"); // reserved name sorts after the others
    assert!(install(&staged, &inst).is_err());
    assert_eq!(read(&inst.join("app.exe")), "old exe");
    assert_eq!(read(&inst.join("lib").join("x.dll")), "old dll");
    assert!(!inst.join("lib").join("y.dll").exists());
    assert!(!inst.join("app.exe.old").exists());
    assert!(!inst.join("wf-update.ok").exists());
    fs::remove_dir_all(d).unwrap();
}

#[test]
fn stale_old_file_is_replaced_not_restored() {
    let (d, inst, staged) = setup_swap("stale");
    write(&inst.join("app.exe.old"), "ancient");
    install(&staged, &inst).unwrap();
    assert_eq!(read(&inst.join("app.exe.old")), "old exe");
    rollback(&inst).unwrap();
    assert_eq!(read(&inst.join("app.exe")), "old exe");
    fs::remove_dir_all(d).unwrap();
}

// ---- live (network) ----

#[test]
#[ignore = "network: talks to api.github.com"]
fn live_github_metadata() {
    let json = http::get_text(
        "https://api.github.com/repos/rust-lang/rust/releases/latest",
        None,
        MAX_JSON,
    )
    .unwrap();
    let tag = serde_json::from_str::<serde_json::Value>(&json).unwrap()["tag_name"]
        .as_str()
        .unwrap()
        .to_owned();
    let ver = Version::parse(&tag).unwrap();
    println!("rust-lang/rust latest: {tag} -> {ver}");
    assert!(ver >= v("1.80.0"));
    // No wallpaper-frame assets there, so nothing is offered.
    let up = Updater::new(UpdateConfig {
        owner: "rust-lang".into(),
        repo: "rust".into(),
        current: v("0.0.1"),
        ..UpdateConfig::default()
    });
    assert!(up.check().unwrap().is_none());
    // The default repo is private: anonymous checks get 404 -> no update information.
    let r = Updater::new(UpdateConfig::default()).check();
    println!("default repo anonymous check: {r:?}");
    assert!(matches!(r, Ok(None)));
}
