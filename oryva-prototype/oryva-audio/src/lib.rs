//! # oryva-audio
//!
//! Phase 0 prototype of the Oryva audio engine: 10-band EQ, granular pitch
//! shifter, convolver reverb, limiter, seek and cross-track transitions.
//!
//! This is a *prototype* to prove the algorithms can be implemented in Rust
//! with numerically stable output. It is not yet wired to platform audio backends.
//!
//! The algorithms mirror `src/features/player/engine/equalizer.ts` and
//! `src/features/player/engine/pitchShifter.ts` so the output can be compared
//! sample-by-sample against the existing Web Audio implementation.

pub mod equalizer;
pub mod pitch_shifter;
pub mod reverb;
pub mod limiter;
pub mod engine;

pub use equalizer::*;
pub use pitch_shifter::*;
pub use reverb::*;
pub use limiter::*;
pub use engine::*;

pub mod rate;
pub use rate::{RateConfig, RateProcessor};
