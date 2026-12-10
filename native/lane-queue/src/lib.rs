const NO_TRACK: i32 = -1;
const SEEK_TO_START: i32 = -2;
const INVALID_MOVE: i32 = i32::MIN;
const REPEAT_OFF: i32 = 0;
const REPEAT_ALL: i32 = 1;
const REPEAT_ONE: i32 = 2;

#[unsafe(no_mangle)]
pub extern "C" fn next_index(
    size: i32,
    current: i32,
    repeat: i32,
    radio: bool,
    auto_end: bool,
) -> i32 {
    if size == 0 || current < 0 {
        return NO_TRACK;
    }
    // Repeat-one is implemented by the media element's native loop. If the
    // element does emit `ended` (e.g. a source swap), don't advance the queue.
    if auto_end && repeat == REPEAT_ONE {
        return current;
    }
    if current < size - 1 {
        return current + 1;
    }
    if !radio && (repeat == REPEAT_ALL || repeat == REPEAT_ONE) {
        return 0;
    }
    NO_TRACK
}

#[unsafe(no_mangle)]
pub extern "C" fn previous_index(
    size: i32,
    current: i32,
    repeat: i32,
    radio: bool,
    position_ms: f64,
    force_track_change: bool,
) -> i32 {
    if size == 0 {
        return NO_TRACK;
    }
    if !force_track_change && position_ms > 3000.0 {
        return SEEK_TO_START;
    }
    if current > 0 {
        return current - 1;
    }
    if repeat == REPEAT_ALL && !radio {
        return size - 1;
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn next_repeat_mode(repeat: i32, radio: bool) -> i32 {
    match (repeat, radio) {
        (REPEAT_OFF, true) | (REPEAT_ALL, false) => REPEAT_ONE,
        (REPEAT_OFF, false) => REPEAT_ALL,
        _ => REPEAT_OFF,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn should_refill_radio(size: i32, current: i32, threshold: i32) -> bool {
    current >= 0 && size - 1 - current <= threshold
}

#[unsafe(no_mangle)]
pub extern "C" fn cursor_after_move(size: i32, cursor: i32, from: i32, to: i32) -> i32 {
    if !(0..size).contains(&from) || !(0..size).contains(&to) || from == to {
        return INVALID_MOVE;
    }
    if cursor == from {
        return to;
    }
    if from < cursor && to >= cursor {
        return cursor - 1;
    }
    if from > cursor && to <= cursor {
        return cursor + 1;
    }
    cursor
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn advance_respects_repeat_and_radio() {
        assert_eq!(next_index(3, -1, REPEAT_ALL, false, false), NO_TRACK);
        assert_eq!(next_index(0, 0, REPEAT_ONE, false, true), NO_TRACK);
        assert_eq!(next_index(3, 0, REPEAT_ONE, true, true), 0);
        assert_eq!(next_index(3, 0, REPEAT_ONE, true, false), 1);
        assert_eq!(next_index(3, 2, REPEAT_OFF, false, false), NO_TRACK);
        assert_eq!(next_index(3, 2, REPEAT_ALL, true, false), NO_TRACK);
        assert_eq!(next_index(3, 2, REPEAT_ALL, false, false), 0);
        assert_eq!(next_index(3, 2, REPEAT_ONE, false, false), 0);
    }

    #[test]
    fn previous_preserves_restart_threshold_and_wrapping() {
        assert_eq!(
            previous_index(0, -1, REPEAT_ALL, false, 3001.0, false),
            NO_TRACK
        );
        assert_eq!(
            previous_index(3, 1, REPEAT_OFF, false, 3000.1, false),
            SEEK_TO_START
        );
        assert_eq!(previous_index(3, 1, REPEAT_OFF, false, 3001.0, true), 0);
        assert_eq!(previous_index(3, 2, REPEAT_ALL, false, 3000.0, false), 1);
        assert_eq!(previous_index(3, 0, REPEAT_ALL, false, 3000.0, false), 2);
        assert_eq!(previous_index(3, 0, REPEAT_ALL, true, 3000.0, false), 0);
        assert_eq!(previous_index(3, -1, REPEAT_ONE, false, 0.0, false), 0);
    }

    #[test]
    fn move_tracks_preserves_the_playing_occurrence() {
        assert_eq!(cursor_after_move(5, 2, 2, 4), 4);
        assert_eq!(cursor_after_move(5, 2, 0, 3), 1);
        assert_eq!(cursor_after_move(5, 2, 4, 2), 3);
        assert_eq!(cursor_after_move(5, 2, 3, 4), 2);
        assert_eq!(cursor_after_move(5, -1, 0, 4), -1);
        assert_eq!(cursor_after_move(5, 0, 0, 5), INVALID_MOVE);
        assert_eq!(cursor_after_move(5, 0, 0, 0), INVALID_MOVE);
    }

    #[test]
    fn radio_never_uses_repeat_all_and_refills_at_the_threshold() {
        assert_eq!(next_repeat_mode(REPEAT_OFF, false), REPEAT_ALL);
        assert_eq!(next_repeat_mode(REPEAT_ALL, false), REPEAT_ONE);
        assert_eq!(next_repeat_mode(REPEAT_ONE, false), REPEAT_OFF);
        assert_eq!(next_repeat_mode(REPEAT_OFF, true), REPEAT_ONE);
        assert_eq!(next_repeat_mode(REPEAT_ALL, true), REPEAT_OFF);
        assert_eq!(next_repeat_mode(REPEAT_ONE, true), REPEAT_OFF);
        assert!(!should_refill_radio(16, -1, 15));
        assert!(!should_refill_radio(17, 0, 15));
        assert!(should_refill_radio(17, 1, 15));
    }
}
