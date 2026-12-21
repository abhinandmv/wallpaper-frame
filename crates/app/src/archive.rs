//! Copies of Wallpaper Engine's files that outlive Wallpaper Engine: Workshop items the user
//! chose go to `<wallpaper folder>\Workshop\<id>`, the stock assets to `<exe folder>\we-assets`.
//! Nothing is copied unless the user asks. A copy is only redone when its source changed, and
//! lands under a hidden name first, so a half-copied item is never scanned or played.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// Folder inside the wallpaper folder that holds the Workshop copies.
pub const COPIES: &str = "Workshop";
/// Fingerprint of the source a copy was made from, kept inside the copy.
const MARK: &str = ".wf-source";
/// Ids copied so far (inside [`COPIES`]); a listed id whose folder is gone was deleted by the
/// user, so "Copy all" leaves it out.
const LIST: &str = ".copied";

/// One copy run at a time.
static BUSY: Mutex<()> = Mutex::new(());

/// Workshop folder names that were copied once (see [`LIST`]).
pub fn listed(library: &Path) -> HashSet<String> {
    std::fs::read_to_string(library.join(COPIES).join(LIST)).unwrap_or_default().lines().map(str::to_owned).collect()
}

/// Where the copy of the Workshop item folder `src` goes inside `library`.
pub fn copy_dir(src: &Path, library: &Path) -> Option<PathBuf> {
    Some(library.join(COPIES).join(src.file_name()?))
}

/// Copies the Workshop item folders `items` into `library` (refreshing copies whose source
/// changed), after bringing the stock assets copy up to date (scenes need it). `done` hears
/// about each item in turn. Blocking: call it on a worker thread.
pub fn copy_items(items: &[PathBuf], library: &Path, mut done: impl FnMut(&Path, std::io::Result<bool>)) {
    // SAFETY: lowers this thread's CPU and disk priority; ends with the thread.
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN};
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_MODE_BACKGROUND_BEGIN);
    }
    let _one = BUSY.lock();
    if let (Some(real), Some(copy)) = (wf_render::installed_stock_assets(), wf_render::stock_assets_copy())
        && let Err(e) = mirror(&real, &copy)
    {
        eprintln!("couldn't copy Wallpaper Engine's assets: {e}");
    }
    copy_workshop(items, library, &mut done);
}

/// Mirrors each item folder (one holding a project.json) into `library` and notes its id.
fn copy_workshop(items: &[PathBuf], library: &Path, done: &mut dyn FnMut(&Path, std::io::Result<bool>)) {
    let list_path = library.join(COPIES).join(LIST);
    let mut listed = listed(library);
    for src in items {
        let (Some(dest), Some(id)) = (copy_dir(src, library), src.file_name().and_then(|n| n.to_str())) else {
            done(src, Err(std::io::Error::other("not a Workshop item folder")));
            continue;
        };
        if !src.join("project.json").is_file() {
            done(src, Err(std::io::Error::other("no longer installed")));
            continue;
        }
        let result = mirror(src, &dest);
        if dest.is_dir() && listed.insert(id.to_owned()) {
            let line = std::fs::OpenOptions::new().create(true).append(true).open(&list_path).and_then(|mut f| writeln!(f, "{id}"));
            if let Err(e) = line {
                eprintln!("couldn't note workshop copy {id}: {e}");
            }
        }
        done(src, result);
    }
}

/// Makes `dest` a copy of the folder `src` unless it already is one of its current state.
/// `Ok(true)` when it copied. The old copy is only replaced once the new one is complete.
fn mirror(src: &Path, dest: &Path) -> std::io::Result<bool> {
    let print = fingerprint(src)?;
    if std::fs::read_to_string(dest.join(MARK)).is_ok_and(|m| m == print) {
        return Ok(false);
    }
    let (Some(parent), Some(name)) = (dest.parent(), dest.file_name()) else {
        return Err(std::io::Error::other("no parent folder"));
    };
    let name = name.to_string_lossy();
    let tmp = parent.join(format!(".{name}.partial"));
    let old = parent.join(format!(".{name}.old"));
    let _ = std::fs::remove_dir_all(&tmp);
    let undo = |e: std::io::Error| {
        let _ = std::fs::remove_dir_all(&tmp);
        e
    };
    copy_tree(src, &tmp).and_then(|()| std::fs::write(tmp.join(MARK), &print)).map_err(undo)?;
    if dest.exists() {
        let _ = std::fs::remove_dir_all(&old);
        // Fails while a file of the old copy is in use; the next run tries again.
        std::fs::rename(dest, &old).map_err(undo)?;
    }
    if let Err(e) = std::fs::rename(&tmp, dest) {
        let _ = std::fs::rename(&old, dest);
        return Err(undo(e));
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(true)
}

/// Copies a folder tree. Files are hard-linked when `to` is on the same drive (no extra disk
/// space; the data still survives Steam deleting its own name), else copied.
fn copy_tree(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let (src, dst) = (entry.path(), to.join(entry.file_name()));
        if entry.file_type()?.is_dir() {
            copy_tree(&src, &dst)?;
        } else if std::fs::hard_link(&src, &dst).is_err() {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

/// Every file's relative path, size and modified time under `dir`, hashed (FNV-1a).
fn fingerprint(dir: &Path) -> std::io::Result<String> {
    fn walk(dir: &Path, rel: &str, out: &mut Vec<String>) -> std::io::Result<()> {
        for entry in std::fs::read_dir(dir)? {
            let entry = entry?;
            let rel = format!("{rel}/{}", entry.file_name().to_string_lossy());
            let meta = entry.metadata()?;
            if meta.is_dir() {
                walk(&entry.path(), &rel, out)?;
            } else {
                let modified = meta.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).unwrap_or_default();
                out.push(format!("{rel}|{}|{}", meta.len(), modified.as_nanos()));
            }
        }
        Ok(())
    }
    let mut lines = Vec::new();
    walk(dir, "", &mut lines)?;
    lines.sort();
    let hash = lines.join("\n").bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3));
    Ok(format!("{}:{hash:016x}", lines.len()))
}

/// For a saved path into a Steam Workshop item that no longer exists (Wallpaper Engine
/// uninstalled, item removed): the same file in the copy inside `library`, if that exists.
pub fn copy_of_missing(path: &str, library: &Path) -> Option<String> {
    let norm = path.replace('/', "\\");
    let key = format!(r"\workshop\content\{}\", wf_library::WE_APP_ID);
    let at = norm.to_ascii_lowercase().find(&key)? + key.len();
    if Path::new(path).exists() {
        return None;
    }
    let copy = library.join(COPIES).join(&norm[at..]);
    copy.exists().then(|| copy.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("wf-archive-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn put(p: &Path, body: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, body).unwrap();
    }

    /// Runs [`copy_workshop`] and counts how many items were copied or refreshed.
    fn copy(items: &[PathBuf], lib: &Path) -> usize {
        let mut n = 0;
        copy_workshop(items, lib, &mut |src, r| n += usize::from(r.unwrap_or_else(|e| panic!("{}: {e}", src.display()))));
        n
    }

    #[test]
    fn copies_chosen_items_skips_unchanged_refreshes_changed_and_lists_them() {
        let d = scratch("ws");
        let ws = d.join("steam").join(r"steamapps\workshop\content\431960");
        let lib = d.join("walls");
        put(&ws.join(r"111\project.json"), r#"{"title":"Rain","type":"video","file":"rain.mp4"}"#);
        put(&ws.join(r"111\rain.mp4"), "v1");
        put(&ws.join(r"222\project.json"), r#"{"title":"Sea","type":"scene","file":"scene.json"}"#);
        put(&ws.join(r"222\materials\a.json"), "{}");
        put(&ws.join(r"333\leftover.txt"), "not an item");

        assert_eq!(copy(&[ws.join("111")], &lib), 1);
        let copies = lib.join(COPIES);
        assert_eq!(std::fs::read_to_string(copies.join(r"111\rain.mp4")).unwrap(), "v1");
        assert!(!copies.join("222").exists(), "only what was asked for");
        assert_eq!(copy(&[ws.join("111"), ws.join("222")], &lib), 1, "111 unchanged");
        assert!(copies.join(r"222\materials\a.json").is_file());
        let mut failed = Vec::new();
        copy_workshop(&[ws.join("333"), ws.join("444")], &lib, &mut |src, r| failed.push((src.to_path_buf(), r.is_err())));
        assert_eq!(failed, [(ws.join("333"), true), (ws.join("444"), true)], "not items: reported, not copied");
        assert!(!copies.join("333").exists());

        // Steam replaces a file (new size): copying again refreshes only that item.
        std::fs::remove_file(ws.join(r"111\rain.mp4")).unwrap();
        put(&ws.join(r"111\rain.mp4"), "version 2");
        assert_eq!(copy(&[ws.join("111"), ws.join("222")], &lib), 1);
        assert_eq!(std::fs::read_to_string(copies.join(r"111\rain.mp4")).unwrap(), "version 2");
        let names: Vec<_> = std::fs::read_dir(&copies).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert!(names.iter().all(|n| !n.ends_with(".partial") && !n.ends_with(".old")), "{names:?}");

        // A deleted copy stays listed; asking for it again copies it back.
        std::fs::remove_dir_all(copies.join("222")).unwrap();
        assert_eq!(listed(&lib), HashSet::from(["111".to_owned(), "222".to_owned()]));
        assert_eq!(copy(&[ws.join("222")], &lib), 1);
        assert!(copies.join("222").is_dir());
        assert_eq!(std::fs::read_to_string(copies.join(LIST)).unwrap().lines().count(), 2, "listed once each");

        // Copies show in the Library scan; the hidden working folders and list don't.
        put(&copies.join(r".444.partial\half.mp4"), "x");
        let mut titles: Vec<_> = wf_library::Catalog::scan(&[&lib]).items.into_iter().map(|i| i.title).collect();
        titles.sort();
        assert_eq!(titles, ["Rain", "Sea"]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_failed_copy_leaves_the_old_copy_alone() {
        let d = scratch("fail");
        let (src, dest) = (d.join("src"), d.join("dest"));
        put(&src.join("a.txt"), "a");
        assert!(mirror(&src, &dest).unwrap());
        assert!(!mirror(&d.join("missing"), &dest).is_ok());
        assert_eq!(std::fs::read_to_string(dest.join("a.txt")).unwrap(), "a");
        assert!(!d.join(".dest.partial").exists());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn missing_workshop_paths_fall_back_to_the_copy() {
        let d = scratch("fallback");
        let lib = d.join("walls");
        put(&lib.join(r"Workshop\123\scene.pkg"), "x");
        let gone = r"c:/program files (x86)/steam\steamapps\workshop\content\431960\123\scene.pkg";
        assert_eq!(copy_of_missing(gone, &lib).unwrap(), lib.join(r"Workshop\123\scene.pkg").to_string_lossy());
        assert_eq!(copy_of_missing(r"C:\Steam\steamapps\workshop\content\431960\999\scene.pkg", &lib), None, "no copy");
        assert_eq!(copy_of_missing(r"C:\elsewhere\123\scene.pkg", &lib), None, "not a workshop path");
        // The original still there wins.
        let real = d.join(r"steamapps\workshop\content\431960\123\scene.pkg");
        put(&real, "x");
        assert_eq!(copy_of_missing(&real.to_string_lossy(), &lib), None);
        let _ = std::fs::remove_dir_all(d);
    }
}
