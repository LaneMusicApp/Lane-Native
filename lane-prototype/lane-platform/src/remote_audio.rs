//! Bounded, seekable HTTP byte-range source for interactive AAC playback.
//! One response at a time; no complete-track staging or parallel range fetches.
use std::{
    io::{self, Read, Seek, SeekFrom},
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    time::{Duration, Instant},
};
use reqwest::{Url, blocking::{Client, Response}, header::{ACCEPT_ENCODING, CONTENT_RANGE, RANGE, USER_AGENT}};
use symphonia::core::io::MediaSource;

const MAX_BYTES: u64 = 64 * 1024 * 1024;
const BLOCK: u64 = 256 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Copy)]
enum RangeMode { Header, Query }

#[derive(Clone)]
pub(crate) struct RemoteAudio {
    client: Client,
    url: Url,
    user_agent: &'static str,
    length: u64,
    mode: RangeMode,
}

fn content_range(response: &Response) -> Option<(u64, u64, u64)> {
    let value = response.headers().get(CONTENT_RANGE)?.to_str().ok()?.strip_prefix("bytes ")?;
    let (interval, length) = value.split_once('/')?;
    let (start, end) = interval.split_once('-')?;
    let (start, end, length): (u64, u64, u64) = (start.parse().ok()?, end.parse().ok()?, length.parse().ok()?);
    (start <= end && end < length && length <= MAX_BYTES).then_some((start, end, length))
}

fn range_request(client: &Client, url: &Url, user_agent: &'static str, mode: RangeMode,
    start: u64, end: u64, timeout: Duration) -> Result<Response, String> {
    let mut url = url.clone();
    let interval = format!("{start}-{end}");
    if matches!(mode, RangeMode::Query) {
        // The provider's standard byte-range query is also used by Lane's
        // existing desktop stream probe when a Range header is not honored.
        let mut query = url.query().unwrap_or("").split('&')
            .filter(|pair| !pair.is_empty() && !pair.starts_with("range="))
            .collect::<Vec<_>>().join("&");
        if !query.is_empty() { query.push('&'); }
        query.push_str("range=");
        query.push_str(&interval);
        url.set_query(Some(&query));
    }
    let mut request = client.get(url).header(USER_AGENT, user_agent)
        .header(ACCEPT_ENCODING, "identity").timeout(timeout);
    if matches!(mode, RangeMode::Header) { request = request.header(RANGE, format!("bytes={interval}")); }
    let response = request.send().map_err(|error| {
        if error.is_timeout() { "Remote audio range timed out".to_owned() } else { "Remote audio range network failure".to_owned() }
    })?;
    if !response.status().is_success() {
        return Err(format!("Remote audio range: HTTP {}", response.status().as_u16()));
    }
    Ok(response)
}

fn valid_range(response: &Response, start: u64, end: u64, hint: Option<u64>, mode: RangeMode) -> Option<u64> {
    if response.status().as_u16() == 206 {
        let (actual_start, actual_end, length) = content_range(response)?;
        if actual_start != start || actual_end != end || hint.is_some_and(|size| size != length) { return None; }
        if response.content_length().is_some_and(|len| len != end - start + 1) { return None; }
        return Some(length);
    }
    // A provider query may return 200 for the requested subrange rather than
    // 206; accept only when its exact length and total metadata are known.
    if matches!(mode, RangeMode::Query) && response.status().as_u16() == 200 {
        let length = hint.filter(|length| *length <= MAX_BYTES && end < *length)?;
        if response.content_length() == Some(end - start + 1) { return Some(length); }
    }
    None
}

impl RemoteAudio {
    pub(crate) fn len(&self) -> u64 { self.length }

    pub(crate) fn probe(client: Client, url: Url, user_agent: &'static str,
        length_hint: Option<u64>, cancelled: &AtomicBool) -> Result<Self, String> {
        if cancelled.load(Ordering::Relaxed) { return Err("Audio load cancelled".into()); }
        if length_hint.is_some_and(|len| len == 0 || len > MAX_BYTES) { return Err("Remote audio size is unsupported".into()); }
        let end = length_hint.map_or(63, |len| 63.min(len.saturating_sub(1)));
        for mode in [RangeMode::Header, RangeMode::Query] {
            if cancelled.load(Ordering::Relaxed) { return Err("Audio load cancelled".into()); }
            // Do not retry a refusal or rate-limit via an alternate request
            // style. Only fall back when a successful response ignored Range.
            let mut response = range_request(&client, &url, user_agent, mode, 0, end, Duration::from_secs(8))?;
            if let Some(length) = valid_range(&response, 0, end, length_hint, mode) {
                let mut prefix = [0; 64];
                response.read_exact(&mut prefix[..(end + 1) as usize])
                    .map_err(|_| "Remote audio probe did not return the promised bytes")?;
                let prefix = &prefix[..(end + 1) as usize];
                if prefix.starts_with(b"<") || prefix.starts_with(b"{") { return Err("Remote audio returned an error document".into()); }
                return Ok(Self { client, url, user_agent, length, mode });
            }
        }
        Err("Remote audio source does not support verified byte ranges".into())
    }

    pub(crate) fn open(&self, cancelled: Arc<AtomicBool>) -> RangeSource {
        self.open_with_seekability(cancelled, Arc::new(AtomicBool::new(true)))
    }

    pub(crate) fn open_with_seekability(&self, cancelled: Arc<AtomicBool>, seekable: Arc<AtomicBool>) -> RangeSource {
        RangeSource { remote: self.clone(), pos: 0, active: Mutex::new(None), cancelled, seekable }
    }
}

struct BlockResponse {
    response: Response,
    end: u64,
}

pub(crate) struct RangeSource {
    remote: RemoteAudio,
    pos: u64,
    // Blocking reqwest's response need only be Send; the mutex also fulfills
    // Symphonia's MediaSource Sync contract without sharing read cursors.
    active: Mutex<Option<BlockResponse>>,
    cancelled: Arc<AtomicBool>,
    seekable: Arc<AtomicBool>,
}

impl Read for RangeSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.load(Ordering::Relaxed) { return Err(io::Error::other("Audio stream cancelled")); }
        if out.is_empty() || self.pos >= self.remote.length { return Ok(0); }
        let active = self.active.get_mut().map_err(|_| io::Error::other("Remote audio reader unavailable"))?;
        if active.as_ref().is_some_and(|block| self.pos > block.end) { *active = None; }
        if active.is_none() {
            let end = (self.pos + BLOCK - 1).min(self.remote.length - 1);
            let started = Instant::now();
            let response = range_request(&self.remote.client, &self.remote.url, self.remote.user_agent,
                self.remote.mode, self.pos, end, READ_TIMEOUT).map_err(io::Error::other)?;
            if valid_range(&response, self.pos, end, Some(self.remote.length), self.remote.mode).is_none() {
                return Err(io::Error::other("Remote audio response returned an invalid range"));
            }
            crate::catalog::playback_debug(format_args!("stage=stream_range start={} end={end} elapsed_ms={}", self.pos, started.elapsed().as_millis()));
            *active = Some(BlockResponse { response, end });
        }
        let block = active.as_mut().expect("range just opened");
        let size = out.len().min((block.end - self.pos + 1) as usize);
        let result = block.response.read(&mut out[..size]);
        match result {
            Ok(read) if read > 0 => { self.pos += read as u64; Ok(read) }
            _ if self.cancelled.load(Ordering::Relaxed) => Err(io::Error::other("Audio stream cancelled")),
            _ => {
                // A paused decoder can outlive an HTTP response's wall-clock
                // timeout. Resume once at the exact unread byte, not at zero.
                *active = None;
                let end = (self.pos + BLOCK - 1).min(self.remote.length - 1);
                let mut response = range_request(&self.remote.client, &self.remote.url, self.remote.user_agent,
                    self.remote.mode, self.pos, end, READ_TIMEOUT).map_err(io::Error::other)?;
                if valid_range(&response, self.pos, end, Some(self.remote.length), self.remote.mode).is_none() {
                    return Err(io::Error::other("Remote audio retry returned an invalid range"));
                }
                let size = out.len().min((end - self.pos + 1) as usize);
                let read = response.read(&mut out[..size]).map_err(|_| io::Error::other("Remote audio range transfer failed"))?;
                if read == 0 { return Err(io::Error::other("Remote audio range ended prematurely")); }
                self.pos += read as u64;
                *active = Some(BlockResponse { response, end });
                Ok(read)
            }
        }
    }
}

impl Seek for RangeSource {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let next = match target {
            SeekFrom::Start(pos) => i128::from(pos),
            SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
            SeekFrom::End(delta) => i128::from(self.remote.length) + i128::from(delta),
        };
        let next = u64::try_from(next).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid remote audio seek"))?;
        if next != self.pos {
            *self.active.get_mut().map_err(|_| io::Error::other("Remote audio reader unavailable"))? = None;
            self.pos = next;
        }
        Ok(self.pos)
    }
}

impl MediaSource for RangeSource {
    fn is_seekable(&self) -> bool { self.seekable.load(Ordering::Relaxed) }
    fn byte_len(&self) -> Option<u64> { Some(self.remote.length) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::{BufRead, BufReader, Write}, net::TcpListener, thread};

    #[test]
    fn progressive_range_reads_and_seeks_without_staging_the_file() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let data: Vec<u8> = (0..(BLOCK as usize * 3)).map(|i| (i % 251) as u8).collect();
        let served = data.clone();
        let server = thread::spawn(move || {
            for _ in 0..3 {
                let (mut socket, _) = listener.accept().unwrap();
                socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
                socket.set_write_timeout(Some(Duration::from_secs(3))).unwrap();
                let mut reader = BufReader::new(&socket);
                let mut interval = None;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" { break; }
                    if let Some(range) = line.to_ascii_lowercase().strip_prefix("range: bytes=") {
                        let (start, end) = range.trim().split_once('-').unwrap();
                        interval = Some((start.parse::<usize>().unwrap(), end.parse::<usize>().unwrap()));
                    }
                }
                drop(reader);
                let (start, end) = interval.unwrap();
                write!(socket, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {start}-{end}/{}\r\nContent-Length: {}\r\nContent-Type: audio/mp4\r\nConnection: close\r\n\r\n", served.len(), end - start + 1).unwrap();
                assert!(end - start + 1 <= BLOCK as usize);
                let _ = socket.write_all(&served[start..=end]);
            }
        });
        let remote = RemoteAudio::probe(Client::new(), Url::parse(&format!("http://{address}/fixture")).unwrap(),
            "Lane test", Some(data.len() as u64), &AtomicBool::new(false)).unwrap();
        let seekable = Arc::new(AtomicBool::new(false));
        let mut reader = remote.open_with_seekability(Arc::new(AtomicBool::new(false)), seekable.clone());
        assert!(!reader.is_seekable());
        seekable.store(true, Ordering::Relaxed);
        assert!(reader.is_seekable());
        assert_eq!(reader.byte_len(), Some(data.len() as u64));
        let mut sample = [0u8; 16];
        reader.read_exact(&mut sample).unwrap();
        assert_eq!(&sample, &data[..16]);
        let seek = BLOCK as usize * 2 + 37;
        reader.seek(SeekFrom::Start(seek as u64)).unwrap();
        reader.read_exact(&mut sample).unwrap();
        assert_eq!(&sample, &data[seek..seek+16]);
        reader.seek(SeekFrom::End(0)).unwrap();
        assert_eq!(reader.read(&mut sample).unwrap(), 0);
        server.join().unwrap();
    }
}
