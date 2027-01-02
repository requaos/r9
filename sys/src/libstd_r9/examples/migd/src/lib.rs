//! `migd` — the userspace live-migration daemon (Phase M.5).
//!
//! The crate has four pieces: [`pager_stage`] stages sealed 4 KiB target
//! pages with overwrite coalescing and retiring-key drains, [`engine`] drives
//! the five-phase pre-copy/cutover state machine over the pluggable
//! [`engine::MigSource`] and [`engine::MigTarget`] traits, [`sim`] provides
//! the deterministic in-memory process and node used by the host tests and the
//! daemon, and [`vfs`] exports the `/mnt/mig` 9P2000 tree.
//!
//! The wire structures are `port::migration_wire` exactly — this crate never
//! restates a byte layout.

#![forbid(unsafe_code)]

pub mod certified;
pub mod domstate;
pub mod export_node;
pub mod engine;
pub mod os_backend;
pub mod pager_stage;
pub mod policy;
pub mod sim;
pub mod vfs;

pub use engine::{
    AbortOutcome, BeginRequest, DirtyHarvest, GpuPayload, MigError, MigSource, MigTarget,
    MigrationConfig, MigrationOutcome, ProcSnapshot, SessionState, SessionStatus, SourceStats,
    ThreadUreg, VmPayload, decode_snapshot_raw, encode_snapshot_raw, migrate, migrate_ticketed,
};
pub use pager_stage::{
    DS_PAGER_SLOTS, DsAeadPager, MAX_PAGES_PER_PACKET, MockAeadPager, PAGE_SIZE, PageSeal,
    PhysFrameId, SealedPageStager, SealedPageTicket, StageError, StagedSlotState,
};
pub use policy::{ConvergenceTracker, DirtyPageRun, PreCopyDecision, coalesce_dirty_runs};
pub use port::migration_wire;
