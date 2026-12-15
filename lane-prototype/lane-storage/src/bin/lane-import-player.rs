//! Stage an explicit, owner-labelled Electron player export in a NEW profile.
//! Never read browser storage, the keyring or an existing native database.
use lane_core::{
    player_state::{PlayerState, SavedPlayer},
    storage::{SaveResult, SnapshotKey, SnapshotStorage},
};
use lane_storage::{SqliteStorage, decode_legacy_player};
use serde::Deserialize;
use serde_json::value::RawValue;
use std::{error::Error, fs, io::Read, path::Path};

const MAX_EXPORT: u64 = 32 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Export<'a> {
    owner: String,
    #[serde(borrow)]
    liner_player_session_v2: &'a RawValue,
}

fn stage(source: &Path, destination: &Path) -> Result<(), Box<dyn Error>> {
    if !destination.is_absolute() {
        return Err("use a new absolute profile directory".into());
    }
    let mut bytes = Vec::new();
    fs::File::open(source)?
        .take(MAX_EXPORT + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_EXPORT {
        return Err("player export exceeds 32 MiB".into());
    }
    let export: Export = serde_json::from_slice(&bytes)?;
    let Some(("hyprr" | "liner", id)) = export.owner.split_once(':') else {
        return Err("a backend-qualified account owner is required".into());
    };
    if id.trim().is_empty() || id.trim() != id {
        return Err("invalid account owner".into());
    }
    let envelope = export.liner_player_session_v2.get().as_bytes();
    let saved = decode_legacy_player(envelope)?;
    let mut json: serde_json::Value = serde_json::from_slice(envelope)?;
    let state = json["state"]
        .as_object_mut()
        .ok_or("missing player state")?;
    // Only keys written by playerStore.partialize. In particular a player
    // export cannot enable native-only integrations or install shortcuts.
    state.retain(|key, _| {
        matches!(
            key.as_str(),
            "queue"
                | "currentIndex"
                | "currentTrack"
                | "playbackContext"
                | "playbackContextCover"
                | "playbackMode"
                | "positionMs"
                | "durationMs"
                | "repeat"
                | "shuffle"
                | "volume"
                | "audioQuality"
                | "miniPlayerStyle"
                | "accentVariant"
                | "pauseOnDeviceChange"
                | "autoplaySimilar"
                | "trackDoubleClickBehavior"
                | "defaultPlaybackContext"
                | "playbackRate"
                | "pitchSemitones"
                | "isPitchLinked"
                | "keepSpeedAcrossTracks"
                | "isReverbEnabled"
                | "reverbLevel"
                | "isEqEnabled"
                | "eqGains"
                | "eqCustomPresets"
        )
    });
    if state.is_empty()
        || !(0.0..=1.0).contains(&saved.preferences.volume)
        || saved.position_ms < 0.0
        || saved.duration_ms < 0.0
    {
        return Err("invalid player state".into());
    }
    if saved
        .queue
        .queue
        .iter()
        .chain(saved.queue.current_track.iter())
        .any(|t| t.id.starts_with("local:") || t.only_on_device.is_some())
    {
        return Err("local tracks require a separate media migration".into());
    }
    let native = serde_json::to_vec(state)?;
    let expected = PlayerState::restore(serde_json::from_slice::<SavedPlayer>(&native)?);
    let key = SnapshotKey::AccountPlayer {
        owner: &export.owner,
    };
    let mut dir = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        dir.mode(0o700);
    }
    // Stage on the destination volume. An interrupted write or an out-of-space
    // error must not reserve the requested profile name before verification.
    if destination.try_exists()? {
        return Err("destination already exists".into());
    }
    let parent = destination.parent().ok_or("missing profile parent")?;
    let pending = tempfile::Builder::new().prefix(".lane-import-").tempdir_in(parent)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(pending.path(), fs::Permissions::from_mode(0o700))?;
    }
    let path = pending.path().join("snapshots.sqlite3");
    {
        let mut db = SqliteStorage::open(&path)?;
        if db.save(key, None, &native)? != SaveResult::Saved(1) {
            return Err("destination already contains player data".into());
        }
    }
    {
        let db = SqliteStorage::open(&path)?;
        let restored = db.load(key)?.ok_or("missing staged snapshot")?;
        if restored.bytes != native || db.load(SnapshotKey::Player)?.is_some() {
            return Err("staged snapshot verification failed".into());
        }
    }
    fs::File::options().write(true).open(&path)?.sync_all()?;
    dir.create(destination)?;
    if let Err(error) = fs::rename(pending.path(), destination.join("lane-slint")) {
        // Only remove the empty directory created by this invocation.
        let _ = fs::remove_dir(destination);
        return Err(error.into());
    }
    let _ = pending.keep();
    println!(
        "PLAYER_IMPORT_OK tracks={} status={:?}",
        expected.queue().entries().len(),
        expected.status
    );
    Ok(())
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    let [source, destination] = args.as_slice() else {
        return Err("usage: lane-import-player EXPORT.json NEW_ABSOLUTE_DATA_DIR".into());
    };
    stage(Path::new(source), Path::new(destination))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lane_core::player_state::Status;

    #[test]
    fn staged_player_reopens_paused_for_one_owner_without_overwriting() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("export.json");
        let destination = temp.path().join("preview");
        let track = serde_json::json!({"id":"fixture0001","title":"Synthetic","artists":"Fixture",
            "coverUrl":"","durationMs":60000,"playCount":0});
        let data = serde_json::json!({"owner":"hyprr:fixture","liner_player_session_v2":{
            "version":0, "state":{"queue":[track],"currentTrack":track,"currentIndex":0,
            "positionMs":12000,"durationMs":60000,"volume":0.33,"connectAccount":true,
            "defaultPlaybackContext":"resume"}}});
        let bytes = serde_json::to_vec(&data).unwrap();
        fs::write(&source, &bytes).unwrap();
        stage(&source, &destination).unwrap();
        assert!(stage(&source, &destination).is_err());
        assert_eq!(fs::read(&source).unwrap(), bytes);
        let db = SqliteStorage::open(destination.join("lane-slint/snapshots.sqlite3")).unwrap();
        let key = SnapshotKey::AccountPlayer {
            owner: "hyprr:fixture",
        };
        let row = db.load(key).unwrap().unwrap();
        let player = PlayerState::restore(serde_json::from_slice(&row.bytes).unwrap());
        assert_eq!(player.status, Status::Paused);
        assert_eq!(player.position_ms, 12000.);
        assert_eq!(player.preferences.volume, 0.33);
        assert!(!player.preferences.connect_account);
        assert!(
            db.load(SnapshotKey::AccountPlayer {
                owner: "liner:fixture"
            })
            .unwrap()
            .is_none()
        );
    }
}
