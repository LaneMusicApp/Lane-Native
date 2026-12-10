//! # lane-core
//!
//! Shared Rust core for Lane: data models, queue/history/radio business logic,
//! and service contracts. Phase 0 prototype — reuses existing Rust modules
//! (`native/lane-queue`) and does not duplicate them.
//!
//! This crate is platform-agnostic: no audio, no UI, no OS-specific code.
//! Platform adapters live in `lane-platform`; audio lives in `lane-audio`.

pub use crate::models::*;
pub use crate::queue::*;
pub use crate::radio::*;
pub use crate::contracts::*;

pub mod models;
pub mod queue;
pub mod queue_policy;
pub mod radio;
pub mod contracts;
pub mod catalog;
pub mod client_track;
pub mod playback_queue;
pub mod player_state;
pub mod library;
pub mod mixes;
pub mod storage;
pub mod track_tags;

#[cfg(test)]
mod tests;
pub mod account;
