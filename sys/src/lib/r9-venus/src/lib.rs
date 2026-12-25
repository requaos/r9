//! `r9-venus` — the userland `#G` VirtIO-GPU Venus (`capset 4`) transport.
//!
//! The crate speaks Plan r9's synthetic GPU device
//! (`/dev/gpu/{clone,<ctx>/{ctl,cmd,blob,fence}}`): [`GpuContext`]
//! allocates a context and batches a [`VenusCmdBuf`] command stream,
//! [`GpuBlob`] allocates host resources, and [`MappedBlob`] attaches a
//! host-mappable staging blob through the five-argument `segattach_fd`
//! ABI.  [`GpuTransport`] is the seam; [`FsGpuTransport`] is the real
//! file-backed form and host tests drive an in-memory implementation.
//!
//! Every module but the tests and `mapped` forbids unsafe code.
//! [`MappedBlob`] relies on the transport to keep mapped memory valid
//! and exclusive while exposing it as Rust slices.

#![cfg_attr(not(test), no_std)]
#![deny(unsafe_op_in_unsafe_fn)]

extern crate alloc;

pub mod blob;
pub mod context;
mod mapped;
pub mod protocol;
pub mod replay;
pub mod ringless;
pub mod transport;
pub mod wire;

pub use blob::{BLOB_ALIGN, BlobUsage, GpuBlob, MAX_BLOB_SIZE};
pub use context::{FENCE_WAIT_POLLS, FenceId, GpuContext, GpuResId, VenusError};
pub use mapped::MappedBlob;
pub use protocol::{Cs, ImageBarrier, MemoryProperties, ProtocolError, Reply, Shape, read_replies};
pub use replay::{
    BlobBinding, GpuResRemapTable, MAX_VENUS_REPLAY_BYTES, MigWireError, RejectVentiWeights,
    ReplayError, ReplayStats, VentiWeightResolver, VenusCmdKind, VenusReplayHeader,
    VenusReplayRecordHdr, VenusShadowLog,
};
pub use ringless::{MAX_LOAD, REPLY_BYTES, Ringless};
pub use transport::{CloneSession, FsGpuTransport, FsOps, GpuTransport, Handle, Node};
pub use wire::{
    BufferImageCopy, MAX_CMD_BUF, VENUS_CAPSET_ID, VenusCmdBuf, VenusCmdHeader, VkExtent2D,
    VkExtent3D, VkFormat, VkImageSubresourceLayers, VkOffset3D, VkRect2D,
};

#[cfg(test)]
mod protocol_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod wire_tests;
