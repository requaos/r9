//! `migctl` — the operator and autonomic evacuation CLI.
//!
//! [`discovery`] reads the `MeshBeaconV1` descriptors under
//! `/n/dom/<dom>/services/cpu/mig/`, their `/srv/*.status` health files and
//! `revoked.roar`, and selects a healthy same-architecture target with RAM
//! headroom and group capability.  [`control`] turns a plan into `/mnt/mig`
//! control writes.  [`cli`] is the argument parser.

#![forbid(unsafe_code)]

pub mod cli;
pub mod control;
pub mod discovery;

pub use cli::{Cli, Command, Options, parse, usage};
pub use control::{control_status, request_drain, request_migrate};
pub use discovery::{
    DrainPlan, Health, Peer, ProcessEntry, SelectorPolicy, drain_candidates, load_peers,
    parse_descriptor, parse_status, plan_drain, read_revoked_serials, scan_proc, select_target,
};
