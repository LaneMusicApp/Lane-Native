//! Account-local cache of original image bytes and public link previews.
use sha2::{Digest, Sha256};
use std::{fs, io::{Read, Write}, path::{Path, PathBuf}, time::Duration};

const MAX_ENTRY: usize = 6 * 1024 * 1024;
const BUDGET: u64 = 256 * 1024 * 1024;
// Serialize writers (including independently opened profile-preview caches).
// Keep only the last directory's conservative upper bound; rescan on switch.
static USAGE: std::sync::Mutex<Option<(PathBuf, u64)>> = std::sync::Mutex::new(None);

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
        let meta = file.metadata().ok()?;
        if meta.len() > MAX_ENTRY as u64 || meta.modified().ok()?.elapsed().ok()? > ttl { return None; }
        let mut bytes = Vec::new();
        file.take(MAX_ENTRY as u64 + 1).read_to_end(&mut bytes).ok()?;
        (bytes.len() <= MAX_ENTRY).then_some(bytes)
    }

    pub fn discard_corrupt(&self, key: &str, observed: &[u8]) {
        let _guard = USAGE.lock().unwrap();
        // A concurrent refresh may have repaired the file during decode.
        if self.read(key, Duration::MAX).as_deref() == Some(observed) {
            let _ = fs::remove_file(self.0.join(digest(key)));
        }
    }

    pub fn store(&self, key: &str, bytes: &[u8]) -> std::io::Result<()> {
        if bytes.is_empty() || bytes.len() > MAX_ENTRY {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        fs::create_dir_all(&self.0)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        tmp.write_all(bytes)?;
        let mut usage = USAGE.lock().unwrap();
        let size = bytes.len() as u64;
        let used = match usage.as_ref() {
            Some((dir, used)) if dir == &self.0 && *used + size <= BUDGET => *used,
            _ => self.prune(BUDGET - size)?,
        };
        tmp.persist(self.0.join(digest(key)))?;
        *usage = Some((self.0.clone(), used + size));
        Ok(())
    }

    /// Directory scan for end-of-run profiling only.
    pub fn size_bytes(&self) -> std::io::Result<u64> {
        let _guard = USAGE.lock().unwrap();
        match self.prune(u64::MAX) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            result => result,
        }
    }

    fn prune(&self, budget: u64) -> std::io::Result<u64> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            if entry.file_name().len() != 64 { continue; }
            let meta = entry.metadata()?;
            entries.push((meta.modified()?, meta.len(), entry.path()));
        }
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        if total > budget {
            entries.sort_unstable();
            for (_, size, path) in entries {
                // Leave headroom so the next write doesn't need another scan.
                if total <= budget - budget / 8 { break; }
                if fs::remove_file(path).is_ok() { total -= size; }
            }
        }
        if total > budget { return Err(std::io::Error::other("Artwork cache full")); }
        Ok(total)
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
    cache("a").discard_corrupt("image", b"first");
    assert!(cache("a").store("image", &vec![0; MAX_ENTRY + 1]).is_err());
    assert_eq!(cache("a").size_bytes().unwrap(), 6);
    assert_eq!(cache("a").read("image", Duration::MAX).unwrap(), b"second");
    cache("a").prune(1).unwrap();
    assert!(cache("a").read("image", Duration::MAX).is_none());
}
