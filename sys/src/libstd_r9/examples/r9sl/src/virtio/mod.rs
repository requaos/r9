//! VirtIO device models and the split-virtqueue machinery they share.
//!
//! [`VirtioDevice`] is the device-side seam; [`crate::mmio::VirtioMmio`]
//! owns its register bank and queues.  Every model is `forbid(unsafe)`
//! and sees guest memory only through [`crate::mem::GuestMemory`].

use std::fmt;

use r9_draw::{KeyEvent, MouseEvent};

use crate::mem::{GuestMemory, MemError};

pub mod blk;
pub mod console;
pub mod gpu;
pub mod input;
pub mod net;
pub mod p9;
pub mod queue;

pub use blk::{Blk, BlockBackend, FileBlock, MemBlock};
pub use console::{Console, ConsoleBackend, FileConsole, VecConsole};
pub use gpu::{Gpu, NullForwarder, VenusForwarder, VenusTransportForwarder};
pub use input::{Input, InputEvent};
pub use net::{Net, NetBackend, VecNet};
pub use p9::{P9, P9Backend, ServeP9Backend};
pub use queue::{Chain, Descriptor, QueueIndices, VirtQueue};

/// A host input event handed to a device model.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HostInput {
    Key(KeyEvent),
    Mouse(MouseEvent),
}

/// Every refusal a device or the MMIO bus reports.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum VirtioError {
    Unmapped { gpa: u64, size: u8 },
    Unaligned { gpa: u64, size: u8 },
    BadAccess { gpa: u64, size: u8 },
    MalformedQueue,
    BadDescriptor,
    TooLarge { len: u64, max: usize },
    Unsupported,
    Backend(String),
    Guest(MemError),
}

impl fmt::Display for VirtioError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VirtioError::Unmapped { gpa, size } => {
                write!(f, "virtio: no device at {gpa:#x} ({size} bytes)")
            }
            VirtioError::Unaligned { gpa, size } => {
                write!(f, "virtio: unaligned {size}-byte access at {gpa:#x}")
            }
            VirtioError::BadAccess { gpa, size } => {
                write!(f, "virtio: bad register access at {gpa:#x} ({size} bytes)")
            }
            VirtioError::MalformedQueue => f.write_str("virtio: malformed queue state"),
            VirtioError::BadDescriptor => f.write_str("virtio: malformed descriptor chain"),
            VirtioError::TooLarge { len, max } => {
                write!(f, "virtio: chain is {len} bytes, the limit is {max}")
            }
            VirtioError::Unsupported => f.write_str("virtio: request is not supported"),
            VirtioError::Backend(e) => write!(f, "virtio: backend: {e}"),
            VirtioError::Guest(e) => write!(f, "virtio: guest memory: {e}"),
        }
    }
}

impl std::error::Error for VirtioError {}

impl From<MemError> for VirtioError {
    fn from(value: MemError) -> Self {
        VirtioError::Guest(value)
    }
}

/// The device side of the transport.
pub trait VirtioDevice {
    /// The VirtIO device id (`1` net, `2` block, `3` console, `9` 9P,
    /// `16` GPU, `18` input).
    fn device_id(&self) -> u32;

    fn device_name(&self) -> &'static str;

    /// The 64-bit feature set; bit 32 (`VIRTIO_F_VERSION_1`) is always
    /// offered by the transport.
    fn features(&self) -> u64 {
        1u64 << 32
    }

    fn num_queues(&self) -> u16;

    fn queue_max(&self, _queue: u16) -> u16 {
        queue::QUEUE_MAX_SIZE
    }

    fn config_len(&self) -> usize {
        0
    }

    fn read_config(&self, offset: usize, out: &mut [u8]) -> Result<(), VirtioError> {
        if offset.checked_add(out.len()).is_some_and(|end| end <= self.config_len()) {
            out.fill(0);
            Ok(())
        } else {
            Err(VirtioError::BadAccess { gpa: offset as u64, size: out.len() as u8 })
        }
    }

    fn write_config(&mut self, _offset: usize, _data: &[u8]) -> Result<(), VirtioError> {
        Err(VirtioError::Unsupported)
    }

    fn reset(&mut self) {}

    /// Consume every available chain on `queue`.
    fn handle_queue(
        &mut self,
        queue: u16,
        q: &mut VirtQueue,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError>;

    /// Host bytes for the receive side (console RX).
    fn inject(&mut self, _data: &[u8]) -> Result<(), VirtioError> {
        Err(VirtioError::Unsupported)
    }

    /// Host input for the input model.
    fn host_input(&mut self, _input: &HostInput) -> Result<(), VirtioError> {
        Err(VirtioError::Unsupported)
    }

    /// The queue a host injection should kick, if any.
    fn rx_queue(&self) -> Option<u16> {
        None
    }
}
