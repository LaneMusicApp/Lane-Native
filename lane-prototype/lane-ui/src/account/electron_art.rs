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
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct Export {
    owner: String,
    lane_playlist_covers_v1: HashMap<String, String>,
    lane_imported_playlists_v1: HashMap<String, Entry>,
    #[serde(rename = "liner:playlist-covers-v2")]
    previews: HashMap<String, Entry>,
}

pub(super) type Artwork = HashMap<String, (String, Option<String>, Vec<String>)>;

fn valid(url: &str) -> bool {
    (url.len() <= 250_000 && ["data:image/jpeg;base64,", "data:image/png;base64,", "data:image/webp;base64,"]
        .iter().any(|prefix| url.starts_with(prefix)))
        || (url.len() <= 2048 && url.starts_with("https://") && !url.contains(char::is_whitespace))
}

fn select(export: Export, owner: &str, playlists: &[UserPlaylist]) -> Artwork {
    if owner.is_empty() || export.owner != owner { return Artwork::new(); }
    let mut result = Artwork::new();
    for p in playlists {
        if p.title == super::LOCAL_LIKES_TITLE || p.id.is_empty() { continue; }
        let desc = p.description.as_deref().unwrap_or_default();
        let custom = export.lane_playlist_covers_v1.get(&p.id).filter(|s| valid(s));
        let imported = export.lane_imported_playlists_v1.get(&p.id)
            .and_then(|e| e.cover_url.as_ref()).filter(|s| valid(s));
        let mut urls = Vec::new();
        let mut image = custom;
        if super::playlist_cover(desc).is_none() {
            image = image.or(imported);
            if let Some(e) = export.previews.get(&p.id)
                && !p.updated_at.is_empty() && p.updated_at == e.updated_at {
                urls.extend(e.cover_urls.iter().filter(|s| valid(s)).take(4).cloned());
            }
        }
        if image.is_some() || !urls.is_empty() {
            result.insert(p.id.clone(), (p.updated_at.clone(), image.cloned(), urls));
        }
    }
    result
}

#[test]
fn limits_local_art_to_confirmed_owner_and_current_playlists() {
    let export = || serde_json::from_value(serde_json::json!({
        "owner":"fixture:a",
        "lane_playlist_covers_v1":{"p":"data:image/png;base64,AAAA","missing":"https://example.invalid/a"},
        "lane_imported_playlists_v1":{"p":{"coverUrl":"https://example.invalid/b"}},
        "liner:playlist-covers-v2":{"p":{"updatedAt":"today","coverUrls":["file:///private","https://example.invalid/c"]}}
    })).unwrap();
    let mut lists = vec![UserPlaylist {
        id: "p".into(), title: "Test".into(), is_public: false, created_at: String::new(),
        updated_at: "today".into(), revision: 1., description: None, owner_id: None, owner: None,
    }];
    assert!(select(export(), "fixture:b", &lists).is_empty());
    let selected = select(export(), "fixture:a", &lists);
    assert_eq!(selected.len(), 1);
    assert_eq!(selected["p"].1.as_deref(), Some("data:image/png;base64,AAAA"));
    assert_eq!(selected["p"].2, ["https://example.invalid/c"]);
    lists[0].updated_at = "tomorrow".into();
    assert!(select(export(), "fixture:a", &lists)["p"].2.is_empty());
}

pub(super) fn read(owner: &str, playlists: &[UserPlaylist]) -> Artwork {
    let Some(path) = std::env::var_os("LANE_ELECTRON_ARTWORK") else { return Artwork::new() };
    let Ok(file) = std::fs::File::open(path) else { return Artwork::new() };
    const LIMIT: u64 = 16 * 1024 * 1024;
    if !file.metadata().is_ok_and(|m| m.is_file() && m.len() <= LIMIT) { return Artwork::new(); }
    serde_json::from_reader(file.take(LIMIT)).map(|export| select(export, owner, playlists)).unwrap_or_default()
}
