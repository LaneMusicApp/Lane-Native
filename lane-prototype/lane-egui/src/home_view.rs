use std::collections::HashSet;

use eframe::egui::{self, Color32, RichText};
use lane_core::client_track::Track;
use lane_platform::{
    catalog::Catalog,
    vibe_language::Language,
    vibe_session::Profile,
    vibe_taste::{Character, Mood},
};

use crate::{account_view::AccountView, content::Job, theme};

pub(crate) enum HomeAction {
    Play(Vec<Track>, usize),
    PlayVibe(Vec<Track>, String),
    ToggleVibe,
    RetryChart,
}

#[derive(Default)]
pub(crate) struct HomeView {
    vibe: Option<Job<(Vec<Track>, String)>>,
    vibe_error: Option<String>,
}

impl HomeView {
    pub(crate) fn cancel_vibe(&mut self) {
        self.vibe = None;
    }

    pub(crate) fn show(
        &mut self,
        ui: &mut egui::Ui,
        account: &mut AccountView,
        chart: Option<&Result<Vec<Track>, String>>,
        context: Option<&str>,
        playing: bool,
        loading: bool,
    ) -> Option<HomeAction> {
        let vibe_active = Character::from_context(context).is_some();
        let action = egui::ScrollArea::vertical()
            .id_salt("home-content")
            .show(ui, |ui| {
                ui.heading("Home");
                ui.add_space(12.0);
                if self.show_vibe(ui, account, chart, vibe_active, playing, loading) {
                    return Some(HomeAction::ToggleVibe);
                }
                ui.add_space(18.0);

                heading(ui, "Recently played");
                let recent = match account.recent() {
                    Some(Ok(tracks)) => track_rows(ui, tracks, 6, "No recent plays yet."),
                    Some(Err(message)) => {
                        read_error(ui, message, account);
                        None
                    }
                    None => {
                        ui.spinner();
                        None
                    }
                };
                if recent.is_some() {
                    return recent;
                }
                ui.add_space(18.0);

                heading(ui, "Daily Mixes");
                match account.daily_mixes() {
                    Some(Ok(mixes)) if mixes.is_empty() => {
                        ui.label("No Daily Mixes yet.");
                    }
                    Some(Ok(mixes)) => {
                        let played = egui::ScrollArea::horizontal()
                            .id_salt("daily-mixes")
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    for mix in mixes {
                                        let label = if mix.artists.is_empty() {
                                            mix.title.clone()
                                        } else {
                                            format!("{}\n{}", mix.title, mix.artists)
                                        };
                                        if ui
                                            .add_sized(
                                                [148.0, 84.0],
                                                egui::Button::new(label)
                                                    .truncate()
                                                    .fill(theme::PANEL)
                                                    .corner_radius(10),
                                            )
                                            .clicked()
                                        {
                                            return selection(&mix.tracks, 0);
                                        }
                                    }
                                    None
                                })
                                .inner
                            })
                            .inner;
                        if played.is_some() {
                            return played;
                        }
                    }
                    Some(Err(message)) => read_error(ui, message, account),
                    None => {
                        ui.spinner();
                    }
                }
                ui.add_space(18.0);

                heading(ui, "Popular this week");
                match chart {
                    Some(Ok(tracks)) => track_rows(ui, tracks, 20, "The chart is empty."),
                    Some(Err(error)) => {
                        ui.colored_label(theme::ERROR, error);
                        ui.button("Retry chart")
                            .clicked()
                            .then_some(HomeAction::RetryChart)
                    }
                    None => {
                        ui.spinner();
                        None
                    }
                }
            })
            .inner;
        if action.is_some() {
            self.cancel_vibe();
            return action;
        }
        let result = self.vibe.as_ref().and_then(Job::poll)?;
        self.vibe = None;
        match result {
            Ok((tracks, context)) => Some(HomeAction::PlayVibe(tracks, context)),
            Err(error) => {
                self.vibe_error = Some(error);
                ui.ctx().request_repaint();
                None
            }
        }
    }

    fn show_vibe(
        &mut self,
        ui: &mut egui::Ui,
        account: &AccountView,
        chart: Option<&Result<Vec<Track>, String>>,
        active: bool,
        playing: bool,
        loading: bool,
    ) -> bool {
        egui::Frame::new()
            .fill(Color32::from_rgb(35, 26, 54))
            .corner_radius(14)
            .inner_margin(18)
            .show(ui, |ui| {
                ui.set_min_width((ui.available_width() - 36.0).max(1.0));
                ui.label(RichText::new("My Vibe").size(27.0).strong());
                ui.add_space(6.0);
                let waiting = self.vibe.is_some() || active && loading;
                let label = if waiting {
                    "Loading My Vibe…"
                } else if active && playing {
                    "Pause My Vibe"
                } else if active {
                    "Resume My Vibe"
                } else {
                    "Start My Vibe"
                };
                if ui.add_enabled(!waiting, egui::Button::new(label)).clicked() {
                    if active {
                        return true;
                    }
                    self.start_vibe(ui.ctx(), account, chart);
                }
                if let Some(error) = &self.vibe_error {
                    ui.colored_label(theme::ERROR, error);
                }
                false
            })
            .inner
    }

    fn start_vibe(
        &mut self,
        ctx: &egui::Context,
        account: &AccountView,
        chart: Option<&Result<Vec<Track>, String>>,
    ) {
        let liked = account
            .liked_tracks()
            .iter()
            .map(|track| (**track).clone())
            .collect();
        let history = account
            .recent()
            .and_then(Result::ok)
            .cloned()
            .unwrap_or_default();
        let popular = chart
            .and_then(|result| result.as_ref().ok())
            .cloned()
            .unwrap_or_default();
        self.vibe_error = None;
        self.vibe = Some(Job::run(ctx, move || {
            let catalog = Catalog::new()?;
            let popular = if popular.is_empty() {
                catalog.popular().unwrap_or_default()
            } else {
                popular
            };
            let (character, mood, language) =
                (Character::default(), Mood::default(), Language::default());
            let profile = Profile::new(liked, history, popular, character, mood, language);
            let tracks = profile.batch(&catalog, &HashSet::new(), true);
            if tracks.is_empty() {
                return Err("Could not find playable tracks for My Vibe yet.".into());
            }
            Ok((tracks, character.context(mood, language)))
        }));
    }
}

fn heading(ui: &mut egui::Ui, label: &str) {
    ui.label(RichText::new(label).size(21.0).strong());
}

fn read_error(ui: &mut egui::Ui, message: &str, account: &mut AccountView) {
    ui.colored_label(theme::ERROR, message);
    if ui.button("Retry").clicked() {
        account.request_home();
    }
}

fn track_rows(
    ui: &mut egui::Ui,
    tracks: &[Track],
    limit: usize,
    empty: &str,
) -> Option<HomeAction> {
    if tracks.is_empty() {
        ui.label(empty);
        return None;
    }
    for (index, track) in tracks.iter().enumerate().take(limit) {
        let label = if track.artists.is_empty() {
            track.title.clone()
        } else {
            format!("{}  ·  {}", track.title, track.artists)
        };
        if ui
            .add_enabled(
                playable(track),
                egui::Button::new(label)
                    .truncate()
                    .min_size(egui::vec2(ui.available_width(), 34.0)),
            )
            .clicked()
        {
            return selection(tracks, index);
        }
    }
    None
}

fn playable(track: &Track) -> bool {
    !track.id.is_empty()
        && track.only_on_device.is_none()
        && track.catalog_unavailable != Some(true)
}

fn selection(tracks: &[Track], at: usize) -> Option<HomeAction> {
    let position = tracks[..at].iter().filter(|track| playable(track)).count();
    let queue: Vec<_> = tracks
        .iter()
        .filter(|track| playable(track))
        .cloned()
        .collect();
    (!queue.is_empty()).then_some(HomeAction::Play(queue, position))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_playback_preserves_the_selected_occurrence_after_filtering() {
        let entry = |id: &str| Track {
            id: id.into(),
            ..Track::default()
        };
        let unavailable = Track {
            catalog_unavailable: Some(true),
            ..entry("unavailable")
        };
        let other_device = Track {
            only_on_device: Some("other".into()),
            ..entry("local")
        };
        let tracks = [
            unavailable,
            entry("same"),
            other_device,
            entry("same"),
            entry("last"),
        ];
        let Some(HomeAction::Play(queue, position)) = selection(&tracks, 3) else {
            panic!("expected a playable queue");
        };
        assert_eq!(position, 1);
        assert_eq!(
            queue
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            ["same", "same", "last"]
        );
    }
}
