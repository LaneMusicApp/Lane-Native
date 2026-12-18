//! Unit tests for oryva-core business logic.

use super::*;

#[test]
fn track_serialization_roundtrip() {
    let track = Track {
        id: "track-1".into(),
        title: "Song Title".into(),
        artists: "Artist Name".into(),
        cover_url: "https://example.com/cover.jpg".into(),
        duration_ms: 240_000,
        play_count: 42,
        recommended: true,
        ..Default::default()
    };
    let json = serde_json::to_string(&track).unwrap();
    let back: Track = serde_json::from_str(&json).unwrap();
    assert_eq!(track, back);
}

#[test]
fn player_state_default_is_idle() {
    let state = PlayerState::default();
    matches!(state.status, PlayerStatus::Idle);
    assert_eq!(state.current_index, -1);
    assert_eq!(state.volume, 1.0);
}

#[test]
fn repeat_mode_serialization() {
    let modes = [RepeatMode::Off, RepeatMode::All, RepeatMode::One];
    for m in modes {
        let json = serde_json::to_string(&m).unwrap();
        let back: RepeatMode = serde_json::from_str(&json).unwrap();
        assert_eq!(m, back);
    }
}
