use std::{
    path::PathBuf,
    sync::mpsc::{self, Receiver, TryRecvError},
};

use eframe::egui::Context;
use lane_core::{
    catalog::{DetailKind, Details, SearchResult},
    client_track::Track,
};
use lane_platform::{
    catalog::{Catalog, PublicProfile},
    local_media,
};

pub struct Job<T>(Receiver<Result<T, String>>);

impl<T: Send + 'static> Job<T> {
    pub fn run(ctx: &Context, task: impl FnOnce() -> Result<T, String> + Send + 'static) -> Self {
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        let _ = std::thread::Builder::new()
            .name("lane-egui-content".into())
            .spawn(move || {
                let _ = send.send(task());
                ctx.request_repaint();
            });
        Self(receive)
    }

    pub fn poll(&self) -> Option<Result<T, String>> {
        match self.0.try_recv() {
            Ok(value) => Some(value),
            Err(TryRecvError::Disconnected) => Some(Err("The background task stopped.".into())),
            Err(TryRecvError::Empty) => None,
        }
    }
}

#[derive(Default)]
pub struct Detail {
    pub title: String,
    pub subtitle: String,
    pub description: String,
    pub tracks: Vec<Track>,
    pub related: Vec<SearchResult>,
}

pub fn chart() -> Result<Vec<Track>, String> {
    Catalog::new()?
        .popular()
        .map_err(|_| "Could not load the Lane chart.".into())
}

fn public_playlist_id(id: &str) -> bool {
    id.starts_with("pl-")
        || id.starts_with("share:")
        || (id.len() == 36
            && id
                .bytes()
                .all(|byte| byte.is_ascii_hexdigit() || byte == b'-'))
}

pub fn collection_name(item: &SearchResult) -> &str {
    match item {
        SearchResult::Artist(artist) => &artist.name,
        SearchResult::Album(album) => &album.title,
        SearchResult::Playlist(playlist) => &playlist.title,
        SearchResult::Track { track, .. } => &track.title,
    }
}

pub fn collection(item: SearchResult) -> Result<Detail, String> {
    let mut detail = Detail {
        title: collection_name(&item).into(),
        ..Detail::default()
    };
    let (kind, mut id) = match item {
        SearchResult::Artist(artist) => (DetailKind::Artist, artist.id),
        SearchResult::Album(album) => (DetailKind::Album, album.id),
        SearchResult::Playlist(playlist) => (DetailKind::Playlist, playlist.id),
        SearchResult::Track { track, .. } => {
            detail.tracks.push(Track::from(track));
            return Ok(detail);
        }
    };
    let catalog = Catalog::new()?;
    if id.starts_with("au_user_") || id.starts_with("au_playlist_") {
        (detail.tracks, detail.related) = catalog.audius_collection(kind, &id)?;
        return Ok(detail);
    }
    if kind == DetailKind::Playlist && public_playlist_id(&id) {
        let playlist = catalog.public_playlist(&id)?;
        detail.title = playlist.playlist.title;
        detail.description = lane_platform::account::playlist_description(
            playlist.playlist.description.as_deref().unwrap_or_default(),
        );
        detail.tracks = playlist
            .items
            .into_iter()
            .map(|item| item.track.into())
            .collect();
        return Ok(detail);
    }
    if kind == DetailKind::Artist && id.is_empty() {
        id = catalog
            .artist_id_by_name(&detail.title)?
            .ok_or("Artist unavailable.")?;
    }
    let (description, tracks) = match catalog.details(kind, &id)? {
        Details::Album(album) => {
            detail.title = album.album.title;
            detail.subtitle = album
                .album
                .artists
                .into_iter()
                .map(|artist| artist.name)
                .collect::<Vec<_>>()
                .join(", ");
            (None, album.tracks)
        }
        Details::Artist(artist) => {
            detail.title = artist.artist.name;
            detail.subtitle = artist.monthly_listeners.unwrap_or_default();
            detail.related = artist
                .albums
                .into_iter()
                .chain(artist.singles)
                .map(|release| {
                    SearchResult::Album(lane_core::catalog::Album {
                        id: release.id,
                        title: release.title,
                        year: release.year,
                        cover: release.cover,
                        artists: Vec::new(),
                    })
                })
                .collect();
            (artist.bio, artist.tracks)
        }
        Details::Playlist(playlist) => {
            detail.title = playlist.playlist.title;
            detail.subtitle = playlist.playlist.author.unwrap_or_default();
            (playlist.description, playlist.tracks)
        }
    };
    detail.description = description.unwrap_or_default();
    detail.tracks = tracks
        .into_iter()
        .map(|track| catalog.lane_track(track.track))
        .collect();
    Ok(detail)
}

pub fn profile(profile: PublicProfile) -> Result<Detail, String> {
    let profile = Catalog::new()?
        .public_profile(&profile.username, &profile.backend, true)?
        .ok_or("Profile unavailable.")?;
    let tracks = profile.tracks();
    Ok(Detail {
        title: if profile.display_name.is_empty() {
            profile.username.clone()
        } else {
            profile.display_name
        },
        subtitle: format!("@{}", profile.username),
        description: profile.bio,
        tracks,
        related: Vec::new(),
    })
}

pub fn media_root() -> Option<PathBuf> {
    // Keep both native frontends on the same device-local audio collection.
    lane_platform::local_media::native_profile_dir()
        .ok()
        .map(|root| root.join("local-media"))
}

pub struct Media {
    pub tracks: Vec<Track>,
    pub warning: Option<String>,
}

pub fn media_list(root: PathBuf, import: bool) -> Result<Media, String> {
    let mut failures = 0;
    if import
        && let Some(paths) = rfd::FileDialog::new()
            .add_filter("Audio files", local_media::EXTENSIONS)
            .pick_files()
    {
        for path in paths {
            if local_media::import(&root, &path).is_err() {
                failures += 1;
            }
        }
    }
    let warning = (failures > 0).then(|| {
        if failures == 1 {
            "Could not import one audio file.".into()
        } else {
            format!("Could not import {failures} audio files.")
        }
    });
    let tracks = local_media::records(&root)
        .into_iter()
        .map(|record| record.track)
        .collect();
    Ok(Media { tracks, warning })
}
