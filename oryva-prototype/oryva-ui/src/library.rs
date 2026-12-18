//! Liked Songs fixture loading and cover mapping.

use std::collections::{HashMap, HashSet, hash_map::DefaultHasher};
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use oryva_core::library::LikedSnapshot;
use serde::Deserialize;
use slint::SharedString;

pub struct TrackEntry {
    pub id: String,
    pub title: SharedString,
    pub artists: SharedString,
    pub duration: SharedString,
    pub cover_id: Option<usize>,
}

#[derive(Deserialize)]
pub struct CoverFiles {
    #[serde(rename = "300")]
    small: PathBuf,
    #[serde(rename = "500")]
    large: PathBuf,
}

impl CoverFiles {
    pub fn path(&self, size: u16) -> &Path {
        if size > 320 { &self.large } else { &self.small }
    }
}

pub struct Library {
    pub tracks: Vec<TrackEntry>,
    pub covers: Vec<CoverFiles>,
    pub cover_ids_by_url: HashMap<String, usize>,
    pub unique_cover_urls: usize,
    pub has_manifest: bool,
}

impl Library {
    pub fn empty() -> Self {
        Self {
            tracks: Vec::new(), covers: Vec::new(), cover_ids_by_url: HashMap::new(),
            unique_cover_urls: 0, has_manifest: false,
        }
    }

    pub fn add_local_cover(&mut self, path: PathBuf) -> i32 {
        self.covers.push(CoverFiles { small: path.clone(), large: path });
        self.covers.len() as i32
    }

    pub fn load(assets: &Path, snapshot: &LikedSnapshot) -> Result<Self, String> {
        let covers_dir = assets.join("covers");
        let fixture = snapshot.tracks();
        let unique_cover_urls = fixture.iter().map(|track| &track.cover_url)
            .filter(|url| !url.is_empty()).collect::<HashSet<_>>().len();
        let mut covers = Vec::new();
        let mut by_url = HashMap::new();
        let manifest_path = covers_dir.join("manifest.json");
        let bundled_path = assets.join("visible-covers/manifest.json");
        let manifest_path = if manifest_path.is_file() || !bundled_path.is_file() {
            manifest_path
        } else {
            bundled_path
        };
        let manifest_dir = manifest_path.parent().expect("manifest directory");
        let legacy_covers = std::env::var("ORYVA_UI_LEGACY_COVERS").as_deref() == Ok("1");
        let has_manifest = match std::fs::read(manifest_path.as_path()) {
            Ok(raw) => {
                let manifest: HashMap<String, CoverFiles> = serde_json::from_slice(&raw)
                    .map_err(|error| format!("parse cover manifest: {error}"))?;
                for (url, files) in manifest {
                    if [&files.small, &files.large].iter().any(|path| {
                        path.file_name().is_none_or(|name| name != path.as_os_str())
                    }) {
                        return Err("invalid filename in cover manifest".into());
                    }
                    by_url.insert(url, covers.len());
                    covers.push(CoverFiles {
                        small: manifest_dir.join(files.small),
                        large: manifest_dir.join(files.large),
                    });
                }
                true
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && legacy_covers => {
                // Keep the original small, stand-alone Phase 0 fixture usable.
                for entry in std::fs::read_dir(&covers_dir)
                    .map_err(|error| format!("read covers: {error}"))?
                {
                    let entry = entry.map_err(|error| format!("read cover entry: {error}"))?;
                    let name = entry.file_name();
                    if let Some(prefix) = name.to_str().and_then(|name| name.strip_suffix("-500.jpg")) {
                        covers.push(CoverFiles {
                            small: covers_dir.join(format!("{prefix}-300.jpg")),
                            large: entry.path(),
                        });
                    }
                }
                covers.sort_by(|a, b| a.large.cmp(&b.large));
                false
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
            Err(error) => return Err(format!("read cover manifest: {error}")),
        };

        let tracks = fixture
            .iter()
            .map(|track| {
                let cover_id = if has_manifest {
                    by_url.get(&track.cover_url).copied()
                } else if covers.is_empty() {
                    None
                } else {
                    let mut hasher = DefaultHasher::new();
                    track.cover_url.hash(&mut hasher);
                    track.id.hash(&mut hasher);
                    Some((hasher.finish() % covers.len() as u64) as usize)
                };
                let seconds = (track.duration_ms / 1000.0) as u64;
                TrackEntry {
                    id: track.id.clone(),
                    title: track.title.as_str().into(),
                    artists: track.artists.as_str().into(),
                    duration: format!("{}:{:02}", seconds / 60, seconds % 60).into(),
                    cover_id,
                }
            })
            .collect();

        Ok(Self { tracks, covers, cover_ids_by_url: by_url, unique_cover_urls, has_manifest })
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }
}
