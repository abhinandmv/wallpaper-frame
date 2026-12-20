//! `.7z` archives through `sevenz-rust2`; entry checks match the zip path.

use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::Path;

use sevenz_rust2::{ArchiveReader, Password};

use crate::{ImportError, Limits, create_entry_file, safe_rel_path};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
/// 7-Zip sets this when the high 16 bits hold a unix mode.
const UNIX_EXTENSION: u32 = 0x8000;
const RATIO_FLOOR: u64 = 1 << 20;

fn seven(e: sevenz_rust2::Error) -> ImportError {
    match e {
        sevenz_rust2::Error::ChecksumVerificationFailed => ImportError::Checksum("7z data".into()),
        other => ImportError::Corrupt(other.to_string()),
    }
}

pub(crate) fn extract(
    path: &Path,
    dest: &Path,
    limits: &Limits,
    warnings: &mut Vec<String>,
) -> Result<(), ImportError> {
    let packed = fs::metadata(path)?.len();
    let mut reader = ArchiveReader::open(path, Password::empty()).map_err(seven)?;
    let archive = reader.archive();
    if archive.files.len() > limits.max_entries {
        return Err(ImportError::TooManyEntries {
            limit: limits.max_entries,
        });
    }
    let mut total = 0u64;
    for (i, e) in archive.files.iter().enumerate() {
        if archive.is_file_encrypted(i) {
            return Err(ImportError::Encrypted(e.name.clone()));
        }
        let attrs = e.windows_attributes;
        let unix_link = attrs & UNIX_EXTENSION != 0 && (attrs >> 16) & 0o170000 == 0o120000;
        if e.has_windows_attributes && (attrs & FILE_ATTRIBUTE_REPARSE_POINT != 0 || unix_link) {
            return Err(ImportError::Symlink(e.name.clone()));
        }
        safe_rel_path(&e.name)?;
        total = total.saturating_add(e.size);
    }
    if total > limits.max_total_bytes {
        return Err(ImportError::TooLarge {
            limit: limits.max_total_bytes,
        });
    }
    // Solid blocks hide per-file packed sizes, so judge the archive as a whole.
    if total > RATIO_FLOOR && total / packed.max(1) > limits.max_ratio {
        return Err(ImportError::Bomb(format!(
            "{total} bytes packed into {packed}"
        )));
    }

    let mut failure = None;
    let mut junk = 0usize;
    let result = reader.for_each_entries(|entry, data| {
        let step = (|| -> Result<(), ImportError> {
            let Some(rel) = safe_rel_path(entry.name())? else {
                junk += 1;
                return Ok(());
            };
            if entry.is_anti_item() {
                return Ok(());
            }
            if entry.is_directory() {
                fs::create_dir_all(dest.join(&rel))?;
                return Ok(());
            }
            let Some(out) = create_entry_file(dest, &rel, warnings)? else {
                return Ok(());
            };
            let mut out = BufWriter::new(out);
            // One byte over the claim is enough to catch a lie.
            let n = io::copy(&mut (&mut *data).take(entry.size() + 1), &mut out)?;
            out.flush()?;
            if n > entry.size() {
                return Err(ImportError::Bomb(format!(
                    "{} unpacks to more than it claims",
                    entry.name()
                )));
            }
            Ok(())
        })();
        match step {
            Ok(()) => Ok(true),
            Err(e) => {
                failure = Some(e);
                Err(sevenz_rust2::Error::Other("import stopped".into()))
            }
        }
    });
    if let Err(e) = result {
        return Err(failure.unwrap_or_else(|| seven(e)));
    }
    if junk > 0 {
        warnings.push(format!(
            "skipped {junk} junk entries (__MACOSX, ._*, .DS_Store, Thumbs.db)"
        ));
    }
    Ok(())
}
