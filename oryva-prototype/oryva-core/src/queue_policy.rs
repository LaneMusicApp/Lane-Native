//! Platform-independent queue decisions matching `queuePolicy.ts`.
//! The signed cursor preserves `-1` (no selection).

use crate::models::RepeatMode;
use oryva_queue as lq;

const RESTART: i32 = -2;
const INVALID_MOVE: i32 = i32::MIN;

fn repeat_code(repeat: RepeatMode) -> i32 {
    match repeat {
        RepeatMode::Off => 0,
        RepeatMode::All => 1,
        RepeatMode::One => 2,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Previous {
    NoTrack,
    Restart,
    Track(i32),
}

pub fn next_index(
    size: i32,
    current: i32,
    repeat: RepeatMode,
    radio: bool,
    auto_end: bool,
) -> Option<i32> {
    let index = lq::next_index(size, current, repeat_code(repeat), radio, auto_end);
    (index >= 0).then_some(index)
}

pub fn previous_index(
    size: i32,
    current: i32,
    repeat: RepeatMode,
    radio: bool,
    position_ms: f64,
    force_track_change: bool,
) -> Previous {
    match lq::previous_index(
        size,
        current,
        repeat_code(repeat),
        radio,
        position_ms,
        force_track_change,
    ) {
        RESTART => Previous::Restart,
        index if index >= 0 => Previous::Track(index),
        _ => Previous::NoTrack,
    }
}

pub fn next_repeat_mode(repeat: RepeatMode, radio: bool) -> RepeatMode {
    match lq::next_repeat_mode(repeat_code(repeat), radio) {
        1 => RepeatMode::All,
        2 => RepeatMode::One,
        _ => RepeatMode::Off,
    }
}

pub fn needs_radio_refill(size: i32, current: i32, threshold: i32) -> bool {
    lq::should_refill_radio(size, current, threshold)
}

pub fn cursor_after_move(size: i32, current: i32, from: i32, to: i32) -> Option<i32> {
    let index = lq::cursor_after_move(size, current, from, to);
    (index != INVALID_MOVE).then_some(index)
}
