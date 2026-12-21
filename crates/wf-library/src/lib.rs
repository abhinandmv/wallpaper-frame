//! Finding and reading wallpapers: project.json, JSON with comments, Steam libraries.

mod catalog;
mod manifest;
mod relaxed;
mod steam;

pub use catalog::{Catalog, Item, stable_id};
pub use manifest::{Kind, LibraryError, Manifest, Setting, join_inside};
pub use relaxed::{clean_json, parse_relaxed};
pub use steam::{
    SteamStatus, WE_APP_ID, assets_dir, installed_workshop_dirs, parse_library_folders, steam_root,
    steam_status, steam_status_in,
    workshop_dir, workshop_dirs_in,
};

/// A unique scratch folder for tests, removed on drop.
#[cfg(test)]
pub(crate) struct Scratch(pub std::path::PathBuf);

#[cfg(test)]
impl Scratch {
    pub fn new(tag: &str) -> Self {
        use std::sync::atomic::{AtomicU32, Ordering};
        static N: AtomicU32 = AtomicU32::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "wf-library-{tag}-{}-{}-{nanos}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    /// Writes `body` to `rel`, creating parent folders.
    pub fn put(&self, rel: &str, body: &str) -> std::path::PathBuf {
        let p = self.0.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, body).unwrap();
        p
    }
}

#[cfg(test)]
impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
