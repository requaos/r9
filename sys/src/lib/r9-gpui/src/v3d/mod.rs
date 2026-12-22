//! Native Broadcom V3D 4.2 scene presenter.
//!
//! The presenter compiles [`Scene`](crate::scene::Scene) primitives into
//! V3D 4.2 BCL/RCL command lists and minimal pre-assembled QPU shaders,
//! using a safe [`V3dDevice`](presenter::V3dDevice) transport for BO
//! allocation, submissions, fences and scanout flips.

mod cl;
pub mod namespace;
mod qpu;
pub mod presenter;
