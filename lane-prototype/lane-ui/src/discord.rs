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
        _ => ("Lane".into(), 0),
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
        (if mode == 2 { &mut details } else { &mut state }).push_str(" (Paused)");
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
            json!({"label":"Lane on GitHub","url":"https://github.com/therikky-lk/lanes-app"}),
        );
    }
    if p.download_button {
        buttons.push(json!({"label":"Get Lane","url":"https://discord.gg/D5saRWxcUx"}));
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
    ready: SyncSender<String>,
) -> io::Result<()> {
    send(pipe, 0, &json!({"v":1,"client_id":"1561339119617974362"}))?;
    let hello = receive(pipe)?;
    if hello["evt"] != "READY" {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let _ = ready.send(text(
        hello["data"]["user"]["username"]
            .as_str()
            .unwrap_or("Discord"),
    ));
    let mut previous = Value::Null;
    let mut updated = Instant::now();
    for nonce in 1u64.. {
        let next = input.recv();
        let stopping = next.is_err();
        let value = next.unwrap_or(Value::Null);
        if value != previous || updated.elapsed() >= Duration::from_secs(30) {
            send(
                pipe,
                1,
                &json!({"cmd":"SET_ACTIVITY","nonce":nonce.to_string(),
                "args":{"pid":std::process::id(),"activity":value}}),
            )?;
            receive(pipe)?;
            previous = value;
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
    timer.start(TimerMode::Repeated, Duration::from_secs(1), move || {
        let Some(ui) = weak.upgrade() else { return };
        let settings = ui.global::<Settings>();
        let state = state.borrow();
        let player = &state.desktop.player;
        let prefs = &player.preferences.discord;
        if !prefs.enabled || owner.as_deref() != state.desktop.account_owner() {
            worker = None;
            owner = state.desktop.account_owner().map(str::to_owned);
            settings.set_discord_user("".into());
            if !prefs.enabled {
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
        if let Ok(name) = status.try_recv() {
            settings.set_discord_user(name.into());
        }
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
            retry = Instant::now() + Duration::from_secs(4);
        }
    });
    timer
}

#[cfg(test)]
mod tests {
    use super::*;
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
