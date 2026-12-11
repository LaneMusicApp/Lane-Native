//! Lazy lyric requests and stale-response protection for the native UI.
use std::{cell::RefCell, collections::VecDeque, rc::Rc,
    sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, TryRecvError}}};
use lane_core::client_track::Track;
use lane_platform::lyrics::{Lyrics, LyricsClient};
use slint::{ComponentHandle, ModelRc, VecModel};
use crate::{App, LyricRow, MainWindow, Shell, State};

struct Pending {
    id: String,
    cancelled: Arc<AtomicBool>,
    result: Receiver<Result<Option<Lyrics>, String>>,
}

#[derive(Default)]
pub(crate) struct View {
    client: Option<LyricsClient>,
    pending: Option<Pending>,
    target: Option<String>,
    loaded: Option<Lyrics>,
    cache: VecDeque<(String, Lyrics)>,
    offset_ms: f64,
    attempted: bool,
}

impl View {
    fn clear(&mut self, ui: &MainWindow, target: Option<String>) {
        if let Some(request) = &self.pending { request.cancelled.store(true, Ordering::Relaxed); }
        self.target = target;
        self.loaded = None;
        self.attempted = false;
        self.offset_ms = 0.0;
        let app = ui.global::<App>();
        app.set_lyrics_lines(ModelRc::new(VecModel::<LyricRow>::default()));
        app.set_lyrics_current(-1);
        app.set_lyrics_synced(false);
        app.set_lyrics_local(self.target.as_deref().is_some_and(|id| id.starts_with("local:")));
        app.set_lyrics_offset(0.0);
    }

    pub(crate) fn reset(&mut self, ui: &MainWindow) {
        self.clear(ui, None);
        self.cache.clear();
        let app = ui.global::<App>();
        app.set_lyrics_open(false);
        app.set_lyrics_tab(false);
    }

    fn show(&mut self, ui: &MainWindow, lyrics: Lyrics) {
        let app = ui.global::<App>();
        let rows = lyrics.lines.iter().map(|line| LyricRow {
            text: line.text.as_str().into(),
            timestamp_ms: line.at_ms.map_or(-1.0, |time| time as f32),
        }).collect::<Vec<_>>();
        app.set_lyrics_lines(ModelRc::new(VecModel::from(rows)));
        app.set_lyrics_synced(lyrics.synced);
        self.loaded = Some(lyrics);
    }

    pub(crate) fn update(&mut self, ui: &MainWindow, track: Option<&Track>, position: f64, online: bool) {
        let app = ui.global::<App>();
        let queue_open = if app.get_fullscreen_player() { app.get_fullscreen_queue_open() }
            else { ui.global::<Shell>().get_queue_open() };
        if !queue_open { app.set_lyrics_tab(false); }
        let visible = app.get_lyrics_open() || (queue_open && app.get_lyrics_tab());
        let target = visible.then(|| track.map(|track| track.id.clone())).flatten();
        if self.target != target {
            self.clear(ui, target.clone());
            app.set_lyrics_status(if target.is_some() { "Loading lyrics…" } else { "Select a track" }.into());
        }

        // At most one background request; rapid skipping does not spawn an
        // unbounded number of sockets. Old results never reach another track.
        let result = self.pending.as_ref().and_then(|pending| match pending.result.try_recv() {
            Ok(result) => Some(result),
            Err(TryRecvError::Disconnected) => Some(Err("Lyrics request stopped".into())),
            Err(TryRecvError::Empty) => None,
        });
        if let Some(result) = result {
            let pending = self.pending.take().unwrap();
            if !pending.cancelled.load(Ordering::Relaxed) && self.target.as_deref() == Some(pending.id.as_str()) {
                match result {
                    Ok(Some(lyrics)) => {
                        self.cache.retain(|(id, _)| id != &pending.id);
                        self.cache.push_back((pending.id, lyrics.clone()));
                        while self.cache.len() > 24 { self.cache.pop_front(); }
                        self.show(ui, lyrics);
                    }
                    Ok(None) => app.set_lyrics_status("No matching lyrics found in LRCLIB".into()),
                    Err(error) => app.set_lyrics_status(error.into()),
                }
            }
        }

        if let Some(track) = track.filter(|_| visible) {
            if !self.attempted && self.pending.is_none() {
                self.attempted = true;
                if let Some(lyrics) = self.cache.iter().find(|(id, _)| id == &track.id).map(|(_, lyrics)| lyrics.clone()) {
                    self.show(ui, lyrics);
                } else if track.id.starts_with("local:") {
                    let embedded = crate::local_media::root().and_then(|root| lane_platform::local_media::read_record(&root, &track.id))
                        .and_then(|record| record.lyrics);
                    if let Some(text) = embedded {
                        let lines = text.lines().take(600).filter(|line| !line.trim().is_empty())
                            .map(|line| lane_platform::lyrics::LyricLine { at_ms: None, text: line.chars().take(300).collect() }).collect();
                        self.show(ui, Lyrics { lines, synced: false });
                    } else { app.set_lyrics_status("No embedded lyrics in this local file".into()); }
                } else if !online {
                    app.set_lyrics_status("Lyrics unavailable in offline mode".into());
                } else {
                    if self.client.is_none() { self.client = LyricsClient::new().ok(); }
                    if let Some(client) = self.client.clone() {
                        let track = track.clone();
                        let id = track.id.clone();
                        let cancelled = Arc::new(AtomicBool::new(false));
                        let flag = cancelled.clone();
                        let (sender, result) = mpsc::sync_channel(1);
                        let spawn = std::thread::Builder::new().name("lane-lyrics".into()).spawn(move || {
                            let _ = sender.send(client.find(&track, &flag));
                        });
                        if spawn.is_ok() {
                            self.pending = Some(Pending { id, cancelled, result });
                        } else {
                            app.set_lyrics_status("Could not start lyrics request".into());
                        }
                    } else { app.set_lyrics_status("Lyrics service unavailable".into()); }
                }
            }
        }
        let active = self.loaded.as_ref().filter(|lyrics| lyrics.synced).map_or(-1, |lyrics| {
            let time = position - self.offset_ms;
            lyrics.lines.partition_point(|line| line.at_ms.is_some_and(|at| at as f64 <= time)) as i32 - 1
        });
        if app.get_lyrics_current() != active { app.set_lyrics_current(active); }
    }

    fn adjust(&mut self, ui: &MainWindow, delta: f32) {
        if delta.is_finite() {
            self.offset_ms = (self.offset_ms + f64::from(delta)).clamp(-10000.0, 10000.0);
            ui.global::<App>().set_lyrics_offset(self.offset_ms as f32);
        }
    }
}

pub(crate) fn publish(ui: &MainWindow, state: &mut State) {
    let player = &state.desktop.player;
    state.lyrics_view.update(ui, player.queue().current(), player.position_ms, state.catalog.is_some());
}

pub(crate) fn install(ui: &MainWindow, state: Rc<RefCell<State>>) {
    let app = ui.global::<App>();
    {
        let weak = ui.as_weak();
        let state = state.clone();
        app.on_request_lyrics(move || {
            if let Some(ui) = weak.upgrade() { if let Ok(mut state) = state.try_borrow_mut() { publish(&ui, &mut state); } }
        });
    }
    let weak = ui.as_weak();
    app.on_adjust_lyrics_offset(move |delta| {
        if let Some(ui) = weak.upgrade() {
            let mut state = state.borrow_mut();
            state.lyrics_view.adjust(&ui, delta);
            publish(&ui, &mut state);
        }
    });
}
