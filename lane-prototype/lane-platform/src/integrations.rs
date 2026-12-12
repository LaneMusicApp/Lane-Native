//! Read the existing Lane integration grants without copying provider sessions
//! into preferences, library snapshots, URLs or diagnostic output.
use lane_core::client_track::Track;
use reqwest::{blocking::Client, redirect::Policy};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    io::Read,
    time::Duration,
};
use zeroize::ZeroizeOnDrop;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Provider {
    Youtube,
    Yandex,
}

impl Provider {
    pub fn name(self) -> &'static str {
        match self {
            Self::Youtube => "youtube",
            Self::Yandex => "yandex",
        }
    }
}

#[derive(Deserialize, ZeroizeOnDrop)]
#[serde(rename_all = "camelCase")]
pub struct Access {
    access_token: String,
    expires_at: Option<u64>,
    page_id: Option<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct ProviderProfile {
    pub name: String,
    pub subtitle: String,
    pub avatar: Option<String>,
}

fn profile_text(value: &Value) -> Option<String> {
    let text = value.as_str().or_else(|| tile_text(value))?.trim();
    (!text.is_empty()).then(|| text.chars().take(200).collect())
}

fn yandex_profile(data: &Value) -> Option<ProviderProfile> {
    let name = profile_text(&data["display_name"])
        .or_else(|| profile_text(&data["real_name"]))
        .or_else(|| profile_text(&data["login"]))?;
    let avatar = data["default_avatar_id"].as_str().filter(|id| {
        data["is_avatar_empty"] != true && id.len() <= 200 && id.split('/').all(|part|
            !part.is_empty() && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-'))
    }).map(|id| format!("https://avatars.yandex.net/get-yapic/{id}/islands-200"));
    Some(ProviderProfile { name, subtitle: profile_text(&data["login"]).unwrap_or_default(), avatar })
}

fn youtube_avatar(data: &Value) -> Option<String> {
    let raw = data.as_str()?;
    let raw = if raw.starts_with("//") { format!("https:{raw}") } else { raw.to_owned() };
    let url = reqwest::Url::parse(&raw).ok()?;
    let host = url.host_str()?;
    let trusted = ["googleusercontent.com", "ggpht.com", "ytimg.com"].iter()
        .any(|domain| host == *domain || host.ends_with(&format!(".{domain}")));
    (trusted && url.scheme() == "https" && url.username().is_empty() && url.password().is_none()
        && url.port().is_none() && url.query().is_none() && url.fragment().is_none() && raw.len() <= 1024)
        .then_some(raw)
}

fn account_items<'a>(value: &'a Value, items: &mut Vec<&'a Value>) {
    match value {
        Value::Array(values) => values.iter().for_each(|v| account_items(v, items)),
        Value::Object(map) => for (key, v) in map {
            if key == "accountItem" { items.push(v); }
            else { account_items(v, items); }
        },
        _ => {}
    }
}

fn youtube_profile(data: &Value, page_id: Option<&str>) -> Option<ProviderProfile> {
    let mut items = Vec::new();
    account_items(data, &mut items);
    let account = items.iter().copied().find(|item| page_id.is_some_and(|wanted| {
        item.pointer("/serviceEndpoint/selectActiveIdentityEndpoint/supportedTokens")
            .and_then(Value::as_array).is_some_and(|tokens| tokens.iter().any(|token|
                token["pageIdToken"]["pageId"].as_str() == Some(wanted)))
    })).or_else(|| items.iter().copied().find(|item| item["isSelected"] == true))
        .or_else(|| items.first().copied())?;
    let name = profile_text(&account["accountName"])?;
    let subtitle = profile_text(&account["accountByline"])
        .or_else(|| profile_text(&account["channelHandle"])).unwrap_or_default();
    let avatar = account["accountPhoto"]["thumbnails"].as_array().and_then(|photos| photos.iter()
        .filter_map(|photo| youtube_avatar(&photo["url"]).map(|url| (photo["width"].as_u64().unwrap_or(0), url)))
        .max_by_key(|(width, _)| *width).map(|(_, url)| url));
    Some(ProviderProfile { name, subtitle, avatar })
}

fn client() -> Result<Client, &'static str> {
    Client::builder()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|_| "Connection failed")
}

fn read(request: reqwest::blocking::RequestBuilder) -> Result<Value, &'static str> {
    let response = request
        .send()
        .and_then(|r| r.error_for_status())
        .map_err(|_| "Could not load the linked account")?;
    serde_json::from_reader(response.take(16 * 1024 * 1024))
        .map_err(|_| "Invalid provider response")
}

fn numeric(value: &Value) -> Option<String> {
    let text = value
        .as_str()
        .map(str::to_owned)
        .or_else(|| value.as_u64().map(|n| n.to_string()))?;
    (!text.is_empty() && text.len() <= 24 && text.bytes().all(|c| c.is_ascii_digit()))
        .then_some(text)
}

impl Access {
    pub fn profile(&self, provider: Provider) -> Result<ProviderProfile, &'static str> {
        if !self.active() { return Err("Not signed in"); }
        let profile = match provider {
            Provider::Yandex => {
                let data = read(client()?.get("https://login.yandex.ru/info?format=json")
                    .header("Authorization", format!("OAuth {}", self.access_token.trim().trim_start_matches("OAuth "))))?;
                yandex_profile(&data)
            }
            Provider::Youtube => {
                let data = self.youtube("account/accounts_list", json!({
                    "accountReadMask":{"returnOwner":true,"returnBrandAccounts":true,"returnPersonaAccounts":false},
                    "callCircumstance":"SWITCHING_USERS_FULL"
                }))?;
                youtube_profile(&data, self.page_id.as_deref())
            }
        };
        profile.ok_or("Could not verify the linked provider account")
    }

    pub fn active(&self) -> bool {
        !self.access_token.trim().is_empty()
            && self.expires_at.is_none_or(|at| at > crate::connect::now())
    }

    pub fn yandex_likes(
        &self,
        cancelled: impl Fn() -> bool,
    ) -> Result<Vec<(String, String)>, &'static str> {
        let client = client()?;
        let auth = format!(
            "OAuth {}",
            self.access_token.trim().trim_start_matches("OAuth ")
        );
        let get = |path: &str| {
            read(
                client
                    .get(format!("https://api.music.yandex.net{path}"))
                    .header("Authorization", &auth),
            )
        };
        let account = get("/account/status")?;
        let uid = numeric(&account["result"]["account"]["uid"]).ok_or(
            "Could not read the Yandex Music library. Check your connection and try again.",
        )?;
        if cancelled() {
            return Err("");
        }
        let data = get(&format!(
            "/users/{uid}/likes/tracks?if-modified-since-revision=0"
        ))?;
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        for item in data["result"]["library"]["tracks"]
            .as_array()
            .ok_or("Invalid library")?
        {
            if let Some(id) = numeric(&item["id"])
                && seen.insert(id.clone())
            {
                ids.push((id, numeric(&item["albumId"])));
            }
        }
        let mut tracks = Vec::new();
        for batch in ids.chunks(100) {
            if cancelled() {
                return Err("");
            }
            let list = batch
                .iter()
                .map(|(id, album)| {
                    album
                        .as_ref()
                        .map_or_else(|| id.clone(), |a| format!("{id}:{a}"))
                })
                .collect::<Vec<_>>()
                .join(",");
            let body = read(
                client
                    .post("https://api.music.yandex.net/tracks")
                    .header("Authorization", &auth)
                    .form(&[("track-ids", list)]),
            )?;
            let mut songs = HashMap::new();
            for entry in body["result"].as_array().ok_or("Invalid tracks")? {
                let (Some(id), Some(title), Some(artist)) = (
                    numeric(&entry["id"]),
                    entry["title"].as_str(),
                    entry["artists"][0]["name"].as_str(),
                ) else {
                    continue;
                };
                let mut title = title.trim().to_owned();
                if let Some(version) = entry["version"]
                    .as_str()
                    .map(str::trim)
                    .filter(|v| !v.is_empty())
                {
                    let suffix = format!("({version})");
                    if !title.to_lowercase().ends_with(&suffix.to_lowercase()) {
                        title.push(' ');
                        title.push_str(&suffix);
                    }
                }
                songs.insert(id, (title, artist.trim().to_owned()));
            }
            tracks.extend(batch.iter().filter_map(|(id, _)| songs.remove(id)));
        }
        Ok(tracks)
    }

    pub(crate) fn youtube(&self, endpoint: &str, mut body: Value) -> Result<Value, &'static str> {
        if !self.active() {
            return Err("Not signed in");
        }
        let version = "7.20260707.07.00";
        let user_agent = "Mozilla/5.0 (ChromiumStylePlatform) Cobalt/25.lts.30.1034943-gold (unlike Gecko), Unknown_TV_Unknown_0/Unknown (Unknown, Unknown)";
        body["context"] =
            json!({"client":{"clientName":"TVHTML5","clientVersion":version,"hl":"en","userAgent":user_agent}});
        let mut request = client()?
            .post(format!(
                "https://www.youtube.com/youtubei/v1/{endpoint}?prettyPrint=false"
            ))
            .bearer_auth(&self.access_token)
            .header("User-Agent", user_agent)
            .header("Origin", "https://www.youtube.com")
            .header("X-YouTube-Client-Name", "7")
            .header("X-YouTube-Client-Version", version)
            .json(&body);
        if let Some(page) = self.page_id.as_deref().filter(|s| !s.is_empty()) {
            request = request.header("X-Goog-PageId", page);
        }
        read(request)
    }

    pub fn playlists(&self) -> Result<Vec<(String, String)>, &'static str> {
        let data = self.youtube("browse", json!({"browseId":"FEmusic_liked_playlists"}))?;
        let mut result = vec![("LM".to_owned(), "Liked Songs · YouTube Music".to_owned())];
        tiles(&data, &mut |tile| {
            if tile["contentType"] != "TILE_CONTENT_TYPE_PLAYLIST" {
                return;
            }
            if let Some(raw) = tile["onSelectCommand"]["browseEndpoint"]["browseId"]
                .as_str()
                .or_else(|| tile["contentId"].as_str())
                && let Some(title) = tile_title(tile)
            {
                let id = raw.strip_prefix("VL").unwrap_or(raw);
                if !result.iter().any(|(existing, _)| existing == id) {
                    result.push((id.into(), title.into()));
                }
            }
        });
        Ok(result)
    }

    pub fn tracks(&self, id: &str) -> Result<Vec<Track>, &'static str> {
        let data = self.youtube("browse", json!({"browseId":format!("VL{id}")}))?;
        let mut result = Vec::new();
        tiles(&data, &mut |tile| {
            if tile["contentType"] != "TILE_CONTENT_TYPE_VIDEO" {
                return;
            }
            let (Some(id), Some(title)) = (tile["contentId"].as_str(), tile_title(tile)) else {
                return;
            };
            if crate::catalog::youtube_video_id(id).is_none() {
                return;
            }
            let artists = tile.pointer("/metadata/tileMetadataRenderer/lines/0/lineRenderer/items/0/lineItemRenderer/text")
                .and_then(tile_text).unwrap_or("YouTube");
            let cover = tile
                .pointer("/header/tileHeaderRenderer/thumbnail/thumbnails/0/url")
                .and_then(Value::as_str)
                .filter(|s| s.starts_with("https://i.ytimg.com/"))
                .unwrap_or("");
            result.push(Track {
                id: id.into(),
                title: title.into(),
                artists: artists.into(),
                cover_url: cover.into(),
                ..Default::default()
            });
        });
        Ok(result)
    }
}

fn tile_title(tile: &Value) -> Option<&str> {
    tile_text(&tile["metadata"]["tileMetadataRenderer"]["title"])
        .or_else(|| tile_text(&tile["header"]["trackTileHeaderRenderer"]["title"]))
}

fn tile_text(value: &Value) -> Option<&str> {
    value["simpleText"]
        .as_str()
        .or_else(|| value["runs"][0]["text"].as_str())
}

fn tiles(value: &Value, visit: &mut impl FnMut(&Value)) {
    match value {
        Value::Array(values) => {
            for v in values {
                tiles(v, visit);
            }
        }
        Value::Object(map) => {
            for (key, v) in map {
                if key == "tileRenderer" {
                    visit(v);
                } else {
                    tiles(v, visit);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod profile_tests {
    use super::*;
    #[test]
    fn provider_profiles_keep_only_trusted_avatar_addresses() {
        let y = yandex_profile(&json!({"display_name":"Listener","login":"test","default_avatar_id":"abc/123"})).unwrap();
        assert_eq!(y.avatar.as_deref(), Some("https://avatars.yandex.net/get-yapic/abc/123/islands-200"));
        assert!(yandex_profile(&json!({"login":"test","default_avatar_id":"../bad"})).unwrap().avatar.is_none());
        let body = json!({"items":[{"accountItem":{"accountName":{"simpleText":"Unselected"}}},
            {"accountItem":{"accountName":{"runs":[{"text":"Selected"}]},"isSelected":true,
                "accountPhoto":{"thumbnails":[{"url":"//yt3.ggpht.com/a","width":88},{"url":"https://ggpht.com.bad.invalid/p","width":500}]}}}]});
        let p = youtube_profile(&body, None).unwrap();
        assert_eq!(p.name, "Selected");
        assert_eq!(p.avatar.as_deref(), Some("https://yt3.ggpht.com/a"));
    }
}
