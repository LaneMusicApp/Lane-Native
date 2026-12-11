use std::{
    collections::{HashMap, HashSet, VecDeque},
    io::Cursor,
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::{Duration, Instant},
};

use eframe::egui::{self, Color32, FontId, Key, Vec2};
use lane_core::{catalog::SearchResult, client_track::Track};
use lane_platform::catalog::{Catalog, PublicProfile};

const DEBOUNCE: Duration = Duration::from_millis(280);
const MAX_JOBS: usize = 3;
const MAX_RECENT: usize = 12;
const MAX_COVER_JOBS: usize = 4;
const MAX_COVERS: usize = 128;

pub enum SearchAction {
    Play { tracks: Vec<Track>, position: usize },
    OpenCollection(SearchResult),
    OpenProfile(PublicProfile),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Filter {
    #[default]
    All,
    People,
    Library,
    Songs,
    YouTube,
    SoundCloud,
    Artists,
    Albums,
    Playlists,
}

impl Filter {
    const OPTIONS: [(Self, &'static str); 9] = [
        (Self::All, "All"),
        (Self::People, "People"),
        (Self::Library, "Library"),
        (Self::Songs, "Songs"),
        (Self::YouTube, "YouTube"),
        (Self::SoundCloud, "SoundCloud"),
        (Self::Artists, "Artists"),
        (Self::Albums, "Albums"),
        (Self::Playlists, "Playlists"),
    ];

    fn for_query(self, query: &str) -> Self {
        if query.starts_with('@') {
            Self::People
        } else {
            self
        }
    }

    fn remote(self, query: &str) -> Option<Self> {
        let length = query.chars().count();
        match self.for_query(query) {
            Self::People => {
                (!query.strip_prefix('@').unwrap_or(query).is_empty()).then_some(Self::People)
            }
            Self::All if length == 1 => Some(Self::People),
            Self::Library => None,
            filter => (length >= 2).then_some(filter),
        }
    }
}

#[derive(Default)]
struct Results {
    tracks: Vec<Track>,
    collections: Vec<SearchResult>,
    people: Vec<PublicProfile>,
}

impl Results {
    fn append(&mut self, batch: Self) {
        let mut tracks: HashSet<_> = self.tracks.iter().map(|track| track.id.clone()).collect();
        self.tracks.extend(
            batch
                .tracks
                .into_iter()
                .filter(|track| tracks.insert(track.id.clone())),
        );
        let mut collections: HashSet<_> = self.collections.iter().map(collection_key).collect();
        let fresh_collections = batch
            .collections
            .into_iter()
            .filter(|item| collections.insert(collection_key(item)));
        self.collections.extend(fresh_collections);
        self.collections
            .sort_by_key(|item| collection_identity(item).0);
        let mut people: HashSet<_> = self
            .people
            .iter()
            .map(|profile| (profile.backend.clone(), profile.id.clone()))
            .collect();
        self.people.extend(
            batch
                .people
                .into_iter()
                .filter(|profile| people.insert((profile.backend.clone(), profile.id.clone()))),
        );
    }

    fn len(&self) -> usize {
        self.tracks.len() + self.collections.len() + self.people.len()
    }

    fn action(&self, row: usize) -> Option<SearchAction> {
        if row < self.tracks.len() {
            let track = &self.tracks[row];
            if !playable(track) {
                return None;
            }
            let position = self.tracks[..row]
                .iter()
                .filter(|track| playable(track))
                .count();
            let tracks = self
                .tracks
                .iter()
                .filter(|track| playable(track))
                .cloned()
                .collect();
            return Some(SearchAction::Play { tracks, position });
        }
        let row = row - self.tracks.len();
        if let Some(item) = self.collections.get(row) {
            return Some(SearchAction::OpenCollection(item.clone()));
        }
        self.people
            .get(row - self.collections.len())
            .cloned()
            .map(SearchAction::OpenProfile)
    }
}

fn playable(track: &Track) -> bool {
    track.only_on_device.is_none() && track.catalog_unavailable != Some(true)
}

fn collection_key(result: &SearchResult) -> (u8, String) {
    let (kind, id) = collection_identity(result);
    (kind, id.into())
}

fn collection_identity(result: &SearchResult) -> (u8, &str) {
    match result {
        SearchResult::Artist(artist) => (0, &artist.id),
        SearchResult::Album(album) => (1, &album.id),
        SearchResult::Playlist(playlist) => (2, &playlist.id),
        SearchResult::Track { track, .. } => (3, &track.id),
    }
}

enum Update {
    Items(Results),
    Finished(Result<(), String>),
}

struct Job {
    revision: u64,
    receiver: Receiver<Update>,
}

enum Selection {
    Track(usize),
    Collection((u8, String)),
    Person(usize),
}

impl Selection {
    fn from_index(results: &Results, index: usize) -> Self {
        if index < results.tracks.len() {
            return Self::Track(index);
        }
        let index = index - results.tracks.len();
        if let Some(collection) = results.collections.get(index) {
            return Self::Collection(collection_key(collection));
        }
        Self::Person(index - results.collections.len())
    }

    fn index(self, results: &Results) -> Option<usize> {
        match self {
            Self::Track(index) => Some(index),
            Self::Collection(key) => {
                let index = results
                    .collections
                    .iter()
                    .position(|item| collection_identity(item) == (key.0, key.1.as_str()))?;
                Some(results.tracks.len() + index)
            }
            Self::Person(index) => Some(results.tracks.len() + results.collections.len() + index),
        }
    }
}

struct Pending {
    filter: Filter,
    query: String,
    due: Instant,
}

#[derive(Default)]
pub struct SearchView {
    open: bool,
    focus_input: bool,
    query: String,
    filter: Filter,
    backend: String,
    library: Vec<Track>,
    recent: VecDeque<String>,
    revision: u64,
    jobs: Vec<Job>,
    pending: Option<Pending>,
    catalog: Option<Catalog>,
    results: Results,
    covers: Covers,
    loading: bool,
    error: Option<String>,
    selected: Option<usize>,
    content_rect: Option<egui::Rect>,
    icons: HashMap<Filter, egui::TextureHandle>,
}

impl SearchView {
    pub fn open(&mut self) {
        if !self.open {
            self.open = true;
            self.focus_input = true;
            self.restart(false);
        }
    }

    pub fn close(&mut self) {
        self.open = false;
        self.revision = self.revision.wrapping_add(1);
        self.pending = None;
    }

    pub fn toggle(&mut self) {
        if self.open {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn open_library_query(&mut self, query: &str) {
        self.query = query.into();
        self.filter = Filter::Library;
        self.open = true;
        self.focus_input = true;
        self.restart(true);
    }

    pub fn has_results(&self) -> bool {
        self.results.len() > 0
    }

    pub fn set_content_rect(&mut self, rect: egui::Rect) {
        self.content_rect = Some(rect);
    }

    pub fn set_library(&mut self, tracks: Vec<Track>) {
        if tracks != self.library {
            self.library = tracks;
            if self.open
                && matches!(
                    self.filter.for_query(self.query.trim()),
                    Filter::All | Filter::Library
                )
            {
                self.restart(false);
            }
        }
    }

    pub fn set_backend(&mut self, backend: &str) {
        if self.backend != backend {
            self.backend = backend.into();
            if self.open && !self.query.is_empty() {
                self.restart(false);
            }
        }
    }

    fn restart(&mut self, immediate: bool) {
        self.revision = self.revision.wrapping_add(1);
        let query: String = self.query.trim().chars().take(200).collect();
        self.selected = None;
        self.error = None;
        self.results = Results::default();
        if query.chars().count() >= 2
            && matches!(self.filter.for_query(&query), Filter::All | Filter::Library)
        {
            self.results.tracks = search_library(&self.library, &query);
        }
        self.pending = self.filter.remote(&query).map(|filter| Pending {
            filter,
            query,
            due: Instant::now() + if immediate { Duration::ZERO } else { DEBOUNCE },
        });
        self.loading = self.pending.is_some();
    }

    fn update(&mut self, ctx: &egui::Context) {
        self.jobs.retain_mut(|job| {
            loop {
                let current = job.revision == self.revision;
                match job.receiver.try_recv() {
                    Ok(Update::Items(items)) if current => {
                        let selection = self
                            .selected
                            .map(|index| Selection::from_index(&self.results, index));
                        self.results.append(items);
                        self.selected =
                            selection.and_then(|selection| selection.index(&self.results));
                    }
                    Ok(Update::Finished(result)) => {
                        if current {
                            self.loading = false;
                            self.error = result.err();
                        }
                        return false;
                    }
                    Ok(Update::Items(_)) => {}
                    Err(TryRecvError::Empty) => return true,
                    Err(TryRecvError::Disconnected) => {
                        if current {
                            self.loading = false;
                            self.error = Some("Search stopped. Try again.".into());
                        }
                        return false;
                    }
                }
            }
        });
        if self.jobs.len() >= MAX_JOBS {
            return;
        }
        let Some(pending) = self.pending.take() else {
            return;
        };
        let wait = pending.due.saturating_duration_since(Instant::now());
        if !wait.is_zero() {
            ctx.request_repaint_after(wait);
            self.pending = Some(pending);
            return;
        }
        let catalog = match self.catalog.clone().map(Ok).unwrap_or_else(Catalog::new) {
            Ok(catalog) => catalog,
            Err(error) => {
                self.loading = false;
                self.error = Some(error);
                return;
            }
        };
        self.catalog = Some(catalog.clone());
        let backend = self.backend.clone();
        let (sender, receiver) = mpsc::channel();
        let ctx = ctx.clone();
        thread::spawn(move || {
            let publish = |update| {
                if sender.send(update).is_ok() {
                    ctx.request_repaint();
                }
            };
            let result = fetch(&catalog, &pending.query, &backend, pending.filter, &publish);
            publish(Update::Finished(result));
        });
        self.jobs.push(Job {
            revision: self.revision,
            receiver,
        });
    }

    fn remember(&mut self) {
        let query = self.query.trim();
        if query.is_empty() || query == "@" {
            return;
        }
        self.recent.retain(|item| item.as_str() != query);
        self.recent.push_front(query.to_owned());
        self.recent.truncate(MAX_RECENT);
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Option<SearchAction> {
        if !self.open {
            return None;
        }
        self.update(ctx);
        let dark = ctx.global_style().visuals.dark_mode;
        let palette = Palette::new(dark);
        self.covers.poll(ctx);
        let main = ctx.content_rect();
        let available = self.content_rect.map_or_else(
            || {
                let mut rect = main;
                rect.min.x += 58.0_f32.min(rect.width() * 0.12);
                rect
            },
            |rect| rect.intersect(main),
        );
        let width = (available.width() - 24.0).clamp(1.0, 660.0);
        let y = available.top() + 68.0_f32.min(available.height() * 0.15);
        let height = (available.bottom() - y - 70.0).clamp(1.0, 500.0);
        let modal_id = egui::Id::unique("global-search");
        let area = egui::Area::new(modal_id)
            .kind(egui::UiKind::Modal)
            .order(egui::Order::Foreground)
            .sense(egui::Sense::hover())
            .fade_in(false)
            .interactable(true)
            .fixed_pos(egui::pos2(available.center().x - width * 0.5, y));
        let dialog = egui::Modal::new(modal_id)
            .area(area)
            .frame(egui::Frame::NONE)
            .backdrop_color(Color32::from_black_alpha(36))
            .show(ctx, |ui| self.panel(ui, width, height, palette));

        let should_close = dialog.should_close();
        let action = dialog.inner;
        if should_close
            || matches!(
                &action,
                Some(SearchAction::OpenCollection(_) | SearchAction::OpenProfile(_))
            )
        {
            self.close();
        } else if matches!(&action, Some(SearchAction::Play { .. })) {
            self.focus_input = true;
        }
        action
    }

    fn panel(
        &mut self,
        ui: &mut egui::Ui,
        width: f32,
        height: f32,
        palette: Palette,
    ) -> Option<SearchAction> {
        ui.spacing_mut().item_spacing.y = 8.0;
        let input_id = ui.make_persistent_id("query");
        let (down, up, enter) = ui.input_mut(|input| {
            let down = input.consume_key(egui::Modifiers::NONE, Key::ArrowDown);
            let up = input.consume_key(egui::Modifiers::NONE, Key::ArrowUp);
            let enter = input.consume_key(egui::Modifiers::NONE, Key::Enter);
            (down, up, enter)
        });
        let changed = palette
            .frame(12)
            .show(ui, |ui| {
                let (bar, _) = ui.allocate_exact_size(
                    egui::vec2((width - 2.0).max(1.0), 52.0),
                    egui::Sense::hover(),
                );
                let icon = egui::Rect::from_center_size(
                    egui::pos2(bar.left() + 27.0, bar.center().y),
                    Vec2::splat(19.0),
                );
                if self.loading {
                    ui.place(icon, egui::Spinner::new().size(19.0).color(palette.muted));
                } else {
                    let center = icon.center() - Vec2::splat(1.5);
                    let line = egui::Stroke::new(1.5, palette.muted);
                    ui.painter().circle_stroke(center, 5.5, line);
                    ui.painter()
                        .line_segment([center + Vec2::splat(4.0), center + Vec2::splat(7.0)], line);
                }
                let input = egui::Rect::from_min_size(
                    bar.min + egui::vec2(50.0, 0.0),
                    egui::vec2((bar.width() - 100.0).max(1.0), bar.height()),
                );
                let response = ui.place(
                    input,
                    egui::TextEdit::singleline(&mut self.query)
                        .id(input_id)
                        .desired_width(input.width())
                        .min_size(input.size())
                        .margin(egui::Margin::ZERO)
                        .align(egui::Align2::LEFT_CENTER)
                        .font(FontId::proportional(16.0))
                        .text_color(palette.text)
                        .hint_text(egui::RichText::new("Search").color(palette.muted))
                        .char_limit(200)
                        .frame(egui::Frame::NONE),
                );
                if self.focus_input && !ui.is_sizing_pass() {
                    response.request_focus();
                    self.focus_input = false;
                }
                if !self.query.is_empty() {
                    let center = egui::pos2(bar.right() - 27.0, bar.center().y);
                    let clear = ui.interact(
                        egui::Rect::from_center_size(center, Vec2::splat(30.0)),
                        input_id.with("clear"),
                        egui::Sense::click(),
                    );
                    clear.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, "Clear search")
                    });
                    let painter = ui.painter();
                    painter.circle_filled(
                        center,
                        7.2,
                        if clear.hovered() {
                            palette.text
                        } else {
                            palette.muted
                        },
                    );
                    let line = egui::Stroke::new(1.2, palette.panel);
                    painter.line_segment(
                        [
                            center + egui::vec2(-2.3, -2.3),
                            center + egui::vec2(2.3, 2.3),
                        ],
                        line,
                    );
                    painter.line_segment(
                        [
                            center + egui::vec2(2.3, -2.3),
                            center + egui::vec2(-2.3, 2.3),
                        ],
                        line,
                    );
                    if clear.on_hover_text("Clear search").clicked() {
                        self.query.clear();
                        response.request_focus();
                        return true;
                    }
                }
                response.changed()
            })
            .inner;
        if changed {
            self.restart(false);
            ui.ctx().request_repaint();
        }
        if self.query.trim().is_empty() {
            self.recent_panel(ui, width, height, palette);
            return None;
        }

        let len = self.results.len();
        if len > 0 && (down || up) {
            self.selected = Some(if down {
                self.selected.map_or(0, |row| (row + 1) % len)
            } else {
                self.selected.map_or(len - 1, |row| (row + len - 1) % len)
            });
        }
        if enter {
            self.remember();
            if let Some(row) = self.selected {
                return self.results.action(row);
            }
            self.restart(true);
            ui.ctx().request_repaint();
        }

        let mut activate = None;
        let mut change_filter = None;
        palette
            .frame(14)
            .inner_margin(egui::Margin::same(13))
            .show(ui, |ui| {
                ui.set_width((width - 28.0).max(1.0));
                ui.set_min_height((height - 28.0).max(1.0));
                let effective = self.filter.for_query(self.query.trim());
                egui::ScrollArea::horizontal()
                    .id_salt("filters")
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.spacing_mut().button_padding.x = 12.0;
                        ui.horizontal(|ui| {
                            for (filter, label) in Filter::OPTIONS {
                                let selected = filter == effective;
                                let color = if selected {
                                    palette.text
                                } else {
                                    palette.muted
                                };
                                let label = egui::RichText::new(label).size(13.5).color(color);
                                let button = if let Some(icon) =
                                    filter_icon(&mut self.icons, ui.ctx(), filter)
                                {
                                    egui::Button::image_and_text(
                                        egui::Image::new((icon, Vec2::splat(15.0))).tint(color),
                                        label,
                                    )
                                } else {
                                    egui::Button::new(label)
                                };
                                let button = button
                                    .min_size(egui::vec2(0.0, 30.0))
                                    .fill(if selected {
                                        palette.selected
                                    } else {
                                        Color32::TRANSPARENT
                                    })
                                    .stroke(egui::Stroke::NONE)
                                    .corner_radius(9);
                                if ui
                                    .add_enabled(
                                        effective == self.filter || filter == Filter::People,
                                        button,
                                    )
                                    .clicked()
                                {
                                    change_filter = Some(filter);
                                }
                            }
                        });
                    });
                if self.results.len() == 0 {
                    self.status(ui, height, palette);
                } else {
                    ui.add_space(5.0);
                    egui::ScrollArea::vertical()
                        .id_salt(("results", self.revision))
                        .max_height((height - 70.0).max(1.0))
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 2.0;
                            if !self.results.tracks.is_empty() {
                                section(ui, "SONGS", palette);
                            }
                            for (row, track) in self.results.tracks.iter().enumerate() {
                                let duration = if track.only_on_device.is_some() {
                                    "On another device".to_owned()
                                } else if track.catalog_unavailable == Some(true) {
                                    "Unavailable".to_owned()
                                } else {
                                    duration(track.duration_ms)
                                };
                                let response = result_row(
                                    ui,
                                    &track.title,
                                    &track.artists,
                                    &duration,
                                    Thumbnail::Track,
                                    self.selected == Some(row),
                                    palette,
                                    |ctx| {
                                        self.covers.texture(
                                            ctx,
                                            &mut self.catalog,
                                            &track.cover_url,
                                        )
                                    },
                                );
                                if response.clicked() {
                                    activate = Some(row);
                                }
                                if self.selected == Some(row) && (down || up) {
                                    response.scroll_to_me(Some(egui::Align::Center));
                                }
                            }
                            let mut last_kind = None;
                            for (index, item) in self.results.collections.iter().enumerate() {
                                let kind = collection_identity(item).0;
                                if last_kind != Some(kind) {
                                    if last_kind.is_some() || !self.results.tracks.is_empty() {
                                        ui.add_space(12.0);
                                    }
                                    section(
                                        ui,
                                        ["ARTISTS", "ALBUMS", "PLAYLISTS", "SONGS"][kind as usize],
                                        palette,
                                    );
                                    last_kind = Some(kind);
                                }
                                let row = self.results.tracks.len() + index;
                                let (title, subtitle, thumbnail, cover) = collection_row(item);
                                let response = result_row(
                                    ui,
                                    title,
                                    &subtitle,
                                    "",
                                    thumbnail,
                                    self.selected == Some(row),
                                    palette,
                                    |ctx| self.covers.texture(ctx, &mut self.catalog, cover),
                                );
                                if response.clicked() {
                                    activate = Some(row);
                                }
                                if self.selected == Some(row) && (down || up) {
                                    response.scroll_to_me(Some(egui::Align::Center));
                                }
                            }
                            if !self.results.people.is_empty() {
                                if !self.results.tracks.is_empty()
                                    || !self.results.collections.is_empty()
                                {
                                    ui.add_space(12.0);
                                }
                                section(ui, "PEOPLE", palette);
                            }
                            for (index, profile) in self.results.people.iter().enumerate() {
                                let row = self.results.tracks.len()
                                    + self.results.collections.len()
                                    + index;
                                let handle = format!("@{}", profile.username);
                                let title = if profile.display_name.is_empty() {
                                    &profile.username
                                } else {
                                    &profile.display_name
                                };
                                let response = result_row(
                                    ui,
                                    title,
                                    &handle,
                                    "",
                                    Thumbnail::Person,
                                    self.selected == Some(row),
                                    palette,
                                    |ctx| {
                                        self.covers.texture(
                                            ctx,
                                            &mut self.catalog,
                                            &profile.avatar_url,
                                        )
                                    },
                                );
                                if response.clicked() {
                                    activate = Some(row);
                                }
                                if self.selected == Some(row) && (down || up) {
                                    response.scroll_to_me(Some(egui::Align::Center));
                                }
                            }
                        });
                }
            });
        if let Some(filter) = change_filter {
            self.filter = filter;
            self.restart(true);
            ui.memory_mut(|memory| memory.request_focus(input_id));
            ui.ctx().request_repaint();
        }
        activate.and_then(|row| {
            self.remember();
            self.selected = Some(row);
            self.results.action(row)
        })
    }

    fn status(&self, ui: &mut egui::Ui, height: f32, palette: Palette) {
        let message = if self.loading {
            ""
        } else if let Some(error) = &self.error {
            error
        } else if self.query.trim() == "@" {
            "Enter a username"
        } else if self.filter.for_query(self.query.trim()) == Filter::Library {
            "No library results"
        } else {
            "No results found"
        };
        if !message.is_empty() {
            ui.add_space((height * 0.42 - 38.0).max(0.0));
            ui.vertical_centered(|ui| {
                ui.label(egui::RichText::new(message).size(14.0).color(palette.text));
                if !self.loading && self.error.is_none() && self.query.trim() != "@" {
                    ui.label(
                        egui::RichText::new("Try another search term.")
                            .size(12.0)
                            .color(palette.muted),
                    );
                }
            });
        }
    }

    fn recent_panel(&mut self, ui: &mut egui::Ui, width: f32, height: f32, palette: Palette) {
        if self.recent.is_empty() {
            return;
        }
        let mut rerun = None;
        let mut remove = None;
        let mut clear = false;
        palette
            .frame(12)
            .inner_margin(egui::Margin::same(14))
            .show(ui, |ui| {
                ui.set_width((width - 28.0).max(1.0));
                ui.horizontal(|ui| {
                    ui.label(
                        egui::RichText::new("Recent searches")
                            .size(13.0)
                            .strong()
                            .color(palette.text),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        clear = ui.small_button("Clear all").clicked();
                    });
                });
                egui::ScrollArea::vertical()
                    .id_salt("recent-searches")
                    .max_height((height - 44.0).clamp(1.0, 385.0))
                    .show(ui, |ui| {
                        for (index, item) in self.recent.iter().enumerate() {
                            ui.horizontal(|ui| {
                                if ui
                                    .add_sized(
                                        [(ui.available_width() - 35.0).max(1.0), 44.0],
                                        egui::Button::new(item).frame(false),
                                    )
                                    .clicked()
                                {
                                    rerun = Some(item.clone());
                                }
                                if ui
                                    .small_button("×")
                                    .on_hover_text("Remove search")
                                    .clicked()
                                {
                                    remove = Some(index);
                                }
                            });
                        }
                    });
            });
        if clear {
            self.recent.clear();
        }
        if let Some(index) = remove {
            self.recent.remove(index);
        }
        if let Some(query) = rerun {
            self.query = query;
            self.focus_input = true;
            self.restart(true);
            ui.ctx().request_repaint();
        }
    }
}

fn search_library(library: &[Track], query: &str) -> Vec<Track> {
    let query = query.to_lowercase();
    library
        .iter()
        .filter(|track| {
            let album = track
                .album
                .as_ref()
                .map_or("", |album| album.title.as_str());
            let searchable = format!("{} {} {album}", track.title, track.artists).to_lowercase();
            query
                .split_whitespace()
                .all(|term| searchable.contains(term))
        })
        .take(60)
        .cloned()
        .collect()
}

fn fetch(
    catalog: &Catalog,
    query: &str,
    backend: &str,
    filter: Filter,
    publish: &(impl Fn(Update) + Sync),
) -> Result<(), String> {
    let (tracks, collections, people) = match filter {
        Filter::All | Filter::Songs => {
            return fetch_mixed(catalog, query, backend, filter == Filter::All, publish);
        }
        Filter::People => (
            Vec::new(),
            Vec::new(),
            catalog.search_people(query, backend)?,
        ),
        Filter::YouTube => {
            let (tracks, collections) = catalog.search_youtube(query)?;
            (tracks, collections, Vec::new())
        }
        Filter::SoundCloud => (catalog.search_soundcloud(query)?, Vec::new(), Vec::new()),
        Filter::Artists | Filter::Albums | Filter::Playlists => {
            let kind = match filter {
                Filter::Artists => "artist",
                Filter::Albums => "album",
                _ => "playlist",
            };
            (
                Vec::new(),
                catalog.search_typed_collections(query, kind)?,
                Vec::new(),
            )
        }
        Filter::Library => return Ok(()),
    };
    publish(Update::Items(Results {
        tracks,
        collections,
        people,
    }));
    Ok(())
}

fn fetch_mixed(
    catalog: &Catalog,
    query: &str,
    backend: &str,
    mixed: bool,
    publish: &(impl Fn(Update) + Sync),
) -> Result<(), String> {
    thread::scope(|scope| {
        if mixed {
            scope.spawn(|| {
                if let Ok(people) = catalog.search_people(query, backend) {
                    publish(Update::Items(Results {
                        people,
                        ..Results::default()
                    }));
                }
            });
        }
        let audius_collections =
            mixed.then(|| scope.spawn(|| catalog.search_audius_collections(query)));
        let soundcloud = scope.spawn(|| catalog.search_soundcloud(query));
        let audius = scope.spawn(|| catalog.search_audius(query));
        let music = catalog
            .search_music(query, mixed)
            .map(|(tracks, collections)| {
                publish(Update::Items(Results {
                    tracks,
                    collections,
                    ..Results::default()
                }));
            });
        let sc = soundcloud.join().ok().and_then(Result::ok);
        let au = audius.join().ok().and_then(Result::ok);
        let has_fallback = sc.is_some() || au.is_some();
        let tracks = sc
            .into_iter()
            .flatten()
            .take(if mixed { 10 } else { 15 })
            .chain(au.into_iter().flatten().take(5))
            .collect();
        let collections = audius_collections
            .and_then(|job| job.join().ok())
            .unwrap_or_default();
        publish(Update::Items(Results {
            tracks,
            collections,
            ..Results::default()
        }));
        if has_fallback { Ok(()) } else { music }
    })
}

#[derive(Clone, Copy)]
struct Palette {
    panel: Color32,
    frame_border: Color32,
    border: Color32,
    cover: Color32,
    text: Color32,
    muted: Color32,
    selected: Color32,
    tile: Color32,
}

impl Palette {
    fn new(dark: bool) -> Self {
        let gray = Color32::from_gray;
        if dark {
            Self {
                panel: gray(24),
                frame_border: gray(28),
                border: gray(42),
                cover: gray(20),
                text: gray(247),
                muted: gray(158),
                selected: gray(40),
                tile: gray(35),
            }
        } else {
            Self {
                panel: gray(251),
                frame_border: gray(230),
                border: gray(219),
                cover: gray(233),
                text: gray(30),
                muted: gray(96),
                selected: gray(218),
                tile: gray(238),
            }
        }
    }

    fn frame(self, radius: u8) -> egui::Frame {
        egui::Frame::NONE
            .fill(self.panel)
            .stroke(egui::Stroke::new(1.0, self.frame_border))
            .corner_radius(radius)
    }
}

#[derive(Clone, Copy)]
enum Thumbnail {
    Track,
    Collection,
    Person,
}

fn collection_row(item: &SearchResult) -> (&str, String, Thumbnail, &str) {
    match item {
        SearchResult::Artist(item) => (
            &item.name,
            "Artist".into(),
            Thumbnail::Person,
            cover_url(item.cover.as_ref()),
        ),
        SearchResult::Album(item) => {
            let artists = item
                .artists
                .iter()
                .map(|artist| artist.name.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            let subtitle = if artists.is_empty() {
                "Album".into()
            } else {
                format!("Album · {artists}")
            };
            (
                &item.title,
                subtitle,
                Thumbnail::Collection,
                cover_url(item.cover.as_ref()),
            )
        }
        SearchResult::Playlist(item) => (
            &item.title,
            item.author
                .as_ref()
                .map_or("Playlist".into(), |author| format!("Playlist · {author}")),
            Thumbnail::Collection,
            cover_url(item.cover.as_ref()),
        ),
        SearchResult::Track { track, .. } => (
            &track.title,
            "Song".into(),
            Thumbnail::Track,
            cover_url(track.cover.as_ref()),
        ),
    }
}

fn cover_url(cover: Option<&lane_core::catalog::Cover>) -> &str {
    cover.map_or("", |cover| cover.url.as_str())
}

fn filter_icon(
    icons: &mut HashMap<Filter, egui::TextureHandle>,
    ctx: &egui::Context,
    filter: Filter,
) -> Option<egui::TextureId> {
    use std::collections::hash_map::Entry;
    match icons.entry(filter) {
        Entry::Occupied(icon) => Some(icon.get().id()),
        Entry::Vacant(entry) => {
            macro_rules! svg {
                ($file:literal) => {
                    include_bytes!(concat!("../../lane-ui/ui/icons/", $file, ".svg"))
                };
            }
            let bytes: &[u8] = match filter {
                Filter::All => svg!("grid-fill"),
                Filter::People | Filter::Artists => svg!("artists"),
                Filter::Library => svg!("library"),
                Filter::Songs => svg!("music"),
                Filter::YouTube => svg!("youtube"),
                Filter::SoundCloud => svg!("soundcloud"),
                Filter::Albums => svg!("album-fill"),
                Filter::Playlists => svg!("playlists"),
            };
            let image = crate::theme::svg(bytes, 42).ok()?;
            Some(
                entry
                    .insert(ctx.load_texture(
                        format!("search {filter:?}"),
                        image,
                        egui::TextureOptions::LINEAR,
                    ))
                    .id(),
            )
        }
    }
}

fn section(ui: &mut egui::Ui, label: &str, palette: Palette) {
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        ui.label(
            egui::RichText::new(label)
                .size(12.0)
                .strong()
                .color(palette.muted),
        );
        let (line, _) = ui.allocate_exact_size(
            egui::vec2((ui.available_width() - 8.0).max(0.0), 1.0),
            egui::Sense::hover(),
        );
        ui.painter().hline(
            line.x_range(),
            line.center().y,
            egui::Stroke::new(1.0, palette.border),
        );
    });
    ui.add_space(5.0);
}

fn result_row(
    ui: &mut egui::Ui,
    title: &str,
    subtitle: &str,
    trailing: &str,
    thumbnail: Thumbnail,
    selected: bool,
    palette: Palette,
    texture: impl FnOnce(&egui::Context) -> Option<egui::TextureId>,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 68.0), egui::Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    let painter = ui.painter();
    if selected || response.hovered() {
        painter.rect_filled(
            rect.shrink2(egui::vec2(0.0, 2.0)),
            12,
            if selected {
                palette.selected
            } else {
                palette.tile
            },
        );
    }
    let cover = egui::Rect::from_min_size(rect.min + egui::vec2(8.0, 9.0), Vec2::splat(48.0));
    let rounding: u8 = if matches!(thumbnail, Thumbnail::Person) {
        24
    } else {
        10
    };
    if let Some(texture) = texture(ui.ctx()) {
        let uv = egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0));
        painter.add(
            egui::epaint::RectShape::filled(cover, rounding, Color32::WHITE)
                .with_texture(texture, uv),
        );
    } else {
        painter.rect_filled(cover, rounding, palette.cover);
    }
    let right = if trailing.is_empty() {
        8.0
    } else if trailing.len() > 7 {
        166.0
    } else {
        90.0
    };
    let text_width = (rect.width() - 72.0 - right).max(0.0);
    let mut title_job = egui::text::LayoutJob::simple(
        title.to_owned(),
        FontId::proportional(16.0),
        palette.text,
        text_width,
    );
    title_job.wrap.max_rows = 1;
    painter.galley(
        rect.min + egui::vec2(73.0, if subtitle.is_empty() { 24.0 } else { 14.0 }),
        ui.ctx().fonts_mut(|fonts| fonts.layout_job(title_job)),
        palette.text,
    );
    if !subtitle.is_empty() {
        let mut job = egui::text::LayoutJob::simple(
            subtitle.to_owned(),
            FontId::proportional(15.0),
            palette.muted,
            text_width,
        );
        job.wrap.max_rows = 1;
        painter.galley(
            rect.min + egui::vec2(73.0, 34.0),
            ui.ctx().fonts_mut(|fonts| fonts.layout_job(job)),
            palette.muted,
        );
    }
    if !trailing.is_empty() {
        painter.text(
            rect.right_center() - egui::vec2(52.0, 0.0),
            egui::Align2::RIGHT_CENTER,
            trailing,
            FontId::proportional(14.0),
            palette.muted,
        );
    }
    response.on_hover_cursor(egui::CursorIcon::PointingHand)
}

#[derive(Default)]
struct Covers {
    pending: Vec<(String, Receiver<Option<egui::ColorImage>>)>,
    loaded: HashMap<String, Option<egui::TextureHandle>>,
    order: VecDeque<String>,
}

impl Covers {
    fn poll(&mut self, ctx: &egui::Context) {
        self.pending.retain_mut(|(url, receiver)| {
            let image = match receiver.try_recv() {
                Ok(image) => image,
                Err(TryRecvError::Empty) => return true,
                Err(TryRecvError::Disconnected) => None,
            };
            if self.order.len() >= MAX_COVERS
                && let Some(oldest) = self.order.pop_front()
            {
                self.loaded.remove(&oldest);
            }
            let texture = image
                .map(|image| ctx.load_texture(url.as_str(), image, egui::TextureOptions::LINEAR));
            self.loaded.insert(url.clone(), texture);
            self.order.push_back(url.clone());
            false
        });
    }

    fn texture(
        &mut self,
        ctx: &egui::Context,
        catalog: &mut Option<Catalog>,
        url: &str,
    ) -> Option<egui::TextureId> {
        if let Some(texture) = self.loaded.get(url) {
            return texture.as_ref().map(egui::TextureHandle::id);
        }
        if url.is_empty()
            || self.pending.len() >= MAX_COVER_JOBS
            || self.pending.iter().any(|(pending, _)| pending == url)
        {
            return None;
        }
        if catalog.is_none() {
            *catalog = Catalog::new().ok();
        }
        let catalog = catalog.as_ref()?.clone();
        let url = url.to_owned();
        let (sender, receiver) = mpsc::channel();
        self.pending.push((url.clone(), receiver));
        let ctx = ctx.clone();
        thread::spawn(move || {
            let image = catalog
                .cover(&url)
                .ok()
                .and_then(|bytes| decode_cover(&bytes));
            let _ = sender.send(image);
            ctx.request_repaint();
        });
        None
    }
}

fn decode_cover(bytes: &[u8]) -> Option<egui::ColorImage> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .ok()?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(64 * 1024 * 1024);
    reader.limits(limits);
    let image = reader
        .decode()
        .ok()?
        .resize_to_fill(96, 96, image::imageops::FilterType::Triangle)
        .into_rgba8();
    Some(egui::ColorImage::from_rgba_unmultiplied(
        [96, 96],
        image.as_raw(),
    ))
}

fn duration(milliseconds: f64) -> String {
    if !milliseconds.is_finite() || milliseconds <= 0.0 {
        return String::new();
    }
    let seconds = (milliseconds / 1000.0) as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_routing_and_local_matching() {
        assert_eq!(Filter::Library.remote("title"), None);
        assert_eq!(Filter::Songs.remote("@Alice"), Some(Filter::People));
        assert_eq!(Filter::All.remote("@"), None);
        assert_eq!(Filter::All.remote("я"), Some(Filter::People));
        let tracks = [Track {
            title: "Летняя песня".into(),
            artists: "Музыкант".into(),
            ..Track::default()
        }];
        assert_eq!(search_library(&tracks, "ПЕСНЯ муз"), tracks);
    }

    #[test]
    fn duplicate_provider_ids_and_unavailable_tracks_preserve_play_position() {
        let track = |id: &str, available: bool| Track {
            id: id.into(),
            only_on_device: (!available).then_some("Another device".into()),
            ..Track::default()
        };
        let mut results = Results {
            tracks: vec![track("one", false), track("two", true)],
            ..Results::default()
        };
        results.append(Results {
            tracks: vec![track("two", true), track("three", true)],
            ..Results::default()
        });
        assert!(results.action(0).is_none());
        let Some(SearchAction::Play { tracks, position }) = results.action(2) else {
            panic!("expected a playback action")
        };
        assert_eq!(position, 1);
        assert_eq!(
            tracks
                .iter()
                .map(|track| track.id.as_str())
                .collect::<Vec<_>>(),
            ["two", "three"]
        );
    }

    #[test]
    fn library_overlay_accepts_mouse_and_keyboard_selection() {
        let ctx = egui::Context::default();
        let mut search = SearchView::default();
        search.set_library(vec![Track {
            id: "synthetic-track".into(),
            title: "Синтетическая песня".into(),
            ..Track::default()
        }]);
        let frame = |search: &mut SearchView, events| {
            let mut action = None;
            let mut output = ctx.run_pass(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(1280.0, 800.0),
                    )),
                    events,
                    ..egui::RawInput::default()
                },
                |ctx| {
                    if let Some(new_action) = search.show(ctx) {
                        action = Some(new_action);
                    }
                },
            );
            output.textures_delta.clear();
            action
        };
        let key = |key| egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        let check_play = |action, method| {
            let Some(SearchAction::Play { tracks, position }) = action else {
                panic!("{method} should select the synthetic track")
            };
            assert_eq!(tracks[position].id, "synthetic-track");
        };

        search.open_library_query("песня");
        frame(&mut search, vec![]);
        assert!(search.has_results());
        frame(&mut search, vec![key(Key::ArrowDown)]);
        assert_eq!(
            search.selected,
            Some(0),
            "Down should highlight the first result"
        );
        check_play(frame(&mut search, vec![key(Key::Enter)]), "Enter");
        assert!(search.is_open());

        search.open_library_query("песня");
        frame(&mut search, vec![]);
        let pos = egui::pos2(600.0, 240.0);
        let click = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        frame(
            &mut search,
            vec![egui::Event::PointerMoved(pos), click(true)],
        );
        check_play(frame(&mut search, vec![click(false)]), "Click");
        assert!(search.is_open());
        frame(&mut search, vec![key(Key::Escape)]);
        assert!(!search.is_open());
    }
}
