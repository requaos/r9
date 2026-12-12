//! `audiomux` — the r9 Network-Unified Synchronized Audio engine
//! (`docs/r9-network-audio.md`).
//!
//! * [`stat`] is the 64-byte `AudioStatRecord` binary and text codec.
//! * [`ring`] is the fixed-capacity PCM jitter ring and wire conversion.
//! * [`sync`] is lead-delay planning, the PI clock-drift loop, the Hermite
//!   resampler and the multi-endpoint session.
//! * [`mixer`] sums independent `/dev/audio` clients.
//! * [`vfs`] serves `/dev/audio`, `/dev/audioctl` and `/dev/audiostat`
//!   over `r9-9p`.
//!
//! The crate is safe Rust throughout: no `unsafe`, no C audio backend.

#![forbid(unsafe_code)]

pub mod mixer;
pub mod ring;
pub mod stat;
pub mod sync;
pub mod vfs;

pub use mixer::Mixer;
pub use ring::{PcmFormat, PcmRing};
pub use stat::{AudioErr, AudioStatRecord, RECORD_LEN};
pub use sync::{
    AudioSink, ControlAction, EndpointLatency, EndpointLead, LeadPlan, MicroFade, PiController,
    Resampler, SimSink, SyncSession, plan_leads,
};
pub use vfs::{AudioServer, AudioVfs, decode_stat};
