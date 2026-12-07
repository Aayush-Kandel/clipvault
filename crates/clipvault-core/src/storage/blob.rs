use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// SHA-256 of a byte slice, rendered as lowercase hex.
pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(64);
    for byte in digest {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Truncated hash safe for logs (never reveals payload content).
pub fn sha256_short(bytes: &[u8]) -> String {
    sha256_hex(bytes)[..12].to_string()
}

/// Content-addressed blob store: `<root>/<aa>/<hash>.bin`.
///
/// Writes are staged in a temporary file and renamed into place so a crash can
/// never leave a half-written blob under a valid hash.
#[derive(Debug, Clone)]
pub struct BlobStore {
    root: PathBuf,
}

impl BlobStore {
    pub fn new(root: impl AsRef<Path>) -> io::Result<Self> {
        let root = root.as_ref().to_path_buf();
        fs::create_dir_all(root.join("blobs"))?;
        Ok(Self { root: root.join("blobs") })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn hash_of(bytes: &[u8]) -> String {
        sha256_hex(bytes)
    }

    pub fn path_for(&self, hash: &str) -> PathBuf {
        let shard = hash.get(0..2).unwrap_or("00");
        self.root.join(shard).join(format!("{hash}.bin"))
    }

    /// Store `bytes`, returning its SHA-256. Storing identical bytes twice is a
    /// no-op beyond the existence check.
    pub fn put(&self, bytes: &[u8]) -> io::Result<String> {
        let hash = Self::hash_of(bytes);
        let path = self.path_for(&hash);
        if path.exists() {
            return Ok(hash);
        }
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, bytes)?;
        fs::rename(&tmp, &path)?;
        Ok(hash)
    }

    pub fn get(&self, hash: &str) -> io::Result<Vec<u8>> {
        fs::read(self.path_for(hash)).map_err(|e| {
            io::Error::new(
                e.kind(),
                format!("blob {hash} could not be read from {}: {e}", self.root.display()),
            )
        })
    }

    pub fn contains(&self, hash: &str) -> bool {
        self.path_for(hash).exists()
    }

    pub fn remove(&self, hash: &str) -> io::Result<()> {
        let path = self.path_for(hash);
        match fs::remove_file(path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    pub fn len(&self, hash: &str) -> Option<u64> {
        fs::metadata(self.path_for(hash)).ok().map(|m| m.len())
    }

    pub fn is_empty(&self) -> bool {
        self.list_hashes().map(|h| h.is_empty()).unwrap_or(true)
    }

    pub fn list_hashes(&self) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        let Ok(shards) = fs::read_dir(&self.root) else {
            return Ok(out);
        };
        for shard in shards.flatten() {
            if !shard.path().is_dir() {
                continue;
            }
            for entry in fs::read_dir(shard.path())?.flatten() {
                let name = entry.file_name().to_string_lossy().to_string();
                if let Some(hash) = name.strip_suffix(".bin") {
                    out.push(hash.to_string());
                }
            }
        }
        out.sort();
        Ok(out)
    }

    /// Delete blobs whose hash is not in `live`. Returns the number removed.
    pub fn gc(&self, live: &[String]) -> io::Result<usize> {
        let live: std::collections::HashSet<&String> = live.iter().collect();
        let mut removed = 0;
        for hash in self.list_hashes()? {
            if !live.contains(&hash) {
                self.remove(&hash)?;
                removed += 1;
            }
        }
        Ok(removed)
    }

    /// Total on-disk size of all blobs in bytes.
    pub fn total_bytes(&self) -> u64 {
        let mut total = 0;
        if let Ok(hashes) = self.list_hashes() {
            for hash in hashes {
                total += self.len(&hash).unwrap_or(0);
            }
        }
        total
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_matches_known_vector() {
        assert_eq!(
            sha256_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
