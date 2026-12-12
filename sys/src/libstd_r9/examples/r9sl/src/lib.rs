//! `r9sl` — the pure-Rust r9SL userspace virtual machine monitor core.
//!
//! The crate is the portable half of the r9SL VMM: it speaks the `#V`
//! (`/dev/vm`) client protocol, owns guest physical memory through a safe
//! [`mem::GuestMemory`] seam, loads Linux `bzImage`/`Image` kernels, and
//! emulates VirtIO-MMIO v2 devices over a byte-at-a-time MMIO bus.  No
//! module in the VMM core, the bus, the loaders or a device model contains
//! `unsafe`; hardware and kernel mappings stay behind safe traits.

#![forbid(unsafe_code)]

pub mod cli;
pub mod fdt;
pub mod loader;
pub mod mem;
pub mod mig;
pub mod mmio;
pub mod p9fs;
pub mod virtio;
pub mod vm_dev;
