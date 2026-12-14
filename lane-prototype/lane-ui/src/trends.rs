//! Public daily charts; all HTTP and catalog matching run off the UI thread.
use crate::{App, Auth, MainWindow, State, TrendRow};
use lane_core::client_track::Track;
use lane_platform::catalog::{AppleSong, Catalog};
use serde::{Deserialize, Serialize};
use slint::{ComponentHandle, ModelRc, VecModel};
use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const MARKETS: [&str; 10] = ["us", "gb", "de", "fr", "br", "mx", "jp", "kr", "es", "it"];
const TTL: Duration = Duration::from_secs(3600);
const RETRY: Duration = Duration::from_secs(60);
type Feed = (Vec<AppleSong>, usize);

fn key(value: &str) -> String {
    value.to_lowercase().split_whitespace().collect::<Vec<_>>().join(" ")
}

fn merge(charts: Vec<Vec<AppleSong>>) -> Vec<AppleSong> {
    let mut scores: Vec<(AppleSong, usize, usize)> = Vec::new();
    let mut positions = HashMap::new();
    for chart in charts {
        let n = chart.len();
        for (i, song) in chart.into_iter().enumerate() {
            let name = key(&format!("{}|{}", song.artist, song.title));
            let slot = *positions.entry(name).or_insert_with(|| {
                scores.push((song, 0, i)); scores.len() - 1
            });
            scores[slot].1 += n - i;
            scores[slot].2 = scores[slot].2.min(i);
        }
    }
    scores.sort_by(|a, b| b.1.cmp(&a.1).then(a.2.cmp(&b.2)));
    scores.into_iter().take(30).map(|(song, _, _)| song).collect()
}

fn fetch(catalog: &Catalog, world: bool) -> Feed {
    if !world {
        let songs = catalog.apple_chart("ru", 50).unwrap_or_default();
        let count = usize::from(!songs.is_empty());
        return (songs.into_iter().take(lane_platform::catalog::COUNTRY_TRACKS).collect(), count);
    }
    let mut charts = Vec::new();
    // Four concurrent requests maximum; preserve market order for equal ranks.
    for batch in MARKETS.chunks(4) {
        let result = std::thread::scope(|scope| {
            let tasks: Vec<_> = batch.iter().map(|country| scope.spawn(move || {
                catalog.apple_chart(country, 100).unwrap_or_default()
            })).collect();
            tasks.into_iter().map(|task| task.join().unwrap_or_default()).collect::<Vec<_>>()
        });
        charts.extend(result.into_iter().filter(|chart| !chart.is_empty()));
    }
    let count = charts.len();
    (merge(charts), count)
}

fn day() -> u64 {
    let local = chrono::Local::now();
    (local.timestamp() + i64::from(local.offset().local_minus_utc())).max(0) as u64 / 86400
}
fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() }

#[derive(Default, Deserialize, Serialize)]
struct Snapshot {
    day: u64,
    current: Vec<String>,
    previous: Vec<String>,
}
impl Snapshot {
    fn movement(&mut self, today: u64, songs: &[AppleSong]) -> Vec<i32> {
        if self.day != today {
            self.previous = std::mem::take(&mut self.current);
            self.day = today;
        }
        self.current = songs.iter().map(|song| song.id.clone()).collect();
        songs.iter().enumerate().map(|(i, song)| {
            if self.previous.is_empty() { return 0; }
            self.previous.iter().position(|id| id == &song.id)
                .map_or(2, |old| (old as i32 - i as i32).signum())
        }).collect()
    }
}

#[derive(Deserialize, Serialize)]
struct Match { track: Option<Track>, at: u64 }
#[derive(Default, Deserialize, Serialize)]
struct Cache {
    snapshots: [Snapshot; 2],
    matches: HashMap<String, Match>,
    #[serde(default)]
    matcher_version: u32,
}
impl Cache {
    fn read() -> Self {
        let mut cache: Self = crate::desktop::profile_dir().ok().and_then(|path| {
            let path = path.join("public-trends-v1.json");
            if std::fs::metadata(&path).ok()?.len() > 8 * 1024 * 1024 { return None; }
            serde_json::from_slice(&std::fs::read(path).ok()?).ok()
        }).unwrap_or_default();
        if cache.matcher_version < 3 {
            // Previous exact-only matching cached false negatives for a day.
            cache.matches.retain(|_, entry| entry.track.is_some());
            cache.matcher_version = 3;
        }
        cache
    }
    fn save(&mut self) {
        if self.matches.len() > 800 {
            let mut keys: Vec<_> = self.matches.iter().map(|(id, entry)| (id.clone(), entry.at)).collect();
            keys.sort_by_key(|(_, at)| *at);
            for (id, _) in keys.into_iter().take(self.matches.len() - 800) { self.matches.remove(&id); }
        }
        if let Ok(path) = crate::desktop::profile_dir() {
            if let Ok(bytes) = serde_json::to_vec(self) { let _ = std::fs::write(path.join("public-trends-v1.json"), bytes); }
        }
    }
    fn known(&self, id: &str) -> bool {
        self.matches.get(id).is_some_and(|entry| entry.track.is_some() || now().saturating_sub(entry.at) < TTL.as_secs())
    }
}

#[derive(Default)]
struct Region {
    songs: Vec<AppleSong>,
    movement: Vec<i32>,
    last: Option<Instant>,
    pending: Option<Receiver<Feed>>,
    markets: usize,
}

struct Resolve {
    id: String,
    receiver: Receiver<Result<Option<Track>, String>>,
}

#[derive(Default)]
pub(crate) struct Controller {
    regions: [Region; 2],
    cache: Option<Cache>,
    resolved: HashMap<String, usize>,
    pending: Vec<Resolve>,
    play: Option<(usize, String, u64)>,
    likes: HashSet<usize>,
    failed_at: Option<Instant>,
    match_retry: HashMap<String, Instant>,
}

impl Controller {
    pub(super) fn retain_track_indices(&self, keep: &mut HashSet<usize>) {
        keep.extend(self.resolved.values().copied());
        keep.extend(self.likes.iter().copied());
    }
}

fn match_song(catalog: &Catalog, song: &AppleSong) -> Result<Option<Track>, String> {
    let mut matched = catalog.chart_track(&song.title, &song.artist)?;
    if let Some(track) = &mut matched {
        if track.cover_url.is_empty() { track.cover_url.clone_from(&song.cover); }
    }
    Ok(matched)
}

fn publish(ui: &MainWindow, state: &mut State, charts: &Controller, region: usize) {
    let rows = charts.regions[region].songs.iter().enumerate().map(|(i, song)| {
        let index = charts.resolved.get(&song.id).copied();
        let duration = index.and_then(|index| state.track(index)).map_or_else(
            || "—".into(), |track| crate::time_text(track.duration_ms));
        let liked = index.and_then(|index| state.track(index)).is_some_and(|track| state.liked_ids.contains(&track.id));
        TrendRow { rank: i as i32 + 1, title: song.title.as_str().into(), artist: song.artist.as_str().into(),
            cover_slot: state.register_cover(&song.cover), duration: duration.into(), index: index.map_or(-1, |i| i as i32),
            movement: charts.regions[region].movement[i], liked }
    }).collect::<Vec<_>>();
    let model = ModelRc::new(VecModel::from(rows));
    let app = ui.global::<App>();
    if region == 0 { app.set_trends_russia(model); } else { app.set_trends_world(model); }
}

fn play_resolved(ui: &MainWindow, state: &mut State, charts: &Controller, region: usize, id: &str) -> bool {
    if !charts.resolved.contains_key(id) { return false; }
    let songs = &charts.regions[region].songs;
    let Some(position) = songs.iter().position(|song| song.id == id) else { return false };
    let queue: Vec<_> = songs[position..].iter()
        .filter_map(|song| charts.resolved.get(&song.id).copied()).collect();
    state.play_catalog(&queue, 0, if region == 0 { "trends:russia" } else { "trends:world" });
    crate::publish_player(ui, state);
    true
}

pub(crate) fn play(ui: &MainWindow, state: &mut State, world: bool, position: i32) -> bool {
    let mut charts = std::mem::take(&mut state.charts);
    let region = usize::from(world);
    let handled = if let Some(song) = charts.regions[region].songs.get(position as usize) {
        let id = song.id.clone();
        charts.failed_at = None;
        charts.play = None;
        charts.match_retry.remove(&id);
        if !play_resolved(ui, state, &charts, region, &id) {
            // A deliberate click retries yesterday's miss immediately.
            if let Some(cache) = charts.cache.as_mut() {
                cache.matches.remove(&id);
            }
            charts.play = Some((region, id, state.desktop.player.queue().session()));
        }
        true
    } else { false };
    state.charts = charts;
    handled
}

pub(crate) fn poll(ui: &MainWindow, state: &mut State) {
    if ui.global::<Auth>().get_locked() { return; }
    let Some(catalog) = state.catalog.clone() else { return };
    let app = ui.global::<App>();
    let selected = usize::from(app.get_trends_worldwide());
    let mut charts = std::mem::take(&mut state.charts);
    if charts.cache.is_none() { charts.cache = Some(Cache::read()); }
    let mut changed = [false; 2];
    let mut save = false;
    for (i, region) in charts.regions.iter_mut().enumerate() {
        let result = region.pending.as_ref().and_then(|r| match r.try_recv() {
            Ok(feed) => Some(feed), Err(TryRecvError::Disconnected) => Some((Vec::new(), 0)), Err(TryRecvError::Empty) => None,
        });
        if let Some((songs, markets)) = result {
            region.pending = None;
            region.last = Some(Instant::now());
            if !songs.is_empty() {
                region.markets = markets;
                region.movement = charts.cache.as_mut().unwrap().snapshots[i].movement(day(), &songs);
                region.songs = songs;
                changed[i] = true;
                save = true;
            }
        }
    }
    if app.get_page() == 0 {
        let r = &mut charts.regions[selected];
        let ttl = if r.songs.is_empty() { RETRY } else { TTL };
        if r.pending.is_none() && r.last.is_none_or(|last| last.elapsed() >= ttl) {
            let (tx, rx) = mpsc::channel();
            let client = catalog.clone();
            std::thread::spawn(move || { let _ = tx.send(fetch(&client, selected == 1)); });
            r.pending = Some(rx);
        }
    }
    for pending in std::mem::take(&mut charts.pending) {
        let result = match pending.receiver.try_recv() {
            Ok(track) => Some(track), Err(TryRecvError::Disconnected) => Some(Err("Chart lookup stopped".into())), Err(TryRecvError::Empty) => None,
        };
        if let Some(result) = result {
            match result {
                Ok(track) => {
                    charts.match_retry.remove(&pending.id);
                    charts.cache.as_mut().unwrap().matches.insert(pending.id, Match { track, at: now() });
                    save = true;
                }
                Err(_) => {
                    charts.match_retry.insert(pending.id.clone(), Instant::now());
                    if charts.match_retry.len() > 120 {
                        charts.match_retry.retain(|_, last| last.elapsed() < RETRY);
                    }
                    if charts.play.as_ref().is_some_and(|(_, id, _)| id == &pending.id) {
                        charts.play = None;
                        charts.failed_at = Some(Instant::now());
                    }
                }
            }
        } else { charts.pending.push(pending); }
    }
    for i in 0..2 {
        for song in &charts.regions[i].songs {
            if !charts.resolved.contains_key(&song.id) {
                if let Some(track) = charts.cache.as_ref().unwrap().matches.get(&song.id).and_then(|entry| entry.track.clone()) {
                    let index = state.register_tracks(vec![track])[0];
                    charts.resolved.insert(song.id.clone(), index);
                    changed = [true; 2];
                }
            }
        }
    }
    if let Some((region, id, session)) = charts.play.clone() {
        if state.desktop.player.queue().session() != session {
            charts.play = None;
        } else if play_resolved(ui, state, &charts, region, &id) {
            charts.play = None;
        } else if charts.cache.as_ref().unwrap().known(&id) {
            charts.play = None;
            charts.failed_at = Some(Instant::now());
        }
    }
    // Reserve a second worker for explicit playback. A background lookup
    // can take several provider timeouts; never queue clicks behind it.
    if (app.get_page() == 0 || charts.play.is_some()) && charts.pending.len() < 2 {
        let requested = charts.play.as_ref().and_then(|(region, id, _)| charts.regions[*region].songs.iter().find(|song| &song.id == id));
        let candidate = requested.or_else(|| charts.regions[selected].songs.iter().take(if app.get_trends_expanded() { usize::MAX } else { 10 })
            .find(|song| !charts.cache.as_ref().unwrap().known(&song.id)
                && charts.match_retry.get(&song.id).is_none_or(|last| last.elapsed() >= RETRY))).cloned();
        if let Some(song) = candidate
            && (requested.is_some() || charts.pending.is_empty())
            && !charts.pending.iter().any(|job| job.id == song.id) {
            let id = song.id.clone();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || { let _ = tx.send(match_song(&catalog, &song)); });
            charts.pending.push(Resolve { id, receiver: rx });
        }
    }
    let likes: HashSet<_> = charts.resolved.values().copied().filter(|&index|
        state.track(index).is_some_and(|track| state.liked_ids.contains(&track.id))).collect();
    if charts.likes != likes { charts.likes = likes; changed = [true; 2]; }
    for (i, dirty) in changed.into_iter().enumerate() { if dirty { publish(ui, state, &charts, i); } }
    if save { charts.cache.as_mut().unwrap().save(); }
    let r = &charts.regions[selected];
    app.set_trends_loading(r.songs.is_empty() && r.pending.is_some());
    let opening = charts.play.as_ref().filter(|(region, _, _)| *region == selected)
        .and_then(|(_, id, _)| r.songs.iter().position(|song| song.id == *id));
    app.set_trend_opening(opening.map_or(-1, |position| position as i32));
    let status = if charts.failed_at.is_some_and(|at| at.elapsed() < Duration::from_secs(5)) { "This chart recording could not be matched." }
        else if r.songs.is_empty() && r.pending.is_some() { "Loading daily charts…" }
        else if r.songs.is_empty() && r.last.is_some() { "Chart unavailable; retrying shortly." }
        else if selected == 1 && r.markets > 0 && r.markets < MARKETS.len() { "Some markets are unavailable." }
        else { "" };
    if app.get_trends_status().as_str() != status { app.set_trends_status(status.into()); }
    state.charts = charts;
}

#[cfg(test)]
mod tests {
    use super::*;
    fn song(id: &str, title: &str) -> AppleSong {
        AppleSong { id: id.into(), title: title.into(), artist: "Artist".into(), cover: "".into() }
    }
    #[test]
    fn global_scores_combine_market_names_not_ids() {
        let result = merge(vec![vec![song("1", "One"), song("2", "Two")], vec![song("3", "Two"), song("4", "Three")]]);
        assert_eq!(result.iter().map(|song| song.title.as_str()).collect::<Vec<_>>(), ["Two", "One", "Three"]);
    }
    #[test]
    fn movement_keeps_previous_day_on_same_day_refresh() {
        let mut snapshot = Snapshot::default();
        assert_eq!(snapshot.movement(1, &[song("1","One"),song("2","Two")]), [0,0]);
        assert_eq!(snapshot.movement(2, &[song("2","Two"),song("3","Three"),song("1","One")]), [1,2,-1]);
        assert_eq!(snapshot.movement(2, &[song("1","One"),song("2","Two")]), [0,0]);
    }
}
