use lane_core::{
    client_track::{Track, TrackDate},
    library::{LikedLibrary, LikedSnapshot, PageResult, merge_liked},
};
use serde_json::{from_value, json};

fn track(id: &str, title: &str) -> Track {
    from_value(json!({
        "id": id, "title": title, "artists": "", "coverUrl": "", "durationMs": 9000, "playCount": 0
    }))
    .unwrap()
}

fn entry(id: &str, title: &str) -> (Track, TrackDate) {
    (track(id, title), TrackDate::Text("2026-12-06".into()))
}

#[test]
fn replaces_completed_snapshot_only_at_end_and_fills_missing_metadata() {
    let mut library = LikedLibrary::default();
    library.set_owner("legacy:owner".into());
    let token = library.begin_refresh(Some("new".into()));
    assert!(library.restore(
        token,
        from_value(json!({"tracks": [track("b", "Known title")]})).unwrap()
    ));
    assert_eq!(
        library.push_page(
            token,
            None,
            Some("next".into()),
            [entry("a", "A"), entry("a", "duplicate")]
        ),
        PageResult::Progress,
    );
    assert_eq!(library.visible()[0].id, "b");
    assert_eq!(
        library.push_page(
            token,
            Some("next"),
            None,
            [entry("a", "duplicate"), entry("b", "")]
        ),
        PageResult::Complete,
    );
    let snapshot = library.snapshot().unwrap();
    assert_eq!(snapshot.revision(), Some("new"));
    let ids: Vec<_> = snapshot
        .tracks()
        .iter()
        .map(|track| track.id.as_str())
        .collect();
    assert_eq!(ids, ["a", "b"]);
    assert_eq!(snapshot.tracks()[1].title, "Known title");
    assert_eq!(
        snapshot.tracks()[1].liked_at,
        Some(TrackDate::Text("2026-12-06".into()))
    );
}

#[test]
fn progressive_results_and_disk_reads_are_scoped_to_account_and_cursor() {
    let mut library = LikedLibrary::default();
    library.set_owner("legacy:one".into());
    let first = library.begin_refresh(None);
    assert_eq!(
        library.push_page(first, None, Some("next".into()), [entry("a", "A")]),
        PageResult::Progress
    );
    assert_eq!(library.visible()[0].id, "a");
    assert_eq!(
        library.push_page(first, None, None, []),
        PageResult::CursorMismatch
    );
    library.set_owner("hyprr:two".into());
    assert!(library.visible().is_empty());
    let second = library.begin_refresh(None);
    assert!(!library.restore(first, LikedSnapshot::Legacy(Vec::new())));
    assert_eq!(
        library.push_page(first, Some("next"), None, []),
        PageResult::Stale
    );
    assert_eq!(
        library.push_page(second, None, Some("next".into()), [entry("b", "B")]),
        PageResult::Progress
    );
    assert_eq!(
        library.push_page(second, Some("next"), Some("next".into()), []),
        PageResult::RepeatedCursor
    );
    assert!(library.visible().is_empty());
}

#[test]
fn this_device_and_remote_uploads_take_precedence_without_copying_metadata() {
    let local = [track("a", "local")];
    let remote = [track("a", "duplicate"), track("b", "remote")];
    let catalog: LikedSnapshot =
        from_value(json!([track("b", "duplicate"), track("c", "catalog")])).unwrap();
    let view = merge_liked(&local, &remote, catalog.tracks());
    assert_eq!(
        view.iter()
            .map(|track| track.title.as_str())
            .collect::<Vec<_>>(),
        ["local", "remote", "catalog"]
    );
    assert!(std::ptr::eq(view[0], &local[0]));
}

#[test]
fn confirmed_writes_keep_unrelated_likes_and_force_the_next_reconciliation() {
    let mut library = LikedLibrary::default();
    library.set_owner("hyprr:account".into());
    let token = library.begin_refresh(Some("old".into()));
    assert_eq!(
        library.push_page(token, None, None, [entry("existing", "Existing")]),
        PageResult::Complete,
    );
    let (new, date) = entry("new", "New");
    library.confirm_like(new.clone(), Some(date.clone()));
    library.confirm_like(new.clone(), Some(date));
    assert_eq!(library.snapshot().unwrap().revision(), None);
    assert_eq!(
        library
            .visible()
            .iter()
            .map(|track| track.id.as_str())
            .collect::<Vec<_>>(),
        ["new", "existing"],
    );
    library.confirm_like(new, None);
    assert_eq!(library.visible().len(), 1);
    assert_eq!(library.visible()[0].id, "existing");
}
