//! Peak limiter, mirroring `pitchShifter.ts` waveshaper:
//! input range 4×, knee at 0.9, ceiling 0.99, exponential curve beyond knee.

/// Soft-clip limiter based on the waveshaper curve from pitchShifter.ts.
pub struct Limiter {
    // Precomputed waveshaper curve (4097 points, matching EQ_LIMITER_CURVE_SIZE)
    curve: Vec<f32>,
    input_range: f32,
}

const CURVE_SIZE: usize = 4097;

impl Limiter {
    pub fn new() -> Self {
        let input_range = 4.0f32;
        let knee = 0.9f32;
        let ceiling = 0.99f32;
        let headroom = ceiling - knee;

        let mut curve = vec![0.0f32; CURVE_SIZE];
        for i in 0..CURVE_SIZE {
            let sample = (2.0 * i as f32 / (CURVE_SIZE - 1) as f32 - 1.0) * input_range;
            let magnitude = sample.abs();
            curve[i] = if magnitude <= knee {
                sample
            } else {
                sample.signum() * (knee - headroom * (-((magnitude - knee) / headroom)).exp_m1())
            };
        }

        Self {
            curve,
            input_range,
        }
    }

    /// Apply the waveshaper to a mono sample, interpolating between curve
    /// points so the low-level path stays transparent.
    pub fn process(&self, input: f32) -> f32 {
        // Map input [-input_range, input_range] to curve index [0, CURVE_SIZE-1]
        let scaled = (input / self.input_range + 1.0) * 0.5;
        let position = (scaled * (CURVE_SIZE - 1) as f32).clamp(0.0, (CURVE_SIZE - 1) as f32);
        let idx = position.floor() as usize;
        let fraction = position - idx as f32;
        let a = self.curve[idx];
        let b = self.curve[(idx + 1).min(CURVE_SIZE - 1)];
        a + (b - a) * fraction
    }

    /// Process stereo frame.
    pub fn process_stereo(&self, left: f32, right: f32) -> (f32, f32) {
        (self.process(left), self.process(right))
    }
}

impl Default for Limiter {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limiter_clips_peaks() {
        let lim = Limiter::new();
        // Small signal passes unchanged (within knee)
        assert!((lim.process(0.1) - 0.1).abs() < 0.01);
        // Large signal is limited below ceiling
        let out = lim.process(4.0);
        assert!(out <= 0.99 + 0.01);
        assert!(out >= -0.99 - 0.01);
    }

    #[test]
    fn matches_electron_soft_knee_and_is_monotonic() {
        let lim = Limiter::new();
        let mut previous = lim.process(0.0);
        for i in 1..=4000 {
            let input = i as f32 / 1000.0;
            let expected = if input <= 0.9 { input } else {
                0.9 - 0.09 * (-(input - 0.9) / 0.09).exp_m1()
            };
            let output = lim.process(input);
            assert!((output - expected).abs() < 0.0001);
            assert!(output + 0.000001 >= previous);
            assert!((lim.process(-input) + output).abs() < 0.0001);
            previous = output;
        }
    }

    #[test]
    fn output_is_bounded() {
        let lim = Limiter::new();
        for i in -1000..1001 {
            let x = i as f32 / 100.0;
            let y = lim.process(x);
            assert!(y.is_finite());
            assert!(y.abs() <= 0.99 + 0.01);
        }
    }
}
