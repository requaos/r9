//! Compute-only RK3588 NPU driver core (mainline Rocket-compatible).
//!
//! This module deliberately exposes only model, tensor, mapping, job and
//! fence operations.  It has no graphics or display surface; every allocation,
//! queue and ownership table is bounded and fails closed.

#![forbid(unsafe_code)]

pub mod rocket;

#[cfg(test)]
mod rocket_tests;
