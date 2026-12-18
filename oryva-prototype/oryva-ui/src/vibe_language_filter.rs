//! Bounded language lookups for My Vibe; only verdicts are cached.
use std::{collections::{HashMap, HashSet, VecDeque}, sync::{Arc, Mutex, OnceLock, mpsc, atomic::{AtomicBool, Ordering}}, time::{Duration, Instant}};
use oryva_core::client_track::Track;
use oryva_platform::lyrics::{LanguageSample, LyricsClient};
use crate::{vibe_language::{self, Language, Verdict}, vibe_taste};

#[derive(Default)]
pub struct Cache {
    pub cancelled: Arc<AtomicBool>,
    pub unavailable: AtomicBool,
    verdicts: Mutex<VecDeque<(String, Verdict)>>,
    client: OnceLock<Option<LyricsClient>>,
}
impl Cache {
    fn snapshot(&self) -> HashMap<String, Verdict> {
        self.verdicts.lock().map(|cache| cache.iter().cloned().collect()).unwrap_or_default()
    }

    fn remember(&self, id: String, verdict: Verdict) {
        if verdict == Verdict::Unknown { return; }
        if let Ok(mut cache) = self.verdicts.lock() {
            cache.retain(|(old,_)| old != &id);
            cache.push_back((id, verdict));
            while cache.len() > 4000 { cache.pop_front(); }
        }
    }

    pub fn filter(&self, candidates: Vec<Track>, language: Language, liked: &[Track], pool_ids: &HashSet<String>,
        exclude: &HashSet<String>, first: bool) -> Vec<Track> {
        if language.any() { return candidates; }
        let mut verdicts = self.snapshot();
        if let Some(client) = self.client.get_or_init(|| LyricsClient::new().ok()) {
            let mut seen = HashSet::new();
            let mut pending = candidates.iter().filter(|track| !track.id.starts_with("local:")
                && !exclude.contains(&track.id) && !verdicts.contains_key(&track.id) && seen.insert(track.id.clone()))
                .collect::<Vec<_>>();
            if language.instrumental() {
                pending.sort_by_key(|t| !vibe_language::title_fallback(&t.title, &t.artists, language));
            }
            let pending = pending.into_iter().take(160).cloned().collect::<VecDeque<_>>();
            let pending = Arc::new(Mutex::new(pending));
            let cancelled = Arc::new(AtomicBool::new(false));
            let (sender, receiver) = mpsc::channel();
            for _ in 0..2 {
                let queue = pending.clone();
                let cancelled = cancelled.clone();
                let superseded = self.cancelled.clone();
                let client = client.clone();
                let sender = sender.clone();
                std::thread::spawn(move || {
                    while !cancelled.load(Ordering::Relaxed) && !superseded.load(Ordering::Relaxed) {
                        let Some(track) = queue.lock().ok().and_then(|mut queue| queue.pop_front()) else { break };
                        let sample = client.language_sample(&track, &cancelled);
                        let failed = sample.is_err();
                        let verdict = match sample {
                            Ok(Some(LanguageSample::Instrumental)) => Verdict::Language(Language::from_key("instrumental")),
                            Ok(Some(LanguageSample::Text(text))) => match vibe_language::script_verdict(&text, 20) {
                                Verdict::Unknown if language.instrumental() && text.chars().any(char::is_alphabetic) => Verdict::Other,
                                verdict => verdict,
                            },
                            _ => Verdict::Unknown,
                        };
                        if cancelled.load(Ordering::Relaxed) || sender.send((track.id, verdict, failed)).is_err() { break; }
                    }
                });
            }
            drop(sender);
            // Retain Electron's short path for an already usable pool. Only
            // extend the deadline when there is too little explicit evidence.
            let has_versions = language.instrumental() && candidates.iter().filter(|t|
                !exclude.contains(&t.id) && !verdicts.contains_key(&t.id)
                    && vibe_language::title_fallback(&t.title, &t.artists, language))
                .map(|t| &t.id).collect::<HashSet<_>>().len() >= 3;
            let budget = if !first { 16000 } else if language.instrumental() && !has_versions { 8000 } else { 1500 };
            let deadline = Instant::now() + Duration::from_millis(budget);
            let mut matches = 0;
            let mut completed = 0;
            while let Some(remaining) = deadline.checked_duration_since(Instant::now()) {
                if self.cancelled.load(Ordering::Relaxed) { break; }
                let (id, verdict, failed) = match receiver.recv_timeout(remaining.min(Duration::from_millis(100))) {
                    Ok(value) => value,
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(_) => break,
                };
                completed += 1;
                if failed { self.unavailable.store(true, Ordering::Relaxed); }
                if verdict != Verdict::Unknown {
                    self.remember(id.clone(), verdict);
                    verdicts.insert(id, verdict);
                    if verdict == Verdict::Language(language) { matches += 1; }
                    if first && language.instrumental() && matches >= 3 { break; }
                }
            }
            if completed == 0 && Instant::now() >= deadline { self.unavailable.store(true, Ordering::Relaxed); }
            cancelled.store(true, Ordering::Relaxed);
        } else { self.unavailable.store(true, Ordering::Relaxed); }
        apply_verdicts(candidates, language, liked, pool_ids, exclude, &verdicts)
    }
}

fn apply_verdicts(candidates: Vec<Track>, language: Language, liked: &[Track], pool_ids: &HashSet<String>,
    exclude: &HashSet<String>, verdicts: &HashMap<String, Verdict>) -> Vec<Track> {
    let mut votes: HashMap<String, HashMap<Verdict, usize>> = HashMap::new();
    let mut seen = HashSet::new();
    for track in liked.iter().chain(&candidates) {
        if !seen.insert(track.id.clone()) { continue; }
        if let Some(&verdict) = verdicts.get(&track.id).filter(|&&verdict| verdict != Verdict::Unknown) {
            *votes.entry(vibe_taste::artist_key(track)).or_default().entry(verdict).or_default() += 1;
        }
    }
    let by_artist: HashMap<_,_> = votes.into_iter().filter_map(|(artist, votes)| {
        let mut ranked: Vec<_> = votes.into_iter().collect();
        ranked.sort_by_key(|(_,count)| std::cmp::Reverse(*count));
        let &(verdict,count) = ranked.first()?;
        if ranked.get(1).is_some_and(|(_,other)| *other == count) { return None; }
        if matches!(verdict, Verdict::Language(lang) if lang.instrumental()) { return None; }
        Some((artist, verdict))
    }).collect();

    let verdict = |track: &Track| verdicts.get(&track.id).copied()
        .or_else(|| if language.instrumental() { None } else { by_artist.get(&vibe_taste::artist_key(track)).copied() });
    let fits = |track: &Track| match verdict(track) {
        Some(verdict) => verdict == Verdict::Language(language),
        None => !language.instrumental() && pool_ids.contains(&track.id),
    };
    let mut selected: Vec<_> = candidates.iter().filter(|track| !exclude.contains(&track.id) && fits(track)).cloned().collect();
    if selected.iter().map(|track| &track.id).collect::<HashSet<_>>().len() < 8 {
        let mut seen: HashSet<_> = selected.iter().map(|track| track.id.clone()).collect();
        selected.extend(candidates.into_iter().filter(|track| !exclude.contains(&track.id) && verdict(track).is_none()
            && seen.insert(track.id.clone()) && vibe_language::title_fallback(&track.title, &track.artists, language)));
    }
    selected
}

#[cfg(test)]
mod tests {
    use super::*;
    fn track(id: &str, title: &str) -> Track { Track { id: id.into(), title: title.into(), artists: "Artist".into(), ..Default::default() } }
    #[test]
    fn known_wrong_language_never_passes_even_in_language_pool() {
        let russian = Language::from_key("russian");
        let english = Language::from_key("english");
        let candidates = vec![track("wrong", "Русское название"), track("right", "Latin title"), track("unknown", "Русское название")];
        let verdicts = HashMap::from([("wrong".into(), Verdict::Language(english)), ("right".into(), Verdict::Language(russian))]);
        let pool = HashSet::from(["wrong".into(), "right".into(), "unknown".into()]);
        let selected = apply_verdicts(candidates, russian, &[], &pool, &HashSet::new(), &verdicts);
        assert!(selected.iter().all(|track| track.id != "wrong"));
        assert!(selected.iter().any(|track| track.id == "right"));
    }
    #[test]
    fn no_vocals_accepts_explicit_version_but_not_partial_title_or_known_lyrics() {
        let tracks = vec![track("version", "Song (Instrumental)"), track("word", "Instrumentalist"),
            track("lyrics", "Song Instrumental"), track("empty", "Song")];
        let selected = apply_verdicts(tracks, Language::from_key("instrumental"), &[],
            &HashSet::new(), &HashSet::new(), &HashMap::from([("lyrics".into(), Verdict::Other)]));
        assert_eq!(selected.iter().map(|t| t.id.as_str()).collect::<Vec<_>>(), ["version"]);
    }

    #[test]
    fn instrumental_pool_does_not_make_vocal_songs_instrumental() {
        let instrumental = Language::from_key("instrumental");
        let candidates = vec![track("vocal", "Song instrumental"), track("unknown", "Song"), track("actual", "Song")];
        let verdicts = HashMap::from([("vocal".into(), Verdict::Language(Language::from_key("english"))),
            ("actual".into(), Verdict::Language(instrumental))]);
        let pool = HashSet::from(["vocal".into(), "unknown".into(), "actual".into()]);
        let selected = apply_verdicts(candidates, instrumental, &[], &pool, &HashSet::new(), &verdicts);
        assert_eq!(selected.iter().map(|track| track.id.as_str()).collect::<Vec<_>>(), ["actual"]);
    }
}
