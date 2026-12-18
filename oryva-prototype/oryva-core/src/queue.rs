//! Queue and history business logic.
//!
//! Reuses the existing `native/oryva-queue` crate (index, previous, repeat-mode,
//! radio refill, cursor-after-move) instead of reimplementing it.

use crate::models::{PlaybackContext, RepeatMode, Track};
use crate::playback_queue::shuffle;
use oryva_queue as lq;

// ABI values of `native/oryva-queue` (its constants are private). These must
// stay in sync with `native/oryva-queue/src/lib.rs`.
const LQ_NO_TRACK: i32 = -1;
const LQ_SEEK_TO_START: i32 = -2;
const LQ_INVALID_MOVE: i32 = i32::MIN;
const LQ_REPEAT_OFF: i32 = 0;
const LQ_REPEAT_ALL: i32 = 1;
const LQ_REPEAT_ONE: i32 = 2;

/// Compute the index of the next track to play.
/// Returns `None` when playback should stop.
pub fn next_queue_index(
    size: usize,
    current: usize,
    repeat: RepeatMode,
    radio: bool,
    auto_end: bool,
) -> Option<usize> {
    let r = match repeat {
        RepeatMode::Off => LQ_REPEAT_OFF,
        RepeatMode::All => LQ_REPEAT_ALL,
        RepeatMode::One => LQ_REPEAT_ONE,
    };
    let result = lq::next_index(size as i32, current as i32, r, radio, auto_end);
    match result {
        LQ_NO_TRACK => None,
        LQ_SEEK_TO_START => Some(current),
        n => Some(n as usize),
    }
}

/// Compute the index of the previous track, or a seek-to-start signal.
pub fn previous_queue_index(
    size: usize,
    current: usize,
    repeat: RepeatMode,
    radio: bool,
    position_ms: u64,
    force_track_change: bool,
) -> Option<usize> {
    let r = match repeat {
        RepeatMode::Off => LQ_REPEAT_OFF,
        RepeatMode::All => LQ_REPEAT_ALL,
        RepeatMode::One => LQ_REPEAT_ONE,
    };
    let result = lq::previous_index(
        size as i32,
        current as i32,
        r,
        radio,
        position_ms as f64,
        force_track_change,
    );
    match result {
        LQ_NO_TRACK => None,
        LQ_SEEK_TO_START => Some(current),
        n => Some(n as usize),
    }
}

/// Compute the new cursor index after moving a queue item.
pub fn queue_cursor_after_move(
    size: usize,
    cursor: usize,
    from: usize,
    to: usize,
) -> Option<usize> {
    let result = lq::cursor_after_move(size as i32, cursor as i32, from as i32, to as i32);
    if result == LQ_INVALID_MOVE {
        None
    } else {
        Some(result as usize)
    }
}

/// Whether the radio queue should refill now (one track left before threshold).
pub fn should_refill_radio(size: usize, current: usize, threshold: usize) -> bool {
    lq::should_refill_radio(size as i32, current as i32, threshold as i32)
}

/// Cycle the repeat mode, accounting for radio context.
pub fn next_repeat_mode(repeat: RepeatMode, radio: bool) -> RepeatMode {
    let r = match repeat {
        RepeatMode::Off => LQ_REPEAT_OFF,
        RepeatMode::All => LQ_REPEAT_ALL,
        RepeatMode::One => LQ_REPEAT_ONE,
    };
    match lq::next_repeat_mode(r, radio) {
        LQ_REPEAT_OFF => RepeatMode::Off,
        LQ_REPEAT_ALL => RepeatMode::All,
        LQ_REPEAT_ONE => RepeatMode::One,
        _ => RepeatMode::Off,
    }
}

/// The full queue state machine.
///
/// This is the Rust equivalent of `usePlayerStore` + `PlayerEngine` queue
/// management. It owns the queue, current index, repeat/shuffle state and
/// exposes commands. Audio playback itself lives in `oryva-audio`.
#[derive(Clone, Debug)]
pub struct QueueManager {
    pub queue: Vec<Track>,
    pub current_index: i32,
    pub repeat: RepeatMode,
    pub shuffle: bool,
    pub master_playlist: Vec<Track>,
    pub original_upcoming: Vec<Track>,
    pub playback_context: PlaybackContext,
    pub session_id: u64,
    pub radio_wave_id: Option<String>,
}

impl Default for QueueManager {
    fn default() -> Self {
        Self {
            queue: Vec::new(),
            current_index: -1,
            repeat: RepeatMode::default(),
            shuffle: false,
            master_playlist: Vec::new(),
            original_upcoming: Vec::new(),
            playback_context: PlaybackContext::default(),
            session_id: 0,
            radio_wave_id: None,
        }
    }
}

impl QueueManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn current_track(&self) -> Option<&Track> {
        if self.current_index >= 0 {
            self.queue.get(self.current_index as usize)
        } else {
            None
        }
    }

    pub fn is_radio_context(&self) -> bool {
        matches!(
            self.playback_context,
            PlaybackContext::Radio { .. } | PlaybackContext::MyVibe { .. }
        )
    }

    /// Play a track with a queue, optionally preserving the existing queue.
    /// Shuffling draws from the caller's `0..upper_bound` sampler.
    pub fn play_track(
        &mut self,
        track: Track,
        queue: Option<Vec<Track>>,
        context: Option<PlaybackContext>,
        queue_index: Option<usize>,
        preserve_queue: bool,
        mut draw_index: impl FnMut(usize) -> usize,
    ) {
        self.session_id += 1;
        self.radio_wave_id = Some(format!("wave-{}", self.session_id));

        if let Some(ctx) = context {
            self.playback_context = ctx;
        }

        let next_queue = queue.unwrap_or_else(|| vec![track.clone()]);
        let next_index = queue_index
            .map(|i| i.min(next_queue.len().saturating_sub(1)))
            .unwrap_or_else(|| {
                next_queue
                    .iter()
                    .position(|t| t.id == track.id)
                    .unwrap_or(0)
            });

        let is_selecting_from_current_queue = preserve_queue
            || (queue_index.is_some()
                && !self.queue.is_empty()
                && self.queue.len() == next_queue.len()
                && self
                    .queue
                    .get(queue_index.unwrap_or(0))
                    .map(|t| t.id == track.id)
                    .unwrap_or(false));

        if !is_selecting_from_current_queue {
            self.master_playlist = next_queue.clone();
        }

        let mut final_queue = next_queue;
        let mut final_index = next_index;

        if !is_selecting_from_current_queue && self.shuffle && final_queue.len() > 1 {
            let selected = final_queue.get(final_index).unwrap_or(&track).clone();
            let previous: Vec<Track> = final_queue.drain(..final_index).collect();
            let others: Vec<Track> = final_queue.drain(..).collect();
            self.original_upcoming = others.clone();
            let mut shuffled = others;
            shuffle(&mut shuffled, &mut draw_index);
            final_index = previous.len();
            final_queue = [previous, vec![selected], shuffled].concat();
        } else if !is_selecting_from_current_queue {
            self.original_upcoming.clear();
        }

        self.queue = final_queue;
        self.current_index = final_index as i32;
    }

    pub fn skip_next(&mut self, is_auto_end: bool) -> Option<Track> {
        let radio = self.is_radio_context();
        let next = next_queue_index(
            self.queue.len(),
            self.current_index.max(0) as usize,
            self.repeat,
            radio,
            is_auto_end,
        );

        if next.is_none() && radio {
            // Radio refill would happen here via external provider.
            // For the prototype, just signal end.
        }

        match next {
            Some(idx) => {
                self.session_id += 1;
                if let Some(track) = self.queue.get(idx) {
                    self.current_index = idx as i32;
                    Some(track.clone())
                } else {
                    None
                }
            }
            None => {
                self.current_index = -1;
                None
            }
        }
    }

    pub fn skip_previous(&mut self, force_track_change: bool) -> Option<Track> {
        let position_ms = 0; // prototype: caller provides real position
        let prev = previous_queue_index(
            self.queue.len(),
            self.current_index.max(0) as usize,
            self.repeat,
            self.is_radio_context(),
            position_ms,
            force_track_change,
        );
        match prev {
            Some(idx) => {
                self.session_id += 1;
                if let Some(track) = self.queue.get(idx) {
                    self.current_index = idx as i32;
                    Some(track.clone())
                } else {
                    None
                }
            }
            None => None,
        }
    }

    pub fn set_repeat(&mut self, mode: RepeatMode) {
        self.repeat = mode;
    }

    pub fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
    }

    pub fn add_to_queue(&mut self, track: Track) {
        let insert_at = (self.current_index.max(0) + 1) as usize;
        let mut new_queue = self.queue.clone();
        new_queue.insert(insert_at, track);
        self.queue = new_queue;
    }

    pub fn reorder_queue(&mut self, from: usize, to: usize) {
        if from >= self.queue.len() || to >= self.queue.len() || from == to {
            return;
        }
        let mut new_queue = self.queue.clone();
        let item = new_queue.remove(from);
        new_queue.insert(to, item);
        self.queue = new_queue;
        if !self.shuffle {
            self.master_playlist = self.queue.clone();
        }
        if let Some(new_cursor) = queue_cursor_after_move(
            self.queue.len(),
            self.current_index.max(0) as usize,
            from,
            to,
        ) {
            self.current_index = new_cursor as i32;
        }
    }

    pub fn snapshot_queue(&self) -> Vec<Track> {
        self.queue.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: id.to_string(),
            title: format!("Track {}", id),
            artists: "Artist".to_string(),
            cover_url: "".to_string(),
            duration_ms: 200_000,
            play_count: 0,
            ..Default::default()
        }
    }

    #[test]
    fn play_and_skip_next() {
        let mut qm = QueueManager::new();
        qm.play_track(
            track("a"),
            Some(vec![track("a"), track("b"), track("c")]),
            None,
            None,
            false,
            |_| 0,
        );
        assert_eq!(qm.current_index, 0);
        let next = qm.skip_next(false).unwrap();
        assert_eq!(next.id, "b");
        assert_eq!(qm.current_index, 1);
    }

    #[test]
    fn repeat_all_wraps() {
        let mut qm = QueueManager::new();
        qm.set_repeat(RepeatMode::All);
        qm.play_track(
            track("a"),
            Some(vec![track("a"), track("b")]),
            None,
            None,
            false,
            |_| 0,
        );
        qm.current_index = 1;
        let next = qm.skip_next(false).unwrap();
        assert_eq!(next.id, "a");
    }

    #[test]
    fn reorder_updates_cursor() {
        let mut qm = QueueManager::new();
        qm.play_track(
            track("a"),
            Some(vec![track("a"), track("b"), track("c")]),
            None,
            None,
            false,
            |_| 0,
        );
        qm.reorder_queue(0, 2);
        // 'a' moved from 0 to 2 and the cursor followed it to 2.
        assert_eq!(qm.current_index, 2);
    }
}
