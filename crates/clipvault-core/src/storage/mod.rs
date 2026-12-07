pub mod blob;
pub mod db;
pub mod model;

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

pub use blob::{sha256_hex, sha256_short, BlobStore};
pub use db::{ListQuery, Storage, StorageError, StoredBlob};
pub use model::{
    human_bytes, image_preview, make_preview, now_ms, ClipItem, ClipKind, InsertOutcome,
};

pub const DB_FILE: &str = "library.db";
pub const BLOB_DIR: &str = "blobs";

/// Well-known ClipVault locations under `%LOCALAPPDATA%\ClipVault`.
#[derive(Debug, Clone)]
pub struct Paths {
    root: PathBuf,
}

impl Paths {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// `%LOCALAPPDATA%\ClipVault`, falling back to the working directory.
    pub fn from_env() -> Self {
        let root = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
            .join("ClipVault");
        Self::new(root)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("clipvault.cvconf")
    }

    pub fn log_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn log_file(&self) -> PathBuf {
        self.log_dir().join("clipvaultd.log")
    }

    pub fn libraries_dir(&self) -> PathBuf {
        self.root.join("libraries")
    }

    pub fn library_dir(&self, name: &str) -> PathBuf {
        self.libraries_dir().join(name)
    }

    pub fn ensure_all(&self) -> io::Result<()> {
        fs::create_dir_all(&self.root)?;
        fs::create_dir_all(self.log_dir())?;
        fs::create_dir_all(self.libraries_dir())?;
        Ok(())
    }
}

/// Names of libraries already present on disk, sorted.
pub fn list_libraries(libraries_root: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(entries) = fs::read_dir(libraries_root) {
        for entry in entries.flatten() {
            if entry.path().is_dir() {
                out.push(entry.file_name().to_string_lossy().to_string());
            }
        }
    }
    out.sort();
    out
}

/// A library is a directory holding `library.db` plus its `blobs/` folder.
pub struct Library {
    name: String,
    dir: PathBuf,
    storage: Storage,
}

impl Library {
    pub fn open(libraries_root: &Path, name: &str) -> Result<Self, StorageError> {
        let dir = libraries_root.join(name);
        fs::create_dir_all(&dir)
            .map_err(|e| StorageError::Blob(format!("cannot create library directory: {e}")))?;
        let storage = Storage::open(&dir.join(DB_FILE), &dir, name)?;
        Ok(Self {
            name: name.to_string(),
            dir,
            storage,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    /// Snapshot the library into `target`. Refuses to overwrite unless allowed.
    pub fn backup(&self, target: &Path, allow_overwrite: bool) -> Result<BackupReport, StorageError> {
        if target.exists() {
            if !allow_overwrite {
                return Err(StorageError::Db(format!(
                    "backup target '{}' already exists (pass --force to replace it)",
                    target.display()
                )));
            }
            fs::remove_dir_all(target)?;
        }
        fs::create_dir_all(target)?;

        self.storage.checkpoint()?;
        self.storage.backup_db_to(&target.join(DB_FILE), false)?;

        let manifest = format!(
            "ClipVault backup\nlibrary={}\ncreated_at_ms={}\n",
            self.name,
            now_ms()
        );
        fs::write(target.join("MANIFEST.txt"), manifest)?;

        let dest = BlobStore::new(target)?;
        let mut blobs = 0usize;
        let mut bytes = 0u64;
        for hash in self.storage.blob_store().list_hashes()? {
            if let Ok(data) = self.storage.blob_store().get(&hash) {
                bytes += data.len() as u64;
                dest.put(&data)?;
                blobs += 1;
            }
        }

        Ok(BackupReport {
            target: target.to_path_buf(),
            items: self.storage.count()? as usize,
            blobs,
            bytes,
        })
    }
}

#[derive(Debug, Clone)]
pub struct BackupReport {
    pub target: PathBuf,
    pub items: usize,
    pub blobs: usize,
    pub bytes: u64,
}

/// Restore a backup directory into a library name under `libraries_root`.
/// Never overwrites an existing library unless `allow_overwrite` is set.
pub fn restore_library(
    libraries_root: &Path,
    backup_dir: &Path,
    name: &str,
    allow_overwrite: bool,
) -> Result<(usize, usize), StorageError> {
    let source_db = backup_dir.join(DB_FILE);
    if !source_db.exists() {
        return Err(StorageError::Db(format!(
            "no {} found in '{}'",
            DB_FILE,
            backup_dir.display()
        )));
    }
    let dest = libraries_root.join(name);
    if dest.exists() && !allow_overwrite {
        return Err(StorageError::Db(format!(
            "library '{name}' already exists at '{}'",
            dest.display()
        )));
    }
    let staging = libraries_root.join(format!(".restore-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&staging);
    fs::create_dir_all(&staging)?;

    fs::copy(&source_db, staging.join(DB_FILE))?;
    let mut blobs = 0usize;
    let source_blobs = BlobStore::new(backup_dir)?;
    let dest_blobs = BlobStore::new(&staging)?;
    for hash in source_blobs.list_hashes()? {
        if let Ok(data) = source_blobs.get(&hash) {
            dest_blobs.put(&data)?;
            blobs += 1;
        }
    }

    // Validate before swapping anything into place.
    let probe = Storage::open(&staging.join(DB_FILE), &staging, name)?;
    if !probe.integrity_check()? {
        let _ = fs::remove_dir_all(&staging);
        return Err(StorageError::Db(
            "restored database failed its integrity check".into(),
        ));
    }
    let items = probe.count()? as usize;
    drop(probe);

    if dest.exists() {
        fs::remove_dir_all(&dest).map_err(|e| {
            StorageError::Db(format!(
                "library '{name}' could not be replaced (is it open in another ClipVault process?): {e}"
            ))
        })?;
    }
    fs::rename(&staging, &dest).map_err(|e| {
        StorageError::Db(format!("restored library could not be moved into place: {e}"))
    })?;
    Ok((items, blobs))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn library_listing_ignores_files() {
        let root = std::env::temp_dir().join(format!("cv-list-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(root.join("work")).unwrap();
        fs::write(root.join("stray.txt"), b"x").unwrap();
        assert_eq!(list_libraries(&root), vec!["work".to_string()]);
        let _ = fs::remove_dir_all(&root);
    }
}
