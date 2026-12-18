//! Bounded Deezer metadata lookup used by the original Oryva tag filter.
//! Only track title/artist are sent; no account credentials, IDs or lyrics.
use std::{collections::HashMap, io::Read, sync::{LazyLock, atomic::{AtomicBool, Ordering}},
    thread, time::Duration};
use oryva_core::track_tags::{TrackTag, genre_tags, pace_tag};
use regex::Regex;
use reqwest::{Url, blocking::Client, redirect::Policy};
use serde::Deserialize;

const BASE: &str = "https://api.deezer.com";
const MAX_RESPONSE: u64 = 512 * 1024;

#[derive(Clone)]
pub struct Candidate {
    pub id: String,
    pub title: String,
    pub artist: String,
}

#[derive(Deserialize)]
struct Search { data: Vec<DzTrack> }
#[derive(Deserialize)]
struct DzTrack {
    id: u64,
    title: String,
    bpm: Option<f64>,
    album: Option<Album>,
}
#[derive(Deserialize)]
struct Album { id: u64 }
#[derive(Deserialize)]
struct AlbumDetails { genres: Genres }
#[derive(Deserialize)]
struct Genres { data: Vec<Genre> }
#[derive(Deserialize)]
struct Genre { name: String }

pub struct Classifier {
    client: Client,
    album_genres: HashMap<u64, Vec<String>>,
}

impl Classifier {
    pub fn new() -> Result<Self, ()> {
        let client = Client::builder().redirect(Policy::none())
            .connect_timeout(Duration::from_secs(4)).timeout(Duration::from_secs(8))
            .build().map_err(|_| ())?;
        Ok(Self { client, album_genres: HashMap::new() })
    }

    fn get<T: serde::de::DeserializeOwned>(&self, path: &str, query: Option<&str>, cancel: &AtomicBool) -> Result<T, ()> {
        if cancel.load(Ordering::Acquire) { return Err(()); }
        // One worker per client, at most ~6 requests/s even on cache hits.
        thread::sleep(Duration::from_millis(170));
        if cancel.load(Ordering::Acquire) { return Err(()); }
        let mut url = Url::parse(&format!("{BASE}{path}")).map_err(|_| ())?;
        if let Some(query) = query {
            url.query_pairs_mut().append_pair("q", query).append_pair("limit", "5");
        }
        let response = self.client.get(url).send().map_err(|_| ())?.error_for_status().map_err(|_| ())?;
        let mut bytes = Vec::new();
        response.take(MAX_RESPONSE + 1).read_to_end(&mut bytes).map_err(|_| ())?;
        if bytes.len() as u64 > MAX_RESPONSE || cancel.load(Ordering::Acquire) { return Err(()); }
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| ())?;
        if value.get("error").is_some() { return Err(()); }
        serde_json::from_value(value).map_err(|_| ())
    }

    /// Empty means a completed lookup, not a transport failure. This distinction
    /// allows retry after rate limits / disconnect without poisoning the cache.
    pub fn classify(&mut self, candidate: &Candidate, cancel: &AtomicBool) -> Result<Vec<TrackTag>, ()> {
        let title = clean(&candidate.title);
        if title.is_empty() { return Ok(Vec::new()); }
        let artist = candidate.artist.replace('"', " ");
        let query = format!("artist:\"{artist}\" track:\"{title}\"");
        let mut search: Search = self.get("/search", Some(&query), cancel)?;
        if search.data.is_empty() {
            search = self.get("/search", Some(&format!("{artist} {title}")), cancel)?;
        }
        let Some(best) = best_match(&search.data, &title) else { return Ok(Vec::new()); };
        let full: DzTrack = self.get(&format!("/track/{}", best.id), None, cancel)?;
        let album_id = full.album.or(best.album.as_ref().map(|album| Album { id: album.id })).map(|album| album.id);
        let mut tags = Vec::new();
        if let Some(id) = album_id {
            if !self.album_genres.contains_key(&id) {
                let album: AlbumDetails = self.get(&format!("/album/{id}"), None, cancel)?;
                if self.album_genres.len() >= 4096 { self.album_genres.clear(); }
                self.album_genres.insert(id, album.genres.data.into_iter().map(|genre| genre.name).collect());
            }
            if let Some(genres) = self.album_genres.get(&id) { tags = genre_tags(genres); }
        }
        if let Some(pace) = pace_tag(full.bpm) { tags.insert(0, pace); }
        Ok(tags)
    }
}

fn clean(value: &str) -> String {
    static BRACKETS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\[(][^\])]*[\])]").unwrap());
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+-\s+.*$").unwrap());
    static NON_WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^\p{L}\p{N}]+").unwrap());
    let lower = value.to_lowercase();
    let no_brackets = BRACKETS.replace_all(&lower, " ");
    let no_suffix = SUFFIX.replace(&no_brackets, " ");
    NON_WORD.replace_all(&no_suffix, " ").trim().to_owned()
}

fn best_match<'a>(tracks: &'a [DzTrack], title: &str) -> Option<&'a DzTrack> {
    tracks.iter().find(|track| clean(&track.title) == title)
        .or_else(|| tracks.iter().find(|track| {
            let other = clean(&track.title);
            !other.is_empty() && (other.contains(title) || title.contains(&other))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_title_wins_and_empty_is_not_match() {
        let data: Search = serde_json::from_str(r#"{"data":[{"id":1,"title":"(Live)"},{"id":2,"title":"Песня 2"},{"id":3,"title":"Песня - Remix"}]}"#).unwrap();
        assert_eq!(clean("ПЕСНЯ (Official Video) - remix"), "песня");
        assert_eq!(best_match(&data.data, "песня").unwrap().id, 3);
        assert!(best_match(&data.data, "другая").is_none());
    }
}
