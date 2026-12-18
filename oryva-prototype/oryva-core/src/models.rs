//! Data models shared across all Oryva platforms.
//!
//! These mirror the TypeScript contracts in `src/shared/types/` and
//! `src/shared/contracts/` so the Rust core can be serialized/deserialized
//! alongside the existing JavaScript client during the transition period.

use serde::{Deserialize, Serialize};

/// A single music track, as used in queue, library, search and playback.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Track {
    pub id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_item_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playlist_added_at: Option<String>,
    pub title: String,
    pub artists: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_id: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artist_list: Vec<TrackArtist>,
    pub cover_url: String,
    pub duration_ms: u64,
    pub play_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plays: Option<u32>,
    #[serde(default)]
    pub explicit: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music_video_type: Option<String>,
    #[serde(default)]
    pub catalog_unavailable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub liked_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<TrackAlbum>,
    /// The name of the remote device where this user's file lives.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_on_device: Option<String>,
    /// Marks a manual queue addition so the queue UI can group it separately.
    #[serde(default)]
    pub queued_by_user: bool,
    /// Marks automatically recommended entries in the playback queue.
    #[serde(default)]
    pub recommended: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrackArtist {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct TrackAlbum {
    pub id: String,
    pub title: String,
}

/// Playback context: where the current queue came from.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackContext {
    Single,
    Likes,
    Playlist { id: String },
    Recent,
    Radio { track_id: String },
    MyVibe { seed: Option<String> },
}

impl Default for PlaybackContext {
    fn default() -> Self {
        PlaybackContext::Single
    }
}

/// Repeat mode.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

/// Equalizer band gains (10 bands, matching EQ_BANDS in equalizer.ts).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EqGains {
    pub gains: [f32; 10],
}

impl Default for EqGains {
    fn default() -> Self {
        EqGains { gains: [0.0; 10] }
    }
}

/// Custom EQ preset saved by the user.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct EqCustomPreset {
    pub id: String,
    pub name: String,
    pub gains: [f32; 10],
}

/// Playback speed / pitch state.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct PlaybackRateState {
    pub rate: f32,
    pub pitch_semitones: f32,
    pub is_pitch_linked: bool,
    pub keep_speed_across_tracks: bool,
}

/// Effects state: EQ, reverb.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct EffectsState {
    pub eq_enabled: bool,
    pub eq_gains: EqGains,
    pub reverb_enabled: bool,
    pub reverb_level: f32,
}

/// Player state snapshot that can cross the Rust/Slint boundary.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PlayerState {
    pub current_track: Option<Track>,
    pub current_index: i32,
    pub queue: Vec<Track>,
    pub status: PlayerStatus,
    pub position_ms: u64,
    pub duration_ms: u64,
    pub volume: f32,
    pub repeat: RepeatMode,
    pub shuffle: bool,
    pub playback_context: PlaybackContext,
    pub playback_context_cover: Option<String>,
    pub autoplay_similar: bool,
    pub effects: EffectsState,
    pub rate: PlaybackRateState,
    pub audio_output_id: Option<String>,
    pub pause_on_device_change: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PlayerStatus {
    Idle,
    Loading,
    Playing,
    Paused,
    Error { message: String },
}

impl Default for PlayerState {
    fn default() -> Self {
        PlayerState {
            current_track: None,
            current_index: -1,
            queue: Vec::new(),
            status: PlayerStatus::Idle,
            position_ms: 0,
            duration_ms: 0,
            volume: 1.0,
            repeat: RepeatMode::default(),
            shuffle: false,
            playback_context: PlaybackContext::default(),
            playback_context_cover: None,
            autoplay_similar: false,
            effects: EffectsState::default(),
            rate: PlaybackRateState::default(),
            audio_output_id: None,
            pause_on_device_change: true,
        }
    }
}

/// A playlist owned by the user or from the catalog.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Playlist {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    pub track_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub created_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
    /// Whether this is a user-created playlist vs. a catalog one.
    pub is_user_playlist: bool,
}

/// An artist.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Artist {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub genre: Option<String>,
}

/// An album.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct Album {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    pub track_count: u32,
}

/// A locally imported file (MP3, FLAC, M4A, OGG).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalTrack {
    pub id: String,
    pub file_path: String,
    pub title: String,
    pub artists: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cover_art_path: Option<String>,
    pub duration_ms: u64,
    pub imported_at: String,
}

/// User settings.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
pub struct UserSettings {
    pub theme: String, // "dark" | "light" | "system"
    pub language: String,
    pub audio_quality: String,
    pub notifications_enabled: bool,
    pub discord_rich_presence: bool,
    pub global_shortcuts: Vec<GlobalShortcut>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlobalShortcut {
    pub action: String,
    pub key_combo: String,
}
