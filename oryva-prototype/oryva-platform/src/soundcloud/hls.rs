//! A growing, seekable file for clear fragmented AAC VOD. Only a successfully
//! assembled prefix is visible to the decoder; temporary starvation is not EOF.
use super::{Client, Url, append_hls};
use crate::audio_cache::AudioCache;
use oryva_core::player_state::AudioQuality;
use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};
use symphonia::core::io::MediaSource;

pub(crate) struct HlsAudio {
    pub(crate) duration: Duration,
    progress: Arc<Mutex<Progress>>,
}

struct Tail {
    client: Client,
    parts: Vec<Url>,
    cache: Option<(AudioCache, String, AudioQuality, u64)>,
}

struct Progress {
    bytes: u64,
    pending: Option<Tail>,
    updates: Option<mpsc::Receiver<Update>>,
    stop: Arc<AtomicBool>,
}

enum Update {
    Appended(u64),
    Complete,
    Failed(String),
}

impl Drop for Progress {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

impl HlsAudio {
    #[cfg(test)]
    pub(crate) fn fixture(bytes: u64) -> (Self, impl FnOnce(Result<u64, String>)) {
        let (send, receive) = mpsc::channel();
        let stream = Self {
            duration: Duration::from_millis(250),
            progress: Arc::new(Mutex::new(Progress {
                bytes,
                pending: None,
                updates: Some(receive),
                stop: Arc::default(),
            })),
        };
        (stream, move |result| match result {
            Ok(end) => {
                send.send(Update::Appended(end)).unwrap();
                send.send(Update::Complete).unwrap();
            }
            Err(error) => send.send(Update::Failed(error)).unwrap(),
        })
    }

    pub(super) fn new(client: Client, parts: Vec<Url>, duration: Duration, bytes: u64) -> Self {
        Self {
            duration,
            progress: Arc::new(Mutex::new(Progress {
                bytes,
                pending: Some(Tail {
                    client,
                    parts,
                    cache: None,
                }),
                updates: None,
                stop: Arc::new(AtomicBool::new(false)),
            })),
        }
    }

    pub(crate) fn attach_cache(
        &self,
        cache: AudioCache,
        id: &str,
        quality: AudioQuality,
        generation: u64,
    ) {
        if let Ok(mut progress) = self.progress.lock()
            && let Some(tail) = progress.pending.as_mut()
        {
            tail.cache = Some((cache, id.to_owned(), quality, generation));
        }
    }

    pub(crate) fn open(
        &self,
        file: &tempfile::NamedTempFile,
        cancelled: Arc<AtomicBool>,
        seekable: Arc<AtomicBool>,
    ) -> Result<HlsReader, String> {
        let reader = file.reopen().map_err(|_| "Cannot read HLS audio")?;
        let mut progress = self.progress.lock().map_err(|_| "HLS stream unavailable")?;
        if progress.pending.is_some() {
            let mut writer = file.reopen().map_err(|_| "Cannot append HLS audio")?;
            let start = progress.bytes;
            writer
                .seek(SeekFrom::Start(start))
                .map_err(|_| "Cannot seek HLS audio")?;
            let stop = progress.stop.clone();
            let (send, receive) = mpsc::channel();
            progress.updates = Some(receive);
            let tail = progress.pending.take().expect("pending tail");
            std::thread::Builder::new()
                .name("oryva-hls".into())
                .spawn(move || tail.transfer(writer, start, stop, send))
                .map_err(|_| "Cannot start HLS transfer")?;
        }
        Ok(HlsReader {
            file: reader,
            pos: 0,
            progress: self.progress.clone(),
            cancelled,
            seekable,
        })
    }
}

impl Tail {
    fn transfer(
        self,
        mut writer: File,
        start: u64,
        stop: Arc<AtomicBool>,
        send: mpsc::Sender<Update>,
    ) {
        let deadline = Instant::now() + Duration::from_secs(60);
        let result = append_hls(
            &self.client,
            &self.parts,
            &mut writer,
            start,
            deadline,
            &stop,
            |bytes| {
                send.send(Update::Appended(bytes))
                    .map_err(|_| "HLS playback stopped".into())
            },
        );
        match result {
            Ok(size) => {
                let _ = send.send(Update::Complete);
                if let Some((cache, id, quality, generation)) = self.cache
                    && !stop.load(Ordering::Relaxed)
                    && writer.rewind().is_ok()
                {
                    let _ = cache.put_complete_reader(&id, quality, writer, size, generation);
                }
            }
            Err(error) => {
                let _ = send.send(Update::Failed(error));
            }
        }
    }
}

pub(crate) struct HlsReader {
    file: File,
    pos: u64,
    progress: Arc<Mutex<Progress>>,
    cancelled: Arc<AtomicBool>,
    seekable: Arc<AtomicBool>,
}

impl Read for HlsReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let mut progress = self
            .progress
            .lock()
            .map_err(|_| io::Error::other("HLS stream unavailable"))?;
        loop {
            if self.cancelled.load(Ordering::Relaxed) {
                return Err(io::Error::other("HLS playback stopped"));
            }
            if self.pos < progress.bytes {
                break;
            }
            let Some(updates) = &progress.updates else {
                return Ok(0);
            };
            match updates.recv_timeout(Duration::from_millis(40)) {
                Ok(Update::Appended(end)) => progress.bytes = end,
                Ok(Update::Complete) => progress.updates = None,
                Ok(Update::Failed(error)) => return Err(io::Error::other(error)),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::other("HLS transfer stopped"));
                }
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
            }
        }
        let size = out.len().min((progress.bytes - self.pos) as usize);
        drop(progress);
        self.file
            .read_exact(&mut out[..size])
            .map_err(|_| io::Error::other("Incomplete HLS file"))?;
        self.pos += size as u64;
        Ok(size)
    }
}

impl Seek for HlsReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        if matches!(to, SeekFrom::End(_)) && self.byte_len().is_none() {
            return Err(io::Error::other("HLS length is not known yet"));
        }
        self.pos = self.file.seek(to)?;
        Ok(self.pos)
    }
}

impl MediaSource for HlsReader {
    fn is_seekable(&self) -> bool {
        self.seekable.load(Ordering::Relaxed)
    }
    fn byte_len(&self) -> Option<u64> {
        let progress = self.progress.lock().ok()?;
        progress.updates.is_none().then_some(progress.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncated_tail_is_an_error_and_cancellation_does_not_wait_for_transfer() {
        let file = tempfile::NamedTempFile::new().unwrap();
        let (hls, finish) = HlsAudio::fixture(0);
        let cancelled = Arc::new(AtomicBool::new(true));
        let mut reader = hls.open(&file, cancelled.clone(), Arc::default()).unwrap();
        let mut buf = [0; 8];
        assert!(reader.read(&mut buf).is_err());
        cancelled.store(false, Ordering::Relaxed);
        finish(Err("segment failed".into()));
        assert_eq!(
            reader.read(&mut buf).unwrap_err().to_string(),
            "segment failed"
        );
        assert_eq!(reader.byte_len(), None);
    }
}
