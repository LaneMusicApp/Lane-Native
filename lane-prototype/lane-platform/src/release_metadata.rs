//! Public Music release shelves and distributor dates, independent of login.
use super::{cover, explicit, linked_artist, search_item, text, values};
use crate::catalog::{Catalog, LANE_API, json, valid_id};
use lane_core::catalog::{
    Album, AlbumCredit, AlbumDetails, ApiTrack, ArtistRelease, DetailKind, Details, SearchResult,
};
use serde_json::{Value, json};
use std::time::Duration;

type Shelves = [Vec<ArtistRelease>; 2];

fn walk(value: &Value, visit: &mut impl FnMut(&Value)) {
    match value {
        Value::Object(map) => {
            visit(value);
            for child in map.values() {
                walk(child, visit);
            }
        }
        Value::Array(items) => {
            for child in items {
                walk(child, visit);
            }
        }
        _ => {}
    }
}

fn shelves(body: &Value) -> Option<Shelves> {
    let mut result = Shelves::default();
    walk(body, &mut |node| {
        let shelf = &node["musicCarouselShelfRenderer"];
        let Some(label) = text(&shelf["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"])
        else {
            return;
        };
        let index = match label.to_lowercase().as_str() {
            "albums" | "album" | "альбомы" | "альбом" => 0,
            "singles" | "singles & eps" | "singles and eps" | "синглы" | "синглы и ep" | "eps" => {
                1
            }
            _ => return,
        };
        for card in values(&shelf["contents"]) {
            let item = &card["musicTwoRowItemRenderer"];
            let Some(title) = text(&item["title"]) else {
                continue;
            };
            let Some(id) = item
                .pointer("/title/runs/0/navigationEndpoint/browseEndpoint/browseId")
                .or_else(|| item.pointer("/navigationEndpoint/browseEndpoint/browseId"))
                .and_then(Value::as_str)
                .filter(|id| {
                    valid_id(id)
                        && ["MPRE", "MPL", "OLAK"]
                            .iter()
                            .any(|prefix| id.starts_with(prefix))
                })
            else {
                continue;
            };
            let parts = || {
                values(&item["subtitle"]["runs"])
                    .iter()
                    .filter_map(|run| run["text"].as_str())
            };
            let year = parts()
                .find_map(|s| (s.len() == 4).then(|| s.parse::<u16>().ok()).flatten())
                .map(f64::from);
            let release_date = item["releaseDate"]
                .as_str()
                .into_iter()
                .chain(parts())
                .find(|s| s.as_bytes().get(4) == Some(&b'-') && s.len() >= 10)
                .map(str::to_owned);
            let kind = if index == 0 {
                "album"
            } else if parts().any(|s| s.eq_ignore_ascii_case("ep")) {
                "ep"
            } else {
                "single"
            };
            result[index].push(ArtistRelease {
                id: id.into(),
                title,
                year,
                release_date,
                cover: cover(&item["thumbnailRenderer"]),
                explicit: Some(explicit(item)),
                total_tracks: None,
                track_count: None,
                release_type: Some(kind.into()),
            });
        }
    });
    result
        .iter()
        .any(|items| !items.is_empty())
        .then_some(result)
}

fn description_day(description: &str) -> Option<String> {
    description.lines().find_map(|line| {
        let (label, day) = line.split_once(':')?;
        (label.eq_ignore_ascii_case("Released on") && day.trim().len() == 10)
            .then(|| day.trim().to_owned())
    })
}

fn album(id: &str, body: &Value) -> Option<AlbumDetails> {
    let mut header = None;
    let mut microformat = None;
    let mut tracks = Vec::new();
    let mut count = 0;
    walk(body, &mut |node| {
        if let Some(value) = node.get("musicResponsiveHeaderRenderer") {
            header.get_or_insert_with(|| value.clone());
        }
        if let Some(value) = node.get("microformatDataRenderer") {
            microformat.get_or_insert_with(|| value.clone());
        }
        for item in values(&node["musicShelfRenderer"]["contents"]) {
            let Some(row) = item.get("musicResponsiveListItemRenderer") else {
                continue;
            };
            count += 1;
            if let Some(SearchResult::Track { track, .. }) = search_item(row, false) {
                tracks.push(ApiTrack {
                    track,
                    kind: None,
                    viewer: None,
                });
            }
        }
    });
    let header = header?;
    let title = text(&header["title"])?;
    let artists: Vec<_> = values(&header["straplineTextOne"]["runs"])
        .iter()
        .filter_map(linked_artist)
        .collect();
    if artists.is_empty() || tracks.is_empty() {
        return None;
    }
    let cover = cover(&header["thumbnail"]);
    for api in &mut tracks {
        let track = &mut api.track;
        if track.artists.is_empty() {
            track.artists.clone_from(&artists);
        }
        if track.cover.is_none() {
            track.cover.clone_from(&cover);
        }
        track.album = Some(AlbumCredit {
            id: id.into(),
            title: title.clone(),
        });
    }
    let meta = microformat.unwrap_or_default();
    let release_date = [&meta["releaseDate"], &header["releaseDate"]]
        .into_iter()
        .chain(
            values(&header["subtitle"]["runs"])
                .iter()
                .map(|run| &run["text"]),
        )
        .filter_map(Value::as_str)
        .find(|s| s.len() >= 10 && s.as_bytes()[4] == b'-')
        .map(str::to_owned)
        .or_else(|| description_day(meta["description"].as_str()?));
    Some(AlbumDetails {
        album: Album {
            id: id.into(),
            title,
            artists,
            cover,
            year: None,
        },
        release_date,
        track_count: Some(count as f64),
        duration_ms: None,
        tracks,
    })
}

fn distributor_date(body: &Value) -> Option<String> {
    let mut date = None;
    walk(body, &mut |node| {
        if date.is_some() {
            return;
        }
        let description = if let Some(renderer) = node.get("expandableVideoDescriptionBodyRenderer")
        {
            text(&renderer["descriptionBodyText"]).or_else(|| {
                renderer["attributedDescriptionBodyText"]["content"]
                    .as_str()
                    .map(str::to_owned)
            })
        } else if let Some(renderer) = node.get("videoSecondaryInfoRenderer") {
            text(&renderer["description"]).or_else(|| {
                renderer["attributedDescription"]["content"]
                    .as_str()
                    .map(str::to_owned)
            })
        } else {
            return;
        };
        let Some(description) = description else {
            return;
        };
        date = description_day(&description);
    });
    date
}

impl Catalog {
    fn release_request(&self, endpoint: &str, body: Value) -> Result<Value, String> {
        let url = self
            .lane
            .join(&format!("/v1/public/youtube/innertube/{endpoint}"))
            .expect("catalog URL");
        json(
            self.client
                .post(url)
                .timeout(Duration::from_secs(6))
                .json(&body),
            "Music release",
        )
    }

    fn browse_release(&self, id: &str) -> Result<Value, String> {
        self.release_request(
            "browse",
            json!({
                "browseId": id, "context": {"client": {"clientName":"WEB_REMIX",
                    "clientVersion":"1.20260911.08.00", "hl":"en", "gl":"US"}}
            }),
        )
    }

    pub(in crate::catalog) fn music_album(&self, id: &str) -> Option<Details> {
        if self.lane.as_str().trim_end_matches('/') != LANE_API
            || !valid_id(id)
            || !["MPRE", "MPL", "OLAK"]
                .iter()
                .any(|prefix| id.starts_with(prefix))
        {
            return None;
        }
        album(id, &self.browse_release(id).ok()?).map(Details::Album)
    }

    pub fn release_shelves(&self, id: &str, name: &str) -> Result<(String, Shelves), String> {
        if self.lane.as_str().trim_end_matches('/') == LANE_API
            && id.starts_with("UC")
            && valid_id(id)
            && let Ok(body) = self.browse_release(id)
            && let Some(shelves) = shelves(&body)
        {
            return Ok((name.into(), shelves));
        }
        let Details::Artist(artist) = self.details(DetailKind::Artist, id)? else {
            return Err("Unexpected artist catalog response".into());
        };
        Ok((artist.artist.name, [artist.albums, artist.singles]))
    }

    pub fn track_release_date(&self, id: &str) -> Result<Option<String>, String> {
        let id = id.strip_prefix("yt:").unwrap_or(id);
        if self.lane.as_str().trim_end_matches('/') != LANE_API || id.len() != 11 || !valid_id(id) {
            return Ok(None);
        }
        let body = self.release_request(
            "next",
            json!({
                "videoId": id, "context": {"client": {"clientName":"WEB",
                    "clientVersion":"2.20260911.00.00", "hl":"en", "gl":"US"}}
            }),
        )?;
        Ok(distributor_date(&body))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_distributor_day_not_upload_or_description_mentions() {
        let data = json!({"publishDate":"2025-03-01", "videoSecondaryInfoRenderer":{
            "attributedDescription":{"content":"Song Released on: 2025-02-01\nReleased on: 2025-02-20\r\n"}}});
        assert_eq!(distributor_date(&data).as_deref(), Some("2025-02-20"));
        assert_eq!(distributor_date(&json!({"publishDate":"2025-03-01"})), None);
    }

    #[test]
    fn only_artist_release_carousels_supply_cards() {
        let mut data = json!({"musicCarouselShelfRenderer":{
            "header":{"musicCarouselShelfBasicHeaderRenderer":{"title":{"simpleText":"Singles & EPs"}}},
            "contents":[{"musicTwoRowItemRenderer":{"title":{"simpleText":"Fixture"},
                "navigationEndpoint":{"browseEndpoint":{"browseId":"MPREfixture"}},
                "subtitle":{"runs":[{"text":"2026-02-03"}]}}}]
        }});
        let result = shelves(&data).unwrap();
        assert_eq!(result[1][0].release_date.as_deref(), Some("2026-02-03"));
        data["musicCarouselShelfRenderer"]["header"]["musicCarouselShelfBasicHeaderRenderer"]["title"]
            ["simpleText"] = "Related".into();
        assert!(shelves(&data).is_none());
    }
}
