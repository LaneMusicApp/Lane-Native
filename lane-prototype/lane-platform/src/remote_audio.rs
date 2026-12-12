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
    mp4_index: Arc<Mutex<Option<Option<Arc<Mp4Index>>>>>,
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
                return Ok(Self { client, url, user_agent, length, mode, mp4_index: Arc::new(Mutex::new(None)) });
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

// ISO BMFF segment index. Keep only the small initialization header and
// validated time/byte entries, never the audio payload or a second full file.
const MAX_INIT: usize = 128 * 1024;
#[derive(Clone, Debug)]
struct Segment {
    offset: u64,
    time: u64,
    duration: u64,
}
struct Mp4Index {
    init: Vec<u8>,
    timescale: u64,
    segments: Vec<Segment>,
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at.checked_add(4)?)?.try_into().ok()?))
}
fn be64(bytes: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(bytes.get(at..at.checked_add(8)?)?.try_into().ok()?))
}

// The optimized path applies to one-track, empty/sample-free fragmented
// MP4 initialization. Ordinary MP4 and unsupported layouts keep the decoder's
// original seek path.
fn empty_fragmented_moov(body: &[u8]) -> bool {
    fn scan(mut bytes: &[u8], depth: usize, tracks: &mut usize, tables: &mut usize, fragmented: &mut bool) -> Option<()> {
        if depth > 6 { return None; }
        while !bytes.is_empty() {
            let size = be32(bytes, 0)? as usize;
            if size < 8 || size > bytes.len() { return None; }
            let kind = bytes.get(4..8)?;
            let child = &bytes[8..size];
            match kind {
                b"trak" => { *tracks += 1; scan(child, depth + 1, tracks, tables, fragmented)?; }
                b"mdia" | b"minf" | b"stbl" => scan(child, depth + 1, tracks, tables, fragmented)?,
                b"mvex" => *fragmented = true,
                b"stsz" => { if be32(child, 8)? != 0 { return None; } *tables += 1; }
                b"stz2" => return None,
                _ => {}
            }
            bytes = &bytes[size..];
        }
        Some(())
    }
    let (mut tracks, mut tables, mut fragmented) = (0, 0, false);
    scan(body, 0, &mut tracks, &mut tables, &mut fragmented).is_some()
        && tracks == 1 && tables == 1 && fragmented
}

fn parse_sidx(body: &[u8], end: u64, length: u64, init: Vec<u8>) -> Option<Mp4Index> {
    let timescale = u64::from(be32(body, 8)?);
    if timescale == 0 { return None; }
    let (earliest, first_offset, count_pos) = match *body.first()? {
        0 => (u64::from(be32(body, 12)?), u64::from(be32(body, 16)?), 22usize),
        1 => (be64(body, 12)?, be64(body, 20)?, 30usize),
        _ => return None,
    };
    // A nonzero timeline origin or hierarchical index needs a more general
    // demuxer. Do not guess its timestamp or offset.
    if earliest != 0 { return None; }
    let count = u16::from_be_bytes(body.get(count_pos..count_pos + 2)?.try_into().ok()?) as usize;
    if count == 0 || count > 4096 { return None; }
    let mut time = 0u64;
    let mut offset = end.checked_add(first_offset)?;
    let mut segments = Vec::with_capacity(count);
    for i in 0..count {
        let at = count_pos + 2 + i * 12;
        let size = be32(body, at)?;
        let duration = u64::from(be32(body, at + 4)?);
        let _sap = be32(body, at + 8)?;
        if size == 0 || size & 0x8000_0000 != 0 || duration == 0 || offset < init.len() as u64 + 8 {
            return None;
        }
        segments.push(Segment { offset, time, duration });
        offset = offset.checked_add(u64::from(size))?;
        time = time.checked_add(duration)?;
        if offset > length { return None; }
    }
    Some(Mp4Index { init, timescale, segments })
}

fn read_mp4_index(reader: &mut impl Read, length: u64) -> io::Result<Option<Mp4Index>> {
    let mut init = Vec::new();
    let (mut ftyp, mut moov) = (false, false);
    loop {
        if init.len() + 8 > MAX_INIT { return Ok(None); }
        let mut header = [0u8; 8];
        reader.read_exact(&mut header)?;
        let size = u32::from_be_bytes(header[..4].try_into().unwrap()) as usize;
        if size < 8 || size > MAX_INIT - init.len() { return Ok(None); }
        let kind = &header[4..8];
        if !matches!(kind, b"ftyp" | b"moov" | b"free" | b"skip" | b"wide" | b"sidx") { return Ok(None); }
        let mut body = vec![0; size - 8];
        reader.read_exact(&mut body)?;
        match kind {
            b"ftyp" => ftyp = true,
            b"moov" => moov = empty_fragmented_moov(&body),
            b"sidx" => {
                if !ftyp || !moov { return Ok(None); }
                let end = (init.len() + size) as u64;
                return Ok(parse_sidx(&body, end, length, init));
            }
            _ => {}
        }
        init.extend_from_slice(&header);
        init.extend_from_slice(&body);
    }
}

impl Mp4Index {
    fn segment_at(&self, ms: u64) -> Option<(&Segment, u64)> {
        let time = ((u128::from(ms) * u128::from(self.timescale)) / 1000).min(u128::from(u64::MAX)) as u64;
        let seg = self.segments.iter().find(|seg| time >= seg.time && time < seg.time + seg.duration)?;
        let base_ms = ((u128::from(seg.time) * 1000) / u128::from(self.timescale)) as u64;
        Some((seg, base_ms))
    }
}

impl RemoteAudio {
    pub(crate) fn indexed_mp4_at(&self, ms: u64, cancelled: Arc<AtomicBool>, seekable: Arc<AtomicBool>)
        -> Result<Option<(IndexedSource, u64)>, String> {
        let index = {
            let mut slot = self.mp4_index.lock().map_err(|_| "MP4 index unavailable")?;
            if slot.is_none() {
                let mut reader = self.open(cancelled.clone());
                let index = read_mp4_index(&mut reader, self.length).map_err(|error| format!("MP4 index download failed: {error}"))?;
                *slot = Some(index.map(Arc::new));
            }
            slot.as_ref().and_then(|index| index.clone())
        };
        let Some(index) = index else { return Ok(None); };
        let Some((segment, base_ms)) = index.segment_at(ms) else { return Ok(None); };
        let start = segment.offset;
        // Keep original absolute byte coordinates, including tfhd offsets:
        // replace skipped data with a synthetic free atom (zeros generated on
        // demand). No allocation or network transfer proportional to the gap.
        let gap = u32::try_from(start - index.init.len() as u64).map_err(|_| "MP4 index gap too large")?;
        let mut free = [0; 8];
        free[..4].copy_from_slice(&gap.to_be_bytes());
        free[4..].copy_from_slice(b"free");
        let mut real = self.open_with_seekability(cancelled.clone(), seekable.clone());
        real.seek(SeekFrom::Start(start)).map_err(|_| "MP4 range seek failed")?;
        Ok(Some((IndexedSource { index, free, start, pos: 0, real, seekable, cancelled }, base_ms)))
    }
}

pub(crate) struct IndexedSource {
    index: Arc<Mp4Index>,
    free: [u8; 8],
    start: u64,
    pos: u64,
    real: RangeSource,
    seekable: Arc<AtomicBool>,
    cancelled: Arc<AtomicBool>,
}

impl Read for IndexedSource {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.load(Ordering::Relaxed) { return Err(io::Error::other("Audio stream cancelled")); }
        if out.is_empty() { return Ok(0); }
        let init_end = self.index.init.len() as u64;
        let n = if self.pos < init_end {
            let start = self.pos as usize;
            let n = out.len().min(self.index.init.len() - start);
            out[..n].copy_from_slice(&self.index.init[start..start + n]);
            n
        } else if self.pos < init_end + 8 {
            let start = (self.pos - init_end) as usize;
            let n = out.len().min(8 - start);
            out[..n].copy_from_slice(&self.free[start..start + n]);
            n
        } else if self.pos < self.start {
            let n = out.len().min((self.start - self.pos) as usize);
            out[..n].fill(0);
            n
        } else {
            if self.real.pos != self.pos { self.real.seek(SeekFrom::Start(self.pos))?; }
            self.real.read(out)?
        };
        self.pos += n as u64;
        Ok(n)
    }
}
impl Seek for IndexedSource {
    fn seek(&mut self, target: SeekFrom) -> io::Result<u64> {
        let next = match target {
            SeekFrom::Start(pos) => i128::from(pos),
            SeekFrom::Current(delta) => i128::from(self.pos) + i128::from(delta),
            SeekFrom::End(delta) => i128::from(self.real.remote.length) + i128::from(delta),
        };
        self.pos = u64::try_from(next).map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "Invalid indexed audio seek"))?;
        Ok(self.pos)
    }
}
impl MediaSource for IndexedSource {
    fn is_seekable(&self) -> bool { self.seekable.load(Ordering::Relaxed) }
    fn byte_len(&self) -> Option<u64> { Some(self.real.remote.length) }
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
    fn sidx_rejects_hierarchical_and_invalid_ranges() {
        let mut bytes = vec![0u8; 36];
        bytes[8..12].copy_from_slice(&1000u32.to_be_bytes());
        bytes[22..24].copy_from_slice(&1u16.to_be_bytes());
        bytes[24..28].copy_from_slice(&200u32.to_be_bytes());
        bytes[28..32].copy_from_slice(&1000u32.to_be_bytes());
        let index = parse_sidx(&bytes, 128, 328, vec![0; 64]).unwrap();
        assert_eq!(index.segment_at(999).unwrap().0.offset, 128);
        assert!(index.segment_at(1000).is_none());
        assert!(parse_sidx(&bytes, 128, 327, vec![0; 64]).is_none());
        bytes[24] |= 0x80;
        assert!(parse_sidx(&bytes, 128, 328, vec![0; 64]).is_none());
    }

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
