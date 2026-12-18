//! `r9-git` — Pure-Rust Git for r9 over pure-Rust codecs.
//!
//! Pack data and indices are read through a bounded 64 KiB-paged LRU
//! `pread` reader ([`paged_pack`]); base packs are immutable and geometric
//! maintenance ([`geometric`]) never rewrites packs outside the absorb set.

#![forbid(unsafe_code)]

pub mod geometric;
pub mod paged_pack;
pub mod repo;

pub use geometric::{GeometricPlan, PackSummary, plan_geometric_repack};
pub use paged_pack::{CacheStats, PagedFile, PAGE_SIZE};
