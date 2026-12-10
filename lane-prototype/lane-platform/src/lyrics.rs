//! Public LRCLIB fallback from Electron's fallbackLyrics.ts. Only track
//! metadata is sent, never account credentials. Server/word-sync providers
//! remain a separate adapter.
use std::{collections::HashSet, io::Read, sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant}};
use lane_core::client_track::Track;
use reqwest::{blocking::Client, StatusCode};
use serde::Deserialize;

const BASE: &str = "https://lrclib.net/api";
const MAX_RESPONSE: u64 = 2 * 1024 * 1024;
const MAX_LINES: usize = 600;
const MAX_LINE_CHARS: usize = 300;

#[derive(Clone, Debug, PartialEq)]
pub struct LyricLine { pub at_ms: Option<u64>, pub text: String }
#[derive(Clone, Debug, PartialEq)]
pub struct Lyrics { pub lines: Vec<LyricLine>, pub synced: bool }

/// The language filter keeps only the verdict, not this temporary text.
#[derive(Clone, Debug, PartialEq)]
pub enum LanguageSample { Instrumental, Text(String) }

#[derive(Clone)]
pub struct LyricsClient { client: Client, cooldown: Arc<Mutex<Option<Instant>>> }

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    track_name: String, artist_name: String, duration: Option<f64>,
    #[serde(default)] instrumental: bool,
    plain_lyrics: Option<String>, synced_lyrics: Option<String>,
}

fn clip(text: &str) -> String { text.trim().chars().take(MAX_LINE_CHARS).collect() }

fn cue_ms(value: &str) -> Option<u64> {
    let (minutes, rest) = value.split_once(':')?;
    let minutes = minutes.parse::<u64>().ok()?;
    let (seconds, fraction) = rest.split_once('.').unwrap_or((rest, ""));
    let seconds = seconds.parse::<u64>().ok()?;
    if seconds >= 60 || minutes > 999 || fraction.len() > 3 || !fraction.bytes().all(|b| b.is_ascii_digit()) { return None; }
    let fraction_ms = if fraction.is_empty() { 0 } else {
        fraction.parse::<u64>().ok()? * 10u64.pow(3 - fraction.len() as u32)
    };
    Some(minutes * 60_000 + seconds * 1000 + fraction_ms)
}

pub fn parse_lrc(content: &str) -> Vec<LyricLine> {
    let offset = content.lines().find_map(|line| {
        line.trim().strip_prefix("[offset:")?.strip_suffix(']')?.trim().parse::<i64>().ok()
    }).unwrap_or(0).clamp(-60_000, 60_000);
    let mut result = Vec::new();
    for line in content.lines() {
        let mut rest = line.trim();
        let mut times = Vec::new();
        while let Some(after) = rest.strip_prefix('[') {
            let Some((tag, tail)) = after.split_once(']') else { break };
            let Some(time) = cue_ms(tag) else { break };
            times.push(time);
            rest = tail;
            if times.len() >= 16 { break; }
        }
        let text = clip(rest);
        if text.is_empty() { continue; }
        for time in times {
            result.push(LyricLine { at_ms: Some((time as i64 + offset).max(0) as u64), text: text.clone() });
            if result.len() >= MAX_LINES { break; }
        }
        if result.len() >= MAX_LINES { break; }
    }
    result.sort_by_key(|line| line.at_ms);
    result.dedup();
    result
}

fn plain(content: &str) -> Vec<LyricLine> {
    content.lines().map(clip).filter(|text| !text.is_empty()).take(MAX_LINES)
        .map(|text| LyricLine { at_ms: None, text }).collect()
}

fn words(text: &str) -> HashSet<String> {
    let clean: String = text.to_lowercase().chars().map(|ch| if ch == 'ё' { 'е' }
        else if ch.is_alphanumeric() { ch } else { ' ' }).collect();
    clean.split_whitespace().map(str::to_owned).collect()
}
fn similarity(a: &str, b: &str) -> f64 {
    let a = words(a); let b = words(b);
    if a.is_empty() || b.is_empty() { return 0.0; }
    a.intersection(&b).count() as f64 / a.len().max(b.len()) as f64
}
fn primary(artist: &str) -> &str {
    artist.split([',', '&', ';']).next().unwrap_or(artist).split(" feat. ").next().unwrap_or(artist).trim()
}
fn duration_difference(record: &Record, duration: f64) -> Option<f64> {
    record.duration.filter(|value| value.is_finite() && *value > 0.0)
        .filter(|_| duration.is_finite() && duration > 0.0).map(|value| (value - duration / 1000.0).abs())
}
fn candidate(record: &Record, track: &Track) -> Option<(f64, Lyrics)> {
    if record.instrumental { return None; }
    let title = similarity(&record.track_name, &track.title);
    let artist = similarity(&record.artist_name, &track.artists).max(similarity(primary(&record.artist_name), primary(&track.artists)));
    let diff = duration_difference(record, track.duration_ms);
    if title < if track.artists.trim().is_empty() { 1.0 } else { 0.66 } { return None; }
    if if track.artists.trim().is_empty() { !diff.is_some_and(|d| d <= 2.0) } else { artist < 0.5 } { return None; }
    let timed = if diff.is_none_or(|d| d <= 8.0) {
        record.synced_lyrics.as_deref().map(parse_lrc).unwrap_or_default()
    } else { Vec::new() };
    let plain = record.plain_lyrics.as_deref().map(plain).unwrap_or_default();
    let last = timed.last().and_then(|line| line.at_ms).unwrap_or(0) as f64;
    let suspicious = timed.len() >= 8 && track.duration_ms > 0.0 &&
        track.duration_ms - last >= 30_000f64.max(track.duration_ms * 0.2);
    let synced = !timed.is_empty() && (!suspicious || plain.is_empty());
    let lines = if synced { timed } else { plain };
    if lines.is_empty() { return None; }
    let duration_score = match diff { Some(d) if d <= 2.0 => 1.0, Some(d) if d <= 5.0 => 0.8,
        Some(d) if d <= 10.0 => 0.4, Some(_) => 0.0, None => 0.5 };
    let score = title * 0.5 + artist * 0.3 + duration_score * 0.2 +
        if synced { if suspicious { 0.15 } else { 0.25 } } else { 0.0 };
    Some((score, Lyrics { lines, synced }))
}

fn language_candidate(record: &Record, track: &Track) -> Option<(f64, LanguageSample)> {
    let title = similarity(&record.track_name, &track.title);
    let artist = similarity(&record.artist_name, &track.artists).max(similarity(primary(&record.artist_name), primary(&track.artists)));
    let diff = duration_difference(record, track.duration_ms);
    if title < 0.66 || artist < 0.5 || diff.is_some_and(|d| d > 12.0) { return None; }
    let duration_score = match diff { Some(d) if d <= 2.0 => 1.0, Some(d) if d <= 5.0 => 0.8,
        Some(d) if d <= 10.0 => 0.4, Some(_) => 0.0, None => 0.5 };
    let score = title * 0.5 + artist * 0.3 + duration_score * 0.2;
    if score < 0.6 { return None; }
    if record.instrumental { return Some((score, LanguageSample::Instrumental)); }
    let text = record.plain_lyrics.as_deref().filter(|text| !text.trim().is_empty())
        .or(record.synced_lyrics.as_deref())?.chars().take(4000).collect::<String>();
    if text.trim().is_empty() { return None; }
    Some((score, LanguageSample::Text(text)))
}

impl LyricsClient {
    pub fn new() -> Result<Self, String> {
        let client = Client::builder().connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(5)).redirect(reqwest::redirect::Policy::none())
            .user_agent("Lane/1.8 native").build().map_err(|_| "Lyrics client unavailable")?;
        Ok(Self { client, cooldown: Arc::new(Mutex::new(None)) })
    }
    fn get<T: serde::de::DeserializeOwned>(&self, endpoint: &str, params: &[(&str, String)], cancelled: &AtomicBool)
        -> Result<Option<T>, String> {
        if cancelled.load(Ordering::Relaxed) { return Err("Lyrics request cancelled".into()); }
        if self.cooldown.lock().map_err(|_| "Lyrics state unavailable")?.is_some_and(|at| Instant::now() < at) {
            return Err("Lyrics provider temporarily unavailable. Try again later.".into());
        }
        let response = self.client.get(format!("{BASE}/{endpoint}")).query(params)
            .header("Lrclib-Client", "Lane (https://github.com/flufi230/Lane-Native)")
            .send().map_err(|_| "Lyrics provider connection failed")?;
        let status = response.status();
        if status == StatusCode::NOT_FOUND { return Ok(None); }
        if status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error() {
            let delay = response.headers().get("retry-after").and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse::<u64>().ok()).unwrap_or(60).clamp(60, 3600);
            if let Ok(mut cooldown) = self.cooldown.lock() { *cooldown = Some(Instant::now() + Duration::from_secs(delay)); }
        }
        if !status.is_success() { return Err(format!("Lyrics provider HTTP {status}")); }
        let mut data = Vec::new();
        response.take(MAX_RESPONSE + 1).read_to_end(&mut data).map_err(|_| "Lyrics response failed")?;
        if cancelled.load(Ordering::Relaxed) { return Err("Lyrics request cancelled".into()); }
        if data.len() as u64 > MAX_RESPONSE { return Err("Lyrics response exceeds limit".into()); }
        serde_json::from_slice(&data).map(Some).map_err(|_| "Invalid lyrics response".into())
    }

    pub fn language_sample(&self, track: &Track, cancelled: &AtomicBool) -> Result<Option<LanguageSample>, String> {
        let title = track.title.trim();
        let artist = primary(&track.artists);
        if title.is_empty() || artist.is_empty() { return Ok(None); }
        let params = vec![("track_name", title.to_owned()), ("artist_name", artist.to_owned())];
        let mut exact = params.clone();
        if track.duration_ms > 0.0 && track.duration_ms.is_finite() {
            exact.push(("duration", (track.duration_ms / 1000.0).round().to_string()));
        }
        let mut best = self.get::<Record>("get", &exact, cancelled).ok().flatten()
            .as_ref().and_then(|record| language_candidate(record, track));
        if best.as_ref().is_some_and(|(score, _)| *score >= 0.8) {
            return Ok(best.map(|(_, sample)| sample));
        }
        let list = self.get::<Vec<Record>>("search", &params, cancelled)?.unwrap_or_default();
        for record in list.iter().take(100) {
            if let Some(value) = language_candidate(record, track)
                && best.as_ref().is_none_or(|(score, _)| value.0 > *score) { best = Some(value); }
        }
        Ok(best.map(|(_, sample)| sample))
    }

    pub fn find(&self, track: &Track, cancelled: &AtomicBool) -> Result<Option<Lyrics>, String> {
        let title = track.title.trim();
        let artist = primary(&track.artists);
        if title.is_empty() { return Ok(None); }
        let mut params = vec![("track_name", title.to_owned())];
        if !artist.is_empty() { params.push(("artist_name", artist.to_owned())); }
        let mut best: Option<(f64, Lyrics)> = None;
        let mut successful = false;
        let mut error = String::new();
        if !artist.is_empty() {
            let mut exact = params.clone();
            if track.duration_ms > 0.0 && track.duration_ms.is_finite() {
                exact.push(("duration", (track.duration_ms / 1000.0).round().to_string()));
            }
            match self.get::<Record>("get", &exact, cancelled) {
                Ok(record) => { successful = true; best = record.as_ref().and_then(|record| candidate(record, track)); }
                Err(message) => error = message,
            }
            if best.as_ref().is_some_and(|(score, lyrics)| lyrics.synced && *score >= 0.9) {
                return Ok(best.map(|(_, lyrics)| lyrics));
            }
        }
        for query in [params, vec![("q", format!("{artist} {title}").trim().to_owned())]] {
            if cancelled.load(Ordering::Relaxed) { return Err("Lyrics request cancelled".into()); }
            match self.get::<Vec<Record>>("search", &query, cancelled) {
                Ok(records) => {
                    successful = true;
                    for record in records.unwrap_or_default().iter().take(100) {
                        if let Some(value) = candidate(record, track) {
                            if best.as_ref().is_none_or(|(score, _)| value.0 > *score) { best = Some(value); }
                        }
                    }
                }
                Err(message) => error = message,
            }
            if best.as_ref().is_some_and(|(score, lyrics)| lyrics.synced && *score >= 0.9) { break; }
        }
        if best.is_some() || successful { Ok(best.map(|(_, lyrics)| lyrics)) } else { Err(error) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn lrc_multi_timestamps_offset_order_and_invalid() {
        let lines = parse_lrc("[ar:Artist]\n[offset:-250]\n[00:02.5][00:01.50] line\n[00:99.1]bad\n[00:00.01] first");
        assert_eq!(lines.iter().map(|l| l.at_ms).collect::<Vec<_>>(), [Some(0),Some(1250),Some(2250)]);
        assert_eq!(lines[0].text, "first");
    }
    #[test]
    fn language_sample_preserves_instrumental_and_rejects_mismatches() {
        let track = Track { title: "Test song".into(), artists: "Artist".into(), duration_ms: 60_000.0, ..Default::default() };
        let mut record = Record { track_name: "Test song".into(), artist_name: "Artist".into(), duration: Some(60.0),
            instrumental: true, plain_lyrics: None, synced_lyrics: None };
        assert_eq!(language_candidate(&record, &track).unwrap().1, LanguageSample::Instrumental);
        record.duration = Some(120.0);
        assert!(language_candidate(&record, &track).is_none());
    }
    #[test]
    fn matches_track_and_downgrades_wrong_duration_to_plain() {
        let track = Track { title: "Test song".into(), artists: "Artist".into(), duration_ms: 60000.0, ..Default::default() };
        let mut record = Record { track_name: "Test song".into(), artist_name: "Artist".into(), duration: Some(60.0),
            instrumental: false, plain_lyrics: Some("line".into()), synced_lyrics: Some("[00:02.00] line".into()) };
        assert!(candidate(&record, &track).unwrap().1.synced);
        record.duration = Some(120.0);
        assert!(!candidate(&record, &track).unwrap().1.synced);
        record.artist_name = "Different".into();
        assert!(candidate(&record, &track).is_none());
    }
}
