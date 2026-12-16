//! Account-owned My Vibe batch generation. Never block the UI thread.
use std::{collections::{HashSet, HashMap}, sync::{Arc, Mutex, mpsc}, time::{Duration, Instant}};
use lane_core::client_track::Track;
use lane_platform::catalog::Catalog;
use std::sync::atomic::{AtomicBool, Ordering};
use crate::{vibe_taste::{self, Character, Mood, Taste}, vibe_language::Language, vibe_language_filter::Cache};

fn pool_queries(character: Character, mood: Mood, language: Language) -> Vec<String> {
    let popular = mood == Mood::Any && (character == Character::Popular || !language.any());
    let en: &[&str] = match mood {
        Mood::Energetic => &["workout hits", "upbeat songs"],
        Mood::Happy => &["feel good hits", "happy songs"],
        Mood::Calm => &["chill vibes", "relaxing songs"],
        Mood::Sad => &["sad songs", "melancholic"],
        Mood::Any => &["English language hits", "popular songs in English"],
    };
    if language.instrumental() {
        if mood != Mood::Any { return en.iter().map(|q| format!("{q} instrumental")).collect(); }
        return vec!["музыка без слов".into(), "instrumental music".into()];
    }
    if language.any() {
        if mood != Mood::Any { return mood.queries().iter().map(|q| (*q).into()).collect(); }
        if popular { return vec!["хиты".into(), "top hits".into()]; }
        return Vec::new();
    }
    let terms: &[&str] = match (language.key(), mood) {
        ("russian", Mood::Energetic) => &["энергичная русская музыка", "русский рэп качает"],
        ("russian", Mood::Happy) => &["весёлые русские песни", "русские хиты для настроения"],
        ("russian", Mood::Calm) => &["спокойная русская музыка", "русский чилл"],
        ("russian", Mood::Sad) => &["грустные русские песни", "русский грустный рэп"],
        ("russian", Mood::Any) => &["русские хиты", "топ русских песен"],
        ("ukrainian", Mood::Energetic) => &["енергійна українська музика", "український реп"],
        ("ukrainian", Mood::Happy) => &["веселі українські пісні", "українські хіти для настрою"],
        ("ukrainian", Mood::Calm) => &["спокійна українська музика", "український чіл"],
        ("ukrainian", Mood::Sad) => &["сумні українські пісні", "український сумний реп"],
        ("ukrainian", Mood::Any) => &["українські хіти", "топ українських пісень"],
        ("english", _) => en,
        _ => &[],
    };
    if !terms.is_empty() { return terms.iter().map(|q| (*q).into()).collect(); }
    let mut regional = vec![language.query()];
    match language.key() {
        "hi" => regional.extend(["ગુજરાતી ગીતો", "मराठी गाणी", "ಕನ್ನಡ ಹಾಡುಗಳು", "മലയാളം പാട്ടുകൾ", "తెలుగు పాటలు", "ਪੰਜਾਬੀ ਗੀਤ"]),
        "id" => regional.extend(["tembang basa Jawa", "lagu basa Sunda"]),
        _ => {}
    }
    if regional.len() > 1 {
        return regional.into_iter().map(|q| if popular { q.to_owned() } else { format!("{q} {}", en[0]) }).collect();
    }
    if popular { vec![language.query().into(), format!("{} top hits", language.query())] }
    else { en.iter().map(|q| format!("{} {q}", language.query())).collect() }
}

#[derive(Clone, Default)]
struct Feedback {
    recent_seeds: Vec<String>,
    played: HashMap<String, Track>,
    skipped: HashSet<String>,
    liked: HashSet<String>,
    liked_tracks: Vec<Track>,
}

impl Feedback {
    fn record(&mut self, track: &Track, position_ms: f64, duration_ms: f64, backwards: bool) {
        if !vibe_taste::is_vibe_track(track) { return; }
        self.played.insert(track.id.clone(), track.clone());
        // Original Lane: leaving within 25 seconds, but not within the
        // last 5 seconds, is a negative vote; going backwards isn't.
        if !backwards && position_ms < 25_000.0
            && (duration_ms <= 0.0 || position_ms < duration_ms - 5_000.0) {
            self.skipped.insert(track.id.clone());
        }
    }

    fn signals(&self) -> (Vec<Track>, Vec<Track>) {
        let liked = self.played.values().filter(|track| self.liked.contains(&track.id)).cloned().collect();
        let skipped = self.skipped.iter().filter(|id| !self.liked.contains(*id))
            .filter_map(|id| self.played.get(id).cloned()).collect();
        (liked, skipped)
    }
}

#[derive(Clone)]
pub struct Profile {
    feedback: Arc<Mutex<Feedback>>,
    history: Vec<Track>,
    popular: Vec<Track>,
    pub character: Character,
    pub mood: Mood,
    pub language: Language,
    language_cache: Arc<Cache>,
    mood_pool: Arc<Mutex<Option<(Instant, Vec<Track>)>>>,
}

impl Profile {
    pub fn cancellation(&self) -> Arc<AtomicBool> { self.language_cache.cancelled.clone() }
    pub fn unavailable(&self) -> bool { self.language_cache.unavailable.load(Ordering::Relaxed) }

    pub fn initial_batch(&self, catalog: &Catalog, exclude: &HashSet<String>) -> Vec<Track> {
        let tracks = self.batch(catalog, exclude, true);
        if !tracks.is_empty() || !self.language.instrumental() || self.cancellation().load(Ordering::Relaxed) {
            return tracks;
        }
        // One bounded expansion through radio, preserving confirmed verdicts.
        // Don't hammer a failed catalog when there were no seeds.
        if self.unavailable() && self.mood_pool.lock().is_ok_and(|pool| pool.is_none()) { return tracks; }
        self.batch(catalog, exclude, false)
    }

    pub fn new(liked: Vec<Track>, history: Vec<Track>, popular: Vec<Track>, character: Character, mood: Mood, language: Language) -> Self {
        let eligible = |tracks: Vec<Track>, cap| tracks.into_iter().filter(vibe_taste::is_vibe_track).take(cap).collect::<Vec<_>>();
        let liked = eligible(liked, 300);
        let history = eligible(history, 200);
        let popular = eligible(popular, 40);
        let feedback = Feedback { liked: liked.iter().map(|track| track.id.clone()).collect(), liked_tracks: liked, ..Default::default() };
        Self { feedback: Arc::new(Mutex::new(feedback)), history, popular, character, mood, language, language_cache: Arc::new(Cache::default()), mood_pool: Arc::new(Mutex::new(None)) }
    }

    pub fn record_departure(&self, track: &Track, position_ms: f64, duration_ms: f64, backwards: bool) {
        if let Ok(mut feedback) = self.feedback.lock() {
            feedback.record(track, position_ms, duration_ms, backwards);
        }
    }

    pub fn update_likes(&self, ids: &HashSet<String>, tracks: Vec<Track>) {
        if let Ok(mut feedback) = self.feedback.lock() {
            feedback.liked.clone_from(ids);
            feedback.liked_tracks = tracks.into_iter().filter(vibe_taste::is_vibe_track).take(300).collect();
        }
    }

    fn mood_pool(&self, catalog: &Catalog, cold: bool) -> Vec<Track> {
        let character = if cold && self.character == Character::Default { Character::Popular } else { self.character };
        let queries = pool_queries(character, self.mood, self.language);
        if queries.is_empty() { return Vec::new(); }
        if let Ok(cache) = self.mood_pool.lock() && let Some((at, pool)) = cache.as_ref()
            && at.elapsed() < Duration::from_secs(600) { return pool.clone(); }
        let (sender, receiver) = mpsc::channel();
        let jobs = std::collections::VecDeque::from(queries.into_iter().flat_map(|query| [(query.clone(), false), (query, true)]).collect::<Vec<_>>());
        let jobs = Arc::new(Mutex::new(jobs));
        let cancelled = Arc::new(std::sync::atomic::AtomicBool::new(false));
        for _ in 0..4 {
            let catalog = catalog.clone();
            let sender = sender.clone();
            let jobs = jobs.clone();
            let cancelled = cancelled.clone();
            let superseded = self.cancellation();
            std::thread::spawn(move || {
                while !cancelled.load(Ordering::Relaxed) && !superseded.load(Ordering::Relaxed) {
                    let Some((query, playlist)) = jobs.lock().ok().and_then(|mut jobs| jobs.pop_front()) else { break; };
                    let tracks = if playlist { catalog.try_vibe_playlist_search(&query) } else { catalog.try_vibe_song_search(&query) };
                    if sender.send(tracks).is_err() { break; }
                }
            });
        }
        drop(sender);
        let soft_deadline = Instant::now() + Duration::from_millis(4500);
        // With no history or likes, abandoning all four in-flight requests
        // at 4.5 s makes a slow catalog indistinguishable from an empty one.
        // Wait only for the first usable pool, never start additional jobs.
        let cold_deadline = soft_deadline + Duration::from_millis(7500);
        let mut pool = Vec::new();
        let mut seen = HashSet::new();
        while pool.len() < 60 && !self.language_cache.cancelled.load(Ordering::Relaxed) {
            let deadline = if cold && pool.is_empty() { cold_deadline } else { soft_deadline };
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                if pool.is_empty() { self.language_cache.unavailable.store(true, Ordering::Relaxed); }
                break;
            };
            let tracks = match receiver.recv_timeout(remaining.min(Duration::from_millis(100))) {
                Ok(Ok(tracks)) => tracks,
                Ok(Err(_)) => { self.language_cache.unavailable.store(true, Ordering::Relaxed); continue; }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            };
            pool.extend(tracks.into_iter().filter(|track| vibe_taste::is_vibe_track(track) && seen.insert(track.id.clone())));
            if pool.len() >= 20 && (!self.language.instrumental() || pool.iter().filter(|track|
                crate::vibe_language::title_fallback(&track.title, &track.artists, self.language)).take(3).count() >= 3) {
                break;
            }
        }
        cancelled.store(true, std::sync::atomic::Ordering::Relaxed);
        pool.truncate(60);
        if !pool.is_empty() && let Ok(mut cache) = self.mood_pool.lock() { *cache = Some((Instant::now(), pool.clone())); }
        pool
    }

    /// The caller executes this on a worker; no credentials travel through Catalog.
    /// Four parallel radio requests at most, using the existing request timeout.
    pub fn batch(&self, catalog: &Catalog, exclude: &HashSet<String>, first: bool) -> Vec<Track> {
        let feedback = self.feedback.lock().map(|feedback| feedback.clone()).unwrap_or_default();
        let (session_liked, session_skipped) = feedback.signals();
        let taste = Taste::build(&feedback.liked_tracks, &self.history, &session_liked, &session_skipped);
        let mut excluded = exclude.clone();
        excluded.extend(feedback.played.keys().cloned());
        let exclude = &excluded;
        let cold = feedback.liked_tracks.is_empty() && self.history.is_empty() && self.popular.is_empty();
        let mood_pool = self.mood_pool(catalog, cold);
        if self.language_cache.cancelled.load(Ordering::Relaxed) { return Vec::new(); }
        if self.mood != Mood::Any && mood_pool.is_empty() { return Vec::new(); }
        if self.mood == Mood::Any && self.character == Character::Popular && self.popular.is_empty() && mood_pool.is_empty() { return Vec::new(); }
        let mut rng = fastrand::Rng::new();
        let pool = if mood_pool.is_empty() { &self.popular } else { &mood_pool };
        let mood_ids: HashSet<_> = mood_pool.iter().map(|track| track.id.clone()).collect();
        let mut avoid = exclude.clone();
        avoid.extend(feedback.recent_seeds);
        let seeds = taste.seeds(pool, self.character, !mood_pool.is_empty(), &avoid, &mut rng);
        let mut history: Vec<_> = exclude.iter().cloned().collect();
        history.sort();
        history.truncate(100);
        let mut candidates = if first && (!mood_pool.is_empty() || (self.character == Character::Popular && self.popular.len() >= 20)) {
            pool.clone()
        } else {
            if let Ok(mut feedback) = self.feedback.lock() {
                feedback.recent_seeds.retain(|id| !seeds.iter().any(|seed| seed.id == *id));
                feedback.recent_seeds.splice(..0, seeds.iter().map(|s| s.id.clone()));
                feedback.recent_seeds.truncate(30);
            }
            let (send, receive) = mpsc::channel();
            for seed in seeds {
                let catalog = catalog.clone();
                let history = history.clone();
                let send = send.clone();
                std::thread::spawn(move || {
                    let _ = send.send(catalog.radio(&seed.id, &history).unwrap_or_default());
                });
            }
            drop(send);
            collect_radio(receive, exclude, Duration::from_secs(if first { 3 } else { 7 }), &self.language_cache.cancelled)
        };
        if self.character == Character::Popular && mood_pool.is_empty() { candidates.extend(self.popular.iter().cloned()); }
        candidates.extend(mood_pool.iter().cloned());
        if self.character == Character::Favorite {
            candidates.extend(feedback.liked_tracks.iter().filter(|track| mood_ids.is_empty() || mood_ids.contains(&track.id)).cloned());
        }
        if candidates.is_empty() && first && self.character != Character::Unfamiliar && self.language.any() {
            candidates.extend(feedback.liked_tracks.iter().chain(&self.history).chain(&self.popular).cloned());
        }
        let language_pool = if self.language.instrumental() { HashSet::new() } else { mood_ids.clone() };
        let candidates = candidates.into_iter().filter(|track| !feedback.skipped.contains(&track.id)).collect();
        let candidates = self.language_cache.filter(candidates, self.language, &feedback.liked_tracks, &language_pool, exclude, first);
        taste.select(candidates, self.character, 20, exclude, &mood_ids, !self.language.any(), &mut rng)
    }
}

fn collect_radio(receive: mpsc::Receiver<Vec<Track>>, exclude: &HashSet<String>, budget: Duration, cancelled: &AtomicBool) -> Vec<Track> {
    let deadline = Instant::now() + budget;
    let mut tracks = Vec::new();
    let mut seen = HashSet::new();
    while tracks.len() < 20 && !cancelled.load(Ordering::Relaxed) {
        let Some(left) = deadline.checked_duration_since(Instant::now()) else { break };
        let batch = match receive.recv_timeout(left.min(Duration::from_millis(100))) {
            Ok(batch) => batch,
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(_) => break,
        };
        tracks.extend(batch.into_iter().filter(|t| vibe_taste::is_vibe_track(t)
            && !exclude.contains(&t.id) && seen.insert(t.id.clone())));
    }
    tracks
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore = "read-only public catalog and LRCLIB metadata; no audio or account"]
    fn public_instrumental_cold_start() {
        let catalog = Catalog::new().unwrap();
        let profile = Profile::new(vec![], vec![], vec![], Character::Default, Mood::Any, Language::from_key("instrumental"));
        let start = Instant::now();
        let tracks = profile.initial_batch(&catalog, &HashSet::new());
        eprintln!("instrumental cold start: tracks={} elapsed_ms={} partial_errors={}",
            tracks.len(), start.elapsed().as_millis(), profile.unavailable());
        assert!(!tracks.is_empty());
        assert!(tracks.iter().all(vibe_taste::is_vibe_track));
        assert_eq!(tracks.iter().map(|t| &t.id).collect::<HashSet<_>>().len(), tracks.len());
    }

    #[test]
    fn radio_ignores_duplicates_unavailable_and_excluded_tracks() {
        let (send, receive) = mpsc::channel();
        let song = |id: &str| Track { id: id.into(), title: id.into(), artists: "Artist".into(),
            duration_ms: 180_000.0, music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()), ..Default::default() };
        send.send(vec![song("old"), song("a"), song("a"), Track::default()]).unwrap();
        send.send(vec![song("b")]).unwrap();
        drop(send);
        let tracks = collect_radio(receive, &HashSet::from(["old".to_owned()]), Duration::from_secs(3), &AtomicBool::new(false));
        assert_eq!(tracks.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["a", "b"]);
    }
    #[test]
    fn original_early_skip_and_confirmed_like_feedback() {
        let song = |id: &str| Track { id: id.into(), title: id.into(), artists: "Artist".into(),
            duration_ms: 180_000.0, music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()), ..Default::default() };
        let mut feedback = Feedback::default();
        feedback.record(&song("early"), 12_000.0, 180_000.0, false);
        feedback.record(&song("back"), 1_000.0, 180_000.0, true);
        feedback.record(&song("done"), 19_000.0, 20_000.0, false);
        feedback.record(&song("liked"), 10_000.0, 180_000.0, false);
        feedback.liked.insert("liked".into());
        let (liked, skipped) = feedback.signals();
        assert_eq!(feedback.played.len(), 4);
        assert_eq!(liked.iter().map(|track| track.id.as_str()).collect::<Vec<_>>(), ["liked"]);
        assert_eq!(skipped.iter().map(|track| track.id.as_str()).collect::<Vec<_>>(), ["early"]);
    }
    #[test]
    fn language_and_mood_queries_preserve_original_pools() {
        assert_eq!(pool_queries(Character::Default, Mood::Calm, Language::from_key("russian"))[0], "спокойная русская музыка");
        assert_eq!(pool_queries(Character::Default, Mood::Any, Language::from_key("hi")).len(), 7);
        assert!(pool_queries(Character::Default, Mood::Any, Language::from_key("instrumental")).contains(&"instrumental music".into()));
        assert!(pool_queries(Character::Default, Mood::Any, Language::default()).is_empty());
    }
}
