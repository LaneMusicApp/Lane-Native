//! Progressive SoundCloud playback using the same public track/transcoding
//! contract as the Electron resolver. No Lane credentials are sent to SoundCloud.
//! HLS/Opus are intentionally excluded until the streaming decoder supports them.
use std::{
    io::Read,
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};
use regex::Regex;
use reqwest::{Url, StatusCode, blocking::{Client, Response}, redirect::Policy};
use serde::Deserialize;

const MAX_JSON: usize = 2 * 1024 * 1024;
const MAX_SCRIPT: usize = 8 * 1024 * 1024;
const DISCOVERY_BUDGET: Duration = Duration::from_secs(15);
const RESOLVE_BUDGET: Duration = Duration::from_secs(25);
const RETRY_DELAY: Duration = Duration::from_secs(60);
const API: &str = "https://api-v2.soundcloud.com";
pub(crate) const USER_AGENT: &str = "Mozilla/5.0 (X11; Linux x86_64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36";

#[derive(Clone)]
pub(crate) struct SoundCloud {
    client: Client,
    cache: Arc<Mutex<Cache>>,
}

#[derive(Default)]
struct Cache {
    id: Option<String>,
    retry_at: Option<Instant>,
    discovery_error: Option<String>,
    blocked_until: Option<Instant>,
}

#[derive(Deserialize)]
struct Track {
    id: u64,
    #[serde(default)]
    policy: String,
    #[serde(default = "yes")]
    streamable: bool,
    duration: Option<u64>,
    full_duration: Option<u64>,
    track_authorization: Option<String>,
    #[serde(default)]
    media: Media,
}

fn yes() -> bool { true }

#[derive(Default, Deserialize)]
struct Media {
    #[serde(default)]
    transcodings: Vec<Transcoding>,
}

#[derive(Deserialize)]
struct Transcoding {
    url: String,
    #[serde(default)]
    preset: String,
    #[serde(default)]
    snipped: bool,
    format: Format,
}

#[derive(Deserialize)]
struct Format {
    protocol: String,
    #[serde(default)]
    mime_type: String,
}

#[derive(Deserialize)]
struct Stream {
    url: String,
}

#[derive(Deserialize)]
struct SearchTrack {
    #[serde(flatten)]
    audio: Track,
    title: String,
    artwork_url: Option<String>,
    playback_count: Option<f64>,
    user: Option<SearchUser>,
    publisher_metadata: Option<PublisherMetadata>,
}
#[derive(Deserialize)]
struct PublisherMetadata { artist: Option<String> }
#[derive(Deserialize)]
struct SearchUser {
    id: u64,
    username: Option<String>,
    full_name: Option<String>,
    avatar_url: Option<String>,
}

impl SearchTrack {
    fn into_client(self) -> Option<lane_core::client_track::Track> {
        if candidates(&self.audio).is_err() || self.title.trim().is_empty() { return None; }
        let duration = self.audio.duration.filter(|duration| *duration > 0)?;
        let user = self.user?;
        let name = user.username.filter(|name| !name.trim().is_empty())
            .or_else(|| user.full_name.filter(|name| !name.trim().is_empty()))?;
        let artist_id = format!("sc_user_{}", user.id);
        let mut credits = vec![lane_core::client_track::ArtistCredit { id: Some(artist_id.clone()), name: name.clone() }];
        if let Some(artist) = self.publisher_metadata.and_then(|m| m.artist).filter(|s| !s.trim().is_empty() && s != &name) {
            credits.push(lane_core::client_track::ArtistCredit { id: None, name: artist });
        }
        let cover_url = self.artwork_url.or(user.avatar_url).filter(|url|
            Url::parse(url).is_ok_and(|url| allowed(&url))).unwrap_or_default();
        Some(lane_core::client_track::Track {
            id: format!("sc:{}", self.audio.id), title: self.title, artists: name.clone(),
            artist_id: Some(artist_id.clone()), artist_list: Some(credits),
            cover_url, duration_ms: duration as f64, play_count: self.playback_count.filter(|v| v.is_finite() && *v >= 0.0).unwrap_or_default(),
            ..Default::default()
        })
    }
}

pub(crate) fn track_id(id: &str) -> Option<&str> {
    let raw = id.trim().strip_prefix("sc:")
        .or_else(|| id.trim().strip_prefix("soundcloud:tracks:"))
        .or_else(|| id.trim().strip_prefix("soundcloud:track:"))
        .or_else(|| id.trim().strip_prefix("soundcloud:"))
        .unwrap_or(id.trim());
    (!raw.is_empty() && raw.len() <= 20 && raw.bytes().all(|b| b.is_ascii_digit())
        && raw.parse::<u64>().is_ok()).then_some(raw)
}

fn allowed(url: &Url) -> bool {
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some()
        || url.port_or_known_default() != Some(443) { return false; }
    url.host_str().is_some_and(|host| host == "soundcloud.com"
        || host.ends_with(".soundcloud.com") || host == "sndcdn.com" || host.ends_with(".sndcdn.com"))
}

fn api_url(raw: &str) -> Option<Url> {
    let url = Url::parse(raw).ok()?;
    (allowed(&url) && url.host_str() == Some("api-v2.soundcloud.com")).then_some(url)
}

// Match both HTML quote styles and optional cache-busting query strings.
// Only the provider's known public script origin is accepted.
fn script_urls(html: &str) -> Vec<Url> {
    let pattern = Regex::new(r#"(?i)\bsrc\s*=\s*["']((?:https:)?//a-v2\.sndcdn\.com/assets/[^"'\s]+?\.js(?:\?[^"'\s]*)?)["']"#).expect("constant regex");
    pattern.captures_iter(html).filter_map(|capture| {
        let raw = capture.get(1)?.as_str();
        let raw = if raw.starts_with("//") { format!("https:{raw}") } else { raw.to_owned() };
        let url = Url::parse(&raw).ok()?;
        (allowed(&url) && url.host_str() == Some("a-v2.sndcdn.com")).then_some(url)
    }).collect()
}

fn public_client_id(script: &str) -> Option<String> {
    let pattern = Regex::new(r#"\bclient_id["']?\s*[:=]\s*["']([a-zA-Z0-9]{32})["']"#).expect("constant regex");
    Some(pattern.captures(script)?.get(1)?.as_str().to_owned())
}

fn suffix(format: &Transcoding) -> Option<&'static str> {
    if format.snipped || format.format.protocol != "progressive" { return None; }
    let mime = format.format.mime_type.to_ascii_lowercase();
    let preset = format.preset.to_ascii_lowercase();
    if mime.contains("opus") || preset.starts_with("opus") { return None; }
    if mime.starts_with("audio/mpeg") || preset.starts_with("mp3") { Some(".mp3") }
    else if mime.starts_with("audio/mp4") || mime.starts_with("audio/aac") || preset.starts_with("aac") { Some(".m4a") }
    else { None }
}

fn candidates(track: &Track) -> Result<Vec<(&Transcoding, &'static str)>, String> {
    let policy = track.policy.to_ascii_uppercase();
    if policy == "BLOCK" { return Err("SoundCloud track blocked".into()); }
    if policy == "SNIP" || matches!((track.duration, track.full_duration),
        (Some(duration), Some(full)) if duration > 0 && full > duration.saturating_add(5_000)) {
        return Err("SoundCloud preview-only track".into());
    }
    if !track.streamable { return Err("SoundCloud track is not streamable".into()); }
    let mut result: Vec<_> = track.media.transcodings.iter()
        .filter_map(|item| suffix(item).map(|extension| (item, extension))).collect();
    result.sort_by_key(|(_, extension)| if *extension == ".mp3" { 0 } else { 1 });
    if result.is_empty() { return Err("SoundCloud has no supported clear progressive MP3/AAC stream (HLS and Opus not yet supported)".into()); }
    Ok(result)
}

fn remaining(deadline: Instant, cancelled: &AtomicBool) -> Result<Duration, String> {
    if cancelled.load(Ordering::Relaxed) { return Err("Audio load cancelled".into()); }
    deadline.checked_duration_since(Instant::now())
        .filter(|duration| !duration.is_zero()).ok_or_else(|| "SoundCloud resolution timed out".into())
}

fn bounded_text(response: Response, max: usize) -> Result<String, String> {
    let mut bytes = Vec::new();
    response.take((max + 1) as u64).read_to_end(&mut bytes)
        .map_err(|_| "SoundCloud response could not be read")?;
    if bytes.len() > max { return Err("SoundCloud response exceeds size limit".into()); }
    String::from_utf8(bytes).map_err(|_| "Invalid SoundCloud text response".into())
}

impl SoundCloud {
    pub(crate) fn new() -> Result<Self, String> {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(6))
            .user_agent(USER_AGENT)
            .redirect(Policy::custom(|attempt| {
                if attempt.previous().len() >= 5 || !allowed(attempt.url()) {
                    attempt.error("unsafe SoundCloud redirect")
                } else { attempt.follow() }
            }))
            .build().map_err(|_| "Could not initialize SoundCloud client")?;
        Ok(Self { client, cache: Arc::new(Mutex::new(Cache::default())) })
    }

    fn discover(&self, deadline: Instant, cancelled: &AtomicBool) -> Result<String, String> {
        let mut cache = self.cache.lock().map_err(|_| "SoundCloud cache unavailable")?;
        if let Some(id) = &cache.id { return Ok(id.clone()); }
        if cache.retry_at.is_some_and(|at| Instant::now() < at) {
            return Err(cache.discovery_error.clone().unwrap_or_else(|| "SoundCloud discovery is cooling down".into()));
        }
        let deadline = deadline.min(Instant::now() + DISCOVERY_BUDGET);
        let result = self.discover_uncached(deadline, cancelled);
        match &result {
            Ok(id) => { cache.id = Some(id.clone()); cache.retry_at = None; cache.discovery_error = None; }
            Err(error) if !cancelled.load(Ordering::Relaxed) => {
                cache.retry_at = Some(Instant::now() + RETRY_DELAY);
                cache.discovery_error = Some(error.clone());
            },
            Err(_) => {}
        }
        result
    }

    fn discover_uncached(&self, deadline: Instant, cancelled: &AtomicBool) -> Result<String, String> {
        let start = Instant::now();
        let home = self.client.get("https://soundcloud.com")
            .header("accept", "text/html,application/xhtml+xml")
            .header("accept-encoding", "identity")
            .timeout(remaining(deadline, cancelled)?).send()
            .map_err(|error| if error.is_timeout() { "SoundCloud home timed out" } else { "SoundCloud home network failure" })?;
        let status = home.status();
        crate::catalog::playback_debug(format_args!("stage=sc_home status={} elapsed_ms={}", status.as_u16(), start.elapsed().as_millis()));
        if !status.is_success() { return Err(format!("SoundCloud home HTTP {}", status.as_u16())); }
        let html = bounded_text(home, MAX_JSON)?;
        let scripts = script_urls(&html);
        crate::catalog::playback_debug(format_args!("stage=sc_discovery_scripts count={}", scripts.len()));
        if scripts.is_empty() { return Err("SoundCloud home contained no recognized public scripts".into()); }
        for (index, url) in scripts.into_iter().rev().take(24).enumerate() {
            let time = remaining(deadline, cancelled)?;
            let started = Instant::now();
            let response = match self.client.get(url).header("accept", "*/*")
                .header("accept-encoding", "identity").timeout(time.min(Duration::from_secs(4))).send() {
                Ok(response) => response,
                Err(_) => {
                    crate::catalog::playback_debug(format_args!("stage=sc_script_failed index={index} elapsed_ms={}", started.elapsed().as_millis()));
                    continue;
                }
            };
            let status = response.status();
            crate::catalog::playback_debug(format_args!("stage=sc_script index={index} status={} elapsed_ms={}", status.as_u16(), started.elapsed().as_millis()));
            if status == StatusCode::TOO_MANY_REQUESTS {
                return Err("SoundCloud discovery HTTP 429".into());
            }
            if !status.is_success() { continue; }
            let Ok(script) = bounded_text(response, MAX_SCRIPT) else { continue };
            if let Some(id) = public_client_id(&script) {
                crate::catalog::playback_debug(format_args!("stage=sc_discovery_ready elapsed_ms={}", start.elapsed().as_millis()));
                return Ok(id);
            }
        }
        Err("SoundCloud public client identifier unavailable".into())
    }

    fn observe_rate_limit(&self, response: &Response) {
        let delay = response.headers().get("retry-after")
            .and_then(|value| value.to_str().ok()).and_then(|value| value.parse::<u64>().ok())
            .unwrap_or(60).clamp(1, 3600);
        if let Ok(mut cache) = self.cache.lock() {
            cache.blocked_until = Some(Instant::now() + Duration::from_secs(delay));
        }
    }

    fn invalidate(&self, id: &str) {
        if let Ok(mut cache) = self.cache.lock() {
            if cache.id.as_deref() == Some(id) { cache.id = None; }
        }
    }

    fn get(&self, url: Url, id: &str, auth: Option<&str>, deadline: Instant, cancelled: &AtomicBool)
        -> Result<Response, String> {
        let mut request = self.client.get(url).query(&[("client_id", id)]);
        if let Some(auth) = auth { request = request.query(&[("track_authorization", auth)]); }
        request.timeout(remaining(deadline, cancelled)?).send()
            .map_err(|_| "SoundCloud request failed".into())
    }

    pub(crate) fn search(&self, query: &str) -> Result<Vec<lane_core::client_track::Track>, String> {
        if self.cache.lock().map_err(|_| "SoundCloud cache unavailable")?.blocked_until.is_some_and(|at| Instant::now() < at) {
            return Err("SoundCloud rate limited; try again later".into());
        }
        self.search_cancellable(query, &AtomicBool::new(false))
    }

    pub(crate) fn search_cancellable(&self, query: &str, cancelled: &AtomicBool) -> Result<Vec<lane_core::client_track::Track>, String> {
        remaining(Instant::now() + RESOLVE_BUDGET, cancelled)?;
        let deadline = Instant::now() + RESOLVE_BUDGET;
        let mut url = api_url(&format!("{API}/search/tracks")).ok_or("Invalid SoundCloud search URL")?;
        url.query_pairs_mut().append_pair("q", query).append_pair("limit", "20");
        let mut client_id = self.discover(deadline, cancelled)?;
        let mut response = self.get(url.clone(), &client_id, None, deadline, cancelled)?;
        if matches!(response.status(), StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            self.invalidate(&client_id);
            let fresh = self.discover(deadline, cancelled)?;
            if fresh == client_id { return Err("SoundCloud rejected its public client identifier".into()); }
            client_id = fresh;
            response = self.get(url, &client_id, None, deadline, cancelled)?;
        }
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            self.observe_rate_limit(&response);
            return Err("SoundCloud rate limited; try again later".into());
        }
        if !response.status().is_success() { return Err(format!("SoundCloud search HTTP {}", response.status())); }
        #[derive(Deserialize)]
        struct Results { collection: Vec<serde_json::Value> }
        let results: Results = serde_json::from_str(&bounded_text(response, MAX_JSON)?)
            .map_err(|_| "Invalid SoundCloud search response")?;
        Ok(results.collection.into_iter().filter_map(|raw| serde_json::from_value::<SearchTrack>(raw).ok())
            .filter_map(SearchTrack::into_client).take(20).collect())
    }

    pub(crate) fn download<R>(&self, raw: &str, cancelled: &AtomicBool,
        mut save: impl FnMut(Client, Url, &str) -> Result<R, String>) -> Result<R, String> {
        if self.cache.lock().map_err(|_| "SoundCloud cache unavailable")?.blocked_until.is_some_and(|at| Instant::now() < at) {
            return Err("SoundCloud rate limited playback; retry later".into());
        }
        let deadline = Instant::now() + RESOLVE_BUDGET;
        let url = api_url(&format!("{API}/tracks/{raw}")).ok_or("Invalid SoundCloud track URL")?;
        let mut client_id = self.discover(deadline, cancelled)?;
        let mut response = self.get(url.clone(), &client_id, None, deadline, cancelled)?;
        if matches!(response.status(), StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN) {
            self.invalidate(&client_id);
            let fresh = self.discover(deadline, cancelled)?;
            if fresh == client_id { return Err("SoundCloud rejected its public client identifier".into()); }
            client_id = fresh;
            response = self.get(url, &client_id, None, deadline, cancelled)?;
        }
        if response.status() == StatusCode::TOO_MANY_REQUESTS {
            self.observe_rate_limit(&response);
            return Err("SoundCloud rate limited playback; retry later".into());
        }
        if !response.status().is_success() { return Err(format!("SoundCloud track lookup HTTP {}", response.status())); }
        let track: Track = serde_json::from_str(&bounded_text(response, MAX_JSON)?)
            .map_err(|_| "Invalid SoundCloud track response")?;
        if raw.parse::<u64>().ok() != Some(track.id) { return Err("SoundCloud track ID mismatch".into()); }
        let mut last = "SoundCloud progressive playback unavailable".to_owned();
        for (transcoding, extension) in candidates(&track)? {
            remaining(deadline, cancelled)?;
            let Some(url) = api_url(&transcoding.url) else { continue };
            let response = match self.get(url, &client_id, track.track_authorization.as_deref(), deadline, cancelled) {
                Ok(response) => response,
                Err(error) => { last = error; continue; }
            };
            if response.status() == StatusCode::TOO_MANY_REQUESTS {
                self.observe_rate_limit(&response);
                return Err("SoundCloud rate limited playback; retry later".into());
            }
            if !response.status().is_success() {
                last = format!("SoundCloud transcoding HTTP {}", response.status());
                continue;
            }
            let parsed: Stream = match bounded_text(response, MAX_JSON).and_then(|body|
                serde_json::from_str(&body).map_err(|_| "Invalid SoundCloud transcoding response".into())) {
                Ok(stream) => stream,
                Err(error) => { last = error; continue; }
            };
            let Ok(media) = Url::parse(&parsed.url) else { continue };
            if !allowed(&media) { continue; }
            remaining(deadline, cancelled)?;
            match save(self.client.clone(), media, extension) {
                Ok(audio) => return Ok(audio),
                Err(error) if error.contains("HTTP 429") => return Err(error),
                Err(error) => last = error,
            }
        }
        Err(last)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(protocol: &str, mime: &str, snipped: bool) -> serde_json::Value {
        json!({"url":"https://api-v2.soundcloud.com/media/test","snipped":snipped,
               "format":{"protocol":protocol,"mime_type":mime}})
    }

    #[test]
    fn search_maps_full_progressive_tracks_and_excludes_preview() {
        let mut raw = json!({"id":123,"title":"Track","policy":"ALLOW","duration":180000,
            "user":{"id":42,"username":"Artist"}, "playback_count":1200,
            "media":{"transcodings":[item("progressive","audio/mpeg",false)]}});
        let track = serde_json::from_value::<SearchTrack>(raw.clone()).unwrap().into_client().unwrap();
        assert_eq!(track.id, "sc:123");
        assert_eq!(track.artist_id.as_deref(), Some("sc_user_42"));
        assert_eq!(track.duration_ms, 180000.0);
        raw["policy"] = json!("SNIP");
        assert!(serde_json::from_value::<SearchTrack>(raw).unwrap().into_client().is_none());
    }
    #[test]
    fn public_discovery_accepts_quote_styles_and_rejects_other_hosts() {
        let html = r#"<script src='//a-v2.sndcdn.com/assets/a.js?v=1'></script><script src="https://a-v2.sndcdn.com/assets/b.js"></script><script src="https://elsewhere.test/assets/fake.js"></script>"#;
        assert_eq!(script_urls(html).len(), 2);
        // Synthetic identifier only.
        let id = "abcdefghijklmnopqrstuvwxyz012345";
        assert_eq!(public_client_id(&format!("client_id:'{id}'")).as_deref(), Some(id));
        assert_eq!(public_client_id(&format!(r#""client_id":"{id}""#)).as_deref(), Some(id));
    }

    #[test]
    fn original_id_contract_and_host_boundaries() {
        for input in ["123", "sc:123", "soundcloud:123", "soundcloud:track:123", "soundcloud:tracks:123"] {
            assert_eq!(track_id(input), Some("123"));
        }
        for input in ["sc:abc", "sc:1/2", "sc:", "au:123", "https://soundcloud.com/123"] {
            assert_eq!(track_id(input), None);
        }
        assert!(api_url("https://api-v2.soundcloud.com/media/test").is_some());
        assert!(api_url("https://api-v2.soundcloud.com.evil.example/media/test").is_none());
        assert!(api_url("http://api-v2.soundcloud.com/media/test").is_none());
        assert!(!allowed(&Url::parse("https://user@a.sndcdn.com/test").unwrap()));
        assert!(!allowed(&Url::parse("https://a.sndcdn.com:8443/test").unwrap()));
        assert!(allowed(&Url::parse("https://cf-media.sndcdn.com/test").unwrap()));
    }

    #[test]
    fn progressive_mp3_before_aac_and_no_snipped_hls_or_opus() {
        let track: Track = serde_json::from_value(json!({"id":123,"media":{"transcodings":[
            item("hls","audio/mpeg",false), item("progressive","audio/mp4",false),
            item("progressive","audio/mpeg",true), item("progressive","audio/ogg; codecs=opus",false),
            item("progressive","audio/mpeg",false)]}})).unwrap();
        let formats: Vec<_> = candidates(&track).unwrap().iter().map(|(_, ext)| *ext).collect();
        assert_eq!(formats, [".mp3",".m4a"]);
    }

    #[test]
    fn respects_preview_block_and_streamable_policy() {
        for mut data in [
            json!({"id":123,"policy":"SNIP"}),
            json!({"id":123,"policy":"BLOCK"}),
            json!({"id":123,"streamable":false}),
            json!({"id":123,"duration":30_000,"full_duration":180_000}),
        ] {
            data["media"] = json!({"transcodings":[item("progressive","audio/mpeg",false)]});
            let track: Track = serde_json::from_value(data).unwrap();
            assert!(candidates(&track).is_err());
        }
    }
}
