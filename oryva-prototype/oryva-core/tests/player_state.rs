use oryva_core::{
    playback_queue::{PlayOptions, PlaybackAction},
    player_state::{PlaybackMode, PlayerEffect, PlayerState, SavedPlayer, Status},
};
use serde_json::{from_value, json};

fn track() -> serde_json::Value {
    json!({ "id": "t", "title": "Title", "artists": "", "coverUrl": "", "durationMs": 9000, "playCount": 0 })
}

#[test]
fn hydrates_legacy_player_session_paused_without_losing_cursor_or_preferences() {
    assert!(!PlayerState::default().preferences.is_pitch_linked);
    let restored: SavedPlayer = from_value(json!({
        "currentTrack": track(), "queue": [track()], "currentIndex": 0, "repeat": "one",
        "positionMs": 4300.5, "durationMs": 9000, "playbackMode": "hls", "volume": 0.4,
        "audioOutputId": "output", "autoplaySimilar": false
    }))
    .unwrap();
    let mut player = PlayerState::restore(restored);
    assert_eq!(player.status, Status::Paused);
    assert_eq!(player.queue().cursor(), 0);
    assert_eq!(player.playback_mode, Some(PlaybackMode::Hls));
    assert_eq!(player.position_ms, 4300.5);
    assert_eq!(player.preferences.volume, 0.4);
    assert_eq!(player.preferences.volume_shortcut_step, 5);
    assert!(player.preferences.volume_shortcut_repeats);
    assert!(player.preferences.overlay_shortcuts.is_empty());
    assert_eq!(player.preferences.audio_output_id, "output");
    assert!(player.preferences.is_pitch_linked);
    assert!(!player.preferences.autoplay_similar);
    assert!(matches!(
        player.resume(false),
        PlayerEffect::Load {
            position_ms: 4300.5,
            ..
        }
    ));
    assert!(
        !from_value::<SavedPlayer>(json!({"isPitchLinked": false}))
            .unwrap()
            .preferences
            .is_pitch_linked
    );
}

#[test]
fn empty_start_discards_the_queue_without_discarding_preferences() {
    let restored = from_value(json!({
        "defaultPlaybackContext": "empty", "queue": [track()], "currentTrack": track(),
        "currentIndex": 0, "repeat": "one", "shuffle": true,
        "positionMs": 4000, "durationMs": 9000, "playbackMode": "hls", "volume": 0.4,
        "themePreset": "violet", "rememberLibraryLayout": true, "libraryListLayout": true
    })).unwrap();
    let player = PlayerState::restore(restored);
    assert_eq!(player.status, Status::Idle);
    assert!(player.queue().entries().is_empty());
    assert!(player.queue().current().is_none());
    assert_eq!(player.queue().repeat(), oryva_core::models::RepeatMode::One);
    assert!(player.queue().is_shuffled());
    assert_eq!(player.position_ms, 0.0);
    assert_eq!(player.duration_ms, 0.0);
    assert_eq!(player.playback_mode, None);
    assert_eq!(player.preferences.volume, 0.4);
    assert_eq!(player.preferences.theme_preset, "violet");
    assert!(player.preferences.remember_library_layout && player.preferences.library_list_layout);
}

#[test]
fn queue_actions_drive_timeline_and_ignore_status_updates_from_a_prior_track() {
    let mut player = PlayerState::default();
    let PlayerEffect::Load { session, .. } = player.edit_queue(250.0, |queue| {
        queue.play_track(
            from_value(track()).unwrap(),
            Vec::new(),
            PlayOptions::default(),
            |_| 0,
        );
        PlaybackAction::Play
    }) else {
        panic!("expected load");
    };

    assert_eq!(player.position_ms, 250.0);
    assert_eq!(player.duration_ms, 9000.0);
    assert_eq!(player.status, Status::Loading);
    assert!(matches!(player.pause(None), PlayerEffect::CancelLoad));
    assert!(matches!(player.seek(9001.0), PlayerEffect::Seek(9000.0)));
    assert!(matches!(
        player.edit_queue(0.0, |queue| queue.skip_previous(3000.5, false)),
        PlayerEffect::Seek(0.0)
    ));
    assert!(matches!(
        player.edit_queue(0.0, |queue| queue.skip_next(false, false)),
        PlayerEffect::Pause
    ));
    assert_eq!(player.status, Status::Idle);
    assert_eq!(player.duration_ms, 0.0);
    assert_eq!(player.queue().entries().len(), 1);
    assert!(matches!(player.stop_and_clear(), PlayerEffect::Stop));
    assert!(!player.update_from_audio(session, Status::Playing, None));
    assert!(player.queue().entries().is_empty());
}
