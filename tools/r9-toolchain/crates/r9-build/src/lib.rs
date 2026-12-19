//! `r9-build`: compact, offline Cargo-compatible native build driver for r9.
//!
//! The crate has no external dependencies, forbids unsafe code, and never
//! touches the network.  It parses `Cargo.toml` manifests (workspace members,
//! path and vendored registry dependencies, features, profiles, lib/bin and
//! proc-macro targets), resolves a deterministic topological build order, and
//! drives `rustc` (with `rust-lld` for r9 targets) with BLAKE3 fingerprint
//! caching.
#![forbid(unsafe_code)]

pub mod archive;
pub mod blake3;
pub mod driver;
pub mod features;
pub mod graph;
pub mod manifest;
pub mod toml;

pub use driver::{BuildOptions, BuildReport, PlanRole, run};
pub use manifest::{Manifest, Workspace, WorkspaceLoad};
