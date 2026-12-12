use crate::{MainWindow, Settings, State, publish_player};
use lane_core::{client_track::Track, player_state::Status, playback_queue::PlaybackAction};
use lane_platform::connect::{self, Event, Link, now};
use serde_json::{Value, json};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use std::{cell::RefCell, rc::Rc, time::Duration};

struct Peer {
    id: String,
    name: String,
    seen: u64,
    last_message: u64,
    last_seq: u64,
}

struct Session {
    owner: Option<String>,
    link: Link,
    id: String,
    peers: Vec<Peer>,
    heartbeat: u64,
    seq: u64,
    epoch: u64,
    clock: u64,
    last_session: Option<u64>,
    was_active: bool,
    last_state: Option<Value>,
    online: bool,
    theme: (bool, String, String),
    version: u64,
    pending: Option<(String, u64, u64)>,
}

fn theme(state: &State) -> (bool, String, String) {
    let prefs = &state.desktop.player.preferences;
    (
        prefs.sync_theme,
        prefs.theme_preset.clone(),
        prefs.custom_color.clone(),
    )
}

fn wire(track: &Track) -> Option<Value> {
    if track.id.starts_with("local:") || track.only_on_device.is_some() {
        return None;
    }
    let cover = if track.cover_url.starts_with("https://") && track.cover_url.len() <= 384 && !track.cover_url.contains(['?', '@'])
    {
        &track.cover_url
    } else {
        ""
    };
    Some(
        json!({"id":track.id,"title":track.title.chars().take(160).collect::<String>(),
            "artists":track.artists.chars().take(160).collect::<String>(),"coverUrl":cover,"durationMs":track.duration_ms,
            "explicit":track.explicit.unwrap_or(false)}),
    )
}

fn remote_track(value: &Value) -> Option<Track> {
    let id = value["id"].as_str()?;
    if id.is_empty()
        || id.len() > 200
        || id.starts_with("local:")
        || !id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_:.".contains(&b))
    {
        return None;
    }
    let duration_ms = value["durationMs"].as_f64()?;
    if !(0.0..=86_400_000.).contains(&duration_ms) {
        return None;
    }
    // Never use a peer-provided URL for file or network access.
    Some(Track {
        id: id.into(),
        title: value["title"].as_str()?.into(),
        artists: value["artists"].as_str()?.into(),
        duration_ms,
        ..Default::default()
    })
}

impl Session {
    fn send(&self, settings: &Settings, mut payload: Value) -> bool {
        let time = now();
        payload["from"] = json!({"id":self.id,"name":settings.get_device_name().as_str(),"kind":"desktop","lastSeen":time});
        payload["clock"] = json!(time.max(self.clock));
        self.link.send.try_send(payload).is_ok()
    }

    fn refresh_epoch(&mut self, state: &State) {
        let p = &state.desktop.player;
        let active = matches!(p.status, Status::Playing | Status::Loading);
        let session = p.queue().session();
        if active && (!self.was_active || self.last_session != Some(session)) {
            self.clock = now().max(self.clock.saturating_add(1));
            self.epoch = self.clock;
        }
        self.was_active = active;
        self.last_session = Some(session);
    }

    fn broadcast(&mut self, settings: &Settings, state: &State, force: bool) {
        self.refresh_epoch(state);
        let p = &state.desktop.player;
        let track = p.queue().current().and_then(wire);
        let status = if track.is_none() { "idle" } else {
            match p.status {
                Status::Playing => "playing",
                Status::Loading => "loading",
                _ => "paused",
            }
        };
        let queue: Vec<_> = p.queue().entries().iter()
            .skip(p.queue().cursor().max(0) as usize).take(8)
            .map(|t| wire(t)).take_while(Option::is_some).flatten().collect();
        let time = now();
        let mut snapshot = json!({"track":track,"queue":queue,"status":status,
            "positionMs":p.position_ms,"at":time,"volume":p.preferences.volume,
            "epoch":self.epoch,"rate":p.preferences.playback_rate,"pitch":p.preferences.pitch_semitones});
        // Reserve room for sender metadata, nonce/tag overhead, and the 4 KiB
        // relay message limit. Retain the current track even if the queue is large.
        while serde_json::to_vec(&snapshot).is_ok_and(|bytes| bytes.len() > 2250) {
            if snapshot["queue"].as_array_mut().and_then(Vec::pop).is_none() { break; }
        }
        let changed = self.last_state.as_ref().is_none_or(|old| {
            let expected = old["positionMs"].as_f64().unwrap_or(0.0)
                + if old["status"] == "playing" { time.saturating_sub(old["at"].as_u64().unwrap_or(time)) as f64
                    * old["rate"].as_f64().unwrap_or(1.0) } else { 0.0 };
            ["track", "queue", "status", "volume", "epoch", "rate", "pitch"]
                .iter().any(|key| old[*key] != snapshot[*key])
                || (expected - p.position_ms).abs() > 2500.0
        });
        let elapsed = time.saturating_sub(self.heartbeat);
        if !force && (elapsed < 1200 || (!changed && elapsed < 25000)) { return; }
        self.seq = self.seq.saturating_add(1);
        snapshot["seq"] = json!(self.seq);
        let message = if snapshot["track"].is_null() {
            json!({"t":"hello","requestState":false})
        } else {
            json!({"t":"state","state":snapshot.clone()})
        };
        if self.send(settings, message) {
            self.heartbeat = time;
            self.last_state = Some(snapshot);
        }
    }

    fn transfer(&mut self, settings: &Settings, state: &State, target: &str) {
        let p = &state.desktop.player;
        if p.queue().current().and_then(wire).is_none() {
            settings.set_pairing_status("Select a catalog track first.".into());
            return;
        }
        let mut queue = vec![];
        for track in p
            .queue()
            .entries()
            .iter()
            .skip(p.queue().cursor().max(0) as usize)
            .take(8)
            .map(|t| wire(t)).take_while(Option::is_some).flatten()
        {
            queue.push(track);
            if serde_json::to_vec(&queue).map_or(true, |v| v.len() > 2400) {
                queue.pop();
                break;
            }
        }
        if !queue.is_empty()
            && self.send(
                settings,
                json!({"t":"takeover","to":target,"queue":queue,
            "index":0,"positionMs":p.position_ms,"at":now(),"playing":matches!(p.status, Status::Playing | Status::Loading),"context":null}),
            )
        {
            self.pending = Some((target.to_owned(), p.queue().session(), now()));
        } else {
            settings.set_pairing_status("Could not transfer playback.".into());
        }
    }

    fn receive(&mut self, ui: &MainWindow, state: &mut State, value: Value) {
        let settings = ui.global::<Settings>();
        let from = &value["from"];
        let (Some(id), Some(name), Some(sent)) = (
            from["id"].as_str(),
            from["name"].as_str(),
            from["lastSeen"].as_u64(),
        ) else {
            return;
        };
        if id == self.id || id.is_empty() || id.len() > 100 || sent.abs_diff(now()) > 60_000 {
            return;
        }
        let seq = if value["t"] == "state" { value["state"]["seq"].as_u64().unwrap_or(0) } else { 0 };
        if let Some(peer) = self.peers.iter_mut().find(|peer| peer.id == id) {
            if sent < peer.last_message {
                return;
            }
            if seq > 0 && seq <= peer.last_seq { return; }
            if seq > 0 { peer.last_seq = seq; }
            peer.seen = now();
            peer.last_message = sent;
            peer.name = name.chars().take(40).collect();
        } else if self.peers.len() < 32 {
            self.peers.push(Peer {
                id: id.into(),
                name: name.chars().take(40).collect(),
                seen: now(),
                last_message: sent,
                last_seq: seq,
            });
        } else {
            return;
        }
        self.clock = self.clock.max(value["clock"].as_u64().filter(|v| *v <= now() + 60_000).unwrap_or(0));
        self.refresh_epoch(state);
        let addressed = value["to"] == self.id;
        let playing = matches!(
            state.desktop.player.status,
            Status::Playing | Status::Loading
        );
        match value["t"].as_str().unwrap_or("") {
            "hello" => {
                if value["requestState"] != false {
                    self.broadcast(&settings, state, true);
                    if self.theme.0 { self.send_theme(&settings); }
                }
            }
            "bye" => self.peers.retain(|p| p.id != id),
            "state" if matches!(value["state"]["status"].as_str(), Some("playing" | "loading" | "paused")) => {
                if remote_track(&value["state"]["track"]).is_none() { return; }
                let remote_epoch = value["state"]["epoch"].as_u64().filter(|v| *v <= now() + 60_000).unwrap_or(0);
                self.clock = self.clock.max(remote_epoch);
                if let Some((target, session, start)) = &self.pending
                    && target == id
                    && *session == state.desktop.player.queue().session()
                    && sent >= *start
                    && now().saturating_sub(*start) < 20_000
                    && state
                        .desktop
                        .player
                        .queue()
                        .current()
                        .is_some_and(|t| value["state"]["track"]["id"] == t.id)
                {
                    // Do not cut the source audio until the target is actually playing.
                    if playing && value["state"]["status"] != "playing" {
                        return;
                    }
                    if playing {
                        state.desktop.toggle();
                    }
                    self.pending = None;
                    self.was_active = false;
                    publish_player(ui, state);
                } else if playing && matches!(value["state"]["status"].as_str(), Some("playing" | "loading"))
                    && (remote_epoch > self.epoch || (remote_epoch == self.epoch && id > self.id.as_str())) {
                    // The newer player wins, as in Electron. This prevents
                    // two simultaneous audio outputs; full mirror UI is separate.
                    state.desktop.toggle();
                    self.was_active = false;
                    publish_player(ui, state);
                }
            }
            "theme-settings" => {
                let incoming = &value["settings"];
                let version = incoming["themeVersion"].as_u64().unwrap_or(0);
                if !self.theme.0 || version <= self.version || version > now() + 60_000 {
                    return;
                }
                let prefs = &mut state.desktop.player.preferences;
                if incoming["syncEnabled"] == false {
                    prefs.sync_theme = false;
                } else if incoming["syncEnabled"] == true
                    && let Some(preset) = incoming["preset"].as_str()
                    && crate::settings::theme_index(preset).is_some()
                {
                    if preset == "custom"
                        && let Some(color) = incoming["customColor"].as_str()
                        && color.len() == 7
                        && color.starts_with('#')
                        && color[1..].bytes().all(|c| c.is_ascii_hexdigit())
                    {
                        prefs.custom_color = color.to_owned();
                    }
                    prefs.theme_preset = preset.to_owned();
                } else {
                    return;
                }
                crate::settings::publish(ui, prefs);
                state.save_playback_preferences(ui);
                self.theme = theme(state);
                self.version = version;
            }
            "takeover" if addressed => {
                let Some(tracks) = value["queue"].as_array().filter(|q| q.len() <= 8) else {
                    return;
                };
                let Some(index) = value["index"].as_u64().and_then(|i| usize::try_from(i).ok()) else { return };
                let Some(queue) = tracks.iter().map(remote_track).collect::<Option<Vec<_>>>()
                else {
                    return;
                };
                if index >= queue.len() {
                    return;
                }
                let pos = value["positionMs"].as_f64().unwrap_or(0.0).max(0.0);
                let transit = if value["playing"] == true {
                    now().saturating_sub(value["at"].as_u64().unwrap_or_else(now)).min(10_000) as f64
                } else { 0.0 };
                self.was_active = false;
                state.desktop.play_tracks_at(queue, index, "connect", pos + transit);
                if value["playing"] == false && state.desktop.player.status == Status::Loading {
                    state.desktop.toggle();
                }
                publish_player(ui, state);
                self.broadcast(&settings, state, true);
            }
            "cmd" if addressed => {
                let action = &value["action"];
                match action["type"].as_str().unwrap_or("") {
                    "toggle" => state.desktop.toggle(),
                    "play" if !playing => state.desktop.toggle(),
                    "pause" if playing => state.desktop.toggle(),
                    "next" => state.desktop.skip(true, false),
                    "prev" => state.desktop.skip(false, false),
                    "seek" => {
                        if let Some(ms) = action["positionMs"].as_f64() {
                            let fraction = ms / state.desktop.player.duration_ms.max(1.);
                            state.desktop.seek(fraction.clamp(0., 1.) as f32);
                        }
                    }
                    "volume" => {
                        if let Some(v) = action["volume"].as_f64() {
                            state.desktop.set_volume(v.clamp(0., 1.) as f32);
                        }
                    }
                    "rate" | "pitch" => {
                        let p = &mut state.desktop.player.preferences;
                        if let Some(v) = action["rate"].as_f64() { p.set_playback_rate(v); }
                        if let Some(v) = action["semitones"].as_f64() { p.set_pitch_semitones(v); }
                        state.desktop.sync_effects();
                        crate::effects::publish(ui, &state.desktop.player.preferences, &mut state.effects_view);
                        state.save_playback_preferences(ui);
                    }
                    "load" => {
                        let Some(tracks) = action["queue"].as_array().filter(|q| q.len() <= 8) else { return };
                        let Some(queue) = tracks.iter().map(remote_track).collect::<Option<Vec<_>>>() else { return };
                        let Some(index) = action["index"].as_u64().and_then(|i| usize::try_from(i).ok()).filter(|&i| i < queue.len()) else { return };
                        state.desktop.play_tracks(queue, index, "connect");
                    }
                    "reorder" => {
                        let Some(from) = action["fromIndex"].as_i64().and_then(|v| i32::try_from(v).ok()).filter(|v| *v >= 0) else { return };
                        let Some(to) = action["toIndex"].as_i64().and_then(|v| i32::try_from(v).ok()).filter(|v| *v >= 0) else { return };
                        let _ = state.desktop.player.edit_queue(0.0, |queue| {
                            let start = queue.cursor().saturating_add(1);
                            queue.reorder(start.saturating_add(from), start.saturating_add(to));
                            PlaybackAction::Unchanged
                        });
                        state.shown_queue_session = None;
                    }
                    "transfer" if action["to"] == id => self.transfer(&settings, state, id),
                    _ => return,
                }
                publish_player(ui, state);
                self.broadcast(&settings, state, true);
            }
            _ => {}
        }
    }

    fn send_theme(&self, settings: &Settings) {
        self.send(settings, json!({"t":"theme-settings","settings":{"syncEnabled":self.theme.0,
            "preferenceVersion":self.version,"themeVersion":self.version,"preset":self.theme.1,"customColor":self.theme.2}}));
    }
}

fn clear(settings: &Settings) {
    settings.set_peers(ModelRc::default());
    settings.set_pairing_code("".into());
    settings.set_pairing_status("".into());
}

pub(super) fn install(ui: &MainWindow, state: Rc<RefCell<State>>) -> Timer {
    let active = Rc::new(RefCell::new(None::<Session>));
    let settings = ui.global::<Settings>();
    settings.on_pair({
        let active = active.clone();
        let state = state.clone();
        let weak = ui.as_weak();
        move |input| {
            let Some(ui) = weak.upgrade() else { return };
            let settings = ui.global::<Settings>();
            if input.is_empty() {
                if let Some(session) = active.borrow_mut().take() {
                    session.send(&settings, json!({"t":"bye"}));
                }
                clear(&settings);
                return;
            }
            let Some(code) = connect::code(&input) else {
                settings.set_pairing_status("That code doesn't look right".into());
                return;
            };
            let Ok(link) = connect::start(&code) else {
                settings.set_pairing_status("Connection failed".into());
                return;
            };
            let state = state.borrow();
            let session = Session {
                owner: state.desktop.account_owner().map(str::to_owned),
                link,
                id: format!("native-{:032x}", fastrand::u128(..)),
                peers: vec![],
                online: false,
                heartbeat: 0,
                seq: 0,
                epoch: 0,
                clock: 0,
                last_session: None,
                was_active: false,
                last_state: None,
                theme: theme(&state),
                version: now(),
                pending: None,
            };
            settings.set_pairing_code(code.into());
            settings.set_pairing_status("Connecting…".into());
            session.send(&settings, json!({"t":"hello","requestState":true}));
            *active.borrow_mut() = Some(session);
        }
    });
    settings.on_transfer({
        let active = active.clone();
        let state = state.clone();
        let weak = ui.as_weak();
        move |index| {
            let mut active = active.borrow_mut();
            if let Some(session) = active.as_mut()
                && let Some(ui) = weak.upgrade()
                && let Some(id) = session.peers.get(index as usize).map(|p| p.id.clone())
                && session.owner.as_deref() == state.borrow().desktop.account_owner()
            {
                session.transfer(&ui.global::<Settings>(), &state.borrow(), &id);
            }
        }
    });
    let timer = Timer::default();
    let weak = ui.as_weak();
    timer.start(TimerMode::Repeated, Duration::from_millis(500), move || {
        let mut active = active.borrow_mut();
        let (Some(ui), Some(session)) = (weak.upgrade(), active.as_mut()) else { return };
        let settings = ui.global::<Settings>();
        if session.owner.as_deref() != state.borrow().desktop.account_owner() {
            *active = None;
            clear(&settings);
            return;
        }
        let mut changed = false;
        while let Ok(event) = session.link.events.try_recv() {
            match event {
                Event::Online(online) => {
                    changed |= online != session.online;
                    if online && !session.online {
                        session.send(&settings, json!({"t":"hello","requestState":true}));
                        session.broadcast(&settings, &state.borrow(), true);
                        if session.theme.0 { session.send_theme(&settings); }
                    }
                    session.online = online;
                }
                Event::Incoming(value) => {
                    session.receive(&ui, &mut state.borrow_mut(), value);
                    changed = true;
                }
            }
        }
        let old = session.peers.len();
        session.peers.retain(|p| now().saturating_sub(p.seen) < 150_000);
        if changed || old != session.peers.len() {
            settings.set_peers(ModelRc::new(VecModel::from(session.peers.iter().map(|p| p.name.as_str().into()).collect::<Vec<_>>())));
            settings.set_pairing_status(if !session.online { "Connecting…" } else if session.peers.is_empty() {
                "No other devices online. Enter the same pairing code in Lane on your other device."
            } else { "Tap to play here" }.into());
        }
        let state = state.borrow();
        if session.online {
            session.broadcast(&settings, &state, false);
        }
        let current = theme(&state);
        if current != session.theme {
            let send = session.theme.0 || current.0;
            session.theme = current;
            session.version = now();
            if send { session.send_theme(&settings); }
        }
    });
    timer
}
