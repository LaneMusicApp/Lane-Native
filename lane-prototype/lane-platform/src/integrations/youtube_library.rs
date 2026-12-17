use super::*;

type Result<T> = std::result::Result<T, &'static str>;

fn library_error(body: &Value) -> &'static str {
    let error = &body["error"];
    let reason = error["errors"][0]["reason"].as_str();
    let detail = error["details"][0]["reason"].as_str();
    match (reason, detail) {
        (Some("accessNotConfigured"), _) | (_, Some("SERVICE_DISABLED")) => {
            "Enable YouTube Data API v3 in the Google Cloud project for Oryva."
        }
        (Some("quotaExceeded" | "dailyLimitExceeded"), _) | (_, Some("QUOTA_EXCEEDED")) => {
            "YouTube API quota exceeded. Try again later."
        }
        (Some("insufficientPermissions"), _) | (_, Some("ACCESS_TOKEN_SCOPE_INSUFFICIENT")) => {
            "Sign in again and allow access to YouTube."
        }
        _ => "Could not load the YouTube library.",
    }
}

impl Access {
    fn pages(
        &self,
        resource: &str,
        filter: (&str, &str),
        cancelled: impl Fn() -> bool,
        mut visit: impl FnMut(&Value),
    ) -> Result<()> {
        let http = client()?;
        let mut cursor = String::new();
        let mut seen = HashSet::new();
        for _ in 0..500 {
            if cancelled() {
                return Err("Cancelled");
            }
            if !self.active() {
                return Err("Session expired. Sign in again.");
            }
            let mut request = http
                .get(format!("https://www.googleapis.com/youtube/v3/{resource}"))
                .bearer_auth(&self.access_token)
                .query(&[("part", "snippet"), ("maxResults", "50"), filter]);
            if !cursor.is_empty() {
                request = request.query(&[("pageToken", &cursor)]);
            }
            let response = request.send().map_err(|_| "Connection failed")?;
            if response.status() == reqwest::StatusCode::UNAUTHORIZED {
                return Err("Session expired. Sign in again.");
            }
            let success = response.status().is_success();
            let body: Value = serde_json::from_reader(response.take(16 * 1024 * 1024))
                .map_err(|_| "Invalid provider response")?;
            if !success {
                return Err(library_error(&body));
            }
            for item in body["items"]
                .as_array()
                .ok_or("Invalid provider response")?
            {
                visit(item);
            }
            let Some(next) = body["nextPageToken"].as_str().filter(|s| !s.is_empty()) else {
                return Ok(());
            };
            if !seen.insert(next.to_owned()) {
                return Err("Repeated YouTube page");
            }
            cursor = next.to_owned();
        }
        Err("YouTube library too large")
    }

    pub(super) fn native_playlists(&self) -> Result<Vec<(String, String)>> {
        let mut rows = vec![("LL".into(), "Liked videos · YouTube".into())];
        let mut ids = HashSet::from(["LL".to_owned()]);
        self.pages(
            "playlists",
            ("mine", "true"),
            || false,
            |item| {
                if let (Some(id), Some(title)) =
                    (item["id"].as_str(), item["snippet"]["title"].as_str())
                    && !id.is_empty()
                    && ids.insert(id.to_owned())
                {
                    rows.push((id.into(), title.into()));
                }
            },
        )?;
        Ok(rows)
    }

    pub(super) fn native_tracks(
        &self,
        id: &str,
        cancelled: impl Fn() -> bool,
    ) -> Result<Vec<Track>> {
        let (resource, filter) = if id == "LL" {
            ("videos", ("myRating", "like"))
        } else {
            ("playlistItems", ("playlistId", id))
        };
        let mut tracks = Vec::new();
        self.pages(resource, filter, cancelled, |item| {
            if let Some(track) = track(item, resource == "videos") {
                tracks.push(track);
            }
        })?;
        Ok(tracks)
    }
}

fn track(item: &Value, liked: bool) -> Option<Track> {
    let snippet = &item["snippet"];
    let id = if liked {
        &item["id"]
    } else {
        &snippet["resourceId"]["videoId"]
    }
    .as_str()?;
    if id.len() != 11 || crate::catalog::youtube_video_id(id).is_none() {
        return None;
    }
    let title = snippet["title"].as_str()?;
    if matches!(title, "Deleted video" | "Private video") && snippet["thumbnails"].is_null() {
        return None;
    }
    let (artist, channel) = if liked {
        ("channelTitle", "channelId")
    } else {
        ("videoOwnerChannelTitle", "videoOwnerChannelId")
    };
    let name = snippet[artist].as_str().unwrap_or("YouTube");
    Some(Track {
        id: id.into(),
        title: title.into(),
        artists: name.strip_suffix(" - Topic").unwrap_or(name).into(),
        artist_id: snippet[channel].as_str().map(str::to_owned),
        cover_url: format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg"),
        ..Default::default()
    })
}

#[test]
fn disabled_api_and_denied_consent_have_different_remedies() {
    assert_eq!(
        library_error(&json!({"error":{"details":[{"reason":"SERVICE_DISABLED"}]}})),
        "Enable YouTube Data API v3 in the Google Cloud project for Oryva."
    );
    assert_eq!(
        library_error(&json!({"error":{"errors":[{"reason":"insufficientPermissions"}]}})),
        "Sign in again and allow access to YouTube."
    );
}

#[test]
fn playlist_uses_video_identity_and_artist_not_playlist_owner() {
    let item = json!({"id":"playlist-entry","snippet":{
        "resourceId":{"videoId":"abcdefghijk"},"title":"Song",
        "channelTitle":"Curator","videoOwnerChannelTitle":"Artist - Topic"
    }});
    let song = track(&item, false).unwrap();
    assert_eq!(song.id, "abcdefghijk");
    assert_eq!(song.artists, "Artist");
    assert!(
        track(
            &json!({"id":"abcdefghijk","snippet":{"title":"Private video"}}),
            false
        )
        .is_none()
    );
    assert_eq!(
        track(
            &json!({"id":"abcdefghijk","snippet":{"title":"Song","channelTitle":"Artist"}}),
            true
        )
        .unwrap()
        .artists,
        "Artist"
    );
}
