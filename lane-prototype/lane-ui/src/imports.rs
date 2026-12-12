use crate::{MainWindow, Settings, State, account::Command};
use lane_core::client_track::Track;
use slint::{ComponentHandle, Timer, TimerMode};
use std::{cell::RefCell, io::Read, rc::Rc, sync::mpsc, time::Duration};

const MAX_BYTES: u64 = 16 * 1024 * 1024;
const INVALID: &str = "Expected a track CSV from Exportify";

pub(crate) enum Write {
    Create(String),
    Add(String, Box<Track>),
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
            if row.len() >= 512 { return Err(INVALID); }
            let mut field = String::new();
            if chars.next_if_eq(&'"').is_some() {
                loop {
                    let ch = chars.next().ok_or(INVALID)?;
                    if ch == '"' && chars.next_if_eq(&'"').is_none() { break; }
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
                Some('\r') => { chars.next_if_eq(&'\n'); }
                Some('\n') | None => {}
                _ => return Err(INVALID),
            }
            break;
        }
        let Some((uri, title, artists)) = columns else {
            let index = |name| row.iter().position(|v| v.trim().eq_ignore_ascii_case(name)).ok_or(INVALID);
            columns = Some((index("track uri")?, index("track name")?, index("artist name(s)")?));
            continue;
        };
        let get = |i: usize| row.get(i).map_or("", |v| v.trim());
        let Some(id) = get(uri).strip_prefix("spotify:track:") else { continue };
        if id.is_empty() || !id.bytes().all(|c| c.is_ascii_alphanumeric()) { continue; }
        let mut artist = String::new();
        for ch in get(artists).chars() {
            if ch == ',' {
                if artist.ends_with('\\') { artist.pop(); }
                else if !artist.trim().is_empty() { break; }
                else { continue; }
            }
            artist.push(ch);
        }
        if !get(title).is_empty() && !artist.trim().is_empty() {
            if tracks.len() >= 10_000 || get(title).len() > 1024 || artist.len() > 1024 { return Err("CSV is too large"); }
            tracks.push((get(title).into(), artist.trim().into()));
        }
    }
    if tracks.is_empty() { Err("The CSV contains no Spotify tracks") } else { Ok(tracks) }
}

struct Review { title: String, tracks: Vec<Track>, total: usize }
enum ResultState { Progress(String), Review(Review), Done(String) }
#[derive(Default)]
struct Import {
    owner: Option<String>,
    job: Option<mpsc::Receiver<ResultState>>,
    review: Option<Review>,
}

fn pick() -> Result<Option<(String, String)>, &'static str> {
    #[cfg(any(target_os = "linux", target_os = "windows", target_os = "macos"))]
    {
        let Some(path) = rfd::FileDialog::new().add_filter("Exportify CSV", &["csv"]).pick_file() else { return Ok(None) };
        let title = path.file_stem().and_then(|s| s.to_str()).unwrap_or("Spotify").trim();
        let mut text = String::new();
        let file = std::fs::File::open(&path).map_err(|_| "Could not read the file")?;
        if !file.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX_BYTES) { return Err("CSV is too large"); }
        file.take(MAX_BYTES + 1).read_to_string(&mut text).map_err(|_| INVALID)?;
        if text.len() as u64 > MAX_BYTES { return Err("CSV is too large"); }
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
        move || if let Some(ui) = weak.upgrade() {
            let settings = ui.global::<Settings>();
            if !settings.get_import_saving() { reset(&settings, &mut current.borrow_mut()); }
        }
    });
    settings.on_pick_csv({
        let weak = ui.as_weak();
        let current = current.clone();
        let state = state.clone();
        move || {
            let Some(ui) = weak.upgrade() else { return };
            let settings = ui.global::<Settings>();
            if settings.get_import_busy() { return; }
            let mut import = current.borrow_mut();
            reset(&settings, &mut import);
            let state = state.borrow();
            import.owner = state.desktop.account_owner().map(str::to_owned);
            let catalog = state.catalog.clone().filter(|_| import.owner.is_some());
            let (send, receive) = mpsc::sync_channel(2);
            import.job = Some(receive);
            settings.set_import_busy(true);
            settings.set_import_message("Exportify CSV".into());
            let _ = std::thread::Builder::new().name("lane-exportify".into()).spawn(move || {
                let result = (|| {
                    let Some((title, text)) = pick()? else { return Err("") };
                    let songs = parse(&text)?;
                    let catalog = catalog.ok_or("Sign in to your Lane account to import tracks.")?;
                    let total = songs.len();
                    let mut tracks = Vec::new();
                    let mut errors = 0;
                    for (i, (song, artist)) in songs.into_iter().enumerate() {
                        if let Err(mpsc::TrySendError::Disconnected(_)) = send.try_send(ResultState::Progress(format!("{title} · {i}/{total}"))) {
                            return Err("");
                        }
                        match catalog.chart_track(&song, &artist) {
                            Ok(found) => { errors = 0; tracks.extend(found); }
                            Err(_) => {
                                errors += 1;
                                if errors >= 3 { return Err("Could not reach the Lane catalog"); }
                            }
                        }
                    }
                    if tracks.is_empty() { return Err("No matching tracks found"); }
                    Ok(Review { title, total, tracks })
                })();
                let _ = send.send(result.map_or_else(|e: &str| ResultState::Done(e.into()), ResultState::Review));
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
            if import.owner.as_deref() != state.desktop.account_owner() { return; }
            let (Some(owner), Some(commands), Some(review)) = (import.owner.clone(), state.account_commands.clone(), import.review.take()) else { return };
            let (send, receive) = mpsc::sync_channel(2);
            import.job = Some(receive);
            settings.set_import_busy(true);
            settings.set_import_saving(true);
            settings.set_import_ready(false);
            let _ = std::thread::Builder::new().name("lane-save-import".into()).spawn(move || {
                // Yield the account worker between tracks for playback and logout.
                let write = |step| {
                    let (result, rx) = mpsc::sync_channel(1);
                    commands.send(Command::ImportStep { owner: owner.clone(), step, result }).map_err(|_| "Account unavailable")?;
                    rx.recv().unwrap_or(Err("Account unavailable"))
                };
                let mut saved = 0;
                let total = review.tracks.len();
                let result = (|| {
                    let id = write(Write::Create(review.title))?;
                    for track in review.tracks {
                        if let Err(mpsc::TrySendError::Disconnected(_)) = send.try_send(ResultState::Progress(format!("Saving {saved}/{total}"))) { return Err("Cancelled"); }
                        write(Write::Add(id.clone(), Box::new(track)))?;
                        saved += 1;
                    }
                    Ok("Playlist created")
                })();
                let _ = commands.send(Command::Sync);
                let _ = send.send(ResultState::Done(format!("{} · {saved}/{total}", result.unwrap_or_else(|error| error))));
            });
        }
    });
    let weak = ui.as_weak();
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(250), move || {
        let Some(ui) = weak.upgrade() else { return };
        let settings = ui.global::<Settings>();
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
                settings.set_import_message(format!("{} · {}/{} matched", review.title, review.tracks.len(), review.total).into());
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
    assert_eq!(parse(text).unwrap(), [("One \"Two\"\nThree".to_owned(), "A, B".to_owned())]);
    assert!(parse(&format!("{text}\n\"unterminated")).is_err());
    assert!(parse("artist,title\nx,y").is_err());
}
