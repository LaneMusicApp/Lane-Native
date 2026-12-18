//! Account-local cache of original image bytes and public link previews.
use sha2::{Digest, Sha256};
use std::{fs, io::{Read, Write}, path::{Path, PathBuf}, time::Duration};

const MAX_ENTRY: usize = 6 * 1024 * 1024;
// Optional inline validator: one atomic file, no URL or orphan sidecar.
const PREFIX: &[u8] = b"\0OryvaArt1:";
const MAX_VALIDATOR: usize = 512;
const BUDGET: u64 = 256 * 1024 * 1024;
// Serialize writers (including independently opened profile-preview caches).
// Keep only the last directory's conservative upper bound; rescan on switch.
static USAGE: std::sync::Mutex<Option<(PathBuf, u64)>> = std::sync::Mutex::new(None);

#[derive(Clone, PartialEq, Eq)]
pub struct ArtworkCache(PathBuf);

pub struct Artwork {
    pub bytes: Vec<u8>,
    pub validator: String,
    pub age: Duration,
}

fn condition(value: &str) -> Option<reqwest::header::HeaderName> {
    use reqwest::header::*;
    if value.len() > MAX_VALIDATOR || HeaderValue::from_str(value).is_err() { return None; }
    let tag = value.strip_prefix("W/").unwrap_or(value);
    if tag.len() >= 2 && tag.starts_with('"') && tag.ends_with('"')
        && tag[1..tag.len()-1].bytes().all(|b| b.is_ascii_graphic() && b != b'"')
    {
        Some(IF_NONE_MATCH)
    } else if chrono::DateTime::parse_from_rfc2822(value).is_ok() {
        Some(IF_MODIFIED_SINCE)
    } else {
        None
    }
}

/// Catalog::cover exposes only bytes. Follow normal redirects on cold loads,
/// but never forward a cached validator to another destination.
pub fn fetch_artwork(
    catalog: &crate::catalog::Catalog, url: &str, validator: &str,
) -> Result<Option<(Vec<u8>, String)>, String> {
    use reqwest::{blocking::Client, header::*, redirect::Policy, StatusCode};
    static PLAIN: std::sync::OnceLock<Option<Client>> = std::sync::OnceLock::new();
    static CONDITIONAL: std::sync::OnceLock<Option<Client>> = std::sync::OnceLock::new();
    let plain = || catalog.cover(url).map(|bytes| Some((bytes, String::new())));
    // The full-size resource and its small fallback have different validators.
    // Keep the original URL as the cache key and let Catalog try both.
    if url.starts_with("data:") || crate::catalog::yandex_full_cover(url).is_some() { return plain(); }
    let conditional = condition(validator);
    let pool = if conditional.is_some() { &CONDITIONAL } else { &PLAIN };
    let Some(client) = pool.get_or_init(|| Client::builder()
        .connect_timeout(Duration::from_secs(8)).timeout(Duration::from_secs(15))
        .user_agent("Oryva/1.8 (native)")
        .redirect(if conditional.is_some() { Policy::none() } else { Policy::default() })
        .build().ok())
    else { return plain(); };
    let mut request = client.get(url);
    if let Some(header) = &conditional { request = request.header(header, validator); }
    let response = request.send().map_err(|_| "Cover request failed")?;
    match response.status() {
        StatusCode::NOT_MODIFIED if conditional.is_some() => return Ok(None),
        StatusCode::MOVED_PERMANENTLY | StatusCode::FOUND | StatusCode::SEE_OTHER |
        StatusCode::TEMPORARY_REDIRECT | StatusCode::PERMANENT_REDIRECT if conditional.is_some() => return plain(),
        StatusCode::OK => {}
        status => return Err(format!("Cover: HTTP {}", status.as_u16())),
    }
    let validator = [(ETAG, IF_NONE_MATCH), (LAST_MODIFIED, IF_MODIFIED_SINCE)]
        .into_iter().find_map(|(name, expected)| {
            let value = response.headers().get(name)?.to_str().ok()?;
            (condition(value)? == expected).then(|| value.to_owned())
        }).filter(|_| response.url().as_str() == url).unwrap_or_default();
    let mut bytes = Vec::new();
    response.take(MAX_ENTRY as u64 + 1).read_to_end(&mut bytes).map_err(|_| "Could not read cover")?;
    if bytes.len() > MAX_ENTRY { return Err("Cover exceeds the download limit".into()); }
    Ok(Some((bytes, validator)))
}

fn digest(key: &str) -> String {
    format!("{:x}", Sha256::digest(key.as_bytes()))
}

impl ArtworkCache {
    pub fn new(root: &Path, owner: &str) -> Self {
        Self(root.join("artwork-v1").join(digest(owner)))
    }

    pub fn read(&self, key: &str, ttl: Duration) -> Option<Vec<u8>> {
        self.lookup(key, ttl).map(|entry| entry.bytes)
    }

    pub fn lookup(&self, key: &str, ttl: Duration) -> Option<Artwork> {
        let file = fs::File::open(self.0.join(digest(key))).ok()?;
        let meta = file.metadata().ok()?;
        let age = meta.modified().ok()?.elapsed().unwrap_or(Duration::MAX);
        let limit = (MAX_ENTRY + PREFIX.len() + MAX_VALIDATOR + 1) as u64;
        if meta.len() > limit || age > ttl { return None; }
        let mut bytes = Vec::new();
        file.take(limit + 1).read_to_end(&mut bytes).ok()?;
        let mut validator = String::new();
        if let Some(rest) = bytes.strip_prefix(PREFIX) {
            let n = rest.iter().take(MAX_VALIDATOR + 1).position(|b| *b == 0)?;
            validator = std::str::from_utf8(&rest[..n]).ok()?.to_owned();
            condition(&validator)?;
            bytes.drain(..PREFIX.len() + n + 1);
        }
        (bytes.len() <= MAX_ENTRY).then_some(Artwork { bytes, validator, age })
    }

    pub fn validated(&self, key: &str, validator: &str) {
        let _guard = USAGE.lock().unwrap();
        if !validator.is_empty() && self.lookup(key, Duration::MAX).is_some_and(|e| e.validator == validator)
            && let Ok(file) = fs::OpenOptions::new().write(true).open(self.0.join(digest(key)))
        {
            let _ = file.set_modified(std::time::SystemTime::now());
        }
    }

    pub fn discard_corrupt(&self, key: &str, observed: &[u8]) {
        let _guard = USAGE.lock().unwrap();
        // A concurrent refresh may have repaired the file during decode.
        if self.read(key, Duration::MAX).as_deref() == Some(observed) {
            let _ = fs::remove_file(self.0.join(digest(key)));
        }
    }

    pub fn store(&self, key: &str, bytes: &[u8]) -> std::io::Result<()> {
        self.store_artwork(key, bytes, "")
    }

    pub fn store_artwork(&self, key: &str, bytes: &[u8], validator: &str) -> std::io::Result<()> {
        if bytes.is_empty() || bytes.len() > MAX_ENTRY {
            return Err(std::io::ErrorKind::InvalidInput.into());
        }
        fs::create_dir_all(&self.0)?;
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        if condition(validator).is_some() {
            tmp.write_all(PREFIX)?;
            tmp.write_all(validator.as_bytes())?;
            tmp.write_all(&[0])?;
        }
        tmp.write_all(bytes)?;
        let mut usage = USAGE.lock().unwrap();
        let size = tmp.as_file().metadata()?.len();
        let used = match usage.as_ref() {
            Some((dir, used)) if dir == &self.0 && *used + size <= BUDGET => *used,
            _ => self.prune(BUDGET - size)?,
        };
        tmp.persist(self.0.join(digest(key)))?;
        *usage = Some((self.0.clone(), used + size));
        Ok(())
    }

    /// Directory scan for end-of-run profiling only.
    pub fn size_bytes(&self) -> std::io::Result<u64> {
        let _guard = USAGE.lock().unwrap();
        match self.prune(u64::MAX) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(0),
            result => result,
        }
    }

    fn prune(&self, budget: u64) -> std::io::Result<u64> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            if entry.file_name().len() != 64 { continue; }
            let meta = entry.metadata()?;
            entries.push((meta.modified()?, meta.len(), entry.path()));
        }
        let mut total: u64 = entries.iter().map(|e| e.1).sum();
        if total > budget {
            entries.sort_unstable();
            for (_, size, path) in entries {
                // Leave headroom so the next write doesn't need another scan.
                if total <= budget - budget / 8 { break; }
                if fs::remove_file(path).is_ok() { total -= size; }
            }
        }
        if total > budget { return Err(std::io::Error::other("Artwork cache full")); }
        Ok(total)
    }
}

#[test]
fn cache_survives_reopen_isolates_accounts_and_evicts() {
    let dir = tempfile::tempdir().unwrap();
    let cache = |owner| ArtworkCache::new(dir.path(), owner);
    cache("a").store("image", b"first").unwrap();
    assert_eq!(cache("a").read("image", Duration::MAX).unwrap(), b"first");
    assert!(cache("b").read("image", Duration::MAX).is_none());
    cache("a").store("image", b"second").unwrap();
    cache("a").discard_corrupt("image", b"first");
    assert!(cache("a").store("image", &vec![0; MAX_ENTRY + 1]).is_err());
    assert_eq!(cache("a").size_bytes().unwrap(), 6);
    assert_eq!(cache("a").read("image", Duration::MAX).unwrap(), b"second");
    cache("a").prune(1).unwrap();
    assert!(cache("a").read("image", Duration::MAX).is_none());
}

#[test]
fn conditional_get_round_trips_only_owner_scoped_validators() {
    use std::io::{BufRead, BufReader};
    use reqwest::header::{IF_MODIFIED_SINCE, IF_NONE_MATCH};
    assert_eq!(condition("W/\"v1\""), Some(IF_NONE_MATCH));
    assert_eq!(condition("Wed, 21 Oct 2015 07:28:00 GMT"), Some(IF_MODIFIED_SINCE));
    assert!(condition("*").is_none());
    assert!(condition("\"x\"\r\nOther: x").is_none());
    assert!(condition(&format!("\"{}\"", "x".repeat(MAX_VALIDATOR))).is_none());

    let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/image?synthetic=1", server.local_addr().unwrap());
    let worker = std::thread::spawn(move || {
        for conditional in [false, true] {
            let (mut stream, _) = server.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let headers = BufReader::new(&stream).lines().map(Result::unwrap)
                .take_while(|line| !line.is_empty()).collect::<Vec<_>>();
            assert_eq!(headers.iter().any(|h| h.eq_ignore_ascii_case("if-none-match: \"v1\"")), conditional);
            if conditional {
                stream.write_all(b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n").unwrap();
            } else {
                stream.write_all(b"HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: 3\r\nConnection: close\r\n\r\nabc").unwrap();
            }
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let cache = ArtworkCache::new(dir.path(), "a");
    let catalog = crate::catalog::Catalog::new().unwrap();
    let (body, tag) = fetch_artwork(&catalog, &url, "").unwrap().unwrap();
    cache.store_artwork(&url, &body, &tag).unwrap();
    assert!(ArtworkCache::new(dir.path(), "b").lookup(&url, Duration::MAX).is_none());
    let entry = ArtworkCache::new(dir.path(), "a").lookup(&url, Duration::MAX).unwrap();
    assert_eq!(entry.bytes, b"abc");
    assert_eq!(entry.validator, "\"v1\"");
    assert!(fetch_artwork(&catalog, &url, &entry.validator).unwrap().is_none());
    worker.join().unwrap();
    let file = fs::OpenOptions::new().write(true).open(cache.0.join(digest(&url))).unwrap();
    file.set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(86400)).unwrap();
    cache.validated(&url, "\"old\"");
    assert!(cache.read(&url, Duration::from_secs(60)).is_none());
    cache.validated(&url, &tag);
    assert_eq!(cache.read(&url, Duration::from_secs(60)).unwrap(), b"abc");
}
