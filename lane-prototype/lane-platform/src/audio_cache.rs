//! Account-scoped cache of complete remote audio files.
use std::{
    fs::{self, File},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use lane_core::player_state::AudioQuality;
use sha2::{Digest, Sha256};

use crate::catalog::AudioFile;

#[derive(Clone)]
pub struct AudioCache {
    root: PathBuf,
    config: Arc<Mutex<Config>>,
}

struct Config {
    limit: u64,
    generation: u64,
}

impl AudioCache {
    pub fn new(profile: &Path, owner: &str, limit: u64) -> Self {
        let owner = format!("{:x}", Sha256::digest(owner.as_bytes()));
        Self {
            root: profile.join("stream-cache").join(owner),
            config: Arc::new(Mutex::new(Config {
                limit,
                generation: 0,
            })),
        }
    }

    fn path(&self, id: &str, quality: AudioQuality) -> PathBuf {
        let mut key = Sha256::new();
        key.update([match quality {
            AudioQuality::Low => 0,
            AudioQuality::Standard => 1,
            AudioQuality::High => 2,
        }]);
        key.update(id.as_bytes());
        self.root.join(format!("{:x}.audio", key.finalize()))
    }

    pub fn generation(&self) -> u64 {
        self.config.lock().expect("cache lock").generation
    }

    pub fn get(&self, id: &str, quality: AudioQuality) -> Option<AudioFile> {
        let config = self.config.lock().ok()?;
        if config.limit == 0 {
            return None;
        }
        let path = self.path(id, quality);
        if !fs::symlink_metadata(&path).ok()?.is_file() {
            return None;
        }
        let mut input = File::open(path).ok()?;
        let size = input.metadata().ok()?.len();
        if size == 0 || size > config.limit {
            return None;
        }
        drop(config);
        let mut output = tempfile::Builder::new()
            .prefix("lane-audio-")
            .tempfile()
            .ok()?;
        if io::copy(&mut input, &mut output).ok()? != size {
            return None;
        }
        let _ = input.set_modified(SystemTime::now());
        Some(AudioFile(output, None))
    }

    /// Legacy entries may have been accepted only by HTTP headers. Validate
    /// the detached copy before using it, so a bad cache hit cannot prevent
    /// a fresh download. A successful replacement overwrites the bad entry.
    pub fn get_playable(&self, id: &str, quality: AudioQuality) -> Option<AudioFile> {
        let audio = self.get(id, quality)?;
        crate::streaming::validate_audio_file(audio.path()).ok()?;
        Some(audio)
    }

    pub fn put(
        &self,
        id: &str,
        quality: AudioQuality,
        audio: &AudioFile,
        generation: u64,
    ) -> io::Result<()> {
        // A remote source's temporary path is only an identity, not bytes.
        if audio.is_streaming() { return Ok(()); }
        let input = File::open(audio.path())?;
        let size = input.metadata()?.len();
        self.put_complete_reader(id, quality, input, size, generation)
    }

    pub fn watch_stream(&self, id: &str, quality: AudioQuality, audio: &AudioFile, generation: u64) {
        if let Some(remote) = &audio.1 {
            remote.attach_cache(self.clone(), id, quality, generation);
        }
    }

    pub(crate) fn can_store(&self, size: u64, generation: u64) -> bool {
        self.config.lock().is_ok_and(|config| generation == config.generation && size > 0 && size <= config.limit)
    }

    pub(crate) fn put_complete_reader(&self, id: &str, quality: AudioQuality, mut input: File, size: u64, generation: u64) -> io::Result<()> {
        let config = self.config.lock().expect("cache lock");
        if generation != config.generation || config.limit == 0 {
            return Ok(());
        }
        if size == 0 || size > config.limit {
            return Ok(());
        }
        drop(config);
        fs::create_dir_all(&self.root)?;
        let mut output = tempfile::NamedTempFile::new_in(&self.root)?;
        if io::copy(&mut input, &mut output)? != size {
            return Err(io::Error::new(
                ErrorKind::UnexpectedEof,
                "Incomplete audio cache write",
            ));
        }
        let config = self.config.lock().expect("cache lock");
        if generation != config.generation || size > config.limit {
            return Ok(());
        }
        // A replacement consumes only one cache slot. Exclude its old
        // contents from eviction accounting until the atomic rename succeeds.
        let destination = self.path(id, quality);
        self.trim_except(config.limit - size, Some(&destination))?;
        output.persist(destination)?;
        Ok(())
    }

    pub fn set_limit(&self, limit: u64) {
        let mut config = self.config.lock().expect("cache lock");
        config.limit = limit;
        config.generation = config.generation.wrapping_add(1);
    }

    pub fn enforce_limit(&self) -> io::Result<()> {
        let config = self.config.lock().expect("cache lock");
        self.trim(config.limit)
    }

    pub fn clear(&self) -> io::Result<()> {
        let mut config = self.config.lock().expect("cache lock");
        config.generation = config.generation.wrapping_add(1);
        self.trim(0)
    }

    pub fn usage(&self) -> io::Result<(usize, u64)> {
        let _config = self.config.lock().expect("cache lock");
        let entries = self.entries()?;
        Ok((entries.len(), entries.iter().map(|(_, size, _)| size).sum()))
    }

    fn entries(&self) -> io::Result<Vec<(PathBuf, u64, SystemTime)>> {
        let entries = match fs::read_dir(&self.root) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut result = Vec::new();
        for entry in entries {
            let entry = entry?;
            let path = entry.path();
            if !path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    name.strip_suffix(".audio").is_some_and(|key| {
                        key.len() == 64 && key.bytes().all(|b| b.is_ascii_hexdigit())
                    })
                })
                || !entry.file_type()?.is_file()
            {
                continue;
            }
            let metadata = match entry.metadata() {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            result.push((
                path,
                metadata.len(),
                metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            ));
        }
        Ok(result)
    }

    fn trim(&self, limit: u64) -> io::Result<()> {
        self.trim_except(limit, None)
    }

    fn trim_except(&self, limit: u64, exclude: Option<&Path>) -> io::Result<()> {
        let mut entries = self.entries()?;
        entries.retain(|(path, _, _)| exclude != Some(path.as_path()));
        let mut total: u64 = entries.iter().map(|(_, size, _)| size).sum();
        entries.sort_unstable_by_key(|(_, _, last_used)| *last_used);
        for (path, size, _) in entries {
            if total <= limit && limit != 0 {
                break;
            }
            if let Err(error) = fs::remove_file(path)
                && error.kind() != ErrorKind::NotFound
            {
                return Err(error);
            }
            total = total.saturating_sub(size);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn invalid_cached_audio_is_a_miss_and_a_valid_replacement_works() {
        let profile = tempfile::tempdir().unwrap();
        let cache = AudioCache::new(profile.path(), "account", 1024 * 1024);
        let mut invalid = AudioFile(tempfile::NamedTempFile::new().unwrap(), None);
        invalid.0.write_all(b"not audio").unwrap();
        let generation = cache.generation();
        cache.put("track", AudioQuality::Standard, &invalid, generation).unwrap();
        assert!(cache.get_playable("track", AudioQuality::Standard).is_none());
        let mut valid = AudioFile(tempfile::NamedTempFile::new().unwrap(), None);
        let fixture = Path::new(env!("CARGO_MANIFEST_DIR")).join("../lane-ui/assets/data/lane-fixture.wav");
        valid.0.write_all(&fs::read(fixture).unwrap()).unwrap();
        cache.put("track", AudioQuality::Standard, &valid, generation).unwrap();
        assert!(cache.get_playable("track", AudioQuality::Standard).is_some());
    }

    #[test]
    fn replacing_an_entry_does_not_evict_unrelated_audio() {
        let profile = tempfile::tempdir().unwrap();
        let cache = AudioCache::new(profile.path(), "account", 10);
        let mut old = AudioFile(tempfile::NamedTempFile::new().unwrap(), None);
        old.0.write_all(b"12345").unwrap();
        let mut new = AudioFile(tempfile::NamedTempFile::new().unwrap(), None);
        new.0.write_all(b"67890").unwrap();
        let generation = cache.generation();
        cache.put("a", AudioQuality::High, &old, generation).unwrap();
        cache.put("b", AudioQuality::High, &old, generation).unwrap();
        cache.put("b", AudioQuality::High, &new, generation).unwrap();
        assert_eq!(cache.usage().unwrap(), (2, 10));
        assert_eq!(fs::read(cache.get("a", AudioQuality::High).unwrap().path()).unwrap(), b"12345");
        assert_eq!(fs::read(cache.get("b", AudioQuality::High).unwrap().path()).unwrap(), b"67890");
    }

    #[test]
    fn cache_partitions_by_account_and_quality_and_rejects_stale_writes() {
        let profile = tempfile::tempdir().unwrap();
        let first = AudioCache::new(profile.path(), "account-a", 512);
        let second = AudioCache::new(profile.path(), "account-b", 512);
        let mut audio = AudioFile(tempfile::NamedTempFile::new().unwrap(), None);
        audio.0.write_all(b"synthetic audio").unwrap();
        let generation = first.generation();

        first
            .put("track", AudioQuality::High, &audio, generation)
            .unwrap();
        assert_eq!(first.usage().unwrap(), (1, 15));
        assert!(second.get("track", AudioQuality::High).is_none());
        assert!(first.get("track", AudioQuality::Low).is_none());
        let playing = first.get("track", AudioQuality::High).unwrap();
        first.clear().unwrap();
        first
            .put("track", AudioQuality::High, &audio, generation)
            .unwrap();
        assert_eq!(first.usage().unwrap(), (0, 0));
        assert_eq!(fs::read(playing.path()).unwrap(), b"synthetic audio");
    }
}
