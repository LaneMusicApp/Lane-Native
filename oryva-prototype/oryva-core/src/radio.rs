//! Radio / My Vibe business logic.
//!
//! Prototype: the actual recommendation source (API call or custom refill)
//! is provided externally via `RadioRefillProvider`.

use crate::models::{PlaybackContext, Track};

/// A radio station session.
#[derive(Clone, Debug)]
pub struct RadioSession {
    pub seed_track_id: String,
    pub wave_id: String,
    pub context: PlaybackContext,
    pub history_ids: Vec<String>,
}

impl RadioSession {
    pub fn new(seed_track_id: String, context: PlaybackContext, wave_id: String) -> Self {
        Self {
            seed_track_id,
            wave_id,
            context,
            history_ids: Vec::new(),
        }
    }

    pub fn add_to_history(&mut self, track_id: String) {
        self.history_ids.push(track_id);
        // Keep the last 20 for pagination, matching the TS implementation.
        if self.history_ids.len() > 20 {
            self.history_ids.drain(..self.history_ids.len() - 20);
        }
    }
}

/// External provider for radio refills (My Vibe picks fresh seeds from user taste).
pub trait RadioRefillProvider: Send + Sync {
    fn refill(
        &self,
        context: &str,
        queue: &[Track],
    ) -> impl std::future::Future<Output = Option<Vec<Track>>> + Send;
}

/// Simple in-memory radio manager for the prototype.
#[derive(Clone, Debug)]
pub struct RadioManager {
    pub session: Option<RadioSession>,
}

impl Default for RadioManager {
    fn default() -> Self {
        Self::new()
    }
}

impl RadioManager {
    pub fn new() -> Self {
        Self { session: None }
    }

    pub fn start_station(&mut self, track_id: String, context: PlaybackContext, wave_id: String) {
        self.session = Some(RadioSession::new(track_id, context, wave_id));
    }

    pub fn current_wave_id(&self) -> Option<String> {
        self.session.as_ref().map(|s| s.wave_id.clone())
    }
}

/// A recommended track that came from radio / autoplay-similar.
#[derive(Clone, Debug)]
pub struct Recommendation {
    pub track: Track,
    pub source: RecommendationSource,
}

#[derive(Clone, Debug)]
pub enum RecommendationSource {
    SimilarToSeed,
    MyVibeRefill,
    AutoplaySimilar,
}
