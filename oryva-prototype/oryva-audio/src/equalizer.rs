//! 10-band graphic equalizer, mirroring `equalizer.ts`.
//!
//! Band centres (Hz): 32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000.
//! Gain range: -12 dB … +12 dB.
//!
//! Implemented as a chain of peaking biquad filters, one per band.

use oryva_core::models::EqGains;

pub const EQ_BANDS: [u32; 10] = [32, 64, 125, 250, 500, 1000, 2000, 4000, 8000, 16000];
pub const EQ_MIN_DB: f32 = -12.0;
pub const EQ_MAX_DB: f32 = 12.0;
pub const EQ_MAX_CUSTOM_PRESETS: usize = 12;
pub const EQ_PRESET_NAME_MAX: usize = 24;

pub const FLAT_EQ: EqGains = EqGains { gains: [0.0; 10] };

pub fn clamp_eq_gain(value: f32) -> f32 {
    if value.is_finite() {
        (value.clamp(EQ_MIN_DB, EQ_MAX_DB) * 2.0 + 0.5).floor() / 2.0
    } else {
        0.0
    }
    .clamp(EQ_MIN_DB, EQ_MAX_DB)
}

pub fn normalize_eq_gains(value: &[f32]) -> [f32; 10] {
    let mut out = [0.0; 10];
    for (i, band) in out.iter_mut().enumerate().take(10) {
        *band = value.get(i).copied().map(clamp_eq_gain).unwrap_or(0.0);
    }
    out
}

/// A single peaking biquad filter stage.
struct PeakingEq {
    sample_rate: f32,
    frequency: f32,
    gain_db: f32,
    q: f32,

    // Biquad coefficients
    b0: f32, b1: f32, b2: f32,
    a0: f32, a1: f32, a2: f32,

    // State (Direct Form II Transposed)
    x1: f32, x2: f32,
}

impl PeakingEq {
    fn new(sample_rate: f32) -> Self {
        Self {
            sample_rate,
            frequency: 1000.0,
            gain_db: 0.0,
            q: 1.0,
            b0: 1.0, b1: 0.0, b2: 0.0,
            a0: 1.0, a1: 0.0, a2: 0.0,
            x1: 0.0, x2: 0.0,
        }
    }

    fn set_parameters(&mut self, frequency: f32, gain_db: f32, q: f32) {
        // A band above Nyquist cannot be represented by this sampled stream.
        if gain_db == 0.0 || !self.sample_rate.is_finite() || self.sample_rate <= 0.0 || frequency >= self.sample_rate * 0.5 {
            self.b0 = 1.0; self.b1 = 0.0; self.b2 = 0.0;
            self.a0 = 1.0; self.a1 = 0.0; self.a2 = 0.0;
            self.x1 = 0.0; self.x2 = 0.0;
            return;
        }
        self.frequency = frequency;
        self.gain_db = gain_db;
        self.q = q;

        let omega = 2.0 * std::f32::consts::PI * frequency / self.sample_rate;
        let sin_w = omega.sin();
        let cos_w = omega.cos();
        let alpha = sin_w / (2.0 * q);
        let a = 10.0f32.powf(gain_db / 40.0); // linear amplitude

        let a0_inv = 1.0 / (1.0 + alpha / a);
        self.b0 = (1.0 + alpha * a) * a0_inv;
        self.b1 = (-2.0 * cos_w) * a0_inv;
        self.b2 = (1.0 - alpha * a) * a0_inv;
        self.a0 = 1.0;
        self.a1 = (-2.0 * cos_w) * a0_inv;
        self.a2 = (1.0 - alpha / a) * a0_inv;
    }

    fn process(&mut self, input: f32) -> f32 {
        // Direct Form II Transposed
        let output = self.b0 * input + self.x1;
        self.x1 = self.b1 * input - self.a1 * output + self.x2;
        self.x2 = self.b2 * input - self.a2 * output;
        output
    }
}

/// 10-band graphic equalizer processor.
pub struct Equalizer {
    sample_rate: f32,
    enabled: bool,
    left_bands: [PeakingEq; 10],
    right_bands: [PeakingEq; 10],
    gains: [f32; 10],
}

impl Equalizer {
    pub fn new(sample_rate: f32) -> Self {
        let bands = || {
            let mut bands = [(); 10].map(|_| PeakingEq::new(sample_rate));
            for (i, band) in bands.iter_mut().enumerate() {
                band.set_parameters(EQ_BANDS[i] as f32, 0.0, 1.0);
            }
            bands
        };
        Self {
            sample_rate,
            enabled: false,
            left_bands: bands(),
            right_bands: bands(),
            gains: [0.0; 10],
        }
    }

    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.sample_rate = sample_rate;
        for bands in [&mut self.left_bands, &mut self.right_bands] {
            for (i, band) in bands.iter_mut().enumerate() {
                *band = PeakingEq::new(sample_rate);
                band.set_parameters(EQ_BANDS[i] as f32, self.gains[i], 1.0);
            }
        }
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
    }

    pub fn set_gains(&mut self, gains: [f32; 10]) {
        self.gains = normalize_eq_gains(&gains);
        for bands in [&mut self.left_bands, &mut self.right_bands] {
            for (i, band) in bands.iter_mut().enumerate() {
                band.set_parameters(EQ_BANDS[i] as f32, self.gains[i], 1.0);
            }
        }
    }

    pub fn set_gain(&mut self, band_index: usize, gain_db: f32) {
        if band_index < 10 {
            self.gains[band_index] = clamp_eq_gain(gain_db);
            for bands in [&mut self.left_bands, &mut self.right_bands] {
                bands[band_index].set_parameters(EQ_BANDS[band_index] as f32, self.gains[band_index], 1.0);
            }
        }
    }

    pub fn is_active(&self) -> bool {
        self.enabled && self.gains.iter().any(|g| g.abs() > 0.01)
    }

    pub fn process_stereo(&mut self, left: &mut [f32], right: &mut [f32]) {
        if !self.enabled || !self.is_active() {
            return;
        }
        for i in 0..left.len().min(right.len()) {
            left[i] = Self::process_channel(&mut self.left_bands, left[i]);
            right[i] = Self::process_channel(&mut self.right_bands, right[i]);
        }
    }

    pub fn process_mono(&mut self, input: f32) -> f32 {
        if !self.enabled || !self.is_active() {
            return input;
        }
        Self::process_channel(&mut self.left_bands, input)
    }

    fn process_channel(bands: &mut [PeakingEq; 10], input: f32) -> f32 {
        let mut sample = input;
        for band in bands.iter_mut() {
            sample = band.process(sample);
        }
        sample
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flat_eq_is_bypass() {
        let mut eq = Equalizer::new(44100.0);
        eq.set_enabled(true);
        eq.set_gains(FLAT_EQ.gains);
        let mut buf = [0.5f32; 1024];
        let mut buf_r = [0.5f32; 1024];
        eq.process_stereo(&mut buf, &mut buf_r);
        // Flat EQ should not change the signal (within float epsilon).
        for i in 0..buf.len() {
            assert!((buf[i] - 0.5).abs() < 1e-4);
        }
    }

    #[test]
    fn stereo_channels_do_not_share_filter_history() {
        let mut eq = Equalizer::new(44100.0);
        eq.set_enabled(true);
        eq.set_gain(5, 12.0);
        let mut left = [0.0; 512];
        left[0] = 0.5;
        let mut right = [0.0; 512];
        eq.process_stereo(&mut left, &mut right);
        assert!(left[1..].iter().any(|sample| sample.abs() > 0.00001));
        assert!(right.iter().all(|sample| *sample == 0.0));
    }

    #[test]
    fn sample_rate_changes_and_invalid_gains_are_bounded() {
        let mut eq = Equalizer::new(44100.0);
        eq.set_enabled(true);
        eq.set_gains([f32::NAN, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 99.0]);
        eq.set_sample_rate(16000.0);
        let mut left = [0.5; 256];
        let mut right = [-0.5; 256];
        eq.process_stereo(&mut left, &mut right);
        assert!(left.iter().all(|sample| (*sample - 0.5).abs() < 0.0001));
        assert!(right.iter().all(|sample| (*sample + 0.5).abs() < 0.0001));
    }

    #[test]
    fn gain_clamping() {
        assert_eq!(clamp_eq_gain(20.0), EQ_MAX_DB);
        assert_eq!(clamp_eq_gain(-20.0), EQ_MIN_DB);
        assert_eq!(clamp_eq_gain(-1.25), -1.0); // JavaScript Math.round ties toward +infinity
        assert_eq!(clamp_eq_gain(3.333), 3.5); // rounded to 0.5 step
    }
}
