//! The file swap. Windows lets a running exe be renamed, so every file the update replaces
//! is renamed to `<name>.old` and the new file copied in. Each step is first written to a
//! journal in the install folder so it can be undone ([`rollback`]) or finished
//! ([`cleanup`]) even after a crash. The new exe marks success by calling `confirm`.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::Error;

const JOURNAL: &str = "wf-update.journal";
const OK_MARKER: &str = "wf-update.ok";

/// How a freshly started exe fared while [`watch`] waited.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// It confirmed in time.
    Started,
    /// It exited without confirming.
    Exited,
    TimedOut,
}

fn old_of(p: &Path) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(".old");
    PathBuf::from(s)
}

fn files_under(root: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> std::io::Result<()> {
    for e in fs::read_dir(root.join(rel))? {
        let e = e?;
        let r = rel.join(e.file_name());
        if e.file_type()?.is_dir() {
            files_under(root, &r, out)?;
        } else {
            out.push(r);
        }
    }
    Ok(())
}

/// Journal lines: `R\t<rel>` (replaced, old copy at `<rel>.old`) or `A\t<rel>` (added).
fn journal(install: &Path) -> std::io::Result<Vec<(bool, PathBuf)>> {
    match fs::read_to_string(install.join(JOURNAL)) {
        Ok(text) => Ok(text
            .lines()
            .filter_map(|l| l.split_once('\t'))
            .map(|(k, rel)| (k == "R", PathBuf::from(rel)))
            .collect()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e),
    }
}

/// Moves the files under `staged` into `install`, keeping replaced ones as `*.old`.
/// On any failure everything done so far is undone.
pub fn install(staged: &Path, install: &Path) -> Result<(), Error> {
    if !cleanup(install)? {
        return Err(Error::Io(std::io::Error::other(
            "a previous update is still unfinished",
        )));
    }
    let mut files = Vec::new();
    files_under(staged, Path::new(""), &mut files)?;
    files.sort();
    let mut log = OpenOptions::new()
        .create(true)
        .append(true)
        .open(install.join(JOURNAL))?;
    let result = files.iter().try_for_each(|rel| -> std::io::Result<()> {
        let name = rel.to_string_lossy();
        if name.eq_ignore_ascii_case(JOURNAL) || name.eq_ignore_ascii_case(OK_MARKER) {
            return Err(std::io::Error::other(
                "update contains a reserved file name",
            ));
        }
        let dest = install.join(rel);
        let replaced = dest.exists();
        let old = old_of(&dest);
        // A stale `.old` must go before journaling, or rollback could restore it.
        if replaced && old.exists() {
            fs::remove_file(&old)?;
        }
        writeln!(log, "{}\t{name}", if replaced { 'R' } else { 'A' })?;
        log.sync_data()?;
        if replaced {
            fs::rename(&dest, &old)?;
        } else if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(staged.join(rel), &dest).map(drop)
    });
    drop(log);
    if let Err(e) = result {
        rollback(install)?;
        return Err(e.into());
    }
    Ok(())
}

/// Undoes an unconfirmed or failed swap: removes added files, puts `*.old` back.
pub fn rollback(install: &Path) -> Result<(), Error> {
    for (replaced, rel) in journal(install)?.into_iter().rev() {
        let dest = install.join(&rel);
        let old = old_of(&dest);
        if replaced && !old.exists() {
            continue; // the rename never happened
        }
        match fs::remove_file(&dest) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
            _ => {}
        }
        if replaced {
            fs::rename(&old, &dest)?;
        }
    }
    let _ = fs::remove_file(install.join(OK_MARKER));
    match fs::remove_file(install.join(JOURNAL)) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}

/// Marks a pending swap as good. Returns whether there was one.
pub(crate) fn confirm(install: &Path) -> Result<bool, Error> {
    if !install.join(JOURNAL).exists() {
        return Ok(false);
    }
    fs::write(install.join(OK_MARKER), b"started ok\n")?;
    Ok(true)
}

/// Deletes `*.old` files of a confirmed swap. Returns true when nothing is left pending;
/// false if an unconfirmed swap exists or an `.old` file is still in use (retry next start).
pub fn cleanup(install: &Path) -> Result<bool, Error> {
    let entries = journal(install)?;
    if !install.join(JOURNAL).exists() {
        return Ok(true);
    }
    if !install.join(OK_MARKER).exists() {
        return Ok(false);
    }
    let mut all = true;
    for (_, rel) in entries.iter().filter(|(r, _)| *r) {
        let old = old_of(&install.join(rel));
        if old.exists() && fs::remove_file(&old).is_err() {
            all = false;
        }
    }
    if all {
        fs::remove_file(install.join(JOURNAL))?;
        fs::remove_file(install.join(OK_MARKER))?;
    }
    Ok(all)
}

/// Waits for the new exe to confirm. `alive` reports whether it is still running.
pub fn watch(install: &Path, timeout: Duration, mut alive: impl FnMut() -> bool) -> Outcome {
    let start = Instant::now();
    // A missing journal means the new exe already confirmed and cleaned up.
    let ok = || install.join(OK_MARKER).exists() || !install.join(JOURNAL).exists();
    loop {
        if ok() {
            return Outcome::Started;
        }
        if !alive() {
            return if ok() {
                Outcome::Started
            } else {
                Outcome::Exited
            };
        }
        if start.elapsed() >= timeout {
            return Outcome::TimedOut;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}
