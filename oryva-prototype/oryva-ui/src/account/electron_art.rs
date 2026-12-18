//! Read-only, opt-in artwork migration. Never open Chromium's live databases
//! or copy local-only images to playlist descriptions, pins or share links.
use super::UserPlaylist;
use serde::Deserialize;
use std::{collections::HashMap, io::Read};

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
struct Entry {
    cover_url: Option<String>,
    cover_urls: Vec<String>,
    updated_at: String,
    track_count: Option<i32>,
    source: Option<String>,
    source_url: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Export {
    owner: String,
    #[serde(alias = "lane_playlist_covers_v1")]
    oryva_playlist_covers_v1: HashMap<String, String>,
    #[serde(alias = "lane_imported_playlists_v1")]
    oryva_imported_playlists_v1: HashMap<String, Entry>,
    #[serde(rename = "liner:playlist-covers-v2")]
    previews: HashMap<String, Entry>,
}

pub(super) struct Selected {
    pub updated: String,
    pub image: Option<String>,
    pub urls: Vec<String>,
    pub count: Option<i32>,
    pub spotify: bool,
    pub spotify_likes: bool,
}

pub(super) type Artwork = HashMap<String, Selected>;

fn valid(url: &str) -> bool {
    (url.len() <= 250_000 && ["data:image/jpeg;base64,", "data:image/png;base64,", "data:image/webp;base64,"]
        .iter().any(|prefix| url.starts_with(prefix)))
        || (url.len() <= 2048 && url.starts_with("https://") && !url.contains(char::is_whitespace))
}

fn select(export: Export, owner: &str, playlists: &[UserPlaylist]) -> Artwork {
    if owner.is_empty() || export.owner != owner { return Artwork::new(); }
    let mut result = Artwork::new();
    for p in playlists {
        if super::is_local_likes(&p.title) || p.id.is_empty() { continue; }
        let desc = p.description.as_deref().unwrap_or_default();
        let custom = export.oryva_playlist_covers_v1.get(&p.id).filter(|s| valid(s));
        let metadata = export.oryva_imported_playlists_v1.get(&p.id);
        let spotify = metadata.and_then(|m| m.source.as_deref()) == Some("spotify");
        // Retain only the priority flag, never the imported URL or query.
        let spotify_likes = spotify && metadata.and_then(|m| m.source_url.as_deref()).is_some_and(|url| {
            url.split(['?', '#']).next().unwrap_or_default().trim_end_matches('/')
                .to_ascii_lowercase().ends_with("/collection/tracks")
        });
        let imported = metadata.and_then(|e| e.cover_url.as_ref()).filter(|s| valid(s));
        let image = custom.or_else(|| imported.filter(|_| super::playlist_cover(desc).is_none()));
        let preview = export.previews.get(&p.id)
            .filter(|e| !p.updated_at.is_empty() && p.updated_at == e.updated_at);
        let urls: Vec<_> = preview.into_iter().flat_map(|e| &e.cover_urls)
            .filter(|s| valid(s)).take(4).cloned().collect();
        let count = preview.and_then(|e| e.track_count).filter(|n| *n >= 0);
        if image.is_some() || !urls.is_empty() || count.is_some() || spotify {
            result.insert(p.id.clone(), Selected {
                updated: p.updated_at.clone(), image: image.cloned(), urls, count, spotify, spotify_likes,
            });
        }
    }
    result
}

#[test]
fn limits_local_art_to_confirmed_owner_and_current_playlists() {
    let export = || serde_json::from_value(serde_json::json!({
        "owner":"fixture:a",
        "oryva_playlist_covers_v1":{"p":"data:image/png;base64,AAAA","missing":"https://example.invalid/a"},
        "oryva_imported_playlists_v1":{"p":{"source":"spotify","coverUrl":"https://example.invalid/b",
            "sourceUrl":"https://example.invalid/collection/tracks/?fixture=1"}},
        "liner:playlist-covers-v2":{"p":{"updatedAt":"today","trackCount":27,"coverUrls":["file:///private","https://example.invalid/c"]}}
    })).unwrap();
    let mut lists = vec![UserPlaylist {
        id: "p".into(), title: "Test".into(), is_public: false, created_at: String::new(),
        updated_at: "today".into(), revision: 1., description: None, owner_id: None, owner: None,
    }];
    assert!(select(export(), "fixture:b", &lists).is_empty());
    let selected = select(export(), "fixture:a", &lists);
    assert_eq!(selected.len(), 1);
    assert_eq!(selected["p"].image.as_deref(), Some("data:image/png;base64,AAAA"));
    assert!(selected["p"].spotify);
    assert!(selected["p"].spotify_likes);
    assert_eq!(selected["p"].urls, ["https://example.invalid/c"]);
    assert_eq!(selected["p"].count, Some(27));
    lists[0].updated_at = "tomorrow".into();
    let stale = select(export(), "fixture:a", &lists);
    assert!(stale["p"].urls.is_empty());
    assert_eq!(stale["p"].count, None);
}

pub(super) fn read(owner: &str, playlists: &[UserPlaylist]) -> Artwork {
    let Some(path) = std::env::var_os("ORYVA_ELECTRON_ARTWORK") else { return Artwork::new() };
    let Ok(file) = std::fs::File::open(path) else { return Artwork::new() };
    const LIMIT: u64 = 16 * 1024 * 1024;
    if !file.metadata().is_ok_and(|m| m.is_file() && m.len() <= LIMIT) { return Artwork::new(); }
    serde_json::from_reader(file.take(LIMIT)).map(|export| select(export, owner, playlists)).unwrap_or_default()
}
