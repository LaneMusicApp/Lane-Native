//! SQLite adapter. File locations, imports and execution on a worker belong to the caller.

use std::{borrow::Cow, path::Path, time::Duration};

use oryva_core::{
    library::LikedSnapshot,
    player_state::SavedPlayer,
    storage::{SaveResult, Snapshot, SnapshotKey, SnapshotStorage},
};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::Deserialize;
use thiserror::Error;

// SQLite reserves four bytes for the application ID.
const APPLICATION_ID: i32 = i32::from_be_bytes(*b"ORYV");
const LEGACY_APPLICATION_ID: i32 = 0x4c41_4e45;
const SCHEMA_VERSION: i32 = 1;

pub fn is_snapshot_application(id: i32) -> bool {
    matches!(id, APPLICATION_ID | LEGACY_APPLICATION_ID)
}

#[derive(Debug, Error)]
pub enum Error {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error("file is not an Oryva snapshot database")]
    ForeignDatabase,
    #[error("unsupported Oryva snapshot schema version {0}")]
    UnsupportedSchema(i32),
    #[error("unsupported legacy player snapshot version {0}")]
    UnsupportedPlayerVersion(u32),
    #[error("snapshot version exhausted")]
    VersionExhausted,
}

pub struct SqliteStorage {
    db: Connection,
}

impl SqliteStorage {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, Error> {
        let mut db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(2))?;
        let migration = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let application: i32 =
            migration.pragma_query_value(None, "application_id", |row| row.get(0))?;
        let version: i32 = migration.pragma_query_value(None, "user_version", |row| row.get(0))?;
        match (application, version) {
            (0, 0) => {
                let populated: bool = migration.query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name NOT GLOB 'sqlite_*')",
                    [],
                    |row| row.get(0),
                )?;
                if populated {
                    return Err(Error::ForeignDatabase);
                }
                migration.execute_batch(
                    "
                    CREATE TABLE snapshots (
                        kind INTEGER NOT NULL,
                        owner TEXT NOT NULL,
                        version INTEGER NOT NULL CHECK (version > 0),
                        bytes BLOB NOT NULL,
                        PRIMARY KEY (kind, owner)
                    ) WITHOUT ROWID;
                ",
                )?;
                migration.pragma_update(None, "application_id", APPLICATION_ID)?;
                migration.pragma_update(None, "user_version", SCHEMA_VERSION)?;
            }
            (APPLICATION_ID, SCHEMA_VERSION) => {}
            (LEGACY_APPLICATION_ID, SCHEMA_VERSION) => {
                migration.pragma_update(None, "application_id", APPLICATION_ID)?;
            }
            (id, other) if is_snapshot_application(id) => return Err(Error::UnsupportedSchema(other)),
            _ => return Err(Error::ForeignDatabase),
        }
        migration.commit()?;
        Ok(Self { db })
    }

    /// Import an explicit export of `liner_player_session_v2`; neither reads
    /// browser storage nor overwrites a newer native snapshot.
    pub fn import_player_session(&mut self, bytes: &[u8]) -> Result<SaveResult, Error> {
        decode_legacy_player(bytes)?;
        self.import(SnapshotKey::Player, bytes)
    }

    /// Import a single IndexedDB `likedSnapshots` value for the given owner.
    pub fn import_liked_snapshot(
        &mut self,
        owner: &str,
        bytes: &[u8],
    ) -> Result<SaveResult, Error> {
        serde_json::from_slice::<LikedSnapshot>(bytes)?;
        self.import(SnapshotKey::LikedSongs { owner }, bytes)
    }

    fn import(&mut self, key: SnapshotKey<'_>, bytes: &[u8]) -> Result<SaveResult, Error> {
        match self.save(key, None, bytes)? {
            SaveResult::Conflict => {
                if let Some(snapshot) = self.load(key)?.filter(|snapshot| snapshot.bytes == bytes) {
                    Ok(SaveResult::Saved(snapshot.version))
                } else {
                    Ok(SaveResult::Conflict)
                }
            }
            result => Ok(result),
        }
    }
}

/// Read a Zustand persist envelope while leaving unknown JSON fields in the
/// original bytes so an import does not silently drop settings.
pub fn decode_legacy_player(bytes: &[u8]) -> Result<SavedPlayer, Error> {
    #[derive(Deserialize)]
    struct Envelope<'a> {
        #[serde(default)]
        version: u32,
        #[serde(borrow)]
        state: &'a serde_json::value::RawValue,
    }
    let envelope: Envelope = serde_json::from_slice(bytes)?;
    if envelope.version != 0 {
        return Err(Error::UnsupportedPlayerVersion(envelope.version));
    }
    Ok(serde_json::from_str(envelope.state.get())?)
}

impl SnapshotStorage for SqliteStorage {
    type Error = Error;

    fn load(&self, key: SnapshotKey<'_>) -> Result<Option<Snapshot>, Error> {
        let (kind, owner) = columns(key);
        Ok(self
            .db
            .query_row(
                "SELECT version, bytes FROM snapshots WHERE kind = ?1 AND owner = ?2",
                params![kind, owner.as_ref()],
                |row| {
                    Ok(Snapshot {
                        version: row.get(0)?,
                        bytes: row.get(1)?,
                    })
                },
            )
            .optional()?)
    }

    fn save(
        &mut self,
        key: SnapshotKey<'_>,
        expected_version: Option<i64>,
        bytes: &[u8],
    ) -> Result<SaveResult, Error> {
        let (kind, owner) = columns(key);
        let (changed, version) = if let Some(expected) = expected_version {
            let version = expected.checked_add(1).ok_or(Error::VersionExhausted)?;
            let changed = self.db.execute(
                "UPDATE snapshots SET version = ?1, bytes = ?2 WHERE kind = ?3 AND owner = ?4 AND version = ?5",
                params![version, bytes, kind, owner.as_ref(), expected],
            )?;
            (changed, version)
        } else {
            let changed = self.db.execute(
                "INSERT INTO snapshots (kind, owner, version, bytes) VALUES (?1, ?2, 1, ?3)
                 ON CONFLICT(kind, owner) DO NOTHING",
                params![kind, owner.as_ref(), bytes],
            )?;
            (changed, 1)
        };
        Ok(if changed == 1 {
            SaveResult::Saved(version)
        } else {
            SaveResult::Conflict
        })
    }
}

fn columns(key: SnapshotKey<'_>) -> (i32, Cow<'_, str>) {
    match key {
        SnapshotKey::Player => (0, "".into()),
        SnapshotKey::AccountPlayer { owner } => (0, owner.into()),
        SnapshotKey::LikedSongs { owner } => (1, owner.into()),
        SnapshotKey::GuestPins => (2, "".into()),
        // Owners and track IDs can both contain separators. Prefix the owner length.
        SnapshotKey::TrackLyrics { owner, track_id } => (3, format!("{}:{owner}{track_id}", owner.len()).into()),
    }
}
