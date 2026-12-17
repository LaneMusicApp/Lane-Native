//! Discord IPC runs independently of the audio callback and the UI thread.
use crate::{MainWindow, Settings, State};
use lane_core::{
    client_track::Track,
    player_state::{DiscordPreferences, Status},
};
use serde_json::{Value, json};
use slint::{ComponentHandle, Timer, TimerMode};
use std::{
    cell::RefCell,
    io::{self, Read, Write},
    rc::Rc,
    sync::mpsc::{self, Receiver, SyncSender},
    time::{Duration, Instant, SystemTime},
};

fn text(value: &str) -> String {
    value
        .trim()
        .chars()
        .filter(|c| !c.is_control())
        .take(128)
        .collect()
}

// Discord may omit a custom avatar; derive its public default avatar locally.
#[derive(Debug, PartialEq, Eq)]
struct ReadyUser {
    name: String,
    avatar: Option<String>,
}

fn ready_user(user: &Value) -> ReadyUser {
    let name = text(user["username"].as_str().unwrap_or("Discord"));
    let avatar = user["id"].as_str().filter(|id| id.len() <= 20 && id.bytes().all(|c| c.is_ascii_digit()))
        .and_then(|id| {
            let snowflake = id.parse::<u64>().ok()?;
            if let Some(hash) = user["avatar"].as_str().filter(|h| {
                let hex = h.strip_prefix("a_").unwrap_or(h);
                hex.len() == 32 && hex.bytes().all(|c| c.is_ascii_hexdigit())
            }) {
                // A static PNG also works for animated avatars.
                Some(format!("https://cdn.discordapp.com/avatars/{id}/{hash}.png?size=128"))
            } else {
                let index = user["discriminator"].as_str().and_then(|n| n.parse::<u64>().ok())
                    .filter(|&n| n != 0).map_or((snowflake >> 22) % 6, |n| n % 5);
                Some(format!("https://cdn.discordapp.com/embed/avatars/{index}.png"))
            }
        });
    ReadyUser { name, avatar }
}

fn paused_text(value: &str) -> String {
    // Don't truncate away the paused marker for long artist/title combinations.
    let mut value: String = text(value).chars().take(119).collect();
    value.push_str(" (Paused)");
    value
}

fn activity(
    track: &Track,
    p: &DiscordPreferences,
    paused: bool,
    start: u64,
    duration: u64,
    badge: &str,
) -> Value {
    if track.id.starts_with("local:") || track.only_on_device.is_some() || (paused && !p.paused) {
        return Value::Null;
    }
    let (artist, title) = (text(&track.artists), text(&track.title));
    let (name, mode) = match p.format {
        1 => (artist.clone(), 1),
        2 => (title.clone(), 2),
        3 => (format!("{artist} - {title}"), 1),
        4 => (format!("{title} - {artist}"), 2),
        _ => ("Oryva".into(), 0),
    };
    let mut details = if mode == 2 {
        name.clone()
    } else {
        title.clone()
    };
    let mut state = if mode == 1 {
        name.clone()
    } else {
        artist.clone()
    };
    if paused {
        let field = if mode == 2 { &mut details } else { &mut state };
        *field = paused_text(field);
    }
    let mut a = json!({"type":2, "name":text(&name), "details":text(&details),
        "state":text(&state), "status_display_type":mode});
    if p.timeline && !paused && duration > 0 {
        a["timestamps"] = json!({"start":start,"end":start.saturating_add(duration)});
    }
    // Never pass local paths, signed URLs or account-specific query strings to Discord.
    let public = |url: &str| url.starts_with("https://") && !url.contains(['?', '#', '@']);
    if p.artwork && public(&track.cover_url) {
        a["assets"]["large_image"] = json!(track.cover_url);
        a["assets"]["large_text"] = json!(
            track
                .album
                .as_ref()
                .map(|album| text(&album.title))
                .unwrap_or(title)
        );
    }
    if p.artist_badge && public(badge) {
        a["assets"]["small_image"] = json!(badge);
        a["assets"]["small_text"] = json!(artist);
    }
    let mut buttons = vec![];
    if p.listen_button {
        buttons.push(
            json!({"label":"Oryva on GitHub","url":"https://github.com/LaneMusicApp/lanes-app"}),
        );
    }
    if p.download_button {
        buttons.push(json!({"label":"Get Oryva","url":"https://discord.gg/D5saRWxcUx"}));
    }
    if !buttons.is_empty() {
        a["buttons"] = Value::Array(buttons);
    }
    a
}

trait Pipe: Read + Write {}
impl<T: Read + Write> Pipe for T {}

fn connect() -> io::Result<Box<dyn Pipe>> {
    #[cfg(unix)]
    {
        use std::os::unix::net::UnixStream;
        for dir in std::env::var_os("XDG_RUNTIME_DIR")
            .map(std::path::PathBuf::from)
            .into_iter()
            .chain([std::env::temp_dir()])
        {
            for subdir in [
                "",
                "app/com.discordapp.Discord",
                "app/dev.vencord.Vesktop",
                "snap.discord",
            ] {
                for i in 0..10 {
                    if let Ok(stream) =
                        UnixStream::connect(dir.join(subdir).join(format!("discord-ipc-{i}")))
                    {
                        stream.set_read_timeout(Some(Duration::from_secs(3)))?;
                        stream.set_write_timeout(Some(Duration::from_secs(3)))?;
                        return Ok(Box::new(stream));
                    }
                }
            }
        }
    }
    #[cfg(windows)]
    for i in 0..10 {
        if let Ok(file) = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(format!(r"\\.\pipe\discord-ipc-{i}"))
        {
            return Ok(Box::new(file));
        }
    }
    Err(io::ErrorKind::NotConnected.into())
}

fn send(pipe: &mut dyn Pipe, op: u32, body: &Value) -> io::Result<()> {
    let bytes = serde_json::to_vec(body)?;
    pipe.write_all(&op.to_le_bytes())?;
    pipe.write_all(&(bytes.len() as u32).to_le_bytes())?;
    pipe.write_all(&bytes)
}

fn receive(pipe: &mut dyn Pipe) -> io::Result<Value> {
    loop {
        let mut header = [0; 8];
        pipe.read_exact(&mut header)?;
        let op = u32::from_le_bytes(header[..4].try_into().unwrap());
        let len = u32::from_le_bytes(header[4..].try_into().unwrap()) as usize;
        if len > 64 * 1024 {
            return Err(io::ErrorKind::InvalidData.into());
        }
        let mut body = vec![0; len];
        pipe.read_exact(&mut body)?;
        let value: Value = serde_json::from_slice(&body)?;
        match op {
            3 => send(pipe, 4, &value)?,
            1 if value["evt"] != "ERROR" => return Ok(value),
            _ => return Err(io::ErrorKind::ConnectionAborted.into()),
        }
    }
}

fn session(
    pipe: &mut dyn Pipe,
    input: Receiver<Value>,
    ready: SyncSender<ReadyUser>,
) -> io::Result<()> {
    send(pipe, 0, &json!({"v":1,"client_id":"1561339119617974362"}))?;
    let hello = receive(pipe)?;
    if hello["evt"] != "READY" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let _ = ready.send(ready_user(&hello["data"]["user"]));
    let mut previous: Option<Value> = None;
    let mut updated = Instant::now();
    for nonce in 1u64.. {
        let next = input.recv();
        let stopping = next.is_err();
        let value = next.unwrap_or(Value::Null);
        if previous.as_ref() != Some(&value) || updated.elapsed() >= Duration::from_secs(30) {
            send(
                pipe,
                1,
                &json!({"cmd":"SET_ACTIVITY","nonce":nonce.to_string(),
                "args":{"pid":std::process::id(),"activity":value}}),
            )?;
            // IPC may include unrelated dispatch events. Wait for the
            // actual SET_ACTIVITY acknowledgment before marking it updated.
            let expected = nonce.to_string();
            loop {
                let reply = receive(pipe)?;
                if reply["nonce"].as_str() == Some(expected.as_str()) { break; }
            }
            previous = Some(value);
            updated = Instant::now();
        }
        if stopping {
            break;
        }
    }
    Ok(())
}

pub(super) fn install(ui: &MainWindow, state: Rc<RefCell<State>>) -> Timer {
    let weak = ui.as_weak();
    let timer = Timer::default();
    let mut worker = None;
    let mut owner = None;
    let mut retry = Instant::now();
    let mut start = 0u64;
    let mut avatar_slot = 0;
    let mut avatar_loaded = false;
    timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        let Some(ui) = weak.upgrade() else { return };
        let settings = ui.global::<Settings>();
        let mut borrowed = state.borrow_mut();
        let state = &mut *borrowed;
        if !state.desktop.player.preferences.discord.enabled || owner.as_deref() != state.desktop.account_owner() {
            worker = None;
            owner = state.desktop.account_owner().map(str::to_owned);
            settings.set_discord_user("".into());
            settings.set_discord_avatar(slint::Image::default());
            avatar_slot = 0;
            avatar_loaded = false;
            if !state.desktop.player.preferences.discord.enabled {
                return;
            }
        }
        if worker.is_none() && Instant::now() >= retry {
            let (send, input) = mpsc::sync_channel(1);
            let (ready, status) = mpsc::sync_channel(1);
            let _ = std::thread::Builder::new()
                .name("lane-discord".into())
                .spawn(move || {
                    if let Ok(mut pipe) = connect() {
                        let _ = session(&mut *pipe, input, ready);
                    }
                });
            worker = Some((send, status));
        }
        let Some((send, status)) = &worker else {
            return;
        };
        if let Ok(user) = status.try_recv() {
            settings.set_discord_user(user.name.into());
            avatar_slot = user.avatar.as_deref().map_or(0, |url| state.register_cover(url));
            avatar_loaded = false;
            settings.set_discord_avatar(slint::Image::default());
        }
        if avatar_slot > 0 && !avatar_loaded
            && ui.global::<crate::Shell>().get_settings_open()
            && settings.get_page() == crate::SettingsPage::Discord
        {
            let key = crate::cover_key(avatar_slot as usize - 1, ui.window().scale_factor(), 64.0, 14.0);
            let image = state.cover_image(key);
            if image.size().width > 0 {
                settings.set_discord_avatar(image);
                avatar_loaded = true;
            }
        }
        let player = &state.desktop.player;
        let prefs = &player.preferences.discord;
        let value = match player.queue().current() {
            Some(track) if matches!(player.status, Status::Playing | Status::Paused) => {
                let now = SystemTime::now()
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_secs();
                let elapsed = now.saturating_sub((player.position_ms / 1000.) as u64);
                if elapsed.abs_diff(start) > 2 {
                    start = elapsed;
                }
                let badge = state
                    .saved_artists
                    .iter()
                    .find(|row| Some(row.id.as_str()) == track.artist_id.as_deref())
                    .map_or("", |row| row.cover_url.as_str());
                activity(
                    track,
                    prefs,
                    player.status == Status::Paused,
                    start,
                    (player.duration_ms.max(track.duration_ms) / 1000.) as u64,
                    badge,
                )
            }
            _ => Value::Null,
        };
        if let Err(mpsc::TrySendError::Disconnected(_)) = send.try_send(value) {
            worker = None;
            settings.set_discord_user("".into());
            settings.set_discord_avatar(slint::Image::default());
            avatar_slot = 0;
            avatar_loaded = false;
            retry = Instant::now() + Duration::from_secs(4);
        }
    });
    timer
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ready_user_uses_only_valid_discord_cdn_paths() {
        let valid = ready_user(&json!({"id":"123456789012345678","username":"Test","avatar":"0123456789abcdef0123456789abcdef"}));
        assert_eq!(valid.name, "Test");
        assert_eq!(valid.avatar.as_deref(), Some("https://cdn.discordapp.com/avatars/123456789012345678/0123456789abcdef0123456789abcdef.png?size=128"));
        assert!(ready_user(&json!({"id":"../private","avatar":"https://bad.invalid"})).avatar.is_none());
        assert_eq!(ready_user(&json!({"id":"123","discriminator":"0004"})).avatar.as_deref(),
            Some("https://cdn.discordapp.com/embed/avatars/4.png"));
    }

    #[test]
    fn pause_marker_is_preserved_in_all_formats() {
        let track = Track { title: "x".repeat(160), artists: "y".repeat(160), ..Default::default() };
        for format in 0..5 {
            let prefs = DiscordPreferences { format, ..Default::default() };
            let a = activity(&track, &prefs, true, 10, 90, "");
            if format == 0 { assert_eq!(a["name"], "Oryva"); }
            assert!(a["details"].as_str().unwrap().ends_with(" (Paused)") ||
                a["state"].as_str().unwrap().ends_with(" (Paused)"));
            assert!(a.get("timestamps").is_none());
        }
    }

    #[test]
    fn paused_format_and_private_artwork() {
        let mut track = Track {
            title: "Test".into(),
            artists: "Example".into(),
            cover_url: "https://example.invalid/a?signature=private".into(),
            ..Default::default()
        };
        let mut prefs = DiscordPreferences {
            format: 4,
            ..Default::default()
        };
        let a = activity(&track, &prefs, true, 10, 90, "");
        assert_eq!(a["details"], "Test - Example (Paused)");
        assert!(a.get("timestamps").is_none() && a.get("assets").is_none());
        prefs.paused = false;
        assert!(activity(&track, &prefs, true, 10, 90, "").is_null());
        assert_eq!(
            activity(&track, &prefs, false, 10, 90, "")["timestamps"]["end"],
            100
        );
        track.id = "local:test".into();
        assert!(activity(&track, &prefs, false, 10, 90, "").is_null());
    }
}
