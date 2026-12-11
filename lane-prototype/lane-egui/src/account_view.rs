use std::sync::{
    Arc,
    mpsc::{self, Receiver, Sender, TryRecvError},
};

use eframe::egui::{self, Color32, FontId, Pos2, Rect, RichText, Sense, Vec2};
use lane_core::{
    account::{DailyMix, User, UserPlaylistDetails},
    catalog::UserPlaylist,
    client_track::{Track, TrackDate},
    library::LikedLibrary,
    mixes::{MIX_ARTIST_COUNT, mix_artist_names},
};
use lane_platform::account::{AccountClient, Error, account_lock, collection_date_ms};
use zeroize::Zeroizing;

const SERVICE_UNAVAILABLE: &str = "The account service stopped. Reopen Lane and try again.";

enum Command {
    Restore,
    Login {
        email: String,
        password: Zeroizing<String>,
    },
    Logout,
    ReadHome(String),
    ReadLikes {
        owner: String,
        user: String,
    },
    ReadPlaylists(String),
    ReadPlaylist {
        owner: String,
        id: String,
    },
}

struct Session {
    user: User,
    key: String,
}

enum Event {
    SignedIn(Session, &'static str),
    SignedOut(&'static str),
    Likes {
        owner: String,
        tracks: Result<Vec<Arc<Track>>, &'static str>,
    },
    Playlists {
        owner: String,
        rows: Result<Vec<UserPlaylist>, &'static str>,
    },
    Playlist {
        owner: String,
        id: String,
        contents: Result<PlaylistContents, &'static str>,
    },
    Recent {
        owner: String,
        tracks: Result<Vec<Track>, &'static str>,
    },
    Mixes {
        owner: String,
        mixes: Result<Vec<HomeMix>, &'static str>,
    },
    Failed {
        message: &'static str,
        recoverable: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Ready,
    Recoverable,
    Busy,
    Unavailable,
}

pub(crate) struct PlaylistContents {
    pub playlist: UserPlaylist,
    pub tracks: Vec<Arc<Track>>,
}

pub(crate) struct HomeMix {
    pub title: String,
    pub artists: String,
    pub tracks: Vec<Track>,
}

type Read<T> = Option<Result<T, &'static str>>;

#[derive(Default)]
struct Home {
    recent: Read<Vec<Track>>,
    mixes: Read<Vec<HomeMix>>,
}

#[derive(Default)]
struct Library {
    likes: Read<Vec<Arc<Track>>>,
    playlists: Read<Vec<UserPlaylist>>,
    playlist: Option<(String, Read<PlaylistContents>)>,
}

pub(crate) struct AccountView {
    commands: Option<Sender<Command>>,
    events: Receiver<Event>,
    session: Option<Session>,
    library: Library,
    home: Home,
    phase: Phase,
    message: &'static str,
    email: String,
    password: Zeroizing<String>,
    focus: bool,
}

impl AccountView {
    pub(crate) fn new(ctx: egui::Context) -> Self {
        let (commands, requests) = mpsc::channel();
        let (responses, events) = mpsc::channel();
        let mut view = Self::from_channels(Some(commands), events);
        let started = std::thread::Builder::new()
            .name("lane-account".into())
            .spawn(move || work(requests, responses, ctx));
        if started.is_ok() {
            view.send(Command::Restore, "Restoring session…");
        } else {
            view.unavailable();
        }
        view
    }

    fn from_channels(commands: Option<Sender<Command>>, events: Receiver<Event>) -> Self {
        Self {
            commands,
            events,
            session: None,
            library: Library::default(),
            home: Home::default(),
            phase: Phase::Ready,
            message: "",
            email: String::new(),
            password: Zeroizing::default(),
            focus: false,
        }
    }

    /// Render the login screen for visual smoke checks without an account worker.
    pub(crate) fn signed_out_for_smoke() -> Self {
        Self::from_channels(None, mpsc::channel().1)
    }

    pub(crate) fn user(&self) -> Option<&User> {
        self.session.as_ref().map(|session| &session.user)
    }

    pub(crate) fn account_key(&self) -> Option<&str> {
        self.session.as_ref().map(|session| session.key.as_str())
    }

    pub(crate) fn backend(&self) -> Option<&str> {
        self.account_key()
            .and_then(|key| key.split_once(':').map(|(backend, _)| backend))
    }

    pub(crate) fn liked_tracks(&self) -> &[Arc<Track>] {
        self.likes().and_then(Result::ok).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn likes(&self) -> Read<&Vec<Arc<Track>>> {
        as_read(&self.library.likes)
    }

    pub(crate) fn recent(&self) -> Read<&Vec<Track>> {
        as_read(&self.home.recent)
    }

    pub(crate) fn daily_mixes(&self) -> Read<&Vec<HomeMix>> {
        as_read(&self.home.mixes)
    }

    pub(crate) fn request_home(&mut self) {
        if let Some(owner) = self.account_key().map(str::to_owned)
            && self.send_read(Command::ReadHome(owner))
        {
            self.home = Home::default();
        }
    }

    pub(crate) fn playlists(&self) -> Read<&Vec<UserPlaylist>> {
        as_read(&self.library.playlists)
    }

    pub(crate) fn playlist(&self, id: &str) -> Read<&PlaylistContents> {
        self.library
            .playlist
            .as_ref()
            .filter(|(selected, _)| selected == id)
            .and_then(|(_, result)| as_read(result))
    }

    pub(crate) fn request_likes(&mut self) {
        if let Some(session) = &self.session
            && self.send_read(Command::ReadLikes {
                owner: session.key.clone(),
                user: session.user.id.clone(),
            })
        {
            self.library.likes = None;
        }
    }

    pub(crate) fn request_playlists(&mut self) {
        if let Some(owner) = self.account_key().map(str::to_owned) {
            if self.send_read(Command::ReadPlaylists(owner)) {
                self.library.playlists = None;
            }
        }
    }

    pub(crate) fn request_playlist(&mut self, id: &str) {
        if let Some(owner) = self.account_key().map(str::to_owned) {
            let id = id.to_owned();
            if self.send_read(Command::ReadPlaylist {
                owner,
                id: id.clone(),
            }) {
                self.library.playlist = Some((id, None));
            }
        }
    }

    fn send_read(&self, command: Command) -> bool {
        !self.busy()
            && self
                .commands
                .as_ref()
                .is_some_and(|tx| tx.send(command).is_ok())
    }

    pub(crate) fn status_message(&self) -> &str {
        self.message
    }

    pub(crate) fn busy(&self) -> bool {
        self.phase == Phase::Busy
    }

    pub(crate) fn logout(&mut self) {
        if !self.busy() {
            self.send(Command::Logout, "Signing out…");
        }
    }

    fn unavailable(&mut self) {
        self.commands = None;
        self.phase = Phase::Unavailable;
        self.message = SERVICE_UNAVAILABLE;
    }

    fn send(&mut self, command: Command, message: &'static str) {
        if self
            .commands
            .as_ref()
            .is_some_and(|tx| tx.send(command).is_ok())
        {
            self.phase = Phase::Busy;
            self.message = message;
        } else {
            self.unavailable();
        }
    }

    pub(crate) fn poll(&mut self) {
        if self.commands.is_none() {
            return;
        }
        loop {
            match self.events.try_recv() {
                Ok(event) => self.apply(event),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    self.commands = None;
                    if self.message.is_empty() || self.busy() {
                        self.message = SERVICE_UNAVAILABLE;
                    }
                    self.phase = Phase::Unavailable;
                    break;
                }
            }
        }
    }

    fn apply(&mut self, event: Event) {
        match event {
            Event::SignedIn(session, message) => {
                if self.account_key() != Some(&session.key) {
                    self.library = Library::default();
                    self.home = Home::default();
                }
                self.session = Some(session);
                self.phase = Phase::Ready;
                self.message = message;
                self.email.clear();
                self.password = Zeroizing::default();
            }
            Event::SignedOut(message) => {
                self.session = None;
                self.library = Library::default();
                self.home = Home::default();
                self.phase = Phase::Ready;
                self.message = message;
                self.focus = true;
            }
            Event::Likes { owner, tracks } => {
                if self.account_key() == Some(&owner) {
                    self.library.likes = Some(tracks);
                }
            }
            Event::Playlists { owner, rows } => {
                if self.account_key() == Some(&owner) {
                    self.library.playlists = Some(rows);
                }
            }
            Event::Playlist {
                owner,
                id,
                contents,
            } => {
                if self.account_key() == Some(&owner)
                    && let Some((selected, result)) = &mut self.library.playlist
                    && *selected == id
                {
                    *result = Some(contents);
                }
            }
            Event::Recent { owner, tracks } => {
                if self.account_key() == Some(&owner) {
                    self.home.recent = Some(tracks);
                }
            }
            Event::Mixes { owner, mixes } => {
                if self.account_key() == Some(&owner) {
                    self.home.mixes = Some(mixes);
                }
            }
            Event::Failed {
                message,
                recoverable,
            } => {
                self.message = message;
                if recoverable && self.session.is_none() {
                    self.phase = Phase::Recoverable;
                } else {
                    self.phase = Phase::Ready;
                    self.focus = self.session.is_none();
                }
            }
        }
    }

    fn submit(&mut self) {
        if self.phase != Phase::Ready {
            return;
        }
        let email = self.email.trim().to_lowercase();
        if !email.contains('@') || self.password.is_empty() {
            self.message = "Enter your email and password.";
            self.focus = true;
            return;
        }
        let password = std::mem::take(&mut self.password);
        self.send(Command::Login { email, password }, "Signing in…");
    }

    pub(crate) fn show(&mut self, ui: &mut egui::Ui, logo: egui::TextureId) {
        let viewport = ui.available_rect_before_wrap();
        ui.allocate_rect(viewport, Sense::hover());
        let card = Rect::from_center_size(
            viewport.center(),
            Vec2::new((viewport.width() - 24.0).clamp(1.0, 780.0), 398.0),
        );
        let painter = ui.painter().with_clip_rect(viewport);
        painter.rect_filled(viewport, 0, rgb(24, 24, 26));
        diagonal(&painter, viewport, 0.05, 175.0, 20);
        diagonal(&painter, viewport, 0.68, 95.0, -18);
        diagonal(&painter, viewport, 0.97, 90.0, 13);
        painter.rect_filled(card, 22, rgb(31, 31, 32));
        painter.rect_stroke(
            card,
            22,
            egui::Stroke::new(1.0, Color32::from_white_alpha(12)),
            egui::StrokeKind::Inside,
        );

        let form_left = if card.width() >= 600.0 {
            let brand = Rect::from_min_size(
                card.min + Vec2::splat(10.0),
                Vec2::new((card.width() - 30.0) * 0.41, card.height() - 20.0),
            );
            paint_brand(&painter, brand, logo);
            brand.right() + 36.0
        } else {
            card.left() + 24.0
        };
        let form = Rect::from_min_max(
            Pos2::new(form_left, card.top() + 52.0),
            Pos2::new(card.right() - 32.0, card.bottom() - 24.0),
        );
        if form.width() > 0.0 {
            ui.scope_builder(
                egui::UiBuilder::new()
                    .max_rect(form)
                    .layout(egui::Layout::top_down(egui::Align::Min)),
                |ui| self.show_form(ui, form.width()),
            );
        }
    }

    fn show_form(&mut self, ui: &mut egui::Ui, width: f32) {
        ui.spacing_mut().item_spacing.y = 6.0;
        ui.label(RichText::new("Sign in to your account").size(22.0).strong());
        ui.add_space(14.0);

        let ready = self.phase == Phase::Ready;
        let mut enter = false;
        ui.add_enabled_ui(ready, |ui| {
            let email_label = ui.label(RichText::new("Email").size(12.0));
            let email = ui
                .add(form_input(&mut self.email, "you@example.com", width))
                .labelled_by(email_label.id);
            ui.add_space(4.0);
            let password_label = ui.label(RichText::new("Password").size(12.0));
            let mut edited = form_input(&mut self.password, "Your password", width)
                .password(true)
                .show(ui);
            // Password-mode edits are masked, but egui keeps an ordinary undo history.
            edited.state.clear_undoer();
            edited.state.store(ui.ctx(), edited.response.id);
            let password = edited.response.response.labelled_by(password_label.id);
            if self.focus {
                if self.email.is_empty() {
                    email.request_focus();
                } else {
                    password.request_focus();
                }
                self.focus = false;
            }
            if ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                if email.lost_focus() {
                    password.request_focus();
                } else {
                    enter = password.lost_focus();
                }
            }
        });

        ui.allocate_ui_with_layout(
            Vec2::new(width, 34.0),
            egui::Layout::top_down(egui::Align::Min),
            |ui| {
                ui.label(
                    RichText::new(self.message)
                        .size(12.0)
                        .color(if self.busy() {
                            rgb(174, 174, 178)
                        } else {
                            rgb(255, 137, 137)
                        }),
                );
            },
        );
        if self.phase == Phase::Recoverable {
            ui.horizontal(|ui| {
                let size = Vec2::new((width - ui.spacing().item_spacing.x) / 2.0, 40.0);
                if account_button(ui, "Retry session", size, true, true).clicked() {
                    self.send(Command::Restore, "Restoring session…");
                }
                if account_button(ui, "Forget session", size, false, true).clicked() {
                    self.logout();
                }
            });
        } else {
            let label = if self.busy() {
                "Please wait…"
            } else {
                "Sign in"
            };
            if account_button(ui, label, Vec2::new(width, 44.0), true, ready).clicked() || enter {
                self.submit();
            }
        }
    }
}

fn account_button(
    ui: &mut egui::Ui,
    label: &str,
    size: Vec2,
    primary: bool,
    enabled: bool,
) -> egui::Response {
    let (fill, text) = if primary {
        (rgb(217, 217, 221), rgb(17, 17, 17))
    } else {
        (rgb(41, 41, 43), rgb(217, 217, 221))
    };
    let label = RichText::new(label).size(13.0).strong().color(text);
    let button = egui::Button::new((egui::Atom::grow(), label, egui::Atom::grow()))
        .gap(0.0)
        .fill(fill)
        .corner_radius(10)
        .min_size(size);
    let response = ui.add_enabled(enabled, button);
    if enabled && response.has_focus() {
        ui.painter().rect_stroke(
            response.rect.expand(2.0),
            12,
            egui::Stroke::new(1.0, Color32::from_white_alpha(145)),
            egui::StrokeKind::Outside,
        );
    }
    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use lane_core::account::Privacy;

    fn view_with_channel() -> (AccountView, Receiver<Command>, Sender<Event>) {
        let (commands, requests) = mpsc::channel();
        let (responses, events) = mpsc::channel();
        (
            AccountView::from_channels(Some(commands), events),
            requests,
            responses,
        )
    }

    fn session(backend: &str, id: &str) -> Session {
        Session {
            user: User {
                id: id.into(),
                email: None,
                username: None,
                display_name: None,
                avatar_url: None,
                bio: None,
                privacy: Privacy::default(),
            },
            key: format!("{backend}:{id}"),
        }
    }

    #[test]
    fn login_is_queued_once_and_clears_the_password_field() {
        let (mut view, requests, _responses) = view_with_channel();
        view.email = "  Example@Example.Invalid ".into();
        view.password = Zeroizing::new(String::from("synthetic"));

        view.submit();
        view.submit();

        assert!(view.busy());
        assert!(view.password.is_empty());
        match requests.try_recv().unwrap() {
            Command::Login { email, password } => {
                assert_eq!(email, "example@example.invalid");
                assert_eq!(password.as_str(), "synthetic");
            }
            _ => panic!("expected a login command"),
        }
        assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
    }

    #[test]
    fn recoverable_restore_failure_requires_retry_or_forgetting_the_session() {
        let (mut view, requests, responses) = view_with_channel();
        responses
            .send(Event::Failed {
                message: "Restore failed",
                recoverable: true,
            })
            .unwrap();
        view.poll();
        assert_eq!(view.phase, Phase::Recoverable);
        assert!(view.user().is_none());

        view.submit();
        assert!(matches!(requests.try_recv(), Err(TryRecvError::Empty)));
        view.logout();
        assert!(matches!(requests.try_recv(), Ok(Command::Logout)));
    }

    #[test]
    fn account_switch_and_sign_out_discard_previous_likes() {
        let (mut view, _, responses) = view_with_channel();
        responses
            .send(Event::SignedIn(session("liner", "fixture"), ""))
            .unwrap();
        responses
            .send(Event::Likes {
                owner: "liner:fixture".into(),
                tracks: Ok(vec![Arc::new(Track {
                    id: "example-track".into(),
                    ..Track::default()
                })]),
            })
            .unwrap();
        view.poll();
        assert_eq!(view.account_key(), Some("liner:fixture"));
        assert_eq!(view.liked_tracks().len(), 1);

        responses
            .send(Event::SignedIn(session("hyprr", "fixture"), ""))
            .unwrap();
        responses
            .send(Event::Likes {
                owner: "liner:fixture".into(),
                tracks: Ok(Vec::new()),
            })
            .unwrap();
        view.poll();
        assert_eq!(view.backend(), Some("hyprr"));
        assert!(view.liked_tracks().is_empty());

        responses.send(Event::SignedOut("")).unwrap();
        view.poll();
        assert!(view.user().is_none());
        assert!(view.account_key().is_none());
        assert!(view.liked_tracks().is_empty());
    }

    #[test]
    fn account_switch_discards_recent_and_daily_mix_data() {
        let (mut view, _, responses) = view_with_channel();
        responses
            .send(Event::SignedIn(session("liner", "fixture"), ""))
            .unwrap();
        responses
            .send(Event::Recent {
                owner: "liner:fixture".into(),
                tracks: Ok(vec![Track {
                    id: "old-track".into(),
                    ..Track::default()
                }]),
            })
            .unwrap();
        responses
            .send(Event::Mixes {
                owner: "liner:fixture".into(),
                mixes: Ok(vec![HomeMix {
                    title: "Old mix".into(),
                    artists: String::new(),
                    tracks: Vec::new(),
                }]),
            })
            .unwrap();
        view.poll();
        assert_eq!(view.recent().and_then(Result::ok).map(Vec::len), Some(1));
        assert_eq!(
            view.daily_mixes().and_then(Result::ok).map(Vec::len),
            Some(1)
        );

        responses
            .send(Event::SignedIn(session("hyprr", "fixture"), ""))
            .unwrap();
        responses
            .send(Event::Recent {
                owner: "liner:fixture".into(),
                tracks: Ok(Vec::new()),
            })
            .unwrap();
        view.poll();
        assert!(view.recent().is_none());
        assert!(view.daily_mixes().is_none());
    }

    #[test]
    fn a_late_playlist_read_cannot_update_a_different_owner_or_selection() {
        let (mut view, _requests, responses) = view_with_channel();
        responses
            .send(Event::SignedIn(session("liner", "fixture"), ""))
            .unwrap();
        view.poll();
        view.request_playlist("first");
        view.request_playlist("second");
        for (owner, id) in [("liner:fixture", "first"), ("hyprr:fixture", "second")] {
            responses
                .send(Event::Playlist {
                    owner: owner.into(),
                    id: id.into(),
                    contents: Err("stale result"),
                })
                .unwrap();
        }
        view.poll();
        assert!(view.playlist("second").is_none());
        responses
            .send(Event::Playlist {
                owner: "liner:fixture".into(),
                id: "second".into(),
                contents: Err("current result"),
            })
            .unwrap();
        view.poll();
        assert!(matches!(
            view.playlist("second"),
            Some(Err("current result"))
        ));
    }

    #[test]
    fn signed_out_smoke_has_no_account_worker() {
        let mut view = AccountView::signed_out_for_smoke();
        assert!(view.commands.is_none());
        assert!(view.user().is_none());
        view.poll();
        assert_eq!(view.phase, Phase::Ready);
    }

    #[test]
    fn account_button_labels_are_centered_with_or_without_focus() {
        for (label, width, primary, enabled) in [
            ("Sign in", 392.0, true, true),
            ("Please wait…", 392.0, true, false),
            ("Retry session", 192.0, true, true),
            ("Forget session", 192.0, false, true),
        ] {
            let ctx = egui::Context::default();
            let mut rect = Rect::NOTHING;
            let mut size = None;
            let render = |ui: &mut egui::Ui| {
                let response = account_button(ui, label, Vec2::new(width, 44.0), primary, enabled);
                rect = response.rect;
                size = Some(response.id);
            };
            let mut output = ctx.run_ui(egui::RawInput::default(), render);
            output.textures_delta.clear();
            let center = output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::Shape::Text(text) if text.galley.text() == label => {
                        Some(text.pos + text.galley.rect.center().to_vec2())
                    }
                    _ => None,
                });
            let center = center.expect("button label was painted");
            assert!(
                center.distance(rect.center()) <= 1.0,
                "{label} at {center:?} in {rect:?}"
            );

            if enabled {
                ctx.memory_mut(|memory| memory.request_focus(size.unwrap()));
                let mut focused = ctx.run_ui(egui::RawInput::default(), |ui| {
                    account_button(ui, label, Vec2::new(width, 44.0), primary, enabled);
                });
                focused.textures_delta.clear();
                assert!(focused.shapes.iter().any(|shape| match &shape.shape {
                    egui::Shape::Rect(ring) => ring.stroke.color == Color32::from_white_alpha(145),
                    _ => false,
                }));
            }
        }
    }
}

fn rgb(r: u8, g: u8, b: u8) -> Color32 {
    Color32::from_rgb(r, g, b)
}

fn form_input<'a>(text: &'a mut String, hint: &'static str, width: f32) -> egui::TextEdit<'a> {
    egui::TextEdit::singleline(text)
        .hint_text(hint)
        .font(FontId::proportional(14.0))
        .margin(egui::Margin::symmetric(12, 12))
        .desired_width(width)
        .background_color(rgb(18, 18, 18))
}

fn diagonal(painter: &egui::Painter, rect: Rect, x: f32, width: f32, opacity: i16) {
    let left = rect.left() + rect.width() * x;
    let shift = rect.height() * 0.51;
    let color = if opacity < 0 {
        Color32::from_black_alpha((-opacity) as u8)
    } else {
        Color32::from_white_alpha(opacity as u8)
    };
    painter.add(egui::Shape::convex_polygon(
        vec![
            Pos2::new(left - shift, rect.top()),
            Pos2::new(left - shift + width, rect.top()),
            Pos2::new(left + width, rect.bottom()),
            Pos2::new(left, rect.bottom()),
        ],
        color,
        egui::Stroke::NONE,
    ));
}

fn paint_brand(painter: &egui::Painter, panel: Rect, logo: egui::TextureId) {
    painter.rect_filled(panel, 14, rgb(48, 48, 51));
    let left = panel.left() + 28.0;
    painter.image(
        logo,
        Rect::from_min_size(Pos2::new(left, panel.top() + 24.0), Vec2::splat(30.0)),
        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    painter.text(
        Pos2::new(left + 40.0, panel.top() + 39.0),
        egui::Align2::LEFT_CENTER,
        "Lane",
        FontId::proportional(18.0),
        Color32::WHITE,
    );
    painter.text(
        Pos2::new(left, panel.bottom() - 139.0),
        egui::Align2::LEFT_TOP,
        "Your music, your\nway",
        FontId::proportional(29.0),
        Color32::WHITE,
    );
    painter.text(
        Pos2::new(left, panel.bottom() - 62.0),
        egui::Align2::LEFT_TOP,
        "Sign in and pick up right\nwhere you left off.",
        FontId::proportional(14.0),
        rgb(174, 174, 178),
    );
}

fn as_read<T>(result: &Read<T>) -> Read<&T> {
    result
        .as_ref()
        .map(|value| value.as_ref().map_err(|error| *error))
}

fn read_event<T>(
    client: &AccountClient,
    result: Result<T, Error>,
    event: impl FnOnce(Result<T, &'static str>) -> Event,
) -> Event {
    if client.has_session() {
        event(result.map_err(|error| error.message()))
    } else {
        Event::SignedOut(
            result
                .as_ref()
                .err()
                .map_or(Error::Expired.message(), Error::message),
        )
    }
}

fn playlists(client: &mut AccountClient, owner: String) -> Event {
    let rows = client.playlists().map(|mut rows| {
        rows.sort_by_key(|playlist| std::cmp::Reverse(collection_date_ms(&playlist.updated_at)));
        rows
    });
    read_event(client, rows, |rows| Event::Playlists { owner, rows })
}

fn likes(client: &mut AccountClient, owner: String, user: &str) -> Event {
    let mut library = LikedLibrary::default();
    let tracks = client
        .update_likes(user, &mut library)
        .map(|_| library.visible().to_vec());
    read_event(client, tracks, |tracks| Event::Likes { owner, tracks })
}

fn home_mix(mix: DailyMix) -> HomeMix {
    let tracks: Vec<Track> = mix.tracks.into_iter().map(Into::into).collect();
    let credits: Vec<_> = tracks.iter().collect();
    let artists = mix_artist_names(&mix.cluster_artists, &credits, MIX_ARTIST_COUNT).join(", ");
    HomeMix {
        title: mix.title,
        artists,
        tracks,
    }
}

fn read_home(
    client: &mut AccountClient,
    owner: String,
    publish: &impl Fn(Event) -> bool,
) -> Option<Event> {
    let tracks = client.history_page(None, 50).map(|page| {
        page.items
            .into_iter()
            .map(|item| item.track.into())
            .collect()
    });
    let recent = read_event(client, tracks, |tracks| Event::Recent {
        owner: owner.clone(),
        tracks,
    });
    if matches!(recent, Event::SignedOut(_)) {
        return Some(recent);
    }
    if !publish(recent) {
        return None;
    }
    let mixes = client.mixes().map(|mixes| {
        mixes
            .into_iter()
            .filter(|mix| !mix.tracks.is_empty())
            .map(home_mix)
            .collect()
    });
    Some(read_event(client, mixes, |mixes| Event::Mixes {
        owner,
        mixes,
    }))
}

fn activate_session(
    client: &mut AccountClient,
    user: User,
    key: String,
    publish: &impl Fn(Event) -> bool,
) -> Option<Event> {
    let warning = client
        .save_session()
        .as_ref()
        .err()
        .map_or("", Error::message);
    let user_id = user.id.clone();
    if !publish(Event::SignedIn(
        Session {
            user,
            key: key.clone(),
        },
        warning,
    )) {
        return None;
    }
    let home = read_home(client, key.clone(), publish)?;
    if matches!(home, Event::SignedOut(_)) {
        return Some(home);
    }
    if !publish(home) {
        return None;
    }
    let likes = likes(client, key.clone(), &user_id);
    if matches!(likes, Event::SignedOut(_)) {
        return Some(likes);
    }
    if !publish(likes) {
        return None;
    }
    Some(playlists(client, key))
}

fn playlist_contents(details: UserPlaylistDetails) -> PlaylistContents {
    let tracks = details
        .items
        .into_iter()
        .map(|item| {
            let mut track: Track = item.track.into();
            track.playlist_item_id = Some(item.id);
            track.playlist_added_at = Some(TrackDate::Text(item.added_at));
            Arc::new(track)
        })
        .collect();
    PlaylistContents {
        playlist: details.playlist,
        tracks,
    }
}

fn work(requests: Receiver<Command>, responses: Sender<Event>, ctx: egui::Context) {
    let publish = |event| {
        let delivered = responses.send(event).is_ok();
        ctx.request_repaint();
        delivered
    };
    let Some(_lock) = account_lock() else {
        publish(Event::Failed {
            message: "Close the other Lane native window and reopen this one.",
            recoverable: false,
        });
        return;
    };
    let mut client = match AccountClient::new() {
        Ok(client) => client,
        Err(error) => {
            publish(Event::Failed {
                message: error.message(),
                recoverable: false,
            });
            return;
        }
    };
    let mut active_owner = None;
    while let Ok(command) = requests.recv() {
        let result = match command {
            Command::Restore => client.restore(),
            Command::Login { email, password } => client.login(&email, &password).map(Some),
            Command::Logout => {
                let result = client.logout();
                let message = result.as_ref().err().map_or("", Error::message);
                let event = if client.has_session() {
                    Event::Failed {
                        message,
                        recoverable: true,
                    }
                } else {
                    active_owner = None;
                    Event::SignedOut(message)
                };
                if !publish(event) {
                    break;
                }
                continue;
            }
            request => {
                let event = match request {
                    Command::ReadHome(owner) if active_owner.as_ref() == Some(&owner) => {
                        let Some(event) = read_home(&mut client, owner, &publish) else {
                            break;
                        };
                        event
                    }
                    Command::ReadLikes { owner, user } if active_owner.as_ref() == Some(&owner) => {
                        likes(&mut client, owner, &user)
                    }
                    Command::ReadPlaylists(owner) if active_owner.as_ref() == Some(&owner) => {
                        playlists(&mut client, owner)
                    }
                    Command::ReadPlaylist { owner, id }
                        if active_owner.as_ref() == Some(&owner) =>
                    {
                        let contents = client.playlist(&id).map(playlist_contents);
                        read_event(&client, contents, |contents| Event::Playlist {
                            owner,
                            id,
                            contents,
                        })
                    }
                    _ => continue,
                };
                if matches!(event, Event::SignedOut(_)) {
                    active_owner = None;
                }
                if !publish(event) {
                    break;
                }
                continue;
            }
        };
        let event = match result {
            Ok(Some(user)) => match client.account_key(&user) {
                Some(key) => {
                    active_owner = Some(key.clone());
                    let Some(event) = activate_session(&mut client, user, key, &publish) else {
                        break;
                    };
                    event
                }
                None => Event::SignedOut(Error::Expired.message()),
            },
            Ok(None) => Event::SignedOut(""),
            Err(Error::Expired) if !client.has_session() => {
                Event::SignedOut(Error::Expired.message())
            }
            Err(error) => Event::Failed {
                message: error.message(),
                recoverable: client.has_session()
                    || matches!(error, Error::Vault | Error::InvalidResponse),
            },
        };
        if matches!(event, Event::SignedOut(_)) {
            active_owner = None;
        }
        if !publish(event) {
            break;
        }
    }
}
