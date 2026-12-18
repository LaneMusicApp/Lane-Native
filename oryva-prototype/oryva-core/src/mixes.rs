//! Daily Mixes: the listener's own taste clustered by primary artist.
//!
//! Port of `src/features/home/mixes/buildDailyMixes.ts` and
//! `getDailyMixArtists` from `src/features/home/hooks/useDailyMixes.ts`.
//! The native client has no remote radio yet, so a mix is grown from the
//! artists of its cluster inside the local library instead of API radio.

use std::collections::{HashMap, HashSet};

use crate::client_track::Track;

pub const MIX_COUNT: usize = 10;
pub const TRACKS_PER_MIX: usize = 50;
/// Share of a mix that comes from the listener's familiar tracks.
pub const FAMILIAR_SHARE: f64 = 0.2;
/// A mix needs at least this many tracks to be worth showing.
pub const MIN_MIX_TRACKS: usize = 5;
/// Names shown under a mix cover.
pub const MIX_ARTIST_COUNT: usize = 4;

/// A liked or recently played track, with its listening weight.
#[derive(Clone, Debug)]
pub struct MixSeed {
    pub track: Track,
    pub weight: f64,
}

impl MixSeed {
    pub fn liked(track: Track) -> Self {
        Self { track, weight: 3.0 }
    }

    pub fn played(track: Track) -> Self {
        Self { track, weight: 1.0 }
    }
}

/// One artist cluster, ranked by how much the listener plays and likes it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RankedArtist {
    pub key: String,
    pub name: String,
    pub weight: f64,
    pub track_ids: Vec<String>,
}

/// A built mix. `track_ids` are in play order; the UI maps them to library rows.
#[derive(Clone, Debug, PartialEq)]
pub struct DailyMix {
    pub index: usize,
    pub artists: Vec<String>,
    pub track_ids: Vec<String>,
}

/// First artist of a track, trimmed, without featured credits.
pub fn primary_artist_name(track: &Track) -> String {
    if let Some(first) = track.artist_list.as_ref().and_then(|list| list.first()) {
        return first.name.trim().to_string();
    }
    let first = track.artists.split(',').next().unwrap_or_default();
    // Cut featured credits and collaborations the same way the TS regex does.
    let lower = first.to_lowercase();
    let mut end = first.len();
    for marker in [" feat", " ft", " &"] {
        if let Some(at) = lower.find(marker) {
            end = end.min(at);
        }
    }
    first[..end].trim().to_string()
}

/// Lower-cased grouping key for the primary artist.
pub fn primary_artist_key(track: &Track) -> String {
    primary_artist_name(track).to_lowercase()
}

/// Artists ranked by summed listening weight (stable for equal weights).
pub fn rank_artists(seeds: &[MixSeed]) -> Vec<RankedArtist> {
    let mut by_artist: Vec<RankedArtist> = Vec::new();
    let mut positions: HashMap<String, usize> = HashMap::new();
    for seed in seeds {
        let key = primary_artist_key(&seed.track);
        if key.is_empty() || key == "unknown" {
            continue;
        }
        let position = *positions.entry(key.clone()).or_insert_with(|| {
            by_artist.push(RankedArtist {
                key: key.clone(),
                name: primary_artist_name(&seed.track),
                weight: 0.0,
                track_ids: Vec::new(),
            });
            by_artist.len() - 1
        });
        let entry = &mut by_artist[position];
        entry.weight += seed.weight;
        if !entry.track_ids.contains(&seed.track.id) {
            entry.track_ids.push(seed.track.id.clone());
        }
    }
    // sort_by is stable, like Array.prototype.sort in current JS engines.
    by_artist.sort_by(|a, b| b.weight.total_cmp(&a.weight));
    by_artist
}

/// Artist names for the line under a mix cover: cluster names first, then
/// artists credited on the mix tracks, de-duplicated case-insensitively.
pub fn mix_artist_names(cluster: &[String], tracks: &[&Track], target: usize) -> Vec<String> {
    fn add(seen: &mut HashSet<String>, result: &mut Vec<String>, raw: &str) {
        let name = raw.trim();
        if name.is_empty() || name.eq_ignore_ascii_case("unknown") {
            return;
        }
        if seen.insert(name.to_lowercase()) {
            result.push(name.to_string());
        }
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for name in cluster {
        add(&mut seen, &mut result, name);
        if result.len() >= target {
            return result;
        }
    }
    for track in tracks {
        match track.artist_list.as_ref() {
            Some(list) if !list.is_empty() => {
                for artist in list {
                    add(&mut seen, &mut result, &artist.name);
                    if result.len() >= target {
                        return result;
                    }
                }
            }
            _ => {
                for part in track.artists.split(',') {
                    add(&mut seen, &mut result, part);
                    if result.len() >= target {
                        return result;
                    }
                }
            }
        }
    }
    result
}

/// Cluster seeds by artist and grow each cluster into a mix.
///
/// `library` is the local catalogue used in place of the radio engine: tracks
/// by the cluster's artists are the "similar" pool. `history` seeds carry a
/// lower weight than likes, as in the web client.
pub fn build_daily_mixes(seeds: &[MixSeed], library: &[&Track]) -> Vec<DailyMix> {
    let usable = |track: &Track| !track.id.trim().is_empty()
        && track.catalog_unavailable != Some(true) && track.only_on_device.is_none();
    let library: Vec<_> = library.iter().copied().filter(|track| usable(track)).collect();
    let available = library.iter().map(|track| &track.id).collect::<HashSet<_>>().len();
    if available < MIN_MIX_TRACKS { return vec![]; }
    let seeds: Vec<_> = seeds.iter().filter(|seed| usable(&seed.track)).cloned().collect();
    // The local fallback has no radio expansion. Keep small artist clusters
    // together rather than filling them with unrelated library tracks.
    let count = available.div_ceil(TRACKS_PER_MIX).min(MIX_COUNT);
    build_daily_mixes_with(&seeds, &library, count, TRACKS_PER_MIX)
}

fn build_daily_mixes_with(
    seeds: &[MixSeed],
    library: &[&Track],
    mix_count: usize,
    per_mix: usize,
) -> Vec<DailyMix> {
    let ranked: Vec<RankedArtist> = rank_artists(seeds).into_iter().take(mix_count * 3).collect();
    if ranked.is_empty() {
        return Vec::new();
    }

    // Each mix is anchored on one top artist plus up to two smaller ones.
    let mut groups: Vec<Vec<&RankedArtist>> = Vec::new();
    groups.extend(ranked[..mix_count.min(ranked.len())].iter().map(|artist| vec![artist]));
    for (offset, artist) in ranked[groups.len()..].iter().enumerate() {
        let slot = offset % groups.len();
        let group = &mut groups[slot];
        if group.len() < 3 {
            group.push(artist);
        }
    }

    let by_id: HashMap<&str, &Track> = seeds.iter().map(|seed| (seed.track.id.as_str(), &seed.track)).collect();
    let weight: HashMap<&str, f64> = seeds.iter().map(|seed| (seed.track.id.as_str(), seed.weight)).collect();
    let mut used: HashSet<String> = HashSet::new();
    let mut mixes = Vec::new();
    for group in groups {
        let keys: HashSet<&str> = group.iter().map(|artist| artist.key.as_str()).collect();
        // Familiar songs, most weighted first.
        let mut familiar: Vec<&Track> = group.iter()
            .flat_map(|artist| artist.track_ids.iter())
            .filter_map(|id| by_id.get(id.as_str()).copied())
            .collect();
        familiar.sort_by(|a, b| weight[&b.id.as_str()].total_cmp(&weight[&a.id.as_str()]));
        familiar.truncate(((per_mix as f64 * FAMILIAR_SHARE).round() as usize).max(3));
        // Local stand-in for radio / artist search results.
        let fresh: Vec<&Track> = library.iter().copied()
            .filter(|track| keys.contains(primary_artist_key(track).as_str()))
            .filter(|track| !familiar.iter().any(|known| known.id == track.id))
            .collect();

        let mut picked: Vec<&Track> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let (mut f, mut n) = (0, 0);
        while picked.len() < per_mix && (f < familiar.len() || n < fresh.len()) {
            let take = if f < familiar.len() && (picked.len() % 5 == 0 || n >= fresh.len()) {
                let track = familiar[f]; f += 1; Some(track)
            } else if n < fresh.len() {
                let track = fresh[n]; n += 1; Some(track)
            } else { None };
            let Some(track) = take else { break };
            if used.contains(&track.id) || !seen.insert(track.id.as_str()) {
                continue;
            }
            picked.push(track);
        }
        if picked.len() < MIN_MIX_TRACKS {
            continue;
        }
        for track in &picked { used.insert(track.id.clone()); }
        // Electron spreadArtists: preserve order except for adjacent repeats.
        let mut last = String::new();
        for i in 0..picked.len() {
            if let Some(next) = picked[i..].iter().position(|track| primary_artist_key(track) != last) {
                picked[i..=i + next].rotate_right(1);
            }
            last = primary_artist_key(picked[i]);
        }
        let cluster: Vec<String> = group.iter().map(|artist| artist.name.clone()).collect();
        let artists = mix_artist_names(&cluster, &picked, MIX_ARTIST_COUNT);
        mixes.push(DailyMix {
            index: mixes.len() + 1,
            artists,
            track_ids: picked.iter().map(|track| track.id.clone()).collect(),
        });
    }
    mixes
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client_track::ArtistCredit;

    fn track(id: &str, artists: &str, list: &[(&str, &str)]) -> Track {
        Track {
            id: id.into(),
            title: format!("Track {id}"),
            artists: artists.into(),
            cover_url: String::new(),
            duration_ms: 180_000.0,
            play_count: 0.0,
            playlist_item_id: None,
            playlist_added_at: None,
            artist_id: None,
            artist_list: (!list.is_empty()).then(|| list.iter()
                .map(|(id, name)| ArtistCredit { id: Some((*id).into()), name: (*name).into() })
                .collect()),
            plays: None,
            explicit: None,
            music_video_type: None,
            catalog_unavailable: None,
            release_date: None,
            liked_at: None,
            album: None,
            only_on_device: None,
            queued_by_user: None,
            recommended: None,
        }
    }

    #[test]
    fn primary_artist_prefers_credit_list_and_strips_features() {
        let credited = track("a", "Main, Guest", &[("1", "Main")]);
        assert_eq!(primary_artist_name(&credited), "Main");
        let featured = track("b", "Main feat. Guest", &[]);
        assert_eq!(primary_artist_name(&featured), "Main");
        let collab = track("c", "Main & Guest", &[]);
        assert_eq!(primary_artist_name(&collab), "Main");
    }

    #[test]
    fn rank_artists_sums_weight_per_primary_artist() {
        let seeds = [
            MixSeed::liked(track("1", "Beta", &[])),
            MixSeed::liked(track("2", "Beta", &[])),
            MixSeed::played(track("3", "Alpha", &[])),
            MixSeed::liked(track("4", "Alpha", &[])),
            MixSeed::liked(track("5", "Unknown", &[])),
        ];
        let ranked = rank_artists(&seeds);
        assert_eq!(ranked.iter().map(|a| a.name.as_str()).collect::<Vec<_>>(), ["Beta", "Alpha"]);
        assert_eq!(ranked[0].weight, 6.0);
        assert_eq!(ranked[1].weight, 4.0);
    }

    #[test]
    fn mixes_group_top_artists_and_keep_artist_names_unique() {
        let library: Vec<Track> = (0..60)
            .map(|n| track(&format!("t{n}"), ["Solo", "Duo", "Trio"][n % 3], &[]))
            .collect();
        let seeds: Vec<MixSeed> = library.iter().take(12).cloned().map(MixSeed::liked).collect();
        let refs: Vec<&Track> = library.iter().collect();
        let mixes = build_daily_mixes_with(&seeds, &refs, 3, 20);
        assert!(!mixes.is_empty());
        for (position, mix) in mixes.iter().enumerate() {
            assert_eq!(mix.index, position + 1);
            assert_eq!(mix.track_ids.len(), 20);
            assert!(mix.artists.len() <= MIX_ARTIST_COUNT);
            let unique: HashSet<_> = mix.artists.iter().map(|a| a.to_lowercase()).collect();
            assert_eq!(unique.len(), mix.artists.len());
        }
        // No track is shared between mixes.
        let total: usize = mixes.iter().map(|mix| mix.track_ids.len()).sum();
        let unique: HashSet<&String> = mixes.iter().flat_map(|mix| &mix.track_ids).collect();
        assert_eq!(total, unique.len());
    }

    #[test]
    fn short_artist_clusters_do_not_absorb_unrelated_tracks() {
        let library: Vec<_> = (0..60).map(|i| track(&i.to_string(),
            if i < 10 { "First" } else if i < 20 { "Second" } else { "Other" }, &[])).collect();
        let seeds = library[..20].iter().cloned().map(MixSeed::liked).collect::<Vec<_>>();
        let mixes = build_daily_mixes(&seeds, &library.iter().collect::<Vec<_>>());
        assert_eq!(mixes.len(), 2);
        assert!(mixes.iter().all(|mix| mix.track_ids.len() == 10));
        assert_eq!(mixes.iter().flat_map(|mix| &mix.track_ids).collect::<HashSet<_>>().len(), 20);
    }

    #[test]
    fn daily_mix_boundaries_ignore_duplicate_ids_and_cap_at_fifty() {
        for count in (0..=30).chain([60, 2001]) {
            let library: Vec<_> = (0..count).map(|i| track(&i.to_string(), "Artist", &[])).collect();
            let seeds = library.iter().take(10).cloned().map(MixSeed::liked).collect::<Vec<_>>();
            let rows = library.iter().chain(&library).collect::<Vec<_>>();
            let mixes = build_daily_mixes(&seeds, &rows);
            assert_eq!(mixes.len(), usize::from(count >= 5));
            if let Some(mix) = mixes.first() {
                assert_eq!(mix.track_ids.len(), count.min(50));
                assert_eq!(mix.track_ids.iter().collect::<HashSet<_>>().len(), mix.track_ids.len());
            }
        }
    }

    #[test]
    fn no_seeds_builds_no_mixes() {
        assert!(build_daily_mixes(&[], &[]).is_empty());
    }
}
