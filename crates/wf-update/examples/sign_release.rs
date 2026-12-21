//! Owner's release helper: signs the portable zip and writes `SHA256SUMS` beside it.
//!
//! ```text
//! cargo run -p wf-update --example sign_release -- <wallpaper-frame-X.Y.Z-win64.zip> <key file outside the repo>
//! ```
//!
//! Prints the public key (hex) so it can be checked against `RELEASE_PUBLIC_KEY`.

use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let (Some(zip), Some(key)) = (args.next(), args.next()) else {
        eprintln!("usage: sign_release <zip> <private key file>");
        std::process::exit(2);
    };
    let sig = wf_update::sign_file(&zip, &key)?;
    let name = zip
        .file_name()
        .ok_or("zip path has no file name")?
        .to_string_lossy();
    let sums = zip.with_file_name("SHA256SUMS");
    std::fs::write(
        &sums,
        format!("{}  {name}\n", wf_update::sha256_file(&zip)?),
    )?;
    println!("signature: {}", sig.display());
    println!("sums:      {}", sums.display());
    println!("public key: {}", wf_update::public_key_hex(&key)?);
    Ok(())
}
