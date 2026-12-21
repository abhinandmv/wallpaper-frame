//! SHA-256 and Ed25519 release signatures.
//!
//! Signature files hold the 64-byte Ed25519 signature over the whole zip as 128 hex
//! characters. The private key never lives in the repository: [`sign_file`] reads it from
//! a path outside any git checkout and refuses otherwise.

use std::io::Read;
use std::path::{Path, PathBuf};

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::Error;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn unhex<const N: usize>(s: &str) -> Option<[u8; N]> {
    let s = s.trim().as_bytes();
    if s.len() != N * 2 {
        return None;
    }
    let mut out = [0u8; N];
    for (i, pair) in s.chunks(2).enumerate() {
        out[i] = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    Some(out)
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex(&Sha256::digest(data))
}

/// Lower-case hex SHA-256 of a file, streamed.
pub fn sha256_file(path: &Path) -> Result<String, Error> {
    let mut f = std::fs::File::open(path)?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 64 << 10];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(hex(&h.finalize()));
        }
        h.update(&buf[..n]);
    }
}

/// Checks `sig_hex` over `data` with `key`. `None` key fails closed with `NotConfigured`.
pub fn verify_signature(data: &[u8], sig_hex: &str, key: Option<[u8; 32]>) -> Result<(), Error> {
    let key = key.ok_or(Error::NotConfigured)?;
    let key = VerifyingKey::from_bytes(&key)
        .map_err(|_| Error::Integrity("built-in public key is invalid".into()))?;
    let sig = unhex::<64>(sig_hex)
        .ok_or_else(|| Error::Integrity("signature file is not 128 hex characters".into()))?;
    key.verify_strict(data, &Signature::from_bytes(&sig))
        .map_err(|_| Error::Integrity("bad signature".into()))
}

/// Reads a private key: 32 raw bytes, or 64 hex characters. Refuses keys inside a git
/// checkout so one can never be committed by accident.
fn read_key(key_path: &Path) -> Result<SigningKey, Error> {
    let abs = std::path::absolute(key_path)?;
    if abs.ancestors().skip(1).any(|d| d.join(".git").exists()) {
        return Err(Error::Integrity(
            "refusing a signing key inside a git repository; keep it elsewhere".into(),
        ));
    }
    let raw = std::fs::read(&abs)?;
    let seed: [u8; 32] = match raw.len() {
        32 => raw.try_into().expect("length checked"),
        _ => std::str::from_utf8(&raw)
            .ok()
            .and_then(unhex::<32>)
            .ok_or_else(|| Error::Integrity("key file must be 32 bytes or 64 hex chars".into()))?,
    };
    Ok(SigningKey::from_bytes(&seed))
}

/// Release step for the owner: signs `path` with the private key at `key_path` (outside
/// the repo) and writes `<path>.sig`. Returns the `.sig` path.
pub fn sign_file(path: &Path, key_path: &Path) -> Result<PathBuf, Error> {
    let key = read_key(key_path)?;
    let sig = key.sign(&std::fs::read(path)?);
    let mut out = path.as_os_str().to_owned();
    out.push(".sig");
    let out = PathBuf::from(out);
    std::fs::write(&out, format!("{}\n", hex(&sig.to_bytes())))?;
    Ok(out)
}

/// The public key (hex) for the private key at `key_path`, to paste into
/// `RELEASE_PUBLIC_KEY`.
pub fn public_key_hex(key_path: &Path) -> Result<String, Error> {
    Ok(hex(read_key(key_path)?.verifying_key().as_bytes()))
}
