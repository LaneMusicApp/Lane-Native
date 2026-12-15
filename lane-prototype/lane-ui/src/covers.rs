//! Bounded decoded-cover cache and background decoder.
//!
//! Covers are decoded at the pixel size the UI actually needs (logical size
//! multiplied by the window scale factor, rounded up to a 64 px bucket), kept
//! in an LRU bounded by bytes, and dropped when the budget is exceeded. Only a
//! small number of decode requests can be queued, so fast scrolling cannot
//! produce an unbounded backlog.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{BufReader, Cursor, Read, Seek};
use std::path::PathBuf;
use std::time::{Duration, Instant};
use std::sync::mpsc::{Receiver, SyncSender, TrySendError};

use lane_platform::catalog::Catalog;
use lane_platform::artwork_cache::ArtworkCache;
use slint::{Image, Rgba8Pixel, SharedPixelBuffer};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct CoverKey {
    pub cover: usize,
    pub size: u16,
    pub corner_radius: u16,
    pub blurred: bool,
}

impl CoverKey {
    fn source_variant(self) -> (usize, bool) {
        (self.cover, self.size > 320)
    }
}

struct Entry {
    image: Image,
    bytes: usize,
}

struct Request {
    disk: Option<ArtworkCache>,
    key: CoverKey,
    source: CoverSource,
    target: u32,
}

pub enum CoverSource {
    File(PathBuf),
    Local(PathBuf, String),
    Remote(std::sync::Arc<str>),
    Banner(std::sync::Arc<str>),
}

impl CoverSource {
    fn url(&self) -> Option<&str> {
        match self {
            Self::Remote(url) | Self::Banner(url) if !url.starts_with("data:") => Some(url),
            _ => None,
        }
    }
}

struct Response {
    key: CoverKey,
    decoded: Result<SharedPixelBuffer<Rgba8Pixel>, String>,
}

pub struct CoverCache {
    pub disk: Option<ArtworkCache>,
    budget: usize,
    used: usize,
    entries: HashMap<CoverKey, Entry>,
    lru: VecDeque<CoverKey>,
    pending: HashSet<CoverKey>,
    requested: usize,
    failed: HashMap<(usize, bool), Instant>,
    decoded_covers: Option<HashSet<usize>>,
    peak_used: usize,
    queue_full: bool,
    request_tx: SyncSender<Request>,
    result_rx: Receiver<Response>,
}

impl CoverCache {
    pub fn new(
        budget_bytes: usize,
        profile: bool,
        catalog: Option<Catalog>,
        notify: impl Fn() + Clone + Send + 'static,
    ) -> Self {
        let (request_tx, disk_rx) = std::sync::mpsc::sync_channel::<Request>(96);
        let (network_tx, request_rx) = std::sync::mpsc::sync_channel::<Request>(96);
        let (result_tx, result_rx) = std::sync::mpsc::sync_channel::<Response>(2);
        let disk_result = result_tx.clone();
        let disk_notify = notify.clone();
        std::thread::spawn(move || {
            while let Ok(request) = disk_rx.recv() {
                if let Some(cache) = &request.disk
                    && let Some(url) = request.source.url()
                    && let Some(bytes) = cache.read(url, Duration::from_secs(7 * 86400))
                {
                    let hit = decode(&request, None, Some(bytes));
                    if hit.decoded.is_ok() {
                        if disk_result.send(hit).is_err() { break; }
                        disk_notify();
                        continue;
                    }
                }
                if network_tx.send(request).is_err() { break; }
            }
        });
        let request_rx = std::sync::Arc::new(std::sync::Mutex::new(request_rx));

        for _ in 0..4 {
            let request_rx = request_rx.clone();
            let result_tx = result_tx.clone();
            let notify = notify.clone();
            let catalog = catalog.clone();
            std::thread::Builder::new()
                .name("lane-cover".into())
                .spawn(move || {
                    loop {
                        let request = {
                            let receiver = request_rx.lock().unwrap();
                            match receiver.recv() {
                                Ok(request) => request,
                                Err(_) => break,
                            }
                        };
                        let decoded = decode(&request, catalog.as_ref(), None);
                        if result_tx.send(decoded).is_err() {
                            break;
                        }
                        notify();
                    }
                })
                .expect("spawn cover worker");
        }

        Self {
            disk: None,
            budget: budget_bytes,
            used: 0,
            peak_used: 0,
            queue_full: false,
            entries: HashMap::new(),
            lru: VecDeque::new(),
            pending: HashSet::new(),
            requested: 0,
            failed: HashMap::new(),
            decoded_covers: profile.then(HashSet::new),
            request_tx,
            result_rx,
        }
    }

    /// Return a cached cover or enqueue one. The view paints its own fallback.
    pub fn get_or_request(
        &mut self,
        key: CoverKey,
        source: impl FnOnce() -> CoverSource,
    ) -> Image {
        if let Some(entry) = self.entries.get(&key) {
            let image = entry.image.clone();
            self.touch(key);
            return image;
        }
        let target = u32::from(key.size);
        if (target as usize).pow(2) * 4 <= self.budget
            && !self.pending.contains(&key) && !self.failed.contains_key(&key.source_variant())
        {
            if self.pending.len() >= 96 {
                self.queue_full = true;
            } else {
            match self.request_tx.try_send(Request { key, source: source(), target, disk: self.disk.clone() }) {
                Ok(()) => {
                    self.pending.insert(key);
                    self.requested += 1;
                }
                Err(TrySendError::Full(_)) => self.queue_full = true,
                Err(TrySendError::Disconnected(_)) => {}
            }
            }
        }
        // Keep the existing thumbnail visible while another resolution loads.
        self.entries.iter().filter(|(other, _)| other.cover == key.cover
            && other.blurred == key.blurred && (other.corner_radius == 0) == (key.corner_radius == 0))
            .min_by_key(|(other, _)| other.size.abs_diff(key.size))
            .map(|(_, entry)| entry.image.clone()).unwrap_or_default()
    }

    fn touch(&mut self, key: CoverKey) {
        if let Some(position) = self.lru.iter().position(|entry| *entry == key) {
            self.lru.remove(position);
        }
        self.lru.push_back(key);
    }

    /// Handle one decode notification. A failed request frees a pending slot too.
    pub fn poll(&mut self) -> Option<(CoverKey, bool)> {
        let Response { key, decoded } = self.result_rx.try_recv().ok()?;
        self.pending.remove(&key);
        let retry = self.pending.len() < 72 && std::mem::take(&mut self.queue_full);
        let pixels = match decoded {
            Ok(rgba) => rgba,
            Err(error) => {
                self.failed.insert(key.source_variant(), Instant::now() + Duration::from_secs(30));
                eprintln!("COVER_DECODE_FAILED cover={} size={} error={error}", key.cover, key.size);
                return Some((key, retry));
            }
        };
        let bytes = pixels.as_bytes().len();
        while bytes > self.budget - self.used {
            let oldest = self.lru.pop_front().expect("cache byte count matches the LRU");
            self.used -= self.entries.remove(&oldest).expect("LRU entry exists").bytes;
        }
        let image = Image::from_rgba8(pixels);
        self.entries.insert(key, Entry { image, bytes });
        self.used += bytes;
        self.peak_used = self.peak_used.max(self.used);
        self.touch(key);
        if let Some(covers) = self.decoded_covers.as_mut() {
            covers.insert(key.cover);
        }
        Some((key, retry))
    }

    pub fn expire_failures(&mut self, now: Instant) -> bool {
        let before = self.failed.len();
        self.failed.retain(|_, deadline| *deadline > now);
        before != self.failed.len()
    }

    pub fn progress(&self) -> (usize, usize) {
        (self.requested, self.pending.len())
    }

    pub fn used_bytes(&self) -> usize {
        self.used
    }

    pub fn pixels(&self, key: CoverKey) -> Option<SharedPixelBuffer<Rgba8Pixel>> {
        self.entries.get(&key)?.image.to_rgba8()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn peak_used_bytes(&self) -> usize {
        self.peak_used
    }

    pub fn decoded_cover_count(&self) -> usize {
        self.decoded_covers.as_ref().map_or(0, HashSet::len)
    }
}

fn decode(request: &Request, catalog: Option<&Catalog>, cached: Option<Vec<u8>>) -> Response {
    let decoded = match &request.source {
        CoverSource::File(path) => std::fs::File::open(path)
            .map_err(|error| error.to_string())
            .and_then(|file| decode_image(BufReader::new(file), request.target)),
        CoverSource::Local(root, id) => lane_platform::local_media::cover_path(&root, &id)
            .ok_or_else(|| "No local cover".to_owned())
            .and_then(|path| std::fs::File::open(path).map_err(|error| error.to_string()))
            .and_then(|file| decode_image(BufReader::new(file), request.target)),
        CoverSource::Remote(url) | CoverSource::Banner(url) => {
            let hit = cached.is_some();
            cached.map(Ok).unwrap_or_else(|| catalog.ok_or_else(|| "Catalog is offline".to_owned())
                .and_then(|catalog| catalog.cover(url))).and_then(|bytes| {
                let reader = Cursor::new(&bytes);
                let image = if matches!(request.source, CoverSource::Banner(_)) {
                    read_image(reader)?.thumbnail(request.target, request.target).into_rgba8()
                } else {
                    decode_image(reader, request.target)?
                };
                if !hit && let Some(cache) = &request.disk && request.source.url().is_some() {
                    let _ = cache.store(url, &bytes);
                }
                Ok(image)
            })
        }
    }.map(|mut rgba| {
        if request.key.blurred {
            // CSS blur(24px) on a 1260px square at the reference window size.
            return image::imageops::blur(&rgba, request.target as f32 * (24.0 / 1260.0));
        }
        round_corners(&mut rgba, u32::from(request.key.corner_radius));
        rgba
    }).map(|rgba| {
        // Allocate and convert the decoded pixels in the worker, not when
        // the UI receives a cover (up to 4 MiB for fullscreen artwork).
        SharedPixelBuffer::<Rgba8Pixel>::clone_from_slice(rgba.as_raw(), rgba.width(), rgba.height())
    });
    Response { key: request.key, decoded }
}

fn read_image(reader: impl Read + Seek + std::io::BufRead) -> Result<image::DynamicImage, String> {
    let mut reader = image::ImageReader::new(reader).with_guessed_format().map_err(|error| error.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(2048);
    limits.max_image_height = Some(2048);
    limits.max_alloc = Some(32 * 1024 * 1024);
    reader.limits(limits);
    reader.decode().map_err(|error| error.to_string())
}

fn decode_image(reader: impl Read + Seek + std::io::BufRead, target: u32) -> Result<image::RgbaImage, String> {
    use image::{GenericImageView, imageops};
    let image = read_image(reader)?;
    let (width, height) = image.dimensions();
    if width == height {
        return Ok(if width == target { image.into_rgba8() } else {
            image.resize_exact(target, target, imageops::FilterType::Triangle).into_rgba8()
        });
    }
    // Crop before resizing. A 2048×1 banner must not create an intermediate
    // 2,097,152×1024 image for a square fullscreen cover.
    let side = width.min(height);
    if side == 0 { return Err("Empty cover".into()); }
    let square = image.view((width - side) / 2, (height - side) / 2, side, side);
    Ok(imageops::resize(&*square, target, target, imageops::FilterType::Triangle))
}

/// Clip at decode size so Slint can draw the result without a rounded
/// offscreen framebuffer for every visible card.
fn round_corners(image: &mut image::RgbaImage, radius: u32) {
    let (width, height) = image.dimensions();
    let radius = radius.min(width.min(height) / 2);
    for y in 0..radius {
        for x in 0..radius {
            let dx = (radius - x) as f32 - 0.5;
            let dy = (radius - y) as f32 - 0.5;
            let coverage = (radius as f32 + 0.5 - dx.hypot(dy)).clamp(0.0, 1.0);
            if coverage < 1.0 {
                for (x, y) in [(x, y), (width - 1 - x, y), (x, height - 1 - y),
                    (width - 1 - x, height - 1 - y)]
                {
                    let pixel = image.get_pixel_mut(x, y);
                    pixel[3] = (pixel[3] as f32 * coverage).round() as u8;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_artwork_uses_the_center_in_both_orientations() {
        for (width, height) in [(2047, 1), (1, 2047)] {
            let mut banner = image::RgbaImage::new(width, height);
            banner.put_pixel(width / 2, height / 2, image::Rgba([1, 2, 3, 255]));
            let mut bytes = Cursor::new(Vec::new());
            banner.write_to(&mut bytes, image::ImageFormat::Png).unwrap();
            bytes.set_position(0);
            let cover = decode_image(bytes, 64).unwrap();
            assert_eq!(cover.dimensions(), (64, 64));
            assert!(cover.pixels().all(|pixel| pixel.0 == [1, 2, 3, 255]));
        }
    }

    #[test]
    fn rounded_cover_keeps_the_center_and_masks_all_four_corners() {
        let mut image = image::RgbaImage::from_pixel(32, 32, image::Rgba([255; 4]));
        round_corners(&mut image, 8);
        assert_eq!(image.get_pixel(16, 16)[3], 255);
        assert_eq!(image.get_pixel(0, 0)[3], 0);
        assert!((1..255).contains(&image.get_pixel(1, 3)[3]));
        assert_eq!(image.get_pixel(1, 3), image.get_pixel(30, 28));
    }
}
