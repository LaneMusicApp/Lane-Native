//! Service contracts shared between the Rust core and the existing TS client.
//!
//! These mirror `src/shared/contracts/` so JSON serialization stays compatible
//! during the transition period.

use serde::{Deserialize, Serialize};
use crate::models::Track;

/// Request to record a playback event (telemetry).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RecordPlaybackEventRequest {
    pub playback_session_id: String,
    pub listening_session_id: String,
    pub track_id: String,
    pub track_snapshot: TrackSnapshot,
    pub played_duration_ms: u64,
    pub track_duration_ms: Option<u64>,
    pub completion_rate: f64,
    pub completed: bool,
    pub skipped: bool,
    pub loop_count: u32,
    pub has_seek_backward: bool,
    pub context: Option<PlaybackContextContract>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TrackSnapshot {
    pub id: String,
    pub title: String,
    pub artists: Vec<ContractArtist>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<ContractAlbum>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover: Option<ContractCover>,
    pub duration_ms: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContractArtist {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContractAlbum {
    pub id: String,
    pub title: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ContractCover {
    pub url: String,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackContextContract {
    Single,
    Likes,
    Playlist { id: String },
    Recent,
    Radio { track_id: String },
    MyVibe { seed: Option<String> },
}

/// Radio API response.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiRadioResponse {
    pub items: Vec<ApiRadioTrack>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApiRadioTrack {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub artists: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    pub duration_ms: u64,
    #[serde(default)]
    pub recommended: bool,
}

impl From<ApiRadioTrack> for Track {
    fn from(t: ApiRadioTrack) -> Self {
        Track {
            id: t.id,
            title: t.title,
            artists: t.artists,
            cover_url: t.cover_url.unwrap_or_default(),
            duration_ms: t.duration_ms,
            play_count: 0,
            recommended: t.recommended,
            ..Default::default()
        }
    }
}

/// Authorization token set.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refresh_token: Option<String>,
    pub expires_at: Option<i64>,
}

/// Oryva Connect remote action forwarded to another device.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteAction {
    Toggle,
    Play,
    Pause,
    Next,
    Prev { force_track_change: Option<bool> },
    Seek { position_ms: u64 },
    Volume { volume: f32 },
    Rate { rate: f32 },
    Pitch { semitones: f32 },
    Reorder { from_index: usize, to_index: usize },
    Load { queue: Vec<Track>, index: usize, context: Option<String> },
}

/// Device state reported by Oryva Connect.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DeviceState {
    pub device_id: String,
    pub is_active: bool,
    pub current_track_id: Option<String>,
    pub position_ms: u64,
    pub is_playing: bool,
}
