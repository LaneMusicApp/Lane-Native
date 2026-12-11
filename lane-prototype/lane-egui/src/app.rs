use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use eframe::egui::{
    self, Button, Context, Frame, Key, Layout, Modifiers, Panel, RichText, ScrollArea, Stroke, Ui,
    ViewportCommand,
};
use lane_core::{catalog::SearchResult, client_track::Track, models::RepeatMode};
use lane_platform::catalog::PublicProfile;

use crate::{
    account_view::AccountView,
    content::{self, Detail, Job, Media},
    home_view::{HomeAction, HomeView},
    library_view::{LibraryAction, LibraryView},
    player::Player,
    search_view::{SearchAction, SearchView},
    theme::{self, Icons},
};

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Home,
    Library,
    Settings,
    Detail,
}

pub enum Launch {
    Normal,
    Smoke {
        search_fixture: Option<PathBuf>,
        media_root: PathBuf,
        screenshot: Option<PathBuf>,
        completion: Arc<Mutex<Option<Result<(), String>>>>,
    },
}

struct Smoke {
    search: bool,
    screenshot: Option<PathBuf>,
    callback: Arc<Mutex<Option<Result<(usize, usize), String>>>>,
    completion: Arc<Mutex<Option<Result<(), String>>>>,
    deadline: Instant,
    requested: bool,
    track_clicked: bool,
    backend: String,
}

pub struct LaneApp {
    icons: Icons,
    account: AccountView,
    owner: Option<String>,
    liked_size: usize,
    search: SearchView,
    library: LibraryView,
    home: HomeView,
    local_library: bool,
    player: Player,
    page: Page,
    back: Page,
    chart: Option<Result<Vec<Track>, String>>,
    chart_job: Option<Job<Vec<Track>>>,
    media_root: Option<PathBuf>,
    media: Vec<Track>,
    media_job: Option<Job<Media>>,
    media_error: Option<String>,
    detail: Option<Result<Detail, String>>,
    detail_job: Option<Job<Detail>>,
    detail_title: String,
    queue_open: bool,
    smoke: Option<Smoke>,
}

impl LaneApp {
    pub fn new(cc: &eframe::CreationContext<'_>, launch: Launch) -> Result<Self, String> {
        theme::apply(&cc.egui_ctx);
        let icons = Icons::load(&cc.egui_ctx)?;
        let (account, media_root, smoke, media) = match launch {
            Launch::Normal => (
                AccountView::new(cc.egui_ctx.clone()),
                content::media_root(),
                None,
                Vec::new(),
            ),
            Launch::Smoke {
                search_fixture,
                media_root,
                screenshot,
                completion,
            } => {
                let adapter = cc
                    .wgpu_render_state
                    .as_ref()
                    .ok_or("wgpu renderer was unavailable")?
                    .adapter
                    .get_info();
                let smoke = Smoke {
                    search: search_fixture.is_some(),
                    screenshot,
                    completion,
                    deadline: Instant::now() + Duration::from_secs(35),
                    callback: Arc::default(),
                    requested: false,
                    track_clicked: false,
                    backend: format!("{:?} {:?}", adapter.backend, adapter.device_type),
                };
                let media = search_fixture
                    .map(|path| {
                        lane_platform::local_media::import(&media_root, &path)
                            .map(|entry| vec![entry.track])
                    })
                    .transpose()?
                    .unwrap_or_default();
                (
                    AccountView::signed_out_for_smoke(),
                    Some(media_root),
                    Some(smoke),
                    media,
                )
            }
        };
        let player = Player::new(cc.egui_ctx.clone(), media_root.clone());
        let mut app = Self {
            icons,
            account,
            player,
            media_root,
            media,
            smoke,
            owner: None,
            liked_size: 0,
            page: Page::Home,
            back: Page::Home,
            search: SearchView::default(),
            library: LibraryView::default(),
            home: HomeView::default(),
            local_library: false,
            queue_open: false,
            chart: None,
            chart_job: None,
            media_job: None,
            media_error: None,
            detail: None,
            detail_job: None,
            detail_title: String::new(),
        };
        if app.smoke.as_ref().is_some_and(|smoke| smoke.search) {
            let query = app
                .media
                .first()
                .map(|track| track.title.clone())
                .unwrap_or_default();
            app.search.set_library(app.media.clone());
            app.search.open_library_query(&query);
            app.player.set_volume(0.);
            app.page = Page::Library;
            app.local_library = true;
        }
        Ok(app)
    }

    fn refresh_libraries(&mut self, ctx: &Context) {
        let new_owner = self.account.account_key();
        if self.owner.as_deref() != new_owner {
            self.player.reset();
            self.search = SearchView::default();
            self.library = LibraryView::default();
            self.home = HomeView::default();
            self.local_library = false;
            self.owner = new_owner.map(str::to_owned);
            self.liked_size = 0;
            self.page = Page::Home;
            self.back = Page::Home;
            self.queue_open = false;
            self.detail_job = None;
            self.detail = None;
            self.media_job = None;
            self.media.clear();
            self.media_error = None;
            if self.owner.is_some() {
                self.load_chart(ctx);
                self.load_media(ctx, false);
                if let Some(backend) = self.account.backend() {
                    self.search.set_backend(backend);
                }
            }
        }
        if self.liked_size != self.account.liked_tracks().len() {
            self.liked_size = self.account.liked_tracks().len();
            self.update_search_library();
        }
    }

    fn load_chart(&mut self, ctx: &Context) {
        self.chart_job = Some(Job::run(ctx, content::chart));
        self.chart = None;
    }

    fn load_media(&mut self, ctx: &Context, import: bool) {
        let Some(root) = self.media_root.clone() else {
            self.media_error = Some("Could not locate the device music folder.".into());
            return;
        };
        self.media_job = Some(Job::run(ctx, move || content::media_list(root, import)));
    }

    fn update_search_library(&mut self) {
        let tracks = self
            .account
            .liked_tracks()
            .iter()
            .map(|track| (**track).clone())
            .chain(self.media.iter().cloned())
            .collect();
        self.search.set_library(tracks);
    }

    fn navigate(&mut self, page: Page) {
        self.search.close();
        if page != Page::Home {
            self.home.cancel_vibe();
        }
        self.page = page;
    }

    fn open_collection(&mut self, ctx: &Context, item: SearchResult) {
        self.show_detail(content::collection_name(&item).to_owned());
        self.detail_job = Some(Job::run(ctx, move || {
            content::collection(item).map_err(|_| "Could not load this collection.".into())
        }));
    }

    fn open_profile(&mut self, ctx: &Context, profile: PublicProfile) {
        self.show_detail(if profile.display_name.is_empty() {
            profile.username.clone()
        } else {
            profile.display_name.clone()
        });
        self.detail_job = Some(Job::run(ctx, move || {
            content::profile(profile).map_err(|_| "Could not load this profile.".into())
        }));
    }

    fn show_detail(&mut self, title: String) {
        if self.page != Page::Detail {
            self.back = self.page;
        }
        self.navigate(Page::Detail);
        self.detail_title = title;
        self.detail = None;
    }

    fn sidebar(&mut self, ui: &mut Ui) {
        ui.add_space(10.);
        ui.vertical_centered(|ui| {
            ui.add(theme::icon(&self.icons.logo, 30., "Lane"));
            ui.add_space(20.);
            if theme::icon_button(ui, &self.icons.home, "Home", self.page == Page::Home).clicked() {
                self.navigate(Page::Home);
            }
            if theme::icon_button(
                ui,
                &self.icons.search,
                "Search (Ctrl+K / Command+K)",
                self.search.is_open(),
            )
            .clicked()
            {
                self.search.toggle();
            }
            if theme::icon_button(
                ui,
                &self.icons.library,
                "Library",
                self.page == Page::Library,
            )
            .clicked()
            {
                self.navigate(Page::Library);
            }
        });
        ui.with_layout(Layout::bottom_up(egui::Align::Center), |ui| {
            ui.add_space(10.);
            if theme::icon_button(
                ui,
                &self.icons.settings,
                "Settings",
                self.page == Page::Settings,
            )
            .clicked()
            {
                self.navigate(Page::Settings);
            }
        });
    }

    fn home(&mut self, ui: &mut Ui) {
        let action = self.home.show(
            ui,
            &mut self.account,
            self.chart.as_ref(),
            self.player.queue.context(),
            self.player.playing(),
            self.player.loading(),
        );
        match action {
            Some(HomeAction::Play(tracks, position)) => self.player.play(tracks, position),
            Some(HomeAction::PlayVibe(tracks, context)) => self.player.play_vibe(tracks, context),
            Some(HomeAction::ToggleVibe) => self.player.toggle(),
            Some(HomeAction::RetryChart) => self.load_chart(ui.ctx()),
            None => {}
        }
    }

    fn library(&mut self, ui: &mut Ui) {
        ui.heading("Library");
        ui.add_space(6.);
        ui.horizontal(|ui| {
            if ui
                .selectable_label(!self.local_library, "Account library")
                .clicked()
            {
                self.local_library = false;
            }
            if ui
                .selectable_label(self.local_library, "Local files")
                .clicked()
            {
                self.local_library = true;
            }
            if self.local_library {
                ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                    let import = Button::image_and_text(
                        theme::icon(&self.icons.upload, 16., ""),
                        "Import files",
                    );
                    if ui.add_enabled(self.media_job.is_none(), import).clicked() {
                        self.media_error = None;
                        self.load_media(ui.ctx(), true);
                    }
                });
            }
        });
        ui.add_space(12.);
        if self.local_library {
            if let Some(error) = &self.media_error {
                ui.colored_label(theme::ERROR, error);
            }
            if self.media_job.is_some() && self.media.is_empty() {
                ui.spinner();
            } else if self.media.is_empty() {
                ui.colored_label(theme::MUTED, "No tracks on this device yet.");
            } else {
                track_list(
                    ui,
                    &self.icons,
                    &mut self.player,
                    &self.media,
                    "local-files",
                );
            }
        } else if let Some(LibraryAction::Play(tracks, position)) =
            self.library.show_account(ui, &mut self.account)
        {
            self.player.play(tracks, position);
        }
    }

    fn settings(&mut self, ui: &mut Ui) {
        ui.heading("Settings");
        ui.add_space(14.);
        ui.label(RichText::new("Account").size(21.).strong());
        if let Some(user) = self.account.user() {
            ui.label(user.name());
        }
        if ui
            .add_enabled(!self.account.busy(), Button::new("Sign out"))
            .clicked()
        {
            self.account.logout();
        }
        if !self.account.status_message().is_empty() {
            ui.colored_label(theme::MUTED, self.account.status_message());
        }
    }

    fn detail(&mut self, ui: &mut Ui) {
        if theme::icon_button(ui, &self.icons.back, "Back", false).clicked() {
            self.navigate(self.back);
            return;
        }
        match &self.detail {
            None => {
                ui.heading(&self.detail_title);
                ui.spinner();
            }
            Some(Err(error)) => {
                ui.heading(&self.detail_title);
                ui.colored_label(theme::ERROR, error);
            }
            Some(Ok(detail)) => {
                ui.heading(&detail.title);
                if !detail.subtitle.is_empty() {
                    ui.colored_label(theme::MUTED, &detail.subtitle);
                }
                let mut related = None;
                ScrollArea::vertical()
                    .id_salt("catalog-detail")
                    .show(ui, |ui| {
                        if !detail.description.is_empty() {
                            ui.label(&detail.description);
                        }
                        if detail.tracks.is_empty() {
                            ui.colored_label(theme::MUTED, "No tracks to show.");
                        } else {
                            tracks_section(ui, &self.icons, &mut self.player, &detail.tracks);
                        }
                        if !detail.related.is_empty() {
                            ui.add_space(16.);
                            ui.label(RichText::new("Releases").size(21.).strong());
                            for item in &detail.related {
                                if ui.button(content::collection_name(item)).clicked() {
                                    related = Some(item.clone());
                                }
                            }
                        }
                    });
                if let Some(item) = related {
                    self.open_collection(ui.ctx(), item);
                }
            }
        }
    }

    fn queue(&mut self, ui: &mut Ui) {
        ui.label(RichText::new("Queue").size(20.).strong());
        let queue = self.player.queue.snapshot();
        let mut selected = None;
        if queue.queue.is_empty() {
            ui.colored_label(theme::MUTED, "The queue is empty.");
            return;
        }
        ScrollArea::vertical().id_salt("playback-queue").show_rows(
            ui,
            33.,
            queue.queue.len(),
            |ui, range| {
                for index in range {
                    let text = &queue.queue[index].title;
                    if ui
                        .add_sized(
                            [ui.available_width(), 33.],
                            Button::new(text)
                                .truncate()
                                .selected(index as i32 == queue.current_index),
                        )
                        .clicked()
                    {
                        selected = Some(index);
                    }
                }
            },
        );
        if let Some(index) = selected {
            self.player.select(index);
        }
    }

    fn transport(&mut self, ui: &mut Ui) {
        let width = ui.available_width();
        let side_width = (width * 0.23).clamp(130., 250.);
        let middle_width = (width - 2. * side_width - 2. * ui.spacing().item_spacing.x).max(250.);
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(side_width, 65.),
                Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_size(egui::vec2(side_width, 65.));
                    ui.add(theme::icon(&self.icons.music, 28., ""));
                    ui.vertical(|ui| {
                        let track = self.player.queue.current();
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    track.map_or("No track playing", |track| &track.title),
                                )
                                .strong(),
                            )
                            .truncate(),
                        );
                        if let Some(track) = track {
                            let status = if self.player.loading() {
                                "Loading audio…"
                            } else {
                                &track.artists
                            };
                            ui.add(
                                egui::Label::new(
                                    RichText::new(status).color(theme::MUTED).size(12.),
                                )
                                .truncate(),
                            );
                        }
                    });
                },
            );
            ui.allocate_ui_with_layout(
                egui::vec2(middle_width, 65.),
                Layout::top_down(egui::Align::Center),
                |ui| {
                    ui.set_min_width(middle_width);
                    let controls_width = 4. * (34. + ui.spacing().item_spacing.x) + 36.;
                    ui.allocate_ui_with_layout(
                        egui::vec2(controls_width, 36.),
                        Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            let shuffle = self.player.queue.is_shuffled();
                            if theme::icon_button(ui, &self.icons.shuffle, "Shuffle", shuffle)
                                .clicked()
                            {
                                let seed = &mut self.player.queue;
                                seed.set_shuffle(!shuffle, |limit| fastrand::usize(..limit));
                            }
                            if theme::icon_button(ui, &self.icons.previous, "Previous", false)
                                .clicked()
                            {
                                self.player.previous();
                            }
                            let (icon, name) = if self.player.playing() {
                                (&self.icons.pause, "Pause")
                            } else {
                                (&self.icons.play, "Play")
                            };
                            let play =
                                Button::image(theme::icon(icon, 18., name).tint(theme::CANVAS))
                                    .fill(theme::TEXT)
                                    .stroke(Stroke::NONE)
                                    .corner_radius(18);
                            if ui.add_sized([36., 36.], play).on_hover_text(name).clicked() {
                                self.player.toggle();
                            }
                            if theme::icon_button(ui, &self.icons.next, "Next", false).clicked() {
                                self.player.next(false);
                            }
                            let repeat = self.player.queue.repeat();
                            let (icon, name) = match repeat {
                                RepeatMode::Off => (&self.icons.repeat, "Repeat off"),
                                RepeatMode::All => (&self.icons.repeat, "Repeat all"),
                                RepeatMode::One => (&self.icons.repeat_one, "Repeat one"),
                            };
                            if theme::icon_button(ui, icon, name, repeat != RepeatMode::Off)
                                .clicked()
                            {
                                self.player.queue.cycle_repeat();
                            }
                        },
                    );
                    let duration = self.player.duration().as_secs_f32();
                    let position = self.player.position().as_secs_f32();
                    let mut progress = if duration > 0. {
                        (position / duration).clamp(0., 1.)
                    } else {
                        0.
                    };
                    let seek_width = middle_width.min(480.);
                    ui.allocate_ui_with_layout(
                        egui::vec2(seek_width, 21.),
                        Layout::left_to_right(egui::Align::Center),
                        |ui| {
                            ui.small(time_label(position));
                            ui.spacing_mut().slider_width = (seek_width - 74.).max(52.);
                            if ui
                                .add_enabled(
                                    duration > 0.,
                                    egui::Slider::new(&mut progress, 0.0..=1.0).show_value(false),
                                )
                                .changed()
                            {
                                self.player.seek(progress);
                            }
                            ui.small(time_label(duration));
                        },
                    );
                },
            );
            ui.with_layout(Layout::right_to_left(egui::Align::Center), |ui| {
                if theme::icon_button(ui, &self.icons.queue, "Queue", self.queue_open).clicked() {
                    self.queue_open = !self.queue_open;
                }
                ui.spacing_mut().slider_width = 72.;
                let mut volume = self.player.volume;
                if ui
                    .add(egui::Slider::new(&mut volume, 0.0..=1.0).show_value(false))
                    .changed()
                {
                    self.player.set_volume(volume);
                }
                let (icon, name) = if volume == 0. {
                    (&self.icons.mute, "Unmute")
                } else {
                    (&self.icons.volume, "Mute")
                };
                if theme::icon_button(ui, icon, name, false).clicked() {
                    self.player.toggle_mute();
                }
            });
        });
    }

    fn dashboard(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        if ctx.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::K)) {
            self.search.toggle();
        }
        Panel::bottom("transport")
            .exact_size(79.)
            .resizable(false)
            .frame(panel(theme::PANEL, 9))
            .show(ui, |ui| self.transport(ui));
        Panel::left("navigation")
            .exact_size(58.)
            .resizable(false)
            .frame(panel(theme::CANVAS, 5))
            .show(ui, |ui| self.sidebar(ui));
        if self.queue_open {
            Panel::right("queue")
                .exact_size(270.)
                .resizable(false)
                .frame(panel(theme::PANEL, 12))
                .show(ui, |ui| self.queue(ui));
        }
        let main = egui::CentralPanel::default()
            .frame(panel(theme::CANVAS, 22))
            .show(ui, |ui| {
                if let Some(error) = &self.player.error {
                    ui.colored_label(theme::ERROR, error);
                }
                match self.page {
                    Page::Home => self.home(ui),
                    Page::Library => self.library(ui),
                    Page::Settings => self.settings(ui),
                    Page::Detail => self.detail(ui),
                }
            });
        self.search.set_content_rect(main.response.rect);
        match self.search.show(&ctx) {
            Some(SearchAction::Play { tracks, position }) => {
                self.home.cancel_vibe();
                if let Some(smoke) = &mut self.smoke {
                    smoke.track_clicked = true;
                }
                self.player.play(tracks, position);
            }
            Some(SearchAction::OpenCollection(item)) => self.open_collection(&ctx, item),
            Some(SearchAction::OpenProfile(profile)) => self.open_profile(&ctx, profile),
            None => {}
        }
    }

    fn smoke(&mut self, ctx: &Context) {
        let Some(smoke) = &mut self.smoke else { return };
        if !smoke.requested && (!smoke.search || self.search.has_results()) {
            let path = smoke.screenshot.clone();
            let destination = Arc::clone(&smoke.callback);
            let repaint = ctx.clone();
            ctx.request_screenshot(move |image| {
                let result = capture(&image, path.as_ref());
                *destination.lock().expect("GPU smoke framebuffer result") = Some(result);
                repaint.request_repaint();
            });
            smoke.requested = true;
        }
        let capture = smoke
            .callback
            .lock()
            .expect("GPU smoke framebuffer result")
            .clone();
        let outcome = match capture {
            _ if smoke.search && smoke.track_clicked && self.player.error.is_some() => {
                Err(self.player.error.clone().expect("smoke playback error"))
            }
            Some(Err(error)) => Err(error),
            Some(Ok((width, height))) if !smoke.search || self.player.submitted_ms() > 0 => {
                println!(
                    "EGUI_GPU_SMOKE_OK backend={} framebuffer={}x{} search_playback={}",
                    smoke.backend, width, height, smoke.search
                );
                Ok(())
            }
            _ if Instant::now() >= smoke.deadline => Err(if capture.is_none() {
                "Timed out waiting for the wgpu framebuffer."
            } else if !smoke.track_clicked {
                "Timed out waiting for a search result to be clicked."
            } else {
                "Timed out waiting for the selected track to submit PCM."
            }
            .into()),
            _ => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
        };
        *smoke.completion.lock().expect("GPU smoke result") = Some(outcome);
        ctx.send_viewport_cmd(ViewportCommand::Close);
        self.smoke = None;
    }
}

impl eframe::App for LaneApp {
    fn logic(&mut self, ctx: &Context, _: &mut eframe::Frame) {
        self.account.poll();
        self.refresh_libraries(ctx);
        self.player.poll();
        if let Some(result) = self.chart_job.as_ref().and_then(Job::poll) {
            self.chart = Some(result);
            self.chart_job = None;
        }
        if let Some(result) = self.media_job.as_ref().and_then(Job::poll) {
            self.media_job = None;
            match result {
                Ok(media) => {
                    self.media = media.tracks;
                    self.media_error = media.warning;
                    self.update_search_library();
                }
                Err(error) => self.media_error = Some(error),
            }
        }
        if let Some(result) = self.detail_job.as_ref().and_then(Job::poll) {
            self.detail = Some(result);
            self.detail_job = None;
        }
    }

    fn ui(&mut self, ui: &mut Ui, _: &mut eframe::Frame) {
        if self.account.user().is_some() || self.smoke.as_ref().is_some_and(|smoke| smoke.search) {
            self.dashboard(ui);
        } else {
            egui::CentralPanel::default()
                .frame(Frame::NONE.fill(theme::CANVAS))
                .show(ui, |ui| {
                    self.account.show(ui, self.icons.logo.id());
                });
        }
        self.smoke(ui.ctx());
    }
}

fn panel(fill: egui::Color32, margin: i8) -> Frame {
    Frame::NONE
        .fill(fill)
        .stroke(Stroke::new(1., theme::BORDER))
        .inner_margin(margin)
}

fn time_label(seconds: f32) -> String {
    let seconds = seconds as u64;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn track_list(ui: &mut Ui, icons: &Icons, player: &mut Player, tracks: &[Track], id: &str) {
    ScrollArea::vertical()
        .id_salt(id)
        .show(ui, |ui| tracks_section(ui, icons, player, tracks));
}

fn tracks_section(ui: &mut Ui, icons: &Icons, player: &mut Player, tracks: &[Track]) {
    for (index, track) in tracks.iter().enumerate() {
        ui.push_id(index, |ui| {
            let mut title = track.title.clone();
            if !track.artists.is_empty() {
                title.push_str("  ·  ");
                title.push_str(&track.artists);
            }
            let playing = player
                .queue
                .current()
                .is_some_and(|current| current.id == track.id);
            let enabled = track.only_on_device.is_none() && track.catalog_unavailable != Some(true);
            let button = Button::image_and_text(theme::icon(&icons.play, 16., "Play"), title)
                .truncate()
                .selected(playing)
                .frame(playing)
                .min_size(egui::vec2(ui.available_width(), 32.));
            let response = ui.add_enabled(enabled, button);
            if response.clicked() {
                let playable = |track: &&Track| {
                    track.only_on_device.is_none() && track.catalog_unavailable != Some(true)
                };
                let position = tracks[..index].iter().filter(playable).count();
                player.play(tracks.iter().filter(playable).cloned().collect(), position);
            }
            response.context_menu(|ui| {
                if ui
                    .add_enabled(enabled, Button::new("Add to queue"))
                    .clicked()
                {
                    player.queue.add_to_queue(track.clone());
                    ui.close();
                }
            });
        });
    }
}

fn capture(image: &egui::ColorImage, path: Option<&PathBuf>) -> Result<(usize, usize), String> {
    let [width, height] = image.size;
    let first = image
        .pixels
        .first()
        .ok_or("wgpu readback returned an empty framebuffer")?;
    if width < 640 || height < 480 || image.pixels.iter().all(|pixel| pixel == first) {
        return Err("wgpu readback returned an incomplete or blank frame".into());
    }
    if let Some(path) = path {
        let bytes: Vec<_> = image
            .pixels
            .iter()
            .flat_map(|pixel| pixel.to_srgba_unmultiplied())
            .collect();
        image::save_buffer(
            path,
            &bytes,
            width as u32,
            height as u32,
            image::ColorType::Rgba8,
        )
        .map_err(|error| format!("Could not save the smoke screenshot: {error}"))?;
    }
    Ok((width, height))
}
