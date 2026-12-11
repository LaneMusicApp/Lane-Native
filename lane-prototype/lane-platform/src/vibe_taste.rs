//! Pure My Vibe taste and selection, derived from the Electron vibeTaste contract.
use std::collections::{HashMap, HashSet};
use lane_core::client_track::Track;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Character {
    #[default]
    Default,
    Favorite,
    Unfamiliar,
    Popular,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mood {
    #[default]
    Any,
    Energetic,
    Happy,
    Calm,
    Sad,
}
impl Mood {
    pub fn from_index(index: i32) -> Self {
        match index { 1 => Self::Energetic, 2 => Self::Happy, 3 => Self::Calm, 4 => Self::Sad, _ => Self::Any }
    }
    pub fn index(self) -> i32 { match self { Self::Any => 0, Self::Energetic => 1, Self::Happy => 2, Self::Calm => 3, Self::Sad => 4 } }
    fn key(self) -> &'static str { match self { Self::Any => "-", Self::Energetic => "energetic", Self::Happy => "happy", Self::Calm => "calm", Self::Sad => "sad" } }
    pub fn from_context(context: Option<&str>) -> Self {
        match context.and_then(|ctx| ctx.strip_prefix("radio:vibe:")).and_then(|ctx| ctx.split(':').nth(1)) {
            Some("energetic") => Self::Energetic, Some("happy") => Self::Happy, Some("calm") => Self::Calm, Some("sad") => Self::Sad, _ => Self::Any,
        }
    }
    pub fn queries(self) -> &'static [&'static str] {
        match self {
            Self::Any => &[],
            Self::Energetic => &["энергичная музыка", "workout hits"],
            Self::Happy => &["весёлые песни", "feel good hits"],
            Self::Calm => &["спокойная музыка", "chill vibes"],
            Self::Sad => &["грустные песни", "sad songs"],
        }
    }
}
impl Character {
    pub fn from_index(index: i32) -> Self {
        match index { 1 => Self::Favorite, 2 => Self::Unfamiliar, 3 => Self::Popular, _ => Self::Default }
    }
    pub fn index(self) -> i32 { match self { Self::Default => 0, Self::Favorite => 1, Self::Unfamiliar => 2, Self::Popular => 3 } }
    pub fn context(self, mood: Mood, language: crate::vibe_language::Language) -> String {
        let key = match self { Self::Default => "-", Self::Favorite => "favorite", Self::Unfamiliar => "unfamiliar", Self::Popular => "popular" };
        format!("radio:vibe:{key}:{}:{}:native", mood.key(), language.key())
    }
    pub fn from_context(context: Option<&str>) -> Option<Self> {
        let context = context?;
        if context == "my-vibe" { return Some(Self::Default); }
        match context.strip_prefix("radio:vibe:")?.split(':').next()? {
            "-" => Some(Self::Default), "favorite" => Some(Self::Favorite),
            "unfamiliar" => Some(Self::Unfamiliar), "popular" => Some(Self::Popular), _ => None,
        }
    }
    fn familiar_share(self) -> f64 {
        match self { Self::Favorite => 0.6, Self::Unfamiliar => 0.0, _ => 0.15 }
    }
}

#[derive(Clone, Debug, Default)]
pub struct Taste {
    artists: HashMap<String, f64>,
    known: HashSet<String>,
    seeds: Vec<(Track, f64)>,
}

pub fn artist_key(track: &Track) -> String {
    if let Some(name) = track.artist_list.as_ref().and_then(|list| list.first()).map(|credit| credit.name.trim()).filter(|name| !name.is_empty()) {
        return name.to_lowercase();
    }
    let lower = track.artists.trim().to_lowercase();
    let mut end = lower.len();
    for separator in [", ", " & ", " feat. ", " feat ", " ft. ", " ft ", " x "] {
        if let Some(index) = lower.find(separator) { end = end.min(index); }
    }
    lower[..end].trim().to_owned()
}

pub fn is_vibe_track(track: &Track) -> bool {
    if track.id.is_empty() || track.catalog_unavailable == Some(true)
        || !track.duration_ms.is_finite() || !(track.duration_ms > 0.0 && track.duration_ms <= 900_000.0)
        || !matches!(track.music_video_type.as_deref(), Some("MUSIC_VIDEO_TYPE_ATV" | "MUSIC_VIDEO_TYPE_OFFICIAL_SOURCE_MUSIC"))
        || track.artists.trim().is_empty() || track.artists.trim().eq_ignore_ascii_case("unknown artist") {
        return false;
    }
    let title = track.title.to_lowercase();
    !["найкращі пісні", "найкращі хіти", "лучшие песни", "лучшие хиты", "хіти 20", "хиты 20",
        "best songs 20", "best hits 20", "greatest hits 20", "nonstop mix", "non-stop mix"]
        .iter().any(|fragment| title.contains(fragment))
}

impl Taste {
    pub fn build(liked: &[Track], history: &[Track], session_liked: &[Track], session_skipped: &[Track]) -> Self {
        let mut taste = Self::default();
        let mut positions = HashMap::<String, usize>::new();
        let mut bump = |taste: &mut Self, track: &Track, weight: f64| {
            if track.id.is_empty() { return; }
            taste.known.insert(track.id.clone());
            let artist = artist_key(track);
            if !artist.is_empty() && artist != "unknown" { *taste.artists.entry(artist).or_default() += weight; }
            if let Some(&index) = positions.get(&track.id) { taste.seeds[index].1 += weight; }
            else {
                positions.insert(track.id.clone(), taste.seeds.len());
                taste.seeds.push((track.clone(), weight));
            }
        };
        for (i, track) in liked.iter().take(300).enumerate() { bump(&mut taste, track, 3.0 * (1.0 - i as f64 / 600.0)); }
        for (i, track) in history.iter().take(200).enumerate() { bump(&mut taste, track, 1.5 * (-(i as f64) / 60.0).exp()); }
        for track in session_liked { bump(&mut taste, track, 6.0); }
        for track in session_skipped {
            taste.known.insert(track.id.clone());
            let artist = artist_key(track);
            if !artist.is_empty() { *taste.artists.entry(artist).or_default() -= 2.0; }
            if let Some(&index) = positions.get(&track.id) { taste.seeds[index].1 = 0.0; }
        }
        taste.seeds.retain(|(_, weight)| *weight > 0.0);
        taste.seeds.sort_by(|a, b| b.1.total_cmp(&a.1));
        taste
    }

    pub fn affinity(&self, track: &Track) -> f64 {
        let top = self.artists.values().copied().fold(1.0, f64::max);
        (self.artists.get(&artist_key(track)).copied().unwrap_or_default() / top).clamp(-1.0, 1.0)
    }

    pub fn seeds(&self, popular: &[Track], character: Character, use_pool: bool, avoid: &HashSet<String>, rng: &mut fastrand::Rng) -> Vec<Track> {
        let mut pool: Vec<_> = if use_pool || character == Character::Popular || self.seeds.is_empty() {
            popular.iter().filter(|track| is_vibe_track(track)).map(|track| (track.clone(), 0.25 + 4.0 * self.affinity(track).max(0.0))).collect()
        } else {
            self.seeds.iter().filter(|(track, _)| is_vibe_track(track)).take(250).cloned().collect()
        };
        if pool.is_empty() {
            pool.extend(self.seeds.iter().filter(|(track, _)| is_vibe_track(track)).take(250).cloned());
        }
        let mut seen = HashSet::new();
        pool.retain(|(track, _)| seen.insert(track.id.clone()));
        for (track, weight) in &mut pool { if avoid.contains(&track.id) { *weight *= 0.1; } }
        let mut out = Vec::new();
        let mut artists = HashSet::new();
        while out.len() < 4 && !pool.is_empty() {
            let total: f64 = pool.iter().map(|(_, weight)| weight.max(0.0001)).sum();
            let mut r = rng.f64() * total;
            let index = pool.iter().position(|(_, weight)| { r -= weight.max(0.0001); r <= 0.0 }).unwrap_or(pool.len() - 1);
            let (track, _) = pool.remove(index);
            let key = artist_key(&track);
            if artists.contains(&key) && pool.iter().any(|(t, _)| !artists.contains(&artist_key(t))) { continue; }
            artists.insert(key);
            out.push(track);
        }
        out
    }

    pub fn select(&self, candidates: Vec<Track>, character: Character, count: usize, exclude: &HashSet<String>, mood_ids: &HashSet<String>, language_filtered: bool, rng: &mut fastrand::Rng) -> Vec<Track> {
        let mut seen = HashSet::new();
        let mut fresh = Vec::new();
        let mut familiar = Vec::new();
        for track in candidates {
            if !is_vibe_track(&track) || exclude.contains(&track.id) || !seen.insert(track.id.clone()) { continue; }
            if character == Character::Unfamiliar && (self.known.contains(&track.id) || self.affinity(&track) > 0.0) { continue; }
            let score = self.affinity(&track) * 0.6 + (if mood_ids.contains(&track.id) { 0.8 } else { 0.0 }) + rng.f64() * 0.7;
            let pool = if self.known.contains(&track.id) { &mut familiar } else { &mut fresh };
            pool.push((track, score));
        }
        fresh.sort_by(|a, b| b.1.total_cmp(&a.1));
        familiar.sort_by(|a, b| b.1.total_cmp(&a.1));
        let slots = ((count as f64 * (if language_filtered && character != Character::Favorite && character != Character::Unfamiliar { 0.2 } else if character == Character::Default && !mood_ids.is_empty() { 0.1 } else { character.familiar_share() })).round() as usize).min(familiar.len());
        let mut picked: Vec<_> = fresh.into_iter().take(count.saturating_sub(slots)).map(|(track, _)| track).collect();
        picked.extend(familiar.into_iter().take(count.saturating_sub(picked.len())).map(|(track, _)| track));
        let mut out = Vec::<Track>::with_capacity(picked.len());
        while !picked.is_empty() {
            let last = out.last().map(artist_key).unwrap_or_default();
            let index = picked.iter().position(|track| artist_key(track) != last).unwrap_or(0);
            let mut track = picked.remove(index);
            track.recommended = Some(true);
            out.push(track);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn song(id: &str, artist: &str) -> Track {
        Track { id: id.into(), title: id.into(), artists: artist.into(), duration_ms: 180_000.0,
            music_video_type: Some("MUSIC_VIDEO_TYPE_ATV".into()), ..Default::default() }
    }

    #[test]
    fn history_repeats_and_session_votes_change_taste() {
        let a = song("a", "One");
        let b = song("b", "Two");
        let taste = Taste::build(&[a.clone()], &[b.clone(), b.clone()], &[], &[a.clone()]);
        assert!(taste.affinity(&b) > taste.affinity(&a));
        assert!(taste.known.contains("a"));
        assert!(!taste.seeds.iter().any(|(t, _)| t.id == "a"));
    }

    #[test]
    fn fresh_selection_dedupes_rejects_videos_and_limits_familiar() {
        let liked: Vec<_> = (0..10).map(|i| song(&format!("old{i}"), "Known")).collect();
        let taste = Taste::build(&liked, &[], &[], &[]);
        let mut candidates = liked.clone();
        candidates.extend((0..30).map(|i| song(&format!("new{i}"), "Other")));
        candidates.push(song("new0", "Other"));
        let mut video = song("video", "Unknown");
        video.music_video_type = Some("MUSIC_VIDEO_TYPE_OMV".into());
        candidates.push(video);
        let excluded = HashSet::from(["new1".into()]);
        let mut rng = fastrand::Rng::with_seed(42);
        let batch = taste.select(candidates.clone(), Character::Default, 20, &excluded, &HashSet::new(), false, &mut rng);
        assert_eq!(batch.len(), 20);
        assert_eq!(batch.iter().filter(|track| taste.known.contains(&track.id)).count(), 3);
        assert_eq!(batch.iter().map(|track| &track.id).collect::<HashSet<_>>().len(), 20);
        assert!(batch.iter().all(|track| track.id != "video" && track.id != "new1" && track.recommended == Some(true)));
        let unseen = taste.select(candidates, Character::Unfamiliar, 20, &excluded, &HashSet::new(), false, &mut rng);
        assert!(unseen.iter().all(|track| taste.affinity(track) <= 0.0 && !taste.known.contains(&track.id)));
    }

    #[test]
    fn mood_pool_is_preferred_over_equal_affinity_candidates() {
        let taste = Taste::default();
        let candidates = vec![song("plain", "A"), song("mood", "B")];
        let batch = taste.select(candidates, Character::Default, 1, &HashSet::new(),
            &HashSet::from(["mood".into()]), false, &mut fastrand::Rng::with_seed(11));
        assert_eq!(batch[0].id, "mood");
    }

    #[test]
    fn mood_context_round_trip() {
        let context = Character::Favorite.context(Mood::Calm, crate::vibe_language::Language::from_key("english"));
        assert_eq!(Character::from_context(Some(&context)), Some(Character::Favorite));
        assert_eq!(Mood::from_context(Some(&context)), Mood::Calm);
        assert_eq!(Mood::from_context(Some("my-vibe")), Mood::Any);
    }

    #[test]
    fn seeds_prefer_distinct_artists() {
        let songs = vec![song("a", "A"), song("b", "A"), song("c", "B"), song("d", "C"), song("e", "D")];
        let taste = Taste::build(&songs, &[], &[], &[]);
        let seeds = taste.seeds(&[], Character::Default, false, &HashSet::new(), &mut fastrand::Rng::with_seed(7));
        assert_eq!(seeds.len(), 4);
        assert_eq!(seeds.iter().map(artist_key).collect::<HashSet<_>>().len(), 4);
    }
}
