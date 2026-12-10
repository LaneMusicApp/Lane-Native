//! Ordered liked-song snapshots, with refresh state isolated by account.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::client_track::{Track, TrackDate};

#[derive(Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub enum LikedSnapshot {
    Record {
        tracks: Vec<Arc<Track>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        revision: Option<String>,
    },
    Legacy(Vec<Arc<Track>>),
}

impl LikedSnapshot {
    pub fn tracks(&self) -> &[Arc<Track>] {
        match self {
            Self::Record { tracks, .. } | Self::Legacy(tracks) => tracks,
        }
    }

    pub fn revision(&self) -> Option<&str> {
        match self {
            Self::Record { revision, .. } => revision.as_deref(),
            Self::Legacy(_) => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct RefreshToken(u64);

#[derive(Debug, PartialEq, Eq)]
pub enum PageResult {
    Progress,
    Complete,
    Stale,
    CursorMismatch,
    RepeatedCursor,
}

struct Refresh {
    cursor: Option<String>,
    seen_cursors: HashSet<String>,
    seen_tracks: HashSet<String>,
    previous: HashMap<String, Arc<Track>>,
    tracks: Vec<Arc<Track>>,
    revision: Option<String>,
}

#[derive(Default)]
pub struct LikedLibrary {
    owner: String,
    generation: u64,
    snapshot: Option<LikedSnapshot>,
    refresh: Option<Refresh>,
}

impl LikedLibrary {
    pub fn set_owner(&mut self, owner: String) {
        if self.owner != owner {
            self.owner = owner;
            self.generation = self.generation.wrapping_add(1);
            self.snapshot = None;
            self.refresh = None;
        }
    }

    pub fn owner(&self) -> &str {
        &self.owner
    }

    /// Restore only the initial snapshot for the current refresh. A late
    /// disk read cannot replace fresher data or leak data across accounts.
    pub fn restore(&mut self, token: RefreshToken, snapshot: LikedSnapshot) -> bool {
        let Some(refresh) = &mut self.refresh else {
            return false;
        };
        if token.0 != self.generation || self.snapshot.is_some() || !refresh.seen_cursors.is_empty()
        {
            return false;
        }
        refresh.previous = index_tracks(snapshot.tracks());
        self.snapshot = Some(snapshot);
        true
    }

    pub fn snapshot(&self) -> Option<&LikedSnapshot> {
        self.snapshot.as_ref()
    }

    pub fn visible(&self) -> &[Arc<Track>] {
        if let Some(snapshot) = &self.snapshot {
            snapshot.tracks()
        } else {
            self.refresh.as_ref().map_or(&[], |refresh| &refresh.tracks)
        }
    }

    /// Apply a confirmed server write and drop the old revision so the next
    /// pull still reconciles concurrent changes from other clients.
    pub fn confirm_like(&mut self, mut track: Track, liked_at: Option<TrackDate>) {
        let mut tracks = self.visible().to_vec();
        if let Some(position) = tracks.iter().position(|entry| entry.id == track.id) {
            tracks.remove(position);
        }
        if liked_at.is_some() {
            track.liked_at = liked_at;
            tracks.insert(0, Arc::new(track));
        }
        self.snapshot = Some(LikedSnapshot::Legacy(tracks));
    }

    pub fn begin_refresh(&mut self, revision: Option<String>) -> RefreshToken {
        self.generation = self.generation.wrapping_add(1);
        self.refresh = Some(Refresh {
            cursor: None,
            seen_cursors: HashSet::new(),
            seen_tracks: HashSet::new(),
            previous: self
                .snapshot
                .as_ref()
                .map_or_else(HashMap::new, |snapshot| index_tracks(snapshot.tracks())),
            tracks: Vec::new(),
            revision,
        });
        RefreshToken(self.generation)
    }

    pub fn cancel_refresh(&mut self, token: RefreshToken) {
        if token.0 == self.generation {
            self.refresh = None;
        }
    }

    pub fn push_page(
        &mut self,
        token: RefreshToken,
        requested_cursor: Option<&str>,
        next_cursor: Option<String>,
        page: impl IntoIterator<Item = (Track, TrackDate)>,
    ) -> PageResult {
        let Some(refresh) = &mut self.refresh else {
            return PageResult::Stale;
        };
        if token.0 != self.generation {
            return PageResult::Stale;
        }
        if requested_cursor != refresh.cursor.as_deref() {
            return PageResult::CursorMismatch;
        }
        if let Some(cursor) = &next_cursor {
            if !refresh.seen_cursors.insert(cursor.clone()) {
                self.refresh = None;
                return PageResult::RepeatedCursor;
            }
        }
        for (mut track, liked_at) in page {
            if track.id.is_empty() || !refresh.seen_tracks.insert(track.id.clone()) {
                continue;
            }
            if track.title.trim().is_empty() {
                if let Some(previous) = refresh
                    .previous
                    .get(&track.id)
                    .filter(|track| !track.title.trim().is_empty())
                {
                    track = (**previous).clone();
                }
            }
            track.liked_at = Some(liked_at);
            refresh.tracks.push(Arc::new(track));
        }
        if next_cursor.is_some() {
            refresh.cursor = next_cursor;
            PageResult::Progress
        } else {
            let refresh = self.refresh.take().expect("active refresh");
            let tracks = refresh.tracks;
            self.snapshot = Some(match refresh.revision {
                Some(revision) => LikedSnapshot::Record {
                    tracks,
                    revision: Some(revision),
                },
                None => LikedSnapshot::Legacy(tracks),
            });
            PageResult::Complete
        }
    }
}

fn index_tracks(tracks: &[Arc<Track>]) -> HashMap<String, Arc<Track>> {
    tracks
        .iter()
        .map(|track| (track.id.clone(), track.clone()))
        .collect()
}

/// This-device uploads take precedence over other-device uploads and catalog
/// likes. The returned list borrows metadata; duplicate IDs keep the first entry.
pub fn merge_liked<'a>(
    local: &'a [Track],
    other_devices: &'a [Track],
    catalog: &'a [Arc<Track>],
) -> Vec<&'a Track> {
    let mut ids = HashSet::new();
    local
        .iter()
        .chain(other_devices)
        .chain(catalog.iter().map(Arc::as_ref))
        .filter(|track| ids.insert(track.id.as_str()))
        .collect()
}
