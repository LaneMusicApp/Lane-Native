//! Platform audio output adapters.
//!
//! Phase 0: stub backend on all targets. Per-OS implementations (CPAL/WASAPI,
//! CoreAudio, Pulse/PipeWire, AAudio, AVAudioEngine) are added in Phase 3.

use oryva_audio::AudioBackend;

/// Stub that compiles everywhere and produces silence.
pub struct StubAudioBackend;

impl AudioBackend for StubAudioBackend {
    fn start(&mut self, _config: &oryva_audio::AudioConfig) -> Result<(), String> {
        Ok(())
    }
    fn stop(&mut self) -> Result<(), String> {
        Ok(())
    }
    fn write_frames(&mut self, _frames: &mut [f32], _channels: u16) -> Result<usize, String> {
        Ok(0)
    }
    fn device_name(&self) -> Option<String> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stub_starts_and_stops() {
        let mut b = StubAudioBackend;
        b.start(&Default::default()).unwrap();
        b.stop().unwrap();
    }
}
