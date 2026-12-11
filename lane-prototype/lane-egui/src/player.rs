use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, Receiver, TryRecvError},
    },
    time::Duration,
};

use eframe::egui::Context;
use lane_core::{
    client_track::Track,
    playback_queue::{ContextUpdate, PlayOptions, PlaybackAction, PlaybackQueue},
    player_state::AudioQuality,
};
use lane_platform::{
    catalog::{AudioFile, Catalog},
    local_media,
    streaming::StreamingPlayer,
};

struct ActiveAudio {
    player: StreamingPlayer,
    _download: Option<AudioFile>,
}

struct PendingAudio {
    cancel: Arc<AtomicBool>,
    result: Receiver<Result<ActiveAudio, String>>,
}

impl Drop for PendingAudio {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

pub struct Player {
    pub queue: PlaybackQueue,
    pub error: Option<String>,
    pub volume: f32,
    previous_volume: f32,
    pending: Option<PendingAudio>,
    active: Option<ActiveAudio>,
    ctx: Context,
    media_root: Option<PathBuf>,
}

impl Player {
    pub fn new(ctx: Context, media_root: Option<PathBuf>) -> Self {
        Self {
            queue: PlaybackQueue::default(),
            error: None,
            volume: 1.,
            previous_volume: 1.,
            pending: None,
            active: None,
            ctx,
            media_root,
        }
    }

    pub fn play(&mut self, tracks: Vec<Track>, position: usize) {
        self.play_context(tracks, position, None);
    }

    pub fn play_vibe(&mut self, tracks: Vec<Track>, context: String) {
        self.play_context(tracks, 0, Some(context));
    }

    fn play_context(&mut self, tracks: Vec<Track>, position: usize, context: Option<String>) {
        let (Some(track), Ok(index)) = (tracks.get(position).cloned(), i32::try_from(position))
        else {
            return;
        };
        let mut queue = PlaybackQueue::default();
        queue.set_repeat(self.queue.repeat());
        queue.set_shuffle(self.queue.is_shuffled(), |limit| fastrand::usize(..limit));
        queue.play_track(
            track,
            tracks,
            PlayOptions {
                index: Some(index),
                context: ContextUpdate {
                    context: Some(context),
                    cover: None,
                },
                ..PlayOptions::default()
            },
            |limit| fastrand::usize(..limit),
        );
        self.queue = queue;
        self.load_current();
    }

    pub fn select(&mut self, position: usize) {
        if self.queue.select(position as i32) {
            self.load_current();
        }
    }

    pub fn next(&mut self, auto_end: bool) {
        let action = self.queue.skip_next(auto_end, false);
        self.apply(action);
    }

    pub fn previous(&mut self) {
        let action = self
            .queue
            .skip_previous(self.position().as_millis() as f64, false);
        self.apply(action);
    }

    fn apply(&mut self, action: PlaybackAction) {
        match action {
            PlaybackAction::Restart if self.active.is_some() => self.seek(0.),
            PlaybackAction::Play | PlaybackAction::Restart => self.load_current(),
            PlaybackAction::Stop => self.stop(),
            PlaybackAction::Unchanged | PlaybackAction::RefillRadio => {}
        }
    }

    fn load_current(&mut self) {
        self.stop();
        let Some(track) = self.queue.current().cloned() else {
            return;
        };
        self.error = None;
        let (sender, result) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = Arc::clone(&cancel);
        let ctx = self.ctx.clone();
        let media_root = self.media_root.clone();
        let worker = std::thread::Builder::new()
            .name("lane-egui-audio-load".into())
            .spawn(move || {
                let session = prepare(&track, media_root.as_deref(), &worker_cancel);
                if !worker_cancel.load(Ordering::Relaxed) {
                    let _ = sender.send(session);
                    ctx.request_repaint();
                }
            });
        match worker {
            Ok(_) => self.pending = Some(PendingAudio { cancel, result }),
            Err(_) => self.error = Some("Could not start the playback worker.".into()),
        }
    }

    pub fn loading(&self) -> bool {
        self.pending.is_some()
    }

    pub fn playing(&self) -> bool {
        self.active
            .as_ref()
            .is_some_and(|audio| audio.player.is_playing())
    }

    pub fn toggle(&mut self) {
        if let Some(audio) = &self.active {
            audio.player.toggle();
        } else if !self.loading() {
            self.load_current();
        }
    }

    pub fn stop(&mut self) {
        self.pending = None;
        if let Some(audio) = self.active.take() {
            audio.player.request_stop();
            let _ = std::thread::Builder::new()
                .name("lane-egui-audio-stop".into())
                .spawn(move || drop(audio));
        }
    }

    pub fn reset(&mut self) {
        self.stop();
        self.queue = PlaybackQueue::default();
        self.error = None;
    }

    pub fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0., 1.);
        if let Some(audio) = &self.active {
            audio.player.set_volume(self.volume);
        }
    }

    pub fn toggle_mute(&mut self) {
        if self.volume == 0. {
            self.set_volume(self.previous_volume);
        } else {
            self.previous_volume = self.volume;
            self.set_volume(0.);
        }
    }

    pub fn position(&self) -> Duration {
        self.active
            .as_ref()
            .map_or(Duration::ZERO, |audio| audio.player.position())
    }

    pub fn submitted_ms(&self) -> u64 {
        self.active
            .as_ref()
            .map_or(0, |audio| audio.player.submitted_ms())
    }

    pub fn duration(&self) -> Duration {
        self.active
            .as_ref()
            .map_or(Duration::ZERO, |audio| audio.player.duration())
    }

    pub fn seek(&mut self, fraction: f32) {
        if let Some(audio) = &self.active {
            if let Err(error) = audio.player.seek(fraction) {
                self.error = Some(error);
            }
        }
    }

    pub fn poll(&mut self) {
        if let Some(pending) = &self.pending {
            let result = match pending.result.try_recv() {
                Ok(value) => Some(value),
                Err(TryRecvError::Disconnected) => Some(Err("The playback worker stopped.".into())),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(result) = result {
                self.pending = None;
                match result {
                    Ok(audio) => {
                        audio.player.set_volume(self.volume);
                        audio.player.play();
                        self.active = Some(audio);
                    }
                    Err(error) => self.error = Some(error),
                }
            }
        }
        if let Some(audio) = &self.active {
            if audio.player.failed() {
                self.stop();
                self.error = Some("Playback stopped because the audio stream failed.".into());
            } else if audio.player.finished() {
                self.stop();
                self.next(true);
            } else if audio.player.is_playing() {
                self.ctx.request_repaint_after(Duration::from_millis(100));
            }
        }
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop();
    }
}

fn prepare(track: &Track, root: Option<&Path>, cancel: &AtomicBool) -> Result<ActiveAudio, String> {
    let mut player = StreamingPlayer::new()?;
    let download = if track.id.starts_with("local:") {
        let path = root
            .and_then(|root| local_media::audio_path(root, &track.id))
            .ok_or("This file is unavailable on this device.")?;
        player.prepare_file_at(&path, 0)?;
        None
    } else {
        let (audio, _) = Catalog::new()?
            .download_track_audio_with_quality(track, AudioQuality::default(), cancel)
            .map_err(|_| "Could not load the audio for this track.".to_owned())?;
        if cancel.load(Ordering::Relaxed) {
            return Err("Audio load canceled.".into());
        }
        player.prepare_file_at(audio.path(), 0)?;
        Some(audio)
    };
    Ok(ActiveAudio {
        player,
        _download: download,
    })
}
