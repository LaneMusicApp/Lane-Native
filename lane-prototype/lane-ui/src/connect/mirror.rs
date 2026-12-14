use super::{Track, Value, json, now, remote_track, wire};
use crate::{App, time_text};
use std::cell::Cell;

// A peer's player is a view, never the local audio queue or saved preferences.
pub(crate) struct Mirror {
    pub(super) id: String,
    pub(super) epoch: u64,
    pub(super) commands: Vec<Value>,
    pub(crate) queue: Vec<Track>,
    pub(crate) dirty: Cell<bool>,
    at: u64,
    position_ms: f64,
    playing: bool,
    loading: bool,
    volume: f32,
    pub(super) unmuted: f32,
    rate: f32,
    pitch: f32,
}

impl Mirror {
    pub(super) fn snapshot(id: &str, epoch: u64, data: &Value) -> Option<Self> {
        let track = remote_track(&data["track"])?;
        let mut queue = vec![track];
        if let Some(items) = data["queue"].as_array() {
            let start = items.iter().position(|t| t["id"] == queue[0].id).map_or(0, |i| i + 1);
            queue.extend(items.iter().skip(start).take(7).filter_map(remote_track));
        }
        let time = now();
        Some(Self {
            id: id.into(), epoch, queue, dirty: Cell::new(true), commands: vec![],
            at: data["at"].as_u64().unwrap_or(time).clamp(time.saturating_sub(5000), time),
            position_ms: data["positionMs"].as_f64().unwrap_or_default().max(0.0),
            playing: data["status"] == "playing", loading: data["status"] == "loading",
            volume: data["volume"].as_f64().unwrap_or(1.).clamp(0., 1.) as f32,
            unmuted: 1.,
            rate: data["rate"].as_f64().unwrap_or(1.).clamp(0.25, 4.) as f32,
            pitch: data["pitch"].as_f64().unwrap_or(0.).clamp(-24., 24.) as f32,
        })
    }

    pub(crate) fn position(&self) -> f64 {
        let elapsed = if self.playing { now().saturating_sub(self.at) as f64 * self.rate as f64 } else { 0. };
        (self.position_ms + elapsed).min(self.queue[0].duration_ms)
    }

    pub(crate) fn publish(&self, app: &App) {
        let position = self.position();
        let duration = self.queue[0].duration_ms;
        app.set_elapsed(time_text(position).into());
        app.set_duration_text(time_text(duration).into());
        app.set_duration_seconds((duration / 1000.) as f32);
        app.set_progress((position / duration.max(1.)) as f32);
        app.set_playing(self.playing);
        app.set_player_loading(self.loading);
        app.set_volume(self.volume);
        app.set_playback_rate(self.rate);
        app.set_pitch_semitones(self.pitch);
    }

    fn push(&mut self, action: Value) {
        // Collapse slider drags between relay flushes without dropping discrete skips.
        if matches!(action["type"].as_str(), Some("seek" | "volume" | "rate" | "pitch")) {
            self.commands.retain(|a| a["type"] != action["type"]);
        }
        if self.commands.len() < 32 { self.commands.push(action); }
    }

    pub(crate) fn toggle(&mut self) {
        self.position_ms = self.position();
        self.at = now();
        self.playing = !(self.playing || self.loading);
        self.loading = false;
        self.push(json!({"type": if self.playing { "play" } else { "pause" }}));
    }

    pub(crate) fn skip(&mut self, next: bool) {
        self.push(json!({"type": if next { "next" } else { "prev" }}));
    }

    pub(crate) fn seek(&mut self, fraction: f32) {
        self.position_ms = fraction.clamp(0., 1.) as f64 * self.queue[0].duration_ms;
        self.at = now();
        self.push(json!({"type":"seek","positionMs":self.position_ms}));
    }

    pub(crate) fn volume(&mut self, value: f32) {
        if self.volume > 0. { self.unmuted = self.volume; }
        self.volume = value.clamp(0., 1.);
        self.push(json!({"type":"volume","volume":self.volume}));
    }

    pub(crate) fn mute(&mut self) {
        self.volume(if self.volume > 0. { 0. } else { self.unmuted });
    }

    pub(crate) fn rate(&mut self, value: f32) {
        self.position_ms = self.position();
        self.at = now();
        self.rate = value;
        self.push(json!({"type":"rate","rate":value}));
    }

    pub(crate) fn pitch(&mut self, value: f32) {
        self.pitch = value;
        self.push(json!({"type":"pitch","semitones":value}));
    }

    pub(crate) fn load(&mut self, tracks: &[Track], start: usize) -> bool {
        if tracks.get(start).and_then(wire).is_none() { return false; }
        let queue: Vec<_> = tracks.iter().skip(start).take(8).filter_map(wire).collect();
        self.push(json!({"type":"load","queue":queue,"index":0,"context":null}));
        true
    }

    pub(crate) fn select(&mut self, position: i32) {
        if position == 0 { self.toggle(); }
        else if let Some(queue) = self.queue.get(position as usize..) {
            self.load(&queue.to_vec(), 0);
        }
    }

    pub(crate) fn reorder(&mut self, from: i32, to: i32) {
        if from <= 0 || to <= 0 || from.max(to) as usize >= self.queue.len() { return; }
        let track = self.queue.remove(from as usize);
        self.queue.insert(to as usize, track);
        self.dirty.set(true);
        self.push(json!({"type":"reorder","fromIndex":from-1,"toIndex":to-1}));
    }
}
