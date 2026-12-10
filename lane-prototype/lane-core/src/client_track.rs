//! Playback/library record matching `src/shared/types/track.ts`.
//! Separate from raw provider data passed into TypeScript's `toClientTrack`.

use crate::catalog::AlbumCredit;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum TrackDate {
    Text(String),
    Number(f64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistCredit {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Track {
    pub id: String,
    pub title: String,
    pub artists: String,
    #[serde(alias = "cover_url")]
    pub cover_url: String,
    #[serde(alias = "duration_ms")]
    pub duration_ms: f64,
    #[serde(alias = "play_count")]
    pub play_count: f64,
    #[serde(alias = "playlist_item_id", skip_serializing_if = "Option::is_none")]
    pub playlist_item_id: Option<String>,
    #[serde(alias = "playlist_added_at", skip_serializing_if = "Option::is_none")]
    pub playlist_added_at: Option<TrackDate>,
    #[serde(alias = "artist_id", skip_serializing_if = "Option::is_none")]
    pub artist_id: Option<String>,
    #[serde(alias = "artist_list", skip_serializing_if = "Option::is_none")]
    pub artist_list: Option<Vec<ArtistCredit>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plays: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub explicit: Option<bool>,
    #[serde(alias = "music_video_type", skip_serializing_if = "Option::is_none")]
    pub music_video_type: Option<String>,
    #[serde(alias = "catalog_unavailable", skip_serializing_if = "Option::is_none")]
    pub catalog_unavailable: Option<bool>,
    #[serde(alias = "release_date", skip_serializing_if = "Option::is_none")]
    pub release_date: Option<String>,
    #[serde(alias = "liked_at", skip_serializing_if = "Option::is_none")]
    pub liked_at: Option<TrackDate>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub album: Option<AlbumCredit>,
    #[serde(alias = "only_on_device", skip_serializing_if = "Option::is_none")]
    pub only_on_device: Option<String>,
    #[serde(alias = "queued_by_user", skip_serializing_if = "Option::is_none")]
    pub queued_by_user: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub recommended: Option<bool>,
}

impl From<crate::catalog::Track> for Track {
    fn from(track: crate::catalog::Track) -> Self {
        let artist_list: Vec<_> = track.artists.into_iter().map(|artist| ArtistCredit {
            id: (!artist.id.is_empty()).then_some(artist.id),
            name: artist.name,
        }).collect();
        let artists = artist_list.iter().map(|artist| artist.name.as_str())
            .filter(|name| !name.is_empty()).collect::<Vec<_>>().join(", ");
        Self {
            id: track.id,
            title: track.title,
            artists,
            artist_id: artist_list.iter().find_map(|artist| artist.id.clone()),
            artist_list: (!artist_list.is_empty()).then_some(artist_list),
            cover_url: track.cover.map_or_else(String::new, |cover| cover.url),
            duration_ms: track.duration_ms,
            album: track.album,
            plays: track.plays,
            explicit: track.explicit,
            music_video_type: track.music_video_type,
            catalog_unavailable: track.catalog_unavailable,
            ..Self::default()
        }
    }
}
