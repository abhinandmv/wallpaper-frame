//! Safe self-updates from GitHub Releases.
//!
//! Flow: [`Updater::check`] asks GitHub for a newer release; the app shows
//! "Update available — Install"; only when the user clicks it does the app call
//! [`Updater::download`] (fetch, SHA-256 check, Ed25519 signature check, extract),
//! then [`Updater::apply_on_exit`] as the last step before exiting, and the new exe
//! calls [`Updater::finish_after_restart`] early on every start.
//!
//! Releases are trusted only if signed by the key in [`RELEASE_PUBLIC_KEY`]. While that
//! is `None`, every download fails closed with [`Error::NotConfigured`].
//!
//! Release process for the owner: see [`sign_file`] and `examples/sign_release.rs`.

mod http;
mod swap;
mod unzip;
mod url;
mod verify;
mod version;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use serde::Deserialize;

pub use swap::{Outcome, cleanup, install, rollback, watch};
pub use unzip::{crc32, extract, hoist};
pub use url::{ALLOWED_HOSTS, check_url};
pub use verify::{public_key_hex, sha256_file, sha256_hex, sign_file, verify_signature};
pub use version::Version;

/// The release signing public key (32 bytes). `None` until the owner sets it; while it is
/// `None` the updater refuses every download ("updater not configured").
pub const RELEASE_PUBLIC_KEY: Option<[u8; 32]> = None;

/// Default GitHub repository, `owner/repo`.
pub const DEFAULT_REPO: (&str, &str) = ("abhinandmv", "wallpaper-frame");

/// Sent with every request; carries no personal information.
pub const USER_AGENT: &str = concat!("wallpaper-frame-updater/", env!("CARGO_PKG_VERSION"));

/// Argument the new exe is started with after an update.
pub const UPDATED_ARG: &str = "--updated";

const MAX_JSON: u64 = 4 << 20;
const MAX_ZIP: u64 = 512 << 20;
const MAX_SIG: u64 = 4 << 10;
const MAX_SUMS: u64 = 64 << 10;

#[derive(Debug)]
pub enum Error {
    /// No release signing key is built into this copy.
    NotConfigured,
    Io(io::Error),
    Net(String),
    /// Unexpected HTTP status.
    Status(u16),
    /// URL refused by the https/host allow-list.
    Blocked(String),
    TooLarge,
    Cancelled,
    /// Release metadata we cannot use.
    BadRelease(String),
    /// Checksum or signature failed.
    Integrity(String),
    /// Update archive is damaged or unsafe.
    Archive(String),
    /// The new version did not start; the old one was restored.
    RolledBack(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotConfigured => {
                f.write_str("updater not configured: no release signing key is built in")
            }
            Error::Io(e) => write!(f, "file error: {e}"),
            Error::Net(s) => write!(f, "network error: {s}"),
            Error::Status(c) => write!(f, "server answered HTTP {c}"),
            Error::Blocked(s) => write!(f, "address refused: {s}"),
            Error::TooLarge => f.write_str("download is larger than allowed"),
            Error::Cancelled => f.write_str("cancelled"),
            Error::BadRelease(s) => write!(f, "unusable release: {s}"),
            Error::Integrity(s) => write!(f, "update failed verification: {s}"),
            Error::Archive(s) => write!(f, "update archive rejected: {s}"),
            Error::RolledBack(s) => write!(f, "new version failed to start, restored old: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        Error::Io(e)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Channel {
    #[default]
    Stable,
    /// Also offers pre-releases.
    Beta,
}

#[derive(Clone)]
pub struct UpdateConfig {
    pub owner: String,
    pub repo: String,
    pub channel: Channel,
    /// The running version.
    pub current: Version,
    /// Optional GitHub token for testing against a private repo. Sent only to
    /// api.github.com, never stored or logged.
    pub token: Option<String>,
    /// Where downloads are staged: `%LOCALAPPDATA%\wallpaper-frame\updates`.
    pub updates_dir: PathBuf,
    /// Folder holding the app exe (normally the running exe's folder).
    pub install_dir: PathBuf,
    /// File name of the app exe inside `install_dir`.
    pub exe_name: String,
    pub public_key: Option<[u8; 32]>,
    /// How long the new exe has to call `finish_after_restart` before rollback.
    pub start_timeout: Duration,
}

impl fmt::Debug for UpdateConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpdateConfig")
            .field("owner", &self.owner)
            .field("repo", &self.repo)
            .field("channel", &self.channel)
            .field("current", &self.current)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("updates_dir", &self.updates_dir)
            .field("install_dir", &self.install_dir)
            .field("exe_name", &self.exe_name)
            .field("public_key", &self.public_key.is_some())
            .finish()
    }
}

impl Default for UpdateConfig {
    fn default() -> Self {
        let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("wallpaper-frame.exe"));
        let base = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        UpdateConfig {
            owner: DEFAULT_REPO.0.into(),
            repo: DEFAULT_REPO.1.into(),
            channel: Channel::Stable,
            current: Version::parse(env!("CARGO_PKG_VERSION")).expect("crate version is semver"),
            token: None,
            updates_dir: base.join("wallpaper-frame").join("updates"),
            install_dir: exe.parent().map(Path::to_path_buf).unwrap_or_default(),
            exe_name: exe
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "wallpaper-frame.exe".into()),
            public_key: RELEASE_PUBLIC_KEY,
            start_timeout: Duration::from_secs(20),
        }
    }
}

/// One downloadable file of a release.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Asset {
    pub name: String,
    /// API URL (`https://api.github.com/.../releases/assets/<id>`).
    pub url: String,
    pub size: u64,
}

/// A newer release with everything needed to install it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseInfo {
    pub version: Version,
    pub tag: String,
    pub title: String,
    pub notes: String,
    pub page_url: String,
    pub zip: Asset,
    pub sig: Asset,
    pub sums: Asset,
}

/// A verified, extracted update waiting to be applied.
#[derive(Debug, Clone)]
pub struct Staged {
    pub version: Version,
    /// Extracted files, laid out as they go into the install folder.
    pub files: PathBuf,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    url: String,
    #[serde(default)]
    size: u64,
}

/// Name of the portable zip for `v`.
pub fn zip_name(v: &Version) -> String {
    format!("wallpaper-frame-{v}-win64.zip")
}

/// Turns one GitHub release object into a [`ReleaseInfo`] if it is usable on `channel`
/// and has the zip, its `.sig` and `SHA256SUMS`. Extra assets are ignored.
fn to_info(r: GhRelease, channel: Channel) -> Option<ReleaseInfo> {
    let version = Version::parse(&r.tag_name).ok()?;
    if r.draft || (channel == Channel::Stable && (r.prerelease || version.is_prerelease())) {
        return None;
    }
    let zip = zip_name(&version);
    let sig = format!("{zip}.sig");
    let find = |want: &str| {
        r.assets
            .iter()
            .find(|a| a.name.eq_ignore_ascii_case(want))
            .map(|a| Asset {
                name: a.name.clone(),
                url: a.url.clone(),
                size: a.size,
            })
    };
    Some(ReleaseInfo {
        zip: find(&zip)?,
        sig: find(&sig)?,
        sums: find("SHA256SUMS")?,
        title: r
            .name
            .filter(|n| !n.is_empty())
            .unwrap_or_else(|| r.tag_name.clone()),
        notes: r.body.unwrap_or_default(),
        page_url: r.html_url,
        tag: r.tag_name,
        version,
    })
}

/// Picks the newest usable release newer than `current` from GitHub JSON, which may be
/// one release object (`/releases/latest`) or an array (`/releases`).
pub fn pick_release(
    json: &str,
    current: &Version,
    channel: Channel,
) -> Result<Option<ReleaseInfo>> {
    let bad = |e: serde_json::Error| Error::BadRelease(e.to_string());
    let list: Vec<GhRelease> = if json.trim_start().starts_with('[') {
        serde_json::from_str(json).map_err(bad)?
    } else {
        vec![serde_json::from_str(json).map_err(bad)?]
    };
    Ok(list
        .into_iter()
        .filter_map(|r| to_info(r, channel))
        .filter(|i| i.version > *current)
        .max_by(|a, b| a.version.cmp(&b.version)))
}

/// Finds `name`'s hash in a `SHA256SUMS` file (`<hex>  <name>` or `<hex> *<name>`).
pub fn sum_for<'a>(sums: &'a str, name: &str) -> Option<&'a str> {
    sums.lines().find_map(|l| {
        let (hash, file) = l.trim().split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        file.eq_ignore_ascii_case(name).then_some(hash)
    })
}

pub struct Updater {
    cfg: UpdateConfig,
}

impl Updater {
    pub fn new(cfg: UpdateConfig) -> Self {
        Updater { cfg }
    }

    pub fn config(&self) -> &UpdateConfig {
        &self.cfg
    }

    /// Asks GitHub for a newer release. `Ok(None)` means up to date or no update
    /// information (e.g. 404 for a private repo without a token). Never downloads.
    pub fn check(&self) -> Result<Option<ReleaseInfo>> {
        let base = format!(
            "https://api.github.com/repos/{}/{}/releases",
            self.cfg.owner, self.cfg.repo
        );
        let url = match self.cfg.channel {
            Channel::Stable => format!("{base}/latest"),
            Channel::Beta => format!("{base}?per_page=30"),
        };
        let token = self.cfg.token.as_deref();
        match http::get_text(&url, token, MAX_JSON) {
            Ok(json) => pick_release(&json, &self.cfg.current, self.cfg.channel),
            Err(Error::Status(404)) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Downloads `rel` into `updates_dir\<version>\`, verifies SHA-256 and the Ed25519
    /// signature, and extracts it. Only call when the user asked to install.
    pub fn download(
        &self,
        rel: &ReleaseInfo,
        progress: &mut dyn FnMut(u64, Option<u64>),
        cancel: &AtomicBool,
    ) -> Result<Staged> {
        let key = self.cfg.public_key.ok_or(Error::NotConfigured)?;
        if rel.zip.size > MAX_ZIP {
            return Err(Error::TooLarge);
        }
        for name in [&rel.zip.name, &rel.sig.name, &rel.sums.name] {
            if name.contains(['/', '\\', ':']) || name.starts_with('.') {
                return Err(Error::BadRelease(format!("odd asset name {name:?}")));
            }
        }
        let dir = self.cfg.updates_dir.join(rel.version.to_string());
        std::fs::create_dir_all(&dir)?;
        let token = self.cfg.token.as_deref();
        let get = |a: &Asset, max: u64, p: &mut dyn FnMut(u64, Option<u64>)| {
            let dest = dir.join(&a.name);
            http::download(&a.url, token, &dest, max, p, cancel).map(|_| dest)
        };
        let sig = get(&rel.sig, MAX_SIG, &mut |_, _| {})?;
        let sums = get(&rel.sums, MAX_SUMS, &mut |_, _| {})?;
        let zip = get(&rel.zip, MAX_ZIP, progress)?;

        let sums = std::fs::read_to_string(sums)?;
        let want = sum_for(&sums, &rel.zip.name)
            .ok_or_else(|| Error::Integrity(format!("{} not in SHA256SUMS", rel.zip.name)))?;
        let got = sha256_file(&zip)?;
        if !got.eq_ignore_ascii_case(want) {
            return Err(Error::Integrity("SHA-256 mismatch".into()));
        }
        verify_signature(
            &std::fs::read(&zip)?,
            &std::fs::read_to_string(sig)?,
            Some(key),
        )?;

        let files = dir.join("files");
        if files.exists() {
            std::fs::remove_dir_all(&files)?;
        }
        unzip::extract(&zip, &files)?;
        let files = unzip::hoist(&files)?;
        if !files.join(&self.cfg.exe_name).is_file() {
            return Err(Error::Archive(format!("{} missing", self.cfg.exe_name)));
        }
        Ok(Staged {
            version: rel.version.clone(),
            files,
        })
    }

    /// Call as the very last step before the app exits, after it has released its
    /// single-instance lock and windows. Renames the running exe (and every file the
    /// update replaces) to `*.old`, copies the new files in, starts the new exe with
    /// `--updated` and waits up to `start_timeout` for it to call
    /// [`Updater::finish_after_restart`]. If it does not, the old files are restored,
    /// the old exe is started again and [`Error::RolledBack`] is returned.
    pub fn apply_on_exit(&self, staged: Staged) -> Result<()> {
        let dir = &self.cfg.install_dir;
        install(&staged.files, dir)?;
        let exe = dir.join(&self.cfg.exe_name);
        let mut child = match std::process::Command::new(&exe)
            .arg(UPDATED_ARG)
            .current_dir(dir)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => {
                rollback(dir)?;
                return Err(Error::RolledBack(e.to_string()));
            }
        };
        let outcome = watch(dir, self.cfg.start_timeout, || {
            matches!(child.try_wait(), Ok(None))
        });
        if outcome == Outcome::Started {
            return Ok(());
        }
        let _ = child.kill();
        let _ = child.wait();
        rollback(dir)?;
        let _ = std::process::Command::new(&exe).current_dir(dir).spawn();
        Err(Error::RolledBack(format!("{outcome:?}")))
    }

    /// Call early on every start. Confirms a just-applied update (so it is not rolled
    /// back), removes `*.old` leftovers and old downloads. Harmless when there is nothing
    /// to do.
    pub fn finish_after_restart(&self) -> Result<()> {
        if swap::confirm(&self.cfg.install_dir)? && cleanup(&self.cfg.install_dir)? {
            let _ = std::fs::remove_dir_all(&self.cfg.updates_dir);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
