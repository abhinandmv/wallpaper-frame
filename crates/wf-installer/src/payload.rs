//! The installer is one file: the installer program, then the release zip, then a footer
//! with the zip's length and a marker. `wf-release build` appends the zip.

const MAGIC: &[u8; 8] = b"WFINST01";
const FOOTER: usize = 16;

/// `stub` with `zip` attached so [`find`] can get it back.
pub fn attach(stub: &[u8], zip: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(stub.len() + zip.len() + FOOTER);
    out.extend_from_slice(stub);
    out.extend_from_slice(zip);
    out.extend_from_slice(&(zip.len() as u64).to_le_bytes());
    out.extend_from_slice(MAGIC);
    out
}

/// The zip attached to an installer file, if there is one.
pub fn find(file: &[u8]) -> Option<&[u8]> {
    let body = file.len().checked_sub(FOOTER)?;
    let footer = &file[body..];
    if &footer[8..] != MAGIC {
        return None;
    }
    let len = usize::try_from(u64::from_le_bytes(footer[..8].try_into().ok()?)).ok()?;
    let start = body.checked_sub(len)?;
    Some(&file[start..body])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attached_zip_comes_back_and_plain_files_have_none() {
        let file = attach(b"MZ stub bytes", b"PK zip bytes");
        assert_eq!(find(&file), Some(&b"PK zip bytes"[..]));
        assert_eq!(find(b"MZ stub bytes"), None);
        assert_eq!(find(b""), None);
        // a footer claiming more than the file holds is refused
        let mut bad = attach(b"", b"x");
        bad[1..9].copy_from_slice(&u64::MAX.to_le_bytes());
        assert_eq!(find(&bad[1..]), None);
    }
}
