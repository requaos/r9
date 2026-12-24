//! Native Arm Mali (Valhall G610 / Panthor CSF) scene presenter.
//!
//! The presenter compiles [`Scene`](crate::scene::Scene) primitives into
//! Mali-specific neutral pipeline descriptors and job words, using a safe
//! [`MaliDevice`](presenter::MaliDevice) transport for blob allocation, job
//! submission, fences and presentation. The Valhall shader ISA and CSF
//! command-stream lowering remain the kernel-side contract.
//!
//! Production status: the kernel-side `MaliDisplayBackend` is not published
//! yet and the `#G/mali` namespace exposes no display-release fence, so the
//! namespace display seam fails closed (`display/mode` reads return an error,
//! [`presenter::MaliWindowFactory`] availability returns `NoGpu`, and
//! `wait_display_release` returns an explicit unavailable error). Target reuse
//! requires that display release, never just a GPU completion fence. Mali
//! presentation remains disabled until a production `MaliDisplayBackend` with
//! release fences is published; the presenter and its test mocks are
//! host/packet contracts only, not evidence of physical Mali scanout.

pub mod namespace;
pub mod pipeline;
pub mod presenter;
