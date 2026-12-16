//! Desktop PCM output: CPAL uses WASAPI on Windows and CoreAudio on macOS.
//! The stream lives on the decoder thread; the OS callback only consumes a
//! bounded preallocated ring and never blocks on a mutex.
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex, atomic::{AtomicBool, Ordering}},
    thread,
    time::{Duration, Instant},
};
use cpal::{FromSample, SampleFormat, SizedSample, StreamConfig,
    traits::{DeviceTrait, HostTrait, StreamTrait}};
use super::{Shared, SEEK_NONE, OUTPUT_FAILED};

pub(super) struct NativeOutput {
    _stream: cpal::Stream,
    queue: Arc<Mutex<VecDeque<f32>>>,
    failed: Arc<AtomicBool>,
    max_samples: usize,
    resampler: Resampler,
    scratch: Vec<f32>,
}

impl NativeOutput {
    pub(super) fn open(rate: u32, channels: usize, shared: Arc<Shared>) -> Result<Self, String> {
        let started = Instant::now();
        let host = cpal::default_host();
        let device = host.default_output_device().ok_or("No default audio output device")?;
        crate::catalog::playback_debug(format_args!("stage=output_device elapsed_s={:.3}", started.elapsed().as_secs_f64()));
        let config_started = Instant::now();
        let supported = device.default_output_config().map_err(|e| format!("Audio device configuration: {e}"))?;
        crate::catalog::playback_debug(format_args!("stage=output_config elapsed_s={:.3}", config_started.elapsed().as_secs_f64()));
        let config: StreamConfig = supported.clone().into();
        let output_rate = config.sample_rate.0;
        let output_channels = usize::from(config.channels);
        if rate == 0 || output_rate == 0 || channels == 0 || output_channels == 0 || output_channels > 32 {
            return Err("Invalid audio device/source configuration".into());
        }
        let max_samples = (output_rate as usize / 5).max(1) * output_channels;
        let queue = Arc::new(Mutex::new(VecDeque::with_capacity(max_samples)));
        let failed = Arc::new(AtomicBool::new(false));
        macro_rules! build {
            ($sample:ty) => { build_stream::<$sample>(&device, &config, queue.clone(), failed.clone(), shared.clone()) };
        }
        let build_started = Instant::now();
        let stream = match supported.sample_format() {
            SampleFormat::F32 => build!(f32), SampleFormat::F64 => build!(f64),
            SampleFormat::I8 => build!(i8), SampleFormat::I16 => build!(i16),
            SampleFormat::I32 => build!(i32), SampleFormat::I64 => build!(i64),
            SampleFormat::U8 => build!(u8), SampleFormat::U16 => build!(u16),
            SampleFormat::U32 => build!(u32), SampleFormat::U64 => build!(u64),
            other => Err(format!("Unsupported audio device format: {other:?}")),
        }?;
        crate::catalog::playback_debug(format_args!("stage=output_build elapsed_s={:.3}", build_started.elapsed().as_secs_f64()));
        let play_started = Instant::now();
        stream.play().map_err(|e| format!("Start audio device: {e}"))?;
        crate::catalog::playback_debug(format_args!("stage=output_start elapsed_s={:.3} total_s={:.3}", play_started.elapsed().as_secs_f64(), started.elapsed().as_secs_f64()));
        Ok(Self {
            _stream: stream, queue, failed, max_samples,
            resampler: Resampler::new(rate, output_rate, channels, output_channels),
            scratch: Vec::new(),
        })
    }

    pub(super) fn write(&mut self, input: &[i16], shared: &Shared) -> Result<bool, String> {
        self.scratch.clear();
        self.resampler.convert(input, &mut self.scratch);
        let mut offset = 0;
        let mut progress = Instant::now();
        while offset < self.scratch.len() {
            if shared.stop.load(Ordering::Relaxed) || shared.seek_ms.load(Ordering::Relaxed) != SEEK_NONE {
                return Ok(false);
            }
            if self.failed.load(Ordering::Relaxed) { return Err("Audio output device failed".into()); }
            if !shared.playing.load(Ordering::Relaxed) {
                progress = Instant::now();
                thread::sleep(Duration::from_millis(5));
                continue;
            }
            {
                let mut queue = self.queue.lock().map_err(|_| "Audio queue unavailable")?;
                let count = self.max_samples.saturating_sub(queue.len()).min(self.scratch.len() - offset);
                if count > 0 {
                    queue.extend(self.scratch[offset..offset + count].iter().copied());
                    offset += count;
                    progress = Instant::now();
                }
            }
            if progress.elapsed() > Duration::from_secs(5) { return Err("Audio device stopped consuming PCM".into()); }
            if offset < self.scratch.len() { thread::sleep(Duration::from_millis(3)); }
        }
        Ok(true)
    }

    pub(super) fn reset(&mut self) {
        if let Ok(mut queue) = self.queue.lock() { queue.clear(); }
        self.resampler.reset();
    }

    pub(super) fn drain(&mut self, shared: &Shared) -> Result<bool, String> {
        let mut progress = Instant::now();
        let mut last = usize::MAX;
        loop {
            if shared.stop.load(Ordering::Relaxed) { return Ok(true); }
            if shared.seek_ms.load(Ordering::Relaxed) != SEEK_NONE { return Ok(false); }
            if self.failed.load(Ordering::Relaxed) { return Err("Audio device failed while draining".into()); }
            let len = self.queue.lock().map_err(|_| "Audio queue unavailable")?.len();
            if len == 0 { break; }
            if len < last || !shared.playing.load(Ordering::Relaxed) { progress = Instant::now(); }
            last = len;
            if progress.elapsed() > Duration::from_secs(5) { return Err("Audio output did not drain".into()); }
            thread::sleep(Duration::from_millis(5));
        }
        // CPAL reports consumption at callback submission, not the physical
        // speaker. Allow a short final hardware buffer tail.
        let end = Instant::now() + Duration::from_millis(120);
        while Instant::now() < end && !shared.stop.load(Ordering::Relaxed) {
            if shared.seek_ms.load(Ordering::Relaxed) != SEEK_NONE { return Ok(false); }
            thread::sleep(Duration::from_millis(5));
        }
        Ok(true)
    }
}

fn build_stream<T: SizedSample + FromSample<f32>>(
    device: &cpal::Device, config: &StreamConfig,
    queue: Arc<Mutex<VecDeque<f32>>>, failed: Arc<AtomicBool>, shared: Arc<Shared>,
) -> Result<cpal::Stream, String> {
    let error_state = shared.clone();
    device.build_output_stream(
        config,
        move |output: &mut [T], _| {
            if shared.stop.load(Ordering::Relaxed) || !shared.playing.load(Ordering::Relaxed)
                || shared.seek_ms.load(Ordering::Relaxed) != SEEK_NONE {
                output.fill(T::EQUILIBRIUM);
                return;
            }
            if let Ok(mut queue) = queue.try_lock() {
                let consumed = !queue.is_empty() && !output.is_empty();
                for sample in output { *sample = T::from_sample(queue.pop_front().unwrap_or(0.0)); }
                if consumed { shared.consumed_pcm(); }
            } else {
                output.fill(T::EQUILIBRIUM);
            }
        },
        move |_error| {
            failed.store(true, Ordering::Relaxed);
            error_state.outcome.store(OUTPUT_FAILED, Ordering::SeqCst);
        },
        None,
    ).map_err(|e| format!("Open audio output stream: {e}"))
}

/// Continuous linear interpolation at the output device sample rate. Handles
/// mono/stereo mapping without leaking a previous track's interpolation state.
/// Higher channel layouts map front L/R; additional channels are silent.
struct Resampler {
    src: u64,
    dst: u64,
    in_channels: usize,
    out_channels: usize,
    previous: Option<[f32; 2]>,
    index: u64,
    next: u64,
}
impl Resampler {
    fn new(src: u32, dst: u32, in_channels: usize, out_channels: usize) -> Self {
        Self { src: src.into(), dst: dst.into(), in_channels, out_channels,
            previous: None, index: 0, next: 0 }
    }
    fn reset(&mut self) { self.previous = None; self.index = 0; self.next = 0; }
    fn append(&self, out: &mut Vec<f32>, [l,r]: [f32; 2]) {
        if self.out_channels == 1 { out.push((l + r) * 0.5); }
        else { out.push(l); out.push(r); for _ in 2..self.out_channels { out.push(0.0); } }
    }
    fn convert(&mut self, samples: &[i16], out: &mut Vec<f32>) {
        for frame in samples.chunks_exact(self.in_channels) {
            let l = f32::from(frame[0]) / 32768.0;
            let r = if self.in_channels > 1 { f32::from(frame[1]) / 32768.0 } else { l };
            let current = [l,r];
            if let Some(previous) = self.previous {
                let upper = self.index * self.dst;
                while self.next <= upper {
                    let fraction = (self.next - (self.index - 1) * self.dst) as f32 / self.dst as f32;
                    self.append(out, [previous[0] + (l - previous[0]) * fraction,
                                      previous[1] + (r - previous[1]) * fraction]);
                    self.next += self.src;
                }
            } else {
                self.append(out, current);
                self.next = self.src;
            }
            self.previous = Some(current);
            self.index += 1;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_rate_stereo_and_mono_mapping() {
        let mut r = Resampler::new(48000, 48000, 2, 2);
        let mut out = Vec::new();
        r.convert(&[16384, -16384, 8192, -8192], &mut out);
        assert_eq!(out, [0.5,-0.5,0.25,-0.25]);
        let mut r = Resampler::new(48000, 48000, 1, 2);
        out.clear(); r.convert(&[16384], &mut out);
        assert_eq!(out, [0.5,0.5]);
    }
    #[test]
    fn interpolation_continuity_across_packets_and_reset() {
        let mut r = Resampler::new(24000, 48000, 1, 1);
        let mut out = Vec::new();
        r.convert(&[0], &mut out); r.convert(&[16384], &mut out);
        assert_eq!(out, [0.0,0.25,0.5]);
        r.reset(); out.clear(); r.convert(&[-16384], &mut out);
        assert_eq!(out, [-0.5]);
    }
}
