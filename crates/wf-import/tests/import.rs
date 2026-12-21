//! End-to-end imports of archives built here byte by byte.

use std::fs;
use std::path::{Path, PathBuf};

use wf_import::{ImportError, ImportOptions, Limits, import, safe_rel_path};
use wf_library::{Kind, Manifest};

// ---- a tiny zip writer -------------------------------------------------

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                0xEDB8_8320 ^ (crc >> 1)
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

#[derive(Default, Clone)]
struct Item {
    name: Vec<u8>,
    data: Vec<u8>,
    deflate: bool,
    /// Store this CRC instead of the real one.
    crc: Option<u32>,
    /// Claim this unpacked size instead of the real one.
    size: Option<u32>,
    /// Bit 3: sizes and CRC zero in the local header, real ones after the data.
    descriptor: bool,
    /// Unix symlink mode in the external attributes.
    symlink: bool,
    flags: u16,
}

fn item(name: &str, data: &[u8]) -> Item {
    Item {
        name: name.as_bytes().to_vec(),
        data: data.to_vec(),
        flags: 0x800,
        ..Item::default()
    }
}

fn deflated(name: &str, data: &[u8]) -> Item {
    Item {
        deflate: true,
        ..item(name, data)
    }
}

fn put16(b: &mut Vec<u8>, v: u16) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn put32(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}
fn put64(b: &mut Vec<u8>, v: u64) {
    b.extend_from_slice(&v.to_le_bytes());
}

/// Builds a zip; `zip64` writes ZIP64 extras and end records for every entry.
fn zip(items: &[Item], zip64: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for it in items {
        let packed = if it.deflate {
            miniz_oxide::deflate::compress_to_vec(&it.data, 6)
        } else {
            it.data.clone()
        };
        let crc = it.crc.unwrap_or_else(|| crc32(&it.data));
        let size = it.size.unwrap_or(it.data.len() as u32);
        let method = if it.deflate { 8 } else { 0 };
        let flags = it.flags | if it.descriptor { 8 } else { 0 };
        let offset = out.len() as u32;

        put32(&mut out, 0x0403_4b50);
        put16(&mut out, 20);
        put16(&mut out, flags);
        put16(&mut out, method);
        put32(&mut out, 0);
        let (lcrc, lpacked, lsize) = if it.descriptor {
            (0, 0, 0)
        } else {
            (crc, packed.len() as u32, size)
        };
        put32(&mut out, lcrc);
        put32(&mut out, lpacked);
        put32(&mut out, lsize);
        put16(&mut out, it.name.len() as u16);
        put16(&mut out, 0);
        out.extend_from_slice(&it.name);
        out.extend_from_slice(&packed);
        if it.descriptor {
            put32(&mut out, 0x0807_4b50);
            put32(&mut out, crc);
            put32(&mut out, packed.len() as u32);
            put32(&mut out, size);
        }

        let mut extra = Vec::new();
        if zip64 {
            put16(&mut extra, 1);
            put16(&mut extra, 24);
            put64(&mut extra, u64::from(size));
            put64(&mut extra, packed.len() as u64);
            put64(&mut extra, u64::from(offset));
        }
        let big = |v: u32| if zip64 { 0xFFFF_FFFF } else { v };
        put32(&mut central, 0x0201_4b50);
        put16(&mut central, if it.symlink { 0x0314 } else { 20 });
        put16(&mut central, 20);
        put16(&mut central, flags);
        put16(&mut central, method);
        put32(&mut central, 0);
        put32(&mut central, crc);
        put32(&mut central, big(packed.len() as u32));
        put32(&mut central, big(size));
        put16(&mut central, it.name.len() as u16);
        put16(&mut central, extra.len() as u16);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put16(&mut central, 0);
        put32(&mut central, if it.symlink { 0o120777 << 16 } else { 0 });
        put32(&mut central, big(offset));
        central.extend_from_slice(&it.name);
        central.extend_from_slice(&extra);
    }
    let dir_pos = out.len() as u64;
    out.extend_from_slice(&central);
    let n = items.len() as u64;
    if zip64 {
        let rec_pos = out.len() as u64;
        put32(&mut out, 0x0606_4b50);
        put64(&mut out, 44);
        put16(&mut out, 45);
        put16(&mut out, 45);
        put32(&mut out, 0);
        put32(&mut out, 0);
        put64(&mut out, n);
        put64(&mut out, n);
        put64(&mut out, central.len() as u64);
        put64(&mut out, dir_pos);
        put32(&mut out, 0x0706_4b50);
        put32(&mut out, 0);
        put64(&mut out, rec_pos);
        put32(&mut out, 1);
    }
    put32(&mut out, 0x0605_4b50);
    put16(&mut out, 0);
    put16(&mut out, 0);
    let count = if zip64 { 0xFFFF } else { n as u16 };
    put16(&mut out, count);
    put16(&mut out, count);
    put32(
        &mut out,
        if zip64 {
            0xFFFF_FFFF
        } else {
            central.len() as u32
        },
    );
    put32(&mut out, if zip64 { 0xFFFF_FFFF } else { dir_pos as u32 });
    put16(&mut out, 0);
    out
}

// ---- test folders ------------------------------------------------------

/// A scratch folder holding the dropped files (`drop/`) and the library (`lib/`).
struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = std::env::temp_dir().join(format!("wf-import-{tag}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("drop")).unwrap();
        Scratch(dir)
    }
    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let p = self.0.join("drop").join(name);
        fs::write(&p, bytes).unwrap();
        p
    }
    fn opts(&self) -> ImportOptions {
        ImportOptions {
            library: self.0.join("lib"),
            limits: Limits::default(),
        }
    }
    /// Every path under the scratch folder.
    fn snapshot(&self) -> Vec<PathBuf> {
        fn walk(d: &Path, out: &mut Vec<PathBuf>) {
            for e in fs::read_dir(d).unwrap() {
                let p = e.unwrap().path();
                out.push(p.clone());
                if p.is_dir() {
                    walk(&p, out);
                }
            }
        }
        let mut out = Vec::new();
        walk(&self.0, &mut out);
        out.sort();
        out
    }
    fn library_entries(&self) -> Vec<String> {
        match fs::read_dir(self.0.join("lib")) {
            Ok(rd) => rd
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect(),
            Err(_) => Vec::new(),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Imports and expects failure with nothing left in the library or beside it.
fn expect_rejected(s: &Scratch, archive: &Path, opts: &ImportOptions) -> ImportError {
    fs::create_dir_all(&opts.library).unwrap();
    let before = s.snapshot();
    let err = import(archive, opts).expect_err("import should fail");
    assert_eq!(
        s.snapshot(),
        before,
        "import failed but changed files: {err}"
    );
    err
}

// ---- name safety -------------------------------------------------------

#[test]
fn unsafe_names_are_errors() {
    for bad in [
        "../breakout.log",
        "x/../../breakout.log",
        "x\\..\\..\\breakout.log",
        "/rooted/notes.md",
        "\\rooted\\notes.md",
        "C:/Windows/sneaky.dll",
        "c:breakout.log",
        "\\\\server\\share\\breakout.log",
        "//server/share/breakout.log",
        "\\\\?\\C:\\breakout.log",
        "notes.txt:hidden",
        "a/.. /breakout.log",
        "a/.../breakout.log",
        "CON",
        "dir/nul.txt",
        "com1.png",
        "what?.txt",
        "nul\0byte",
    ] {
        assert!(
            matches!(safe_rel_path(bad), Err(ImportError::UnsafePath(_))),
            "{bad:?} was accepted"
        );
    }
}

#[test]
fn junk_names_are_skipped_and_good_names_kept() {
    for junk in [
        "__MACOSX/Wall/._a.png",
        "__macosx/x",
        "Wall/._index.html",
        ".DS_Store",
        "a/Thumbs.db",
        "./",
        "",
    ] {
        assert!(
            matches!(safe_rel_path(junk), Ok(None)),
            "{junk:?} not skipped"
        );
    }
    assert_eq!(
        safe_rel_path("Pebblewick/./runtime\\Pebblewick.model3.json").unwrap(),
        Some(
            PathBuf::from("Pebblewick")
                .join("runtime")
                .join("Pebblewick.model3.json")
        )
    );
    assert_eq!(
        safe_rel_path("..data/a..b.txt").unwrap(),
        Some(PathBuf::from("..data").join("a..b.txt"))
    );
}

#[test]
fn zip_slip_archives_are_rejected_without_writing() {
    let s = Scratch::new("slip");
    for (i, bad) in [
        "../breakout.log",
        "up/../../breakout.log",
        "C:/breakout.log",
        "\\\\?\\C:\\breakout.log",
        "a.html:ads",
    ]
    .into_iter()
    .enumerate()
    {
        let z = s.file(
            &format!("slip{i}.zip"),
            &zip(&[item("index.html", b"<p>"), item(bad, b"intruder")], false),
        );
        let err = expect_rejected(&s, &z, &s.opts());
        assert!(matches!(err, ImportError::UnsafePath(_)), "{bad}: {err}");
    }
    assert!(s.library_entries().is_empty());
    assert!(!s.0.join("breakout.log").exists());
}

#[test]
fn symlink_entries_are_rejected() {
    let s = Scratch::new("link");
    let link = Item {
        symlink: true,
        ..item("wall/link", b"../../outside")
    };
    let z = s.file(
        "link.zip",
        &zip(&[item("wall/index.html", b"<p>"), link], false),
    );
    assert!(matches!(
        expect_rejected(&s, &z, &s.opts()),
        ImportError::Symlink(_)
    ));
}

#[test]
fn encrypted_entries_are_rejected() {
    let s = Scratch::new("crypt");
    let locked = Item {
        flags: 0x801,
        ..item("index.html", b"<p>")
    };
    let z = s.file("locked.zip", &zip(&[locked], false));
    assert!(matches!(
        expect_rejected(&s, &z, &s.opts()),
        ImportError::Encrypted(_)
    ));
}

// ---- bombs and damage --------------------------------------------------

#[test]
fn high_ratio_entry_trips_the_bomb_guard() {
    let s = Scratch::new("ratio");
    let z = s.file(
        "bomb.zip",
        &zip(&[deflated("zeros.mp4", &vec![0u8; 16 << 20])], false),
    );
    assert!(matches!(
        expect_rejected(&s, &z, &s.opts()),
        ImportError::Bomb(_)
    ));
}

#[test]
fn total_size_and_entry_count_caps_trip() {
    let s = Scratch::new("caps");
    let z = s.file(
        "big.zip",
        &zip(&[item("a.mp4", &[1; 600]), item("b.mp4", &[2; 600])], false),
    );
    let mut opts = s.opts();
    opts.limits.max_total_bytes = 1000;
    assert!(matches!(
        expect_rejected(&s, &z, &opts),
        ImportError::TooLarge { limit: 1000 }
    ));

    let mut opts = s.opts();
    opts.limits.max_entries = 1;
    assert!(matches!(
        expect_rejected(&s, &z, &opts),
        ImportError::TooManyEntries { limit: 1 }
    ));
}

#[test]
fn entry_bigger_than_its_claim_is_caught() {
    let s = Scratch::new("lie");
    let liar = Item {
        size: Some(10),
        ..deflated("clip.mp4", &[7u8; 5000])
    };
    let z = s.file("lie.zip", &zip(&[liar], false));
    assert!(matches!(
        expect_rejected(&s, &z, &s.opts()),
        ImportError::Bomb(_)
    ));
}

#[test]
fn crc_mismatch_is_detected() {
    let s = Scratch::new("crc");
    for (name, it) in [
        (
            "stored.zip",
            Item {
                crc: Some(0x1234_5678),
                ..item("index.html", b"<html></html>")
            },
        ),
        (
            "deflated.zip",
            Item {
                crc: Some(0x1234_5678),
                ..deflated("index.html", b"<html></html>")
            },
        ),
    ] {
        let z = s.file(name, &zip(&[it], false));
        assert!(matches!(
            expect_rejected(&s, &z, &s.opts()),
            ImportError::Checksum(_)
        ));
    }
}

#[test]
fn garbage_and_truncated_zips_are_rejected() {
    let s = Scratch::new("garbage");
    let g = s.file("garbage.zip", b"this is not a zip at all");
    assert!(matches!(
        expect_rejected(&s, &g, &s.opts()),
        ImportError::Corrupt(_)
    ));

    let mut bytes = zip(&[deflated("index.html", &b"<html>".repeat(500))], false);
    // Break the deflate stream itself; the directory stays intact.
    for b in &mut bytes[40..60] {
        *b = 0xFF;
    }
    let t = s.file("broken.zip", &bytes);
    let err = expect_rejected(&s, &t, &s.opts());
    assert!(
        matches!(
            err,
            ImportError::Corrupt(_) | ImportError::Checksum(_) | ImportError::Bomb(_)
        ),
        "{err}"
    );
}

// ---- formats -----------------------------------------------------------

#[test]
fn zip64_sample_is_read() {
    let s = Scratch::new("zip64");
    let z = s.file(
        "Big Wall.zip",
        &zip(
            &[
                item("index.html", b"<html>64</html>"),
                deflated("bg.png", b"png"),
            ],
            true,
        ),
    );
    let r = import(&z, &s.opts()).unwrap();
    assert_eq!(r.kind, Kind::Web);
    assert_eq!(
        fs::read(r.folder.join("index.html")).unwrap(),
        b"<html>64</html>"
    );
    assert_eq!(fs::read(r.folder.join("bg.png")).unwrap(), b"png");
}

#[test]
fn data_descriptor_entries_are_read() {
    let s = Scratch::new("desc");
    let it = Item {
        descriptor: true,
        ..deflated("clip.mp4", &b"frames".repeat(100))
    };
    let z = s.file("streamed.zip", &zip(&[it], false));
    let r = import(&z, &s.opts()).unwrap();
    assert_eq!(r.kind, Kind::Video);
    assert_eq!(
        fs::read(r.folder.join("clip.mp4")).unwrap(),
        b"frames".repeat(100)
    );
}

#[test]
fn non_utf8_names_decode_as_cp437() {
    let s = Scratch::new("cp437");
    let it = Item {
        name: b"caf\x82.html".to_vec(),
        flags: 0,
        ..item("", b"<p>")
    };
    let z = s.file("old.zip", &zip(&[it], false));
    let r = import(&z, &s.opts()).unwrap();
    assert!(r.files.contains(&"café.html".to_owned()), "{:?}", r.files);
}

#[test]
fn junk_entries_are_skipped_in_archives() {
    let s = Scratch::new("junk");
    let z = s.file(
        "wall.zip",
        &zip(
            &[
                item("Wall/index.html", b"<p>"),
                item("__MACOSX/Wall/._index.html", b"junk"),
                item("Wall/._index.html", b"junk"),
                item("Wall/.DS_Store", b"junk"),
            ],
            false,
        ),
    );
    let r = import(&z, &s.opts()).unwrap();
    assert_eq!(r.files, ["index.html", "project.json"]);
    assert!(
        r.warnings.iter().any(|w| w.contains("3 junk")),
        "{:?}",
        r.warnings
    );
}

#[test]
fn live2d_zip_gets_a_generated_project_json() {
    let s = Scratch::new("live2d");
    let z = s.file(
        "Pebblewick_Demo.zip",
        &zip(
            &[
                deflated(
                    "Pebblewick/runtime/Pebblewick.model3.json",
                    br#"{"Version":3,"FileReferences":{"Moc":"Pebblewick.moc3","Textures":["skin/atlas_00.png"]}}"#,
                ),
                item("Pebblewick/runtime/Pebblewick.moc3", b"MOC3"),
                item("Pebblewick/runtime/skin/atlas_00.png", b"png"),
            ],
            false,
        ),
    );
    let r = import(&z, &s.opts()).unwrap();
    assert_eq!(r.kind, Kind::Live2d);
    assert_eq!(r.title, "Pebblewick Demo");
    assert_eq!(r.folder, s.0.join("lib").join("Pebblewick Demo"));
    let m = Manifest::load(&r.folder).unwrap();
    assert_eq!(m.kind, Kind::Live2d);
    assert_eq!(m.title, "Pebblewick Demo");
    assert_eq!(m.entry.as_deref(), Some("Pebblewick.model3.json"));
    assert_eq!(m.preview.as_deref(), Some("skin/atlas_00.png"));
    assert!(m.entry_path(&r.folder).unwrap().is_file());
    assert!(r.warnings.is_empty(), "{:?}", r.warnings);
}

#[test]
fn live2d_without_moc_warns() {
    let s = Scratch::new("nomoc");
    let z = s.file("m.zip", &zip(&[item("m.model3.json", b"{}")], false));
    let r = import(&z, &s.opts()).unwrap();
    assert_eq!(r.kind, Kind::Live2d);
    assert!(r.warnings.iter().any(|w| w.contains(".moc3")));
}

#[test]
fn wallpaper_engine_project_is_imported_as_is() {
    let s = Scratch::new("we");
    let manifest = br#"{ "title": "Rainy Window", "type": "video", "file": "rain.mp4", "preview": "preview.gif" }"#;
    let z = s.file(
        "123456.zip",
        &zip(
            &[
                item("123456/project.json", manifest),
                deflated("123456/rain.mp4", b"video"),
                item("123456/preview.gif", b"gif"),
            ],
            false,
        ),
    );
    let r = import(&z, &s.opts()).unwrap();
    assert_eq!((r.kind, r.title.as_str()), (Kind::Video, "Rainy Window"));
    assert_eq!(r.folder.file_name().unwrap(), "Rainy Window");
    assert_eq!(fs::read(r.folder.join("project.json")).unwrap(), manifest);
    assert_eq!(r.files, ["preview.gif", "project.json", "rain.mp4"]);
}

#[test]
fn unreadable_project_json_is_replaced_and_kept() {
    let s = Scratch::new("badjson");
    let z = s.file(
        "wall.zip",
        &zip(
            &[item("project.json", b"{ nope"), item("index.html", b"<p>")],
            false,
        ),
    );
    let r = import(&z, &s.opts()).unwrap();
    assert_eq!(r.kind, Kind::Web);
    assert!(r.folder.join("project.json.invalid").is_file());
    assert!(!r.warnings.is_empty());
}

#[test]
fn web_zip_is_detected_with_a_preview() {
    let s = Scratch::new("web");
    let z = s.file(
        "neon-city.zip",
        &zip(
            &[
                item("site/index.html", b"<html>"),
                item("site/js/app.js", b"1"),
                item("site/img/shot.jpg", b"jpg"),
            ],
            false,
        ),
    );
    let r = import(&z, &s.opts()).unwrap();
    assert_eq!((r.kind, r.title.as_str()), (Kind::Web, "neon city"));
    let m = Manifest::load(&r.folder).unwrap();
    assert_eq!(m.entry.as_deref(), Some("index.html"));
    assert_eq!(m.preview.as_deref(), Some("img/shot.jpg"));
}

#[test]
fn archive_with_nothing_to_show_is_rejected() {
    let s = Scratch::new("empty");
    let z = s.file("docs.zip", &zip(&[item("readme.txt", b"hi")], false));
    assert!(matches!(
        expect_rejected(&s, &z, &s.opts()),
        ImportError::NothingToShow
    ));
}

#[test]
fn loose_video_is_copied() {
    let s = Scratch::new("loose");
    let v = s.file("sunset_loop.mp4", b"not really a video");
    let r = import(&v, &s.opts()).unwrap();
    assert_eq!((r.kind, r.title.as_str()), (Kind::Video, "sunset loop"));
    assert_eq!(r.files, ["project.json", "sunset_loop.mp4"]);
    assert!(v.is_file(), "the original stays where it was");
    let m = Manifest::load(&r.folder).unwrap();
    assert_eq!(m.entry.as_deref(), Some("sunset_loop.mp4"));

    let img = s.file("still.png", b"png");
    let r = import(&img, &s.opts()).unwrap();
    assert_eq!(r.kind, Kind::Image);
    assert_eq!(
        Manifest::load(&r.folder).unwrap().preview.as_deref(),
        Some("still.png")
    );
}

#[test]
fn loose_unknown_files_are_rejected() {
    let s = Scratch::new("unknown");
    let f = s.file("notes.txt", b"hi");
    assert!(matches!(
        expect_rejected(&s, &f, &s.opts()),
        ImportError::Unsupported(_)
    ));
}

#[test]
fn name_collisions_get_unique_folders() {
    let s = Scratch::new("collide");
    let v = s.file("wave.mp4", b"v");
    let folders: Vec<_> = (0..3)
        .map(|_| import(&v, &s.opts()).unwrap().folder)
        .collect();
    let lib = s.0.join("lib");
    assert_eq!(
        folders,
        [lib.join("wave"), lib.join("wave (2)"), lib.join("wave (3)")]
    );
    let mut entries = s.library_entries();
    entries.sort();
    assert_eq!(
        entries,
        ["wave", "wave (2)", "wave (3)"],
        "no staging folders left behind"
    );
}

#[test]
fn nothing_is_written_outside_the_library() {
    let s = Scratch::new("outside");
    let z = s.file(
        "wall.zip",
        &zip(
            &[
                item("deep/a/b/index.html", b"<p>"),
                item("deep/a/b/c.png", b"c"),
            ],
            false,
        ),
    );
    let lib = s.0.join("lib");
    fs::create_dir_all(&lib).unwrap();
    let outside = || -> Vec<PathBuf> {
        s.snapshot()
            .into_iter()
            .filter(|p| !p.starts_with(&lib))
            .collect()
    };
    let before = outside();
    let r = import(&z, &s.opts()).unwrap();
    assert_eq!(outside(), before);
    assert!(r.folder.starts_with(&lib));
}

// ---- 7z ----------------------------------------------------------------

fn seven_zip(path: &Path, files: &[(&str, &[u8])]) {
    let mut w = sevenz_rust2::ArchiveWriter::create(path).unwrap();
    for (name, data) in files {
        w.push_archive_entry(sevenz_rust2::ArchiveEntry::new_file(name), Some(*data))
            .unwrap();
    }
    w.finish().unwrap();
}

#[test]
fn seven_zip_web_wallpaper_is_imported() {
    let s = Scratch::new("7z");
    let p = s.0.join("drop").join("Aurora.7z");
    seven_zip(
        &p,
        &[
            ("Aurora/index.html", b"<html>aurora</html>"),
            ("Aurora/__MACOSX/._x", b"junk"),
            ("Aurora/thumb.png", b"png"),
        ],
    );
    let r = import(&p, &s.opts()).unwrap();
    assert_eq!((r.kind, r.title.as_str()), (Kind::Web, "Aurora"));
    assert_eq!(
        fs::read(r.folder.join("index.html")).unwrap(),
        b"<html>aurora</html>"
    );
    assert_eq!(r.files, ["index.html", "project.json", "thumb.png"]);
}

#[test]
fn seven_zip_slip_is_rejected() {
    let s = Scratch::new("7zslip");
    let p = s.0.join("drop").join("bad.7z");
    seven_zip(&p, &[("index.html", b"<p>"), ("../breakout.log", b"intruder")]);
    assert!(matches!(
        expect_rejected(&s, &p, &s.opts()),
        ImportError::UnsafePath(_)
    ));
}

#[test]
fn seven_zip_caps_trip() {
    let s = Scratch::new("7zbomb");
    let p = s.0.join("drop").join("bomb.7z");
    let zeros = vec![0u8; 16 << 20];
    seven_zip(&p, &[("zeros.mp4", &zeros)]);
    assert!(matches!(
        expect_rejected(&s, &p, &s.opts()),
        ImportError::Bomb(_)
    ));
    let mut opts = s.opts();
    opts.limits.max_total_bytes = 1 << 20;
    assert!(matches!(
        expect_rejected(&s, &p, &opts),
        ImportError::TooLarge { .. }
    ));
}
