//! Account-local cache of original image bytes and public link previews.
use sha2::{Digest, Sha256};
use std::{fs, io::{Read, Write}, path::{Path, PathBuf}, time::Duration};

#[derive(Clone)]
pub struct ArtworkCache(PathBuf);

fn digest(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}

impl ArtworkCache {
    pub fn new(root: &Path, owner: &str) -> Self {
        Self(root.join("artwork-v1").join(digest(owner)))
    }

    pub fn read(&self, key: &str, ttl: Duration) -> Option<Vec<u8>> {
        let file = fs::File::open(self.0.join(digest(key))).ok()?;
        if file.metadata().ok()?.modified().ok()?.elapsed().ok()? > ttl { return None; }
        let mut bytes = Vec::new();
        file.take(6 * 1024 * 1024 + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() <= 6 * 1024 * 1024).then_some(bytes)
    }

    pub fn store(&self, key: &str, bytes: &[u8]) -> std::io::Result<()> {
        fs::create_dir_all(&self.0)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        tmp.write_all(bytes)?;
        tmp.persist(self.0.join(digest(key)))?;
        // Amortize directory scans across writes, never on a UI/cache hit.
        static WRITES: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        if WRITES.fetch_add(1, std::sync::atomic::Ordering::Relaxed) % 32 == 0 {
            self.prune(256 * 1024 * 1024)?;
        }
        Ok(())
    }

    fn prune(&self, budget: u64) -> std::io::Result<()> {
        let mut entries = fs::read_dir(&self.0)?.flatten().filter_map(|entry| {
            if entry.file_name().len() != 64 { return None; }
            let meta = entry.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        }).collect::<Vec<_>>();
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        if total > budget {
            entries.sort_unstable();
            for (_, size, path) in entries {
                if total <= budget { break; }
                if fs::remove_file(path).is_ok() { total -= size; }
            }
        }
        Ok(())
    }
}

#[test]
fn cache_survives_reopen_isolates_accounts_and_evicts() {
    let dir = tempfile::tempdir().unwrap();
    let cache = |owner| ArtworkCache::new(dir.path(), owner);
    cache("a").store("image", b"first").unwrap();
    assert_eq!(cache("a").read("image", Duration::MAX).unwrap(), b"first");
    assert!(cache("b").read("image", Duration::MAX).is_none());
    cache("a").store("image", b"second").unwrap();
    assert_eq!(cache("a").read("image", Duration::MAX).unwrap(), b"second");
    cache("a").prune(1).unwrap();
    assert!(cache("a").read("image", Duration::MAX).is_none());
}
