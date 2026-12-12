//! Phase M.8 end-to-end host integration and verification suite for
//! ADR-008 Rev 2 live migration.
//!
//! The library is the deterministic Tier-0 harness that the four integration
//! suites in `tests/` drive:
//!
//! * [`cluster`] — `cpu01`/`cpu02` plus shared `fossil01` and `venti01`, with
//!   exact wire accounting for the `Treclaim(LIVE_SWAP)` path;
//! * [`proc_source`] / [`proc_wire`] — the multi-threaded `RFMEM` process and
//!   its canonical `R9DIRTY1`/`R9PSNAP1` streams;
//! * [`gpu`] / [`venus`] / [`gguf`] — `#G`, the `R9VENUS1` replay ring and the
//!   `r9-infer` weight CAS;
//! * [`microvm`] — the `#V` + r9SL microVM with VirtIO queue continuity.
//!
//! Every module is `#![forbid(unsafe_code)]`; nothing here patches a kernel
//! crate.  `README.md` maps each scenario to its Tier-1 QEMU and Tier-2
//! `minimega` analogue.

#![forbid(unsafe_code)]

pub mod cluster;
pub mod gguf;
pub mod gpu;
pub mod microvm;
pub mod proc_source;
pub mod proc_wire;
pub mod venus;
