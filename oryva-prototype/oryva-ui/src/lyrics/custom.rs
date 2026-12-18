//! Local-only lyrics and timing preferences. Provider responses never enter this store.
use oryva_core::storage::{SaveResult, SnapshotKey, SnapshotStorage};
use oryva_storage::SqliteStorage;
use serde::{Deserialize, Serialize};

pub(super) const MAX_TEXT_BYTES: usize = 256 * 1024;
pub(super) const MAX_OFFSET_MS: i32 = 2_000;

#[derive(Clone, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub(super) struct SavedLyrics {
    pub(super) content: String,
    pub(super) offset_ms: i32,
}

pub(super) fn open_store() -> Result<SqliteStorage, &'static str> {
    let directory = crate::desktop::profile_dir().map_err(|_| "Lyrics storage is unavailable")?;
    SqliteStorage::open(directory.join("snapshots.sqlite3")).map_err(|_| "Lyrics storage is unavailable")
}

pub(super) fn normalize(text: &str) -> Result<String, &'static str> {
    if text.len() > MAX_TEXT_BYTES {
        return Err("Lyrics must be 256 KiB or smaller");
    }
    let text = text.trim_start_matches('\u{feff}').trim();
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

pub(super) fn load(storage: &SqliteStorage, owner: &str, track_id: &str) -> Result<SavedLyrics, &'static str> {
    read(storage, SnapshotKey::TrackLyrics { owner, track_id }).map(|(_, lyrics)| lyrics)
}

fn read(storage: &SqliteStorage, key: SnapshotKey<'_>) -> Result<(Option<i64>, SavedLyrics), &'static str> {
    let Some(snapshot) = storage.load(key).map_err(|_| "Could not read your lyrics")? else {
        return Ok((None, SavedLyrics::default()));
    };
    let mut lyrics: SavedLyrics = serde_json::from_slice(&snapshot.bytes).map_err(|_| "Could not read your lyrics")?;
    lyrics.offset_ms = lyrics.offset_ms.clamp(-MAX_OFFSET_MS, MAX_OFFSET_MS);
    Ok((Some(snapshot.version), lyrics))
}

pub(super) fn update(
    storage: &mut SqliteStorage,
    owner: &str,
    track_id: &str,
    change: impl Fn(&mut SavedLyrics),
) -> Result<SavedLyrics, &'static str> {
    let key = SnapshotKey::TrackLyrics { owner, track_id };
    for _ in 0..4 {
        let (version, mut lyrics) = read(storage, key)?;
        let before = lyrics.clone();
        change(&mut lyrics);
        if before == lyrics {
            return Ok(lyrics);
        }
        let bytes = serde_json::to_vec(&lyrics).map_err(|_| "Could not save your lyrics")?;
        if matches!(storage.save(key, version, &bytes).map_err(|_| "Could not save your lyrics")?, SaveResult::Saved(_)) {
            return Ok(lyrics);
        }
    }
    Err("Your lyrics changed in another window. Try again.")
}

#[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
pub(super) fn read_file(path: &std::path::Path) -> Result<String, &'static str> {
    use std::{fs::File, io::Read};

    if !path.is_file() {
        return Err("Choose a lyrics text file");
    }
    let mut bytes = Vec::new();
    File::open(path).map_err(|_| "Could not open the lyrics file")?
        .take((MAX_TEXT_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|_| "Could not read the lyrics file")?;
    if bytes.len() > MAX_TEXT_BYTES {
        return Err("Lyrics must be 256 KiB or smaller");
    }
    normalize(std::str::from_utf8(&bytes).map_err(|_| "Could not read the lyrics file as UTF-8")?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_text_and_timing_are_isolated_and_can_be_cleared_independently() {
        let mut store = SqliteStorage::open(":memory:").unwrap();
        let alice = "hyprr:alice";
        let bob = "liner:alice";
        let track = "local:synthetic-a";
        update(&mut store, alice, track, |lyrics| lyrics.content = "synthetic lyrics".into()).unwrap();
        update(&mut store, alice, track, |lyrics| lyrics.offset_ms = -500).unwrap();
        let lyrics = load(&store, alice, track).unwrap();
        assert_eq!(lyrics.content, "synthetic lyrics");
        assert_eq!(lyrics.offset_ms, -500);
        assert!(load(&store, bob, track).unwrap() == SavedLyrics::default());
        assert!(load(&store, alice, "local:synthetic-b").unwrap() == SavedLyrics::default());
        update(&mut store, alice, track, |lyrics| lyrics.content.clear()).unwrap();
        let lyrics = load(&store, alice, track).unwrap();
        assert!(lyrics.content.is_empty());
        assert_eq!(lyrics.offset_ms, -500);
    }

    #[test]
    fn normalizes_bom_and_newlines_without_silently_truncating_input() {
        assert_eq!(normalize("\u{feff}  first\r\n\r\nsecond\rthird  ").unwrap(), "first\n\nsecond\nthird");
        assert_eq!(normalize(" \r\n").unwrap(), "");
        assert!(normalize(&"x".repeat(MAX_TEXT_BYTES + 1)).is_err());
    }
}
