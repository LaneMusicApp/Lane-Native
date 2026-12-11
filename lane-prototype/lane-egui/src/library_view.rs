use std::sync::Arc;

use eframe::egui::{self, RichText};
use lane_core::client_track::Track;

use crate::account_view::AccountView;

pub(crate) enum LibraryAction {
    Play(Vec<Track>, usize),
}

#[derive(Default)]
enum Tab {
    #[default]
    Likes,
    Playlists,
    Playlist(String),
}

#[derive(Default)]
pub(crate) struct LibraryView {
    tab: Tab,
}

impl LibraryView {
    pub(crate) fn show_account(
        &mut self,
        ui: &mut egui::Ui,
        account: &mut AccountView,
    ) -> Option<LibraryAction> {
        account.user()?;
        ui.horizontal(|ui| {
            if ui
                .selectable_label(matches!(self.tab, Tab::Likes), "Liked Songs")
                .clicked()
            {
                self.tab = Tab::Likes;
            }
            if ui
                .selectable_label(!matches!(self.tab, Tab::Likes), "Playlists")
                .clicked()
            {
                self.tab = Tab::Playlists;
            }
        });
        ui.add_space(8.0);

        match &self.tab {
            Tab::Likes => match account.likes() {
                Some(Ok(tracks)) => track_rows(ui, tracks, "liked-songs", "No liked songs yet."),
                Some(Err(message)) => {
                    error(ui, message);
                    if ui.button("Retry liked songs").clicked() {
                        account.request_likes();
                    }
                    None
                }
                None => loading(ui, "Loading liked songs…"),
            },
            Tab::Playlists => {
                let mut open = None;
                match account.playlists() {
                    Some(Ok(rows)) if rows.is_empty() => {
                        ui.label("No playlists yet.");
                    }
                    Some(Ok(rows)) => {
                        egui::ScrollArea::vertical()
                            .id_salt("account-playlists")
                            .show_rows(ui, 42.0, rows.len(), |ui, range| {
                                for playlist in &rows[range] {
                                    if ui
                                        .add_sized(
                                            [ui.available_width(), 42.0],
                                            egui::Button::new(
                                                RichText::new(&playlist.title).strong(),
                                            ),
                                        )
                                        .clicked()
                                    {
                                        open = Some(playlist.id.clone());
                                    }
                                }
                            });
                    }
                    Some(Err(message)) => {
                        error(ui, message);
                        if ui.button("Retry playlists").clicked() {
                            account.request_playlists();
                        }
                    }
                    None => {
                        loading(ui, "Loading playlists…");
                    }
                }
                if let Some(id) = open {
                    account.request_playlist(&id);
                    self.tab = Tab::Playlist(id);
                }
                None
            }
            Tab::Playlist(id) => {
                if ui.button("Back to playlists").clicked() {
                    self.tab = Tab::Playlists;
                    return None;
                }
                match account.playlist(id) {
                    Some(Ok(contents)) => {
                        ui.heading(&contents.playlist.title);
                        if let Some(description) = contents.playlist.description.as_deref()
                            && !description.trim().is_empty()
                        {
                            ui.label(description);
                        }
                        track_rows(ui, &contents.tracks, id, "This playlist is empty.")
                    }
                    Some(Err(message)) => {
                        error(ui, message);
                        if ui.button("Retry playlist").clicked() {
                            account.request_playlist(id);
                        }
                        None
                    }
                    None => loading(ui, "Loading playlist…"),
                }
            }
        }
    }
}

fn error(ui: &mut egui::Ui, message: &str) -> Option<LibraryAction> {
    ui.colored_label(ui.visuals().error_fg_color, message);
    None
}

fn loading(ui: &mut egui::Ui, message: &str) -> Option<LibraryAction> {
    ui.horizontal(|ui| {
        ui.spinner();
        ui.label(message);
    });
    None
}

fn playable(track: &Track) -> bool {
    track.only_on_device.is_none() && track.catalog_unavailable != Some(true)
}

fn track_rows(
    ui: &mut egui::Ui,
    tracks: &[Arc<Track>],
    id: &str,
    empty: &str,
) -> Option<LibraryAction> {
    if tracks.is_empty() {
        ui.label(empty);
        return None;
    }
    let mut selected = None;
    egui::ScrollArea::vertical()
        .id_salt(("account-tracks", id))
        .show_rows(ui, 46.0, tracks.len(), |ui, range| {
            for index in range {
                let track = &tracks[index];
                let label = if track.artists.is_empty() {
                    track.title.clone()
                } else {
                    format!("{}\n{}", track.title, track.artists)
                };
                ui.add_enabled_ui(playable(track), |ui| {
                    if ui
                        .add_sized([ui.available_width(), 46.0], egui::Button::new(label))
                        .clicked()
                    {
                        selected = Some(index);
                    }
                });
            }
        });
    selected.map(|index| {
        let at = tracks[..index]
            .iter()
            .filter(|track| playable(track))
            .count();
        let queue = tracks
            .iter()
            .filter(|track| playable(track))
            .map(|track| (**track).clone())
            .collect();
        LibraryAction::Play(queue, at)
    })
}
