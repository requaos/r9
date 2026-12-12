//! `cpusrv`'s pure core: Phase 1 bootstrap, `/mnt/cpu` clone state,
//! generation-1 cutover, and the isolated child script.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod bootstrap_srv;
pub mod cpu_handler;
pub mod cpu_vfs;
pub mod gen1_bridge;
pub mod namespace_spawn;
pub mod sealed_session;
