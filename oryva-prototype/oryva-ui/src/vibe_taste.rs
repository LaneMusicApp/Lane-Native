//! Pure My Vibe taste and selection, derived from the Electron vibeTaste contract.
use std::collections::{HashMap, HashSet};
use oryva_core::client_track::Track;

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
    less_tracks: HashSet<String>,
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
        // A large library for one artist must not dilute another artist's
        // early-skip signal. Normalize positive evidence separately, once.
        let top = taste.artists.values().copied().fold(1.0, f64::max);
        for weight in taste.artists.values_mut() {
            *weight = if *weight < 0.0 { (*weight / 2.0).max(-1.0) } else { *weight / top };
        }
        taste
    }

    pub fn downrank(&mut self, tracks: &HashSet<String>, artists: &HashSet<String>) {
        self.less_tracks.clone_from(tracks);
        for artist in artists { self.artists.insert(artist.clone(), -1.0); }
        self.seeds.retain(|(t, _)| !tracks.contains(&t.id));
        for (track, weight) in &mut self.seeds {
            if artists.contains(&artist_key(track)) { *weight *= 0.1; }
        }
    }

    pub fn affinity(&self, track: &Track) -> f64 {
        self.artists.get(&artist_key(track)).copied().unwrap_or_default()
    }

    pub fn seeds(&self, popular: &[Track], character: Character, use_pool: bool, avoid: &HashSet<String>, rng: &mut fastrand::Rng) -> Vec<Track> {
        let from_pool = !popular.is_empty() && (use_pool || character == Character::Popular || self.seeds.is_empty());
        let mut pool: Vec<_> = if from_pool {
            popular.iter().filter(|track| is_vibe_track(track) && !self.less_tracks.contains(&track.id))
                .map(|track| {
                    let affinity = self.affinity(track);
                    let weight = if affinity < 0.0 { 0.025 } else { 0.25 + 4.0 * affinity };
                    (track.clone(), weight)
                }).collect()
        } else {
            self.seeds.iter().filter(|(track, _)| is_vibe_track(track)).take(250).cloned().collect()
        };
        let mut seen = HashSet::new();
        pool.retain(|(track, _)| seen.insert(track.id.clone()));
        for (track, weight) in &mut pool { if avoid.contains(&track.id) { *weight *= 0.1; } }
        let mut out = Vec::new();
        let mut artists = HashSet::new();
        // Reserve a personal match before the other draws so the four radio
        // requests stay distinct even when the pool has just one known song.
        if from_pool {
            let personal: HashSet<_> = self.seeds.iter().map(|(track, _)| &track.id).collect();
            let matches: Vec<_> = pool.iter().enumerate()
                .filter(|(_, (track, _))| !avoid.contains(&track.id)
                    && personal.contains(&track.id) && self.affinity(track) > 0.0)
                .map(|(index, _)| index).collect();
            if !matches.is_empty() {
                let (track, _) = pool.remove(matches[rng.usize(..matches.len())]);
                artists.insert(artist_key(&track));
                out.push(track);
            }
        }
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
            let artist = artist_key(&track);
            let affinity = self.artists.get(&artist).copied().unwrap_or_default();
            if character == Character::Unfamiliar && (self.known.contains(&track.id) || affinity > 0.0) { continue; }
            let score = affinity * 0.6 - (if self.less_tracks.contains(&track.id) { 2.0 } else { 0.0 }) + (if mood_ids.contains(&track.id) { 0.8 } else { 0.0 }) + rng.f64() * 0.7;
            let pool = if self.known.contains(&track.id) { &mut familiar } else { &mut fresh };
            pool.push((track, score, artist));
        }
        fresh.sort_by(|a, b| b.1.total_cmp(&a.1));
        familiar.sort_by(|a, b| b.1.total_cmp(&a.1));
        let slots = ((count as f64 * (if language_filtered && character != Character::Favorite && character != Character::Unfamiliar { 0.2 } else if character == Character::Default && !mood_ids.is_empty() { 0.1 } else { character.familiar_share() })).round() as usize).min(familiar.len());
        // Space familiar tracks throughout the batch. Look beyond the score
        // cutoff for a different artist before accepting a consecutive repeat.
        let total = count.min(fresh.len() + familiar.len());
        let familiar_count = slots.max(total.saturating_sub(fresh.len()));
        let mut remaining = familiar_count;
        let mut out = Vec::with_capacity(total);
        let mut last = String::new();
        for i in 1..=total {
            let due = i * familiar_count / total > familiar_count - remaining;
            let fresh_index = fresh.iter().position(|t| t.2 != last);
            let familiar_index = familiar.iter().position(|t| t.2 != last);
            let take_familiar = match (fresh_index, familiar_index) {
                _ if remaining == 0 => false,
                _ if remaining == total - i + 1 => true,
                (Some(_), None) => false,
                (None, Some(_)) => true,
                _ => due,
            };
            let (mut track, _, artist) = if take_familiar {
                remaining -= 1;
                familiar.remove(familiar_index.unwrap_or(0))
            } else {
                fresh.remove(fresh_index.unwrap_or(0))
            };
            last = artist;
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
    fn explicit_votes_demote_without_hiding_and_preserve_unrelated_seeds() {
        let a = song("a", "One");
        let b = song("b", "Two");
        let c = song("c", "Three");
        let mut taste = Taste::build(&[a.clone(), b.clone(), c.clone()], &[], &[], &[]);
        taste.downrank(&HashSet::from([a.id.clone()]), &HashSet::from([artist_key(&b)]));
        assert_eq!(taste.affinity(&b), -1.0);
        assert!(!taste.seeds.iter().any(|(t, _)| t.id == a.id));
        assert!(taste.seeds.iter().any(|(t, _)| t.id == c.id));
        let ranked = taste.select(vec![a,b,c], Character::Default, 3, &HashSet::new(), &HashSet::new(), false, &mut fastrand::Rng::with_seed(19));
        assert_eq!(ranked.len(), 3);
        assert_eq!(ranked[0].id, "c");
        assert_eq!(ranked[2].id, "a");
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
    fn heavy_listener_skips_still_demote_other_songs_by_the_same_artist() {
        let likes = vec![song("favorite", "Favorite"); 200];
        let taste = Taste::build(&likes, &[], &[], &[song("skip", "Skipped")]);
        let mut rng = fastrand::Rng::with_seed(19);
        let mut neutral_wins = 0;
        for _ in 0..100 {
            let batch = taste.select(vec![song("other", "Skipped"), song("new", "Neutral")],
                Character::Default, 1, &HashSet::new(), &HashSet::new(), false, &mut rng);
            neutral_wins += usize::from(batch[0].id == "new");
        }
        assert!(neutral_wins >= 90);
    }

    #[test]
    fn diverse_candidates_beyond_cutoff_break_up_a_dominant_artist() {
        let taste = Taste::build(&[song("like", "A")], &[], &[], &[]);
        let candidates = vec![song("a1", "A"), song("a2", "A"), song("a3", "A"), song("b", "B")];
        let mood = HashSet::from(["a1".into(), "a2".into(), "a3".into()]);
        let batch = taste.select(candidates, Character::Default, 3, &HashSet::new(), &mood,
            false, &mut fastrand::Rng::with_seed(33));
        assert_eq!(batch[1].id, "b");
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
    fn pooled_seeds_keep_a_personal_match_without_reusing_a_recent_or_demoted_like() {
        let likes = vec![song("recent", "A"), song("less", "B"), song("match", "C")];
        let mut taste = Taste::build(&likes, &[], &[], &[]);
        taste.downrank(&HashSet::from(["less".into()]), &HashSet::new());
        let mut pool = likes;
        pool.extend((0..50).map(|i| song(&format!("new{i}"), &format!("Artist {i}"))));
        let avoid = HashSet::from(["recent".into()]);
        let mut rng = fastrand::Rng::with_seed(73);
        for _ in 0..20 {
            let seeds = taste.seeds(&pool, Character::Default, true, &avoid, &mut rng);
            assert!(seeds.iter().any(|t| t.id == "match"));
            assert!(seeds.iter().all(|t| t.id != "less"));
            assert_eq!(seeds.iter().map(|t| &t.id).collect::<HashSet<_>>().len(), 4);
        }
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
