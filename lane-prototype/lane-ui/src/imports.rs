use crate::{MainWindow, ProviderAccount, Settings, SettingsPage, State, account::Command};
use lane_core::client_track::Track;
use lane_platform::integrations::{Access, Provider, ProviderProfile, ProviderRequest, ProviderSession};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{cell::RefCell, io::Read, rc::Rc, sync::{Arc, Weak, mpsc}, time::{Duration, Instant}};

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const INVALID: &str = "Expected a track CSV from Exportify";

pub(crate) enum Write {
    Create(String, &'static str),
    Add(String, Box<Track>),
    Like(Box<Track>),
}

fn linked(
    commands: &mpsc::Sender<Command>,
    owner: String,
    provider: Provider,
) -> Result<Access, &'static str> {
    session(commands, &owner, ProviderRequest::Read(provider, 0))?
        .session.filter(Access::active)
        .ok_or(match provider {
            Provider::Yandex => "Not signed in",
            Provider::Youtube => "",
        })
}

fn session(
    commands: &mpsc::Sender<Command>,
    owner: &str,
    request: ProviderRequest,
) -> Result<ProviderSession, &'static str> {
    let (result, rx) = mpsc::sync_channel(1);
    commands
        .send(Command::ProviderSession {
            owner: owner.to_owned(),
            request,
            result,
        })
        .map_err(|_| "Account unavailable")?;
    rx.recv().map_err(|_| "Account unavailable")?
}

#[derive(Clone, Copy, PartialEq, Eq, serde::Deserialize, serde::Serialize)]
pub(crate) enum Action { Check, Connect, Disconnect }

enum Update {
    Unchanged,
    Account(u64, Option<ProviderProfile>),
}

fn yandex_account(
    commands: &mpsc::Sender<Command>, owner: &str, action: Action, known: u64,
    alive: &Weak<()>,
) -> Result<Update, &'static str> {
    const SYNC: &str = "Could not sync the Yandex connection.";
    let remote = session(commands, owner, ProviderRequest::Read(Provider::Yandex, known))
        .map_err(|_| SYNC)?;
    if action == Action::Check && known > 0 && remote.revision == known {
        return Ok(Update::Unchanged);
    }
    let write = |access| {
        if alive.upgrade().is_none() { return Err("Account changed"); }
        session(commands, owner, ProviderRequest::SetYandex {
            revision: remote.revision, session: access,
        }).map_err(|_| SYNC)
    };
    let result = match action {
        Action::Disconnect => write(None)?,
        Action::Connect if remote.session.is_none() => {
            if alive.upgrade().is_none() { return Err("Account changed"); }
            #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
            {
                let Some(access) = crate::provider_window::yandex_login(alive)? else {
                    return Ok(Update::Unchanged);
                };
                write(Some(access))?
            }
            #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
            return Err("Link this account in Lane Desktop first, then try again.");
        }
        _ => remote,
    };
    // The grant is authoritative even when the optional identity API is down.
    let profile = result.session.filter(Access::active)
        .map(|access| access.profile(Provider::Yandex).unwrap_or_default());
    Ok(Update::Account(result.revision, profile))
}

#[derive(Default)]
struct Link {
    owner: Option<String>,
    alive: Arc<()>,
    job: Option<mpsc::Receiver<Result<Update, &'static str>>>,
    checked: Option<Instant>,
    revision: u64,
    avatar_slot: usize,
}

impl Link {
    fn start(&mut self, state: &State, account: &mut ProviderAccount, spotify: bool, action: Action) {
        // A click can arrive between account replacement and the next UI tick.
        if self.job.is_some() || self.owner.as_deref() != state.desktop.account_owner() { return; }
        let Some((commands, owner)) = state.account_commands.clone()
            .zip(self.owner.clone()) else { return };
        let (tx, rx) = mpsc::sync_channel(1);
        let alive = Arc::downgrade(&self.alive);
        let known = if action == Action::Check { self.revision } else { 0 };
        self.checked = Some(Instant::now());
        account.message = "".into();
        let worker = std::thread::Builder::new().name("lane-provider".into()).spawn(move || {
            let result = if spotify {
                #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
                { crate::provider_window::spotify(&owner, action, &alive).map(|p| Update::Account(0, p)) }
                #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
                { Err("Spotify sign-in is not available on this platform.") }
            } else {
                yandex_account(&commands, &owner, action, known, &alive)
            };
            let _ = tx.send(result);
        });
        if worker.is_ok() {
            self.job = Some(rx);
            account.busy = true;
            account.connecting = action == Action::Connect;
        } else {
            account.message = "Account unavailable".into();
        }
    }

    fn tick(&mut self, ui: &MainWindow, state: &mut State, page: SettingsPage) {
        let settings = ui.global::<Settings>();
        let spotify = page == SettingsPage::Spotify;
        let mut account = if spotify { settings.get_spotify_account() } else { settings.get_yandex_account() };
        let visible = ui.global::<crate::Shell>().get_settings_open() && settings.get_page() == page;
        if let Some(rx) = &self.job {
            let result = match rx.try_recv() {
                Err(mpsc::TryRecvError::Empty) => return,
                Err(_) => Err("Account unavailable"),
                Ok(result) => result,
            };
            self.job = None;
            account.busy = false;
            account.connecting = false;
            self.checked = Some(Instant::now());
            match result {
                Ok(Update::Account(revision, profile)) => {
                    self.revision = revision;
                    account.connected = profile.is_some();
                    let profile = profile.unwrap_or_default();
                    account.name = profile.name.into();
                    account.avatar = slint::Image::default();
                    self.avatar_slot = profile.avatar.as_deref().map_or(0, |url| state.register_cover(url) as usize);
                }
                Ok(Update::Unchanged) => {}
                Err(error) => account.message = error.into(),
            }
        } else if visible && self.checked.is_none_or(|t| !spotify && t.elapsed() >= Duration::from_secs(30))
            && !settings.get_import_busy() && !settings.get_import_ready() {
            self.start(state, &mut account, spotify, Action::Check);
        } else if visible && self.avatar_slot > 0 {
            let image = state.cover_image(crate::cover_key(self.avatar_slot - 1, ui.window().scale_factor(), 64.0, 14.0));
            if image.size().width == 0 { return; }
            self.avatar_slot = 0;
            account.avatar = image;
        } else { return; }
        if spotify { settings.set_spotify_account(account); } else { settings.set_yandex_account(account); }
    }
}

// Keep just the current CSV row. Exportify supports escaped quotes, quoted
// line breaks and backslash-escaped commas within individual artist names.
fn parse(text: &str) -> Result<Vec<(String, String)>, &'static str> {
    let mut chars = text.trim_start_matches('\u{feff}').chars().peekable();
    let mut columns = None;
    let mut tracks = Vec::new();
    while chars.peek().is_some() {
        let mut row = vec![];
        loop {
            if row.len() >= 512 {
                return Err(INVALID);
            }
            let mut field = String::new();
            if chars.next_if_eq(&'"').is_some() {
                loop {
                    let ch = chars.next().ok_or(INVALID)?;
                    if ch == '"' && chars.next_if_eq(&'"').is_none() {
                        break;
                    }
                    field.push(ch);
                }
            } else {
                while let Some(c) = chars.next_if(|c| !matches!(c, ',' | '\r' | '\n' | '"')) {
                    field.push(c);
                }
            }
            row.push(field);
            match chars.next() {
                Some(',') => continue,
                Some('\r') => {
                    chars.next_if_eq(&'\n');
                }
                Some('\n') | None => {}
                _ => return Err(INVALID),
            }
            break;
        }
        let Some((uri, title, artists)) = columns else {
            let index = |name| {
                row.iter()
                    .position(|v| v.trim().eq_ignore_ascii_case(name))
                    .ok_or(INVALID)
            };
            columns = Some((
                index("track uri")?,
                index("track name")?,
                index("artist name(s)")?,
            ));
            continue;
        };
        let get = |i: usize| row.get(i).map_or("", |v| v.trim());
        let Some(id) = get(uri).strip_prefix("spotify:track:") else {
            continue;
        };
        if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric()) {
            continue;
        }
        let mut artist = String::new();
        for ch in get(artists).chars() {
            if ch == ',' {
                if artist.ends_with('\\') {
                    artist.pop();
                } else if !artist.trim().is_empty() {
                    break;
                } else {
                    continue;
                }
            }
            artist.push(ch);
        }
        if !get(title).is_empty() && !artist.trim().is_empty() {
            if tracks.len() >= 10_000 || get(title).len() > 1024 || artist.len() > 1024 {
                return Err("CSV is too large");
            }
            tracks.push((get(title).into(), artist.trim().into()));
        }
    }
    if tracks.is_empty() {
        Err("The CSV contains no Spotify tracks")
    } else {
        Ok(tracks)
    }
}

struct Review {
    title: String,
    tracks: Vec<Track>,
    total: usize,
    yandex: bool,
}
enum ResultState {
    Progress(String),
    Review(Review),
    Done(String),
}
#[derive(Default)]
struct Import {
    owner: Option<String>,
    job: Option<mpsc::Receiver<ResultState>>,
    review: Option<Review>,
}

fn pick() -> Result<Option<(String, String)>, &'static str> {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        let Some(path) = rfd::FileDialog::new()
            .add_filter("Exportify CSV", &["csv"])
            .pick_file()
        else {
            return Ok(None);
        };
        let title = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Spotify")
            .trim();
        let mut text = String::new();
        let file = std::fs::File::open(&path).map_err(|_| "Could not read the file")?;
        if !file
            .metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES)
        {
            return Err("CSV is too large");
        }
        file.take(MAX_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|_| INVALID)?;
        if text.len() as u64 > MAX_BYTES {
            return Err("CSV is too large");
        }
        Ok(Some((title.chars().take(100).collect(), text)))
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
    Err("File picker unavailable")
}

fn reset(settings: &Settings, import: &mut Import) {
    import.job = None;
    import.review = None;
    settings.set_import_busy(false);
    settings.set_import_saving(false);
    settings.set_import_ready(false);
    settings.set_import_message("".into());
}

pub(super) fn install(ui: &MainWindow, state: Rc<RefCell<State>>) -> Timer {
    let current = Rc::new(RefCell::new(Import::default()));
    let settings = ui.global::<Settings>();
    settings.on_cancel_import({
        let weak = ui.as_weak();
        let current = current.clone();
        move || {
            if let Some(ui) = weak.upgrade() {
                let settings = ui.global::<Settings>();
                if !settings.get_import_saving() {
                    reset(&settings, &mut current.borrow_mut());
                }
            }
        }
    });
    settings.on_import_tracks({
        let weak = ui.as_weak();
        let current = current.clone();
        let state = state.clone();
        move |yandex| {
            let Some(ui) = weak.upgrade() else { return };
            let settings = ui.global::<Settings>();
            if settings.get_import_busy() {
                return;
            }
            let mut import = current.borrow_mut();
            reset(&settings, &mut import);
            let state = state.borrow();
            import.owner = state.desktop.account_owner().map(str::to_owned);
            let account = state.account_commands.clone().zip(import.owner.clone());
            let catalog = state.catalog.clone().filter(|_| import.owner.is_some());
            let (send, receive) = mpsc::sync_channel(2);
            import.job = Some(receive);
            settings.set_import_busy(true);
            settings.set_import_yandex(yandex);
            settings.set_import_message(
                if yandex {
                    "Reading liked tracks from Yandex Music…"
                } else {
                    "Exportify CSV"
                }
                .into(),
            );
            let _ = std::thread::Builder::new()
                .name("lane-match-import".into())
                .spawn(move || {
                    let result = (|| {
                        let (title, songs) = if yandex {
                            let (commands, owner) =
                                account.ok_or("Sign in to your Lane account to import tracks.")?;
                            let access = linked(&commands, owner, Provider::Yandex)?;
                            let songs = access.yandex_likes(|| {
                                matches!(
                                    send.try_send(ResultState::Progress(
                                        "Reading liked tracks from Yandex Music…".into()
                                    )),
                                    Err(mpsc::TrySendError::Disconnected(_))
                                )
                            })?;
                            ("Music from Yandex".to_owned(), songs)
                        } else {
                            let Some((title, text)) = pick()? else {
                                return Err("");
                            };
                            (title, parse(&text)?)
                        };
                        let catalog =
                            catalog.ok_or("Sign in to your Lane account to import tracks.")?;
                        let total = songs.len();
                        let mut tracks = Vec::new();
                        let mut errors = 0;
                        for (i, (song, artist)) in songs.into_iter().enumerate() {
                            if let Err(mpsc::TrySendError::Disconnected(_)) = send
                                .try_send(ResultState::Progress(format!("{title} · {i}/{total}")))
                            {
                                return Err("");
                            }
                            match catalog.chart_track(&song, &artist) {
                                Ok(found) => {
                                    errors = 0;
                                    tracks.extend(found);
                                }
                                Err(_) => {
                                    errors += 1;
                                    if errors >= 3 {
                                        return Err("Could not reach the Lane catalog");
                                    }
                                }
                            }
                        }
                        if tracks.is_empty() {
                            return Err("No matching tracks found");
                        }
                        Ok(Review {
                            title,
                            total,
                            tracks,
                            yandex,
                        })
                    })();
                    let _ =
                        send.send(result.map_or_else(
                            |e: &str| ResultState::Done(e.into()),
                            ResultState::Review,
                        ));
                });
        }
    });
    settings.on_confirm_import({
        let weak = ui.as_weak();
        let current = current.clone();
        let state = state.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let settings = ui.global::<Settings>();
            let mut import = current.borrow_mut();
            let state = state.borrow();
            if import.owner.as_deref() != state.desktop.account_owner() {
                return;
            }
            let (Some(owner), Some(commands), Some(review)) = (
                import.owner.clone(),
                state.account_commands.clone(),
                import.review.take(),
            ) else {
                return;
            };
            let also_like = review.yandex && state.desktop.player.preferences.yandex_also_like;
            let (send, receive) = mpsc::sync_channel(2);
            import.job = Some(receive);
            settings.set_import_busy(true);
            settings.set_import_saving(true);
            settings.set_import_ready(false);
            let _ = std::thread::Builder::new()
                .name("lane-save-import".into())
                .spawn(move || {
                    // Yield the account worker between tracks for playback and logout.
                    let write = |step| {
                        let (result, rx) = mpsc::sync_channel(1);
                        commands
                            .send(Command::ImportStep {
                                owner: owner.clone(),
                                step,
                                result,
                            })
                            .map_err(|_| "Account unavailable")?;
                        rx.recv().unwrap_or(Err("Account unavailable"))
                    };
                    let mut saved = 0;
                    let total = review.tracks.len();
                    let result = (|| {
                        let id = write(Write::Create(
                            review.title,
                            if review.yandex { "yandex" } else { "spotify" },
                        ))?;
                        for track in review.tracks {
                            if let Err(mpsc::TrySendError::Disconnected(_)) = send
                                .try_send(ResultState::Progress(format!("Saving {saved}/{total}")))
                            {
                                return Err("Cancelled");
                            }
                            write(Write::Add(id.clone(), Box::new(track.clone())))?;
                            saved += 1;
                            if also_like {
                                write(Write::Like(Box::new(track)))?;
                            }
                        }
                        Ok("Playlist created")
                    })();
                    let _ = commands.send(Command::Sync);
                    let _ = send.send(ResultState::Done(format!(
                        "{} · {saved}/{total}",
                        result.unwrap_or_else(|error| error)
                    )));
                });
        }
    });
    let (linked_tx, linked_rx) = mpsc::sync_channel(1);
    let generation = Rc::new(std::cell::Cell::new(0u64));
    settings.on_youtube_link({
        let generation = generation.clone();
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let settings = ui.global::<Settings>();
            let mut state = state.borrow_mut();
            if settings.get_provider_busy() {
                return;
            }
            if settings.get_youtube_connected() {
                state.collections.cancel_youtube(&ui);
                state.desktop.youtube = None;
                state.youtube_playlists.clear();
                settings.set_youtube_connected(false);
                settings.set_youtube_name("".into());
                settings.set_youtube_subtitle("".into());
                settings.set_youtube_avatar(slint::Image::default());
                settings.set_provider_message("".into());
                crate::collections::library_rows(&ui, &state);
                return;
            }
            let Some((commands, owner)) = state
                .account_commands
                .clone()
                .zip(state.desktop.account_owner().map(str::to_owned))
            else {
                settings.set_provider_message("Sign in to Lane first.".into());
                return;
            };
            let sync = state.desktop.player.preferences.youtube_library;
            let native = settings.get_youtube_oauth_connected();
            let request = generation.get();
            settings.set_provider_busy(true);
            settings.set_provider_message("".into());
            let send = linked_tx.clone();
            if std::thread::Builder::new()
                .name("lane-youtube-link".into())
                .spawn(move || {
                    let result = if native {
                        #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
                        { Access::native_youtube(&owner) }
                        #[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
                        { Err("Account unavailable") }
                    } else {
                        linked(&commands, owner.clone(), Provider::Youtube)
                    }.and_then(|access| {
                            // A token in the shared session is not proof of a
                            // working provider login. Check the real identity.
                            let profile = if native {
                                // Optional avatar and handle must not block a verified login.
                                access.profile(Provider::Youtube).unwrap_or_default()
                            } else {
                                access.profile(Provider::Youtube)?
                            };
                            let playlists = if sync { access.playlists() } else { Ok(vec![]) };
                            Ok((access, profile, playlists))
                        });
                    let _ = send.send((owner, request, result));
                })
                .is_err()
            {
                settings.set_provider_busy(false);
                settings.set_provider_message("Account unavailable".into());
            }
        }
    });
    let yandex = Rc::new(RefCell::new(Link::default()));
    let spotify = Rc::new(RefCell::new(Link::default()));
    let link = |service: Rc<RefCell<Link>>, is_spotify: bool| {
        let weak = ui.as_weak();
        let state = state.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let settings = ui.global::<Settings>();
            if settings.get_import_busy() || settings.get_import_ready() { return; }
            let mut account = if is_spotify { settings.get_spotify_account() } else { settings.get_yandex_account() };
            let action = if account.connected { Action::Disconnect } else { Action::Connect };
            service.borrow_mut().start(&state.borrow(), &mut account, is_spotify, action);
            if is_spotify { settings.set_spotify_account(account); } else { settings.set_yandex_account(account); }
        }
    };
    settings.on_yandex_link(link(yandex.clone(), false));
    settings.on_spotify_link(link(spotify.clone(), true));
    let weak = ui.as_weak();
    let timer = Timer::default();
    let mut prompted = None;
    let mut owner = None::<String>;
    let mut checked_youtube = false;
    let mut native_youtube = false;
    let mut youtube_avatar_slot = 0;
    let mut youtube_avatar_loaded = false;
    timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(ui) = weak.upgrade() else { return };
        let settings = ui.global::<Settings>();
        let current_owner = state.borrow().desktop.account_owner().map(str::to_owned);
        if owner != current_owner {
            generation.set(generation.get().wrapping_add(1));
            native_youtube = false;
            owner = current_owner;
            checked_youtube = false;
            youtube_avatar_slot = 0;
            youtube_avatar_loaded = false;
            settings.set_youtube_connected(false);
            settings.set_provider_message("".into());
            settings.set_youtube_name("".into());
            settings.set_youtube_subtitle("".into());
            settings.set_youtube_avatar(slint::Image::default());
            *yandex.borrow_mut() = Link { owner: owner.clone(), ..Link::default() };
            *spotify.borrow_mut() = Link { owner: owner.clone(), ..Link::default() };
            settings.set_yandex_account(ProviderAccount::default());
            settings.set_spotify_account(ProviderAccount::default());
            settings.set_provider_ready(owner.is_some() && state.borrow().account_commands.is_some());
            settings.set_provider_busy(false);
        }
        let native = settings.get_youtube_oauth_connected() && owner.is_some();
        if native != native_youtube {
            native_youtube = native;
            generation.set(generation.get().wrapping_add(1));
            settings.set_provider_busy(false);
            settings.set_provider_message("".into());
            checked_youtube = true;
            if settings.get_youtube_connected() {
                settings.invoke_youtube_link();
            }
            if native {
                settings.invoke_youtube_link();
            }
        }
        if let Ok((owner, request, result)) = linked_rx.try_recv()
            && request == generation.get()
        {
            let mut state = state.borrow_mut();
            if state.desktop.account_owner() == Some(&owner) {
                settings.set_provider_busy(false);
                match result {
                    Ok((access, profile, playlists)) => {
                        settings.set_youtube_connected(true);
                        settings.set_youtube_name(profile.name.into());
                        settings.set_youtube_subtitle(profile.subtitle.into());
                        youtube_avatar_slot = profile.avatar.as_deref().map_or(0, |url| state.register_cover(url));
                        youtube_avatar_loaded = false;
                        settings.set_youtube_avatar(slint::Image::default());
                        state.desktop.youtube = Some(std::sync::Arc::new(access));
                        match playlists {
                            Ok(playlists) => {
                                state.youtube_playlists = playlists
                                    .into_iter()
                                    .map(|(id, title)| {
                                        crate::collections::row(
                                            crate::collections::PLAYLIST,
                                            &id,
                                            &title,
                                            "YouTube",
                                            "",
                                        )
                                    })
                                    .collect()
                            }
                            Err(error) => settings.set_provider_message(error.into()),
                        }
                        crate::collections::library_rows(&ui, &state);
                    }
                    Err("Not signed in") if !native => settings.set_provider_message("".into()),
                    Err(error) => settings.set_provider_message(error.into()),
                }
            }
        }
        if settings.get_provider_ready() {
            let mut state = state.borrow_mut();
            yandex.borrow_mut().tick(&ui, &mut state, SettingsPage::Yandex);
            spotify.borrow_mut().tick(&ui, &mut state, SettingsPage::Spotify);
        }
        // Verify existing synced grants on first visit, only while signed in.
        // Never start a browser sign-in without the user's interaction.
        if owner.is_some() && ui.global::<crate::Shell>().get_settings_open() {
            if settings.get_page() == crate::SettingsPage::Youtube && !checked_youtube && !settings.get_youtube_busy() {
                checked_youtube = true;
                if !settings.get_youtube_connected() && !settings.get_provider_busy() { settings.invoke_youtube_link(); }
            }
            let mut state = state.borrow_mut();
            let scale = ui.window().scale_factor();
            if settings.get_page() == crate::SettingsPage::Youtube && settings.get_youtube_connected()
                && youtube_avatar_slot > 0 && !youtube_avatar_loaded {
                let image = state.cover_image(crate::cover_key(youtube_avatar_slot as usize - 1, scale, 64.0, 14.0));
                if image.size().width > 0 { settings.set_youtube_avatar(image); youtube_avatar_loaded = true; }
            }
        }
        if settings.get_youtube_connected()
            && state
                .borrow()
                .desktop
                .youtube
                .as_ref()
                .is_none_or(|a| !a.active())
        {
            settings.invoke_youtube_link();
            if native {
                settings.invoke_youtube_link();
            }
        }
        let session = ui.global::<crate::App>().get_youtube_retry_session();
        if !session.is_empty() && prompted.as_ref() != Some(&session)
            && !settings.get_youtube_oauth_connected() && !settings.get_youtube_busy()
            && !settings.get_youtube_connected()
            && !settings.get_youtube_declined() && !settings.get_youtube_notice()
        {
            settings.invoke_youtube_prompt();
            prompted = Some(session);
        } else if session.is_empty() {
            prompted = None;
        }
        let mut import = current.borrow_mut();
        if import.owner.as_deref() != state.borrow().desktop.account_owner() {
            reset(&settings, &mut import);
            import.owner = state.borrow().desktop.account_owner().map(str::to_owned);
        }
        let Some(job) = &import.job else { return };
        match job.try_recv() {
            Err(mpsc::TryRecvError::Empty) => (),
            Ok(ResultState::Progress(message)) => settings.set_import_message(message.into()),
            Ok(ResultState::Review(review)) => {
                reset(&settings, &mut import);
                settings.set_import_ready(true);
                settings.set_import_message(
                    format!(
                        "{} · {}/{} matched",
                        review.title,
                        review.tracks.len(),
                        review.total
                    )
                    .into(),
                );
                import.review = Some(review);
            }
            other => {
                reset(&settings, &mut import);
                settings.set_import_message(match other {
                    Ok(ResultState::Done(message)) => message.into(),
                    _ => "Import failed".into(),
                });
            }
        }
    });
    timer
}

#[test]
fn exportify_quotes_ids_and_artist_separators() {
    let text = "\u{feff}Artist Name(s),Track Name,Track URI\r\n\"A\\, B,C\",\"One \"\"Two\"\"\nThree\",spotify:track:12X\r\nbad,no,spotify:episode:xyz";
    assert_eq!(
        parse(text).unwrap(),
        [("One \"Two\"\nThree".to_owned(), "A, B".to_owned())]
    );
    assert!(parse(&format!("{text}\n\"unterminated")).is_err());
    assert!(parse("artist,title\nx,y").is_err());
}

#[test]
fn yandex_check_never_launches_login_and_disconnect_uses_current_revision() {
    let (tx, rx) = mpsc::channel();
    let live = Arc::new(());
    let alive = Arc::downgrade(&live);
    let account = std::thread::spawn(move || {
        for expected in [0, 7, 0] {
            let Command::ProviderSession { owner, request: ProviderRequest::Read(Provider::Yandex, known), result }
                = rx.recv().unwrap() else { panic!("expected read") };
            assert_eq!(owner, "liner:fixture");
            assert_eq!(known, expected);
            result.send(Ok(ProviderSession { revision: 7, session: None })).unwrap();
        }
        let Command::ProviderSession { owner, request: ProviderRequest::SetYandex { revision, session: None }, result }
            = rx.recv().unwrap() else { panic!("expected unlink") };
        assert_eq!(owner, "liner:fixture");
        assert_eq!(revision, 7);
        result.send(Ok(ProviderSession { revision: 8, session: None })).unwrap();
    });
    let run = |action, known| yandex_account(&tx, "liner:fixture", action, known, &alive).unwrap();
    assert!(matches!(run(Action::Check, 0), Update::Account(7, None)));
    assert!(matches!(run(Action::Check, 7), Update::Unchanged));
    assert!(matches!(run(Action::Disconnect, 0), Update::Account(8, None)));
    account.join().unwrap();
}
