//! Top-level audio engine prototype.
//!
//! Coordinates EQ, pitch shifter, reverb, limiter, seek and track transitions.
//! Platform audio output (CPAL/Rodio) is abstracted behind `AudioBackend`.

use oryva_core::models::PlaybackRateState;
use crate::pitch_shifter::PitchShifter;

/// Audio sample format used internally.
pub type Sample = f32;

/// Configuration for the audio engine.
#[derive(Clone, Debug)]
pub struct AudioConfig {
    pub sample_rate: u32,
    pub channels: u16,
    pub buffer_size: usize,
}

impl Default for AudioConfig {
    fn default() -> Self {
        AudioConfig {
            sample_rate: 44100,
            channels: 2,
            buffer_size: 512,
        }
    }
}

/// State of the playback engine.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum PlaybackEngineState {
    Idle,
    Loading,
    Playing,
    Paused,
    Stopped,
}

/// A track ready for playback (decoded PCM or stream handle).
#[derive(Clone, Debug)]
pub struct AudioTrack {
    pub id: String,
    pub title: String,
    pub duration_ms: u64,
    /// Decoded PCM samples (interleaved, f32). For prototype, small tracks only.
    pub samples: Vec<Sample>,
    pub sample_rate: u32,
    pub channels: u16,
}

impl AudioTrack {
    pub fn frames(&self) -> usize {
        self.samples.len() / usize::from(self.channels.max(1))
    }
}

/// The audio engine: owns all DSP state and drives the output callback.
pub struct AudioEngine {
    config: AudioConfig,
    state: PlaybackEngineState,

    pitch_shifter: PitchShifter,

    current_track: Option<AudioTrack>,
    play_position: usize, // sample frame index within current track
    pending_seek: Option<usize>,
    volume: Sample,
    is_loop: bool,

    // Output backend abstraction (CPAL/Rodio wired later)
    backend: Option<Box<dyn AudioBackend>>,
}

/// Trait for platform audio output. Implemented per-OS in `oryva-platform`.
pub trait AudioBackend: Send + Sync {
    fn start(&mut self, config: &AudioConfig) -> Result<(), String>;
    fn stop(&mut self) -> Result<(), String>;
    fn write_frames(&mut self, frames: &mut [f32], channels: u16) -> Result<usize, String>;
    fn device_name(&self) -> Option<String>;
}

impl AudioEngine {
    pub fn new(config: AudioConfig) -> Self {
        let ps = PitchShifter::new(config.sample_rate as f32);

        Self {
            config,
            state: PlaybackEngineState::Idle,
            pitch_shifter: ps,
            current_track: None,
            play_position: 0,
            pending_seek: None,
            volume: 1.0,
            is_loop: false,
            backend: None,
        }
    }

    pub fn set_backend(&mut self, backend: Box<dyn AudioBackend>) {
        self.backend = Some(backend);
        if let Some(b) = self.backend.as_mut() {
            let _ = b.start(&self.config);
        }
    }

    pub fn load_track(&mut self, track: AudioTrack) {
        self.stop_internal();
        self.current_track = Some(track);
        self.play_position = 0;
        self.pending_seek = None;
        self.state = PlaybackEngineState::Loading;
    }

    pub fn play(&mut self) {
        if self.current_track.is_none() {
            return;
        }
        self.state = PlaybackEngineState::Playing;
    }

    pub fn pause(&mut self) {
        self.state = PlaybackEngineState::Paused;
    }

    pub fn stop(&mut self) {
        self.stop_internal();
        self.state = PlaybackEngineState::Stopped;
    }

    fn stop_internal(&mut self) {
        self.current_track = None;
        self.play_position = 0;
        self.pending_seek = None;
    }

    pub fn seek(&mut self, position_ms: u64) {
        if let Some(ref track) = self.current_track {
            let target = ((u128::from(position_ms) * u128::from(track.sample_rate) / 1000) * u128::from(track.channels)).min(track.samples.len() as u128) as usize;
            self.play_position = target.min(track.samples.len());
        }
        self.pending_seek = None;
    }

    pub fn set_seek_pending(&mut self, position_ms: u64) {
        if let Some(ref track) = self.current_track {
            let target = ((u128::from(position_ms) * u128::from(track.sample_rate) / 1000) * u128::from(track.channels)).min(track.samples.len() as u128) as usize;
            self.pending_seek = Some(target);
        }
    }

    pub fn set_volume(&mut self, volume: Sample) {
        self.volume = volume.clamp(0.0, 1.0);
    }

    pub fn set_repeat_one(&mut self, enabled: bool) {
        self.is_loop = enabled;
    }

    pub fn set_effects(
        &mut self,
        eq_enabled: bool,
        eq_gains: [f32; 10],
        reverb_enabled: bool,
        reverb_level: f32,
    ) {
        self.pitch_shifter.set_effects(eq_enabled, eq_gains, reverb_enabled, reverb_level);
    }

    pub fn set_playback_rate_state(&mut self, rate: PlaybackRateState) {
        self.pitch_shifter.set_playback_rate(rate.rate);
        self.pitch_shifter.set_pitch_semitones(rate.pitch_semitones);
        self.pitch_shifter.set_pitch_linked(rate.is_pitch_linked);
    }

    /// Render one buffer of stereo output. Called by the platform backend.
    pub fn render(&mut self, output: &mut [f32]) -> bool {
        // output is interleaved stereo: [L, R, L, R, ...]
        output.fill(0.0);
        let channels = usize::from(self.config.channels.max(1));
        let frames = output.len() / channels;
        let mut frames_rendered = 0;

        // Handle pending seek
        if let Some(target) = self.pending_seek.take() {
            self.play_position = target.min(self.current_track.as_ref().map_or(0, |t| t.samples.len()));
        }

        while frames_rendered < frames {
            if self.state != PlaybackEngineState::Playing {
                break;
            }

            let track = match &self.current_track {
                Some(t) => t,
                None => break,
            };

            // How many frames can we render from the current position?
            let track_channels = usize::from(track.channels.max(1));
            if track.frames() == 0 { self.state = PlaybackEngineState::Stopped; break; }
            let available = track.frames().saturating_sub(self.play_position / track_channels);
            let to_render = available.min(frames - frames_rendered);

            for i in 0..to_render {
                let base = self.play_position;
                let l = if base < track.samples.len() { track.samples[base] } else { 0.0 };
                let r = if track_channels == 1 { l } else { track.samples.get(base + 1).copied().unwrap_or(0.0) };

                // DSP chain: pitch shifter -> EQ -> reverb -> limiter
                let (l, r) = self.pitch_shifter.process_frame(l, r);

                // Apply volume
                let l = l * self.volume;
                let r = r * self.volume;

                let out_idx = (frames_rendered + i) * channels;
                output[out_idx] = l;
                if channels > 1 {
                    output[out_idx + 1] = r;
                }

                self.play_position += track_channels;
            }

            frames_rendered += to_render;

            // End of track
            if self.play_position / track_channels >= track.frames() {
                if self.is_loop {
                    self.play_position = 0;
                } else {
                    self.state = PlaybackEngineState::Stopped;
                    break;
                }
            }
        }

        frames_rendered > 0
    }

    pub fn state(&self) -> PlaybackEngineState {
        self.state
    }

    pub fn current_track_id(&self) -> Option<&str> {
        self.current_track.as_ref().map(|t| t.id.as_str())
    }

    pub fn position_ms(&self) -> u64 {
        if let Some(ref track) = self.current_track {
            ((self.play_position / usize::from(track.channels.max(1))) as u128 * 1000 / u128::from(track.sample_rate.max(1))) as u64
        } else {
            0
        }
    }

    pub fn duration_ms(&self) -> u64 {
        self.current_track.as_ref().map_or(0, |t| {
            (t.frames() as u128 * 1000 / u128::from(t.sample_rate.max(1))) as u64
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_and_paused_render_silence_without_panicking() {
        let mut engine = AudioEngine::new(AudioConfig::default());
        let mut buf = [1.0; 31];
        assert!(!engine.render(&mut buf));
        assert!(buf.iter().all(|sample| *sample == 0.0));
        engine.pause();
        buf.fill(1.0);
        assert!(!engine.render(&mut buf));
        assert!(buf.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn empty_loop_stops_and_clears_buffer() {
        let mut engine = AudioEngine::new(AudioConfig::default());
        engine.load_track(AudioTrack {
            id: "empty".into(), title: "Empty".into(), duration_ms: 0,
            samples: vec![], sample_rate: 44100, channels: 2,
        });
        engine.set_repeat_one(true);
        engine.play();
        let mut buf = [1.0; 16];
        assert!(!engine.render(&mut buf));
        assert_eq!(engine.state(), PlaybackEngineState::Stopped);
        assert!(buf.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn engine_idle_by_default() {
        let engine = AudioEngine::new(AudioConfig::default());
        assert_eq!(engine.state(), PlaybackEngineState::Idle);
    }

    #[test]
    fn seek_updates_position() {
        let mut engine = AudioEngine::new(AudioConfig::default());
        let track = AudioTrack {
            id: "t1".into(),
            title: "Test".into(),
            duration_ms: 10_000,
            samples: vec![0.1f32; 44100 * 10 * 2], // 10 seconds stereo
            sample_rate: 44100,
            channels: 2,
        };
        engine.load_track(track);
        engine.seek(3000); // 3 seconds
        assert_eq!(engine.position_ms(), 3000);
    }

    #[test]
    fn loop_mode_restarts() {
        let mut engine = AudioEngine::new(AudioConfig::default());
        let track = AudioTrack {
            id: "t1".into(),
            title: "Test".into(),
            duration_ms: 1000,
            samples: vec![0.1f32; 44100 * 2], // 1 second stereo
            sample_rate: 44100,
            channels: 2,
        };
        engine.load_track(track);
        engine.set_repeat_one(true);
        engine.play();

        // Render enough to loop
        let mut buf = [0.0f32; 44100 * 4 * 2];
        engine.render(&mut buf);
        // Should still be playing (looped)
        assert_eq!(engine.state(), PlaybackEngineState::Playing);
    }
}
