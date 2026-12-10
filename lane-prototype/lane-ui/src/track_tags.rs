//! A single cancellable metadata worker. Results are account-scoped via Preferences.
use std::{collections::{HashMap, HashSet}, sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, TryRecvError}},
    time::{Duration, Instant}};
use lane_core::track_tags::TrackTag;
use lane_platform::track_tags::{Candidate, Classifier};
use slint::{ComponentHandle, ModelRc, VecModel};
use crate::{App, MainWindow, State, refresh_likes};

const BATCH: usize = 256;
const MAX_TAGS: usize = 30_000;

enum ResultMessage {
    Tags(String, Vec<TrackTag>),
    Failed,
}
struct Job {
    results: Receiver<ResultMessage>,
    cancel: Arc<AtomicBool>,
    failed: bool,
}
pub struct Controller {
    job: Option<Job>,
    dirty: bool,
    retry_at: Option<Instant>,
}
impl Default for Controller {
    fn default() -> Self { Self { job: None, dirty: true, retry_at: None } }
}
impl Controller {
    pub fn invalidate(&mut self) { self.dirty = true; }
    pub fn cancel(&mut self) {
        if let Some(job) = &self.job { job.cancel.store(true, Ordering::Release); }
        self.dirty = true;
        self.retry_at = None;
    }
    fn can_start(&self) -> bool {
        self.job.is_none() && self.dirty && self.retry_at.is_none_or(|time| Instant::now() >= time)
    }
    fn start(&mut self, candidates: Vec<Candidate>) {
        self.dirty = !candidates.is_empty();
        if candidates.is_empty() { return; }
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        let (sender, results) = mpsc::sync_channel(32);
        std::thread::spawn(move || {
            let Ok(mut classifier) = Classifier::new() else {
                let _ = sender.send(ResultMessage::Failed); return;
            };
            for candidate in candidates {
                if flag.load(Ordering::Acquire) { break; }
                match classifier.classify(&candidate, &flag) {
                    Ok(tags) if !flag.load(Ordering::Acquire) => {
                        if sender.send(ResultMessage::Tags(candidate.id, tags)).is_err() { break; }
                    }
                    Ok(_) => break,
                    Err(_) => {
                        if !flag.load(Ordering::Acquire) { let _ = sender.send(ResultMessage::Failed); }
                        break;
                    }
                }
            }
        });
        self.job = Some(Job { results, cancel, failed: false });
    }
    fn poll(&mut self, cache: &mut HashMap<String, Vec<TrackTag>>) -> bool {
        let Some(job) = &mut self.job else { return false; };
        let mut changed = false;
        let mut disconnected = false;
        for _ in 0..32 {
            match job.results.try_recv() {
                Ok(ResultMessage::Tags(id, tags)) => {
                    if !job.cancel.load(Ordering::Acquire) && (cache.len() < MAX_TAGS || cache.contains_key(&id)) {
                        cache.insert(id, tags);
                        changed = true;
                    }
                }
                Ok(ResultMessage::Failed) => job.failed = true,
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => { disconnected = true; break; }
            }
        }
        if disconnected {
            if job.failed && !job.cancel.load(Ordering::Acquire) {
                self.retry_at = Some(Instant::now() + Duration::from_secs(60));
            }
            self.job = None;
        }
        changed
    }
}
impl Drop for Controller {
    fn drop(&mut self) { self.cancel(); }
}

pub fn tick(ui: &MainWindow, state: &mut State) {
    let app = ui.global::<App>();
    if state.tags.poll(&mut state.desktop.player.preferences.track_tags) && app.get_tags_enabled() {
        refresh_likes(ui, state);
    }
    if !app.get_tags_enabled() || state.catalog.is_none() { return; }
    if app.get_page() == 1 && app.get_likes_ready() && state.tags.can_start() {
        let cache = &state.desktop.player.preferences.track_tags;
        let remaining = MAX_TAGS.saturating_sub(cache.len()).min(BATCH);
        let mut seen = HashSet::new();
        let candidates = if remaining == 0 { Vec::new() } else {
            state.liked_rows().filter_map(|index| state.track(index)).filter(|track|
                !track.id.is_empty() && !track.id.starts_with("local:") && !track.title.trim().is_empty()
                && !cache.contains_key(&track.id) && seen.insert(track.id.clone()))
                .take(remaining).map(|track| Candidate {
                    id: track.id.clone(), title: track.title.chars().take(400).collect(),
                    artist: track.artist_list.as_ref().and_then(|artists| artists.first()).map(|artist| artist.name.as_str())
                        .unwrap_or_else(|| track.artists.split(',').next().unwrap_or_default()).chars().take(200).collect(),
                }).collect()
        };
        state.tags.start(candidates);
    }
    let status = if state.tags.retry_at.is_some_and(|time| Instant::now() < time) { "Waiting to retry Deezer…" }
        else if state.tags.job.is_some() { "Finding genres and tempo…" } else { "" };
    if app.get_tag_status().as_str() != status { app.set_tag_status(status.into()); }
}

pub fn counts_and_filter(ui: &MainWindow, state: &State, indices: &mut Vec<usize>) {
    let app = ui.global::<App>();
    if !app.get_tags_enabled() { return; }
    let cache = &state.desktop.player.preferences.track_tags;
    let mut counts = [0i32; 9];
    for track in state.liked_rows().filter_map(|index| state.track(index)) {
        if let Some(tags) = cache.get(&track.id) {
            for (index, tag) in TrackTag::ALL.iter().enumerate() {
                if tags.contains(tag) { counts[index] += 1; }
            }
        }
    }
    app.set_tag_counts(ModelRc::new(VecModel::from(counts.to_vec())));
    let selected = TrackTag::from_filter(app.get_liked_tag());
    if let Some(tag) = selected {
        let tag_index = TrackTag::ALL.iter().position(|candidate| *candidate == tag).unwrap();
        if counts[tag_index] > 0 {
            indices.retain(|&index| state.track(index).is_some_and(|track| cache.get(&track.id).is_some_and(|tags| tags.contains(&tag))));
        } else { app.set_liked_tag(0); }
    }
}
