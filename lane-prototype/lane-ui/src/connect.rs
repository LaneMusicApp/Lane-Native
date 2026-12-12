use crate::{MainWindow, Settings, State, publish_player};
use lane_core::{client_track::Track, player_state::Status};
use lane_platform::connect::{self, Event, Link, now};
use serde_json::{Value, json};
use slint::{ComponentHandle, ModelRc, Timer, TimerMode, VecModel};
use std::{cell::RefCell, rc::Rc, time::Duration};

struct Peer {
    id: String,
    name: String,
    seen: u64,
    last_message: u64,
}

struct Session {
    owner: Option<String>,
    link: Link,
    id: String,
    peers: Vec<Peer>,
    heartbeat: u64,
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
    let cover = if track.cover_url.starts_with("https://") && !track.cover_url.contains(['?', '@'])
    {
        &track.cover_url
    } else {
        ""
    };
    Some(
        json!({"id":track.id,"title":track.title,"artists":track.artists,"coverUrl":cover,"durationMs":track.duration_ms}),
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
        payload["clock"] = json!(time);
        self.link.send.try_send(payload).is_ok()
    }

    fn broadcast(&self, settings: &Settings, state: &State) {
        let p = &state.desktop.player;
        let track = p.queue().current().and_then(wire);
        let status = if track.is_none() {
            "idle"
        } else if p.status == Status::Playing {
            "playing"
        } else {
            "paused"
        };
        self.send(
            settings,
            json!({"t":"state","state":{"track":track,"status":status,
            "positionMs":p.position_ms,"at":now(),"volume":p.preferences.volume,"seq":now()}}),
        );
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
            .filter_map(|t| wire(t))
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
            "index":0,"positionMs":p.position_ms,"at":now(),"playing":true,"context":null}),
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
        if let Some(peer) = self.peers.iter_mut().find(|peer| peer.id == id) {
            if sent < peer.last_message {
                return;
            }
            peer.seen = now();
            peer.last_message = sent;
            peer.name = name.chars().take(40).collect();
        } else if self.peers.len() < 32 {
            self.peers.push(Peer {
                id: id.into(),
                name: name.chars().take(40).collect(),
                seen: now(),
                last_message: sent,
            });
        } else {
            return;
        }
        let addressed = value["to"] == self.id;
        let playing = matches!(
            state.desktop.player.status,
            Status::Playing | Status::Loading
        );
        match value["t"].as_str().unwrap_or("") {
            "hello" => {
                self.broadcast(&settings, state);
                if self.theme.0 {
                    self.send_theme(&settings);
                }
            }
            "bye" => self.peers.retain(|p| p.id != id),
            "state" if value["state"]["status"] == "playing" => {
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
                    if playing {
                        state.desktop.toggle();
                    }
                    self.pending = None;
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
                let Some(tracks) = value["queue"].as_array() else {
                    return;
                };
                let index = value["index"].as_u64().unwrap_or_default() as usize;
                let Some(queue) = tracks.iter().map(remote_track).collect::<Option<Vec<_>>>()
                else {
                    return;
                };
                if index >= queue.len() {
                    return;
                }
                state.desktop.play_tracks(queue, index, "connect");
                let duration = state.desktop.player.duration_ms;
                if let Some(pos) = value["positionMs"].as_f64()
                    && duration > 0.
                    && pos > 0.
                {
                    state.desktop.seek((pos / duration).clamp(0., 1.) as f32);
                }
                if value["playing"] == false {
                    state.desktop.toggle();
                }
                publish_player(ui, state);
                self.heartbeat = 0;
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
                    "transfer" if action["to"] == id => self.transfer(&settings, state, id),
                    _ => return,
                }
                publish_player(ui, state);
                self.broadcast(&settings, state);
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
                Event::Online(online) => { changed |= online != session.online; session.online = online; }
                Event::Incoming(value) => {
                    session.receive(&ui, &mut state.borrow_mut(), value);
                    changed = true;
                }
            }
        }
        let old = session.peers.len();
        session.peers.retain(|p| now().saturating_sub(p.seen) < 35_000);
        if changed || old != session.peers.len() {
            settings.set_peers(ModelRc::new(VecModel::from(session.peers.iter().map(|p| p.name.as_str().into()).collect::<Vec<_>>())));
            settings.set_pairing_status(if !session.online { "Connecting…" } else if session.peers.is_empty() {
                "No other devices online. Open Lane on another device signed in to this account."
            } else { "Tap to play here" }.into());
        }
        let state = state.borrow();
        if now().saturating_sub(session.heartbeat) >= 8000 {
            session.broadcast(&settings, &state);
            session.heartbeat = now();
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
