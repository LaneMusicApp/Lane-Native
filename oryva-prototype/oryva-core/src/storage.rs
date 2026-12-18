//! Storage port for versioned snapshots. Implementations perform IO outside Core.

#[derive(Clone, Copy, Debug)]
pub enum SnapshotKey<'a> {
    Player,
    AccountPlayer { owner: &'a str },
    LikedSongs { owner: &'a str },
    GuestPins,
    TrackLyrics { owner: &'a str, track_id: &'a str },
}

#[derive(Debug)]
pub struct Snapshot {
    pub version: i64,
    pub bytes: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SaveResult {
    Saved(i64),
    Conflict,
}

pub trait SnapshotStorage {
    type Error;

    fn load(&self, key: SnapshotKey<'_>) -> Result<Option<Snapshot>, Self::Error>;

    /// Atomically replace `expected_version`, or create only if absent (`None`).
    fn save(
        &mut self,
        key: SnapshotKey<'_>,
        expected_version: Option<i64>,
        bytes: &[u8],
    ) -> Result<SaveResult, Self::Error>;
}
