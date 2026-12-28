//! `migctl` — the operator and autonomic evacuation CLI.
//!
//! [`discovery`] reads the canonical `MeshBeacon` full-width descriptors under
//! `/n/dom/<dom>/services/cpu/mig/`, their `/srv/*.status` health files, and
//! the pinned fresh canonical CRL, and selects a healthy same-architecture
//! target with RAM headroom and full-width group admission. [`control`] turns
//! a plan into `/mnt/mig` control writes. [`cli`] is the argument parser.

#![forbid(unsafe_code)]

pub mod cli;
pub mod control;
pub mod discovery;

pub use cli::{Cli, Command, Options, parse, usage};
pub use control::{control_status, request_drain, request_migrate};
pub use discovery::{
    DrainPlan, Health, Peer, ProcessEntry, SelectorPolicy, drain_candidates, load_peers,
    load_verified_crl, parse_descriptor, parse_status, plan_drain, req_groups_hex,
    root_pin_from_ctl, scan_proc, select_target,
};
