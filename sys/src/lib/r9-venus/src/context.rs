//! Venus context lifecycle, command submission and fence waits.
//!
//! Opening `/dev/gpu/clone` allocates the kernel context; the context
//! then holds `<ctx>/ctl`, `<ctx>/cmd`, `<ctx>/blob` and `<ctx>/fence`.
//! Command bytes queue in a bounded 64 KiB buffer; `emit` asks the kernel
//! to stamp and submit them with the next monotonic fence, and `wait`
//! drives the fence to retirement.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use core::fmt;

use crate::BlobUsage;
use crate::protocol::ProtocolError;
use crate::transport::{GpuTransport, Handle, Node};
use crate::wire::{MAX_CMD_BUF, validate_stream};

/// A 32-bit VirtIO-GPU host resource handle.
pub type GpuResId = u32;
/// A 64-bit monotonic `#G` fence sequence identifier.
pub type FenceId = u64;

/// Every refusal the userland transport reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VenusError {
    OpenFailed(i32),
    ReadFailed(i32),
    WriteFailed(i32),
    MalformedContextId,
    FenceTimeout,
    BlobAllocFailed,
    SegmentMapFailed,
    InvalidHeader,
    OutOfBounds,
    Unsupported,
    /// The wire protocol's writer or reader refused: a stream over its
    /// bound, or a reply that is not the one the command asked for.
    Protocol(ProtocolError),
}

impl fmt::Display for VenusError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VenusError::OpenFailed(e) => write!(f, "r9-venus: open failed ({e})"),
            VenusError::ReadFailed(e) => write!(f, "r9-venus: read failed ({e})"),
            VenusError::WriteFailed(e) => write!(f, "r9-venus: write failed ({e})"),
            VenusError::MalformedContextId => f.write_str("r9-venus: malformed context id"),
            VenusError::FenceTimeout => f.write_str("r9-venus: fence did not retire"),
            VenusError::BlobAllocFailed => f.write_str("r9-venus: blob allocation failed"),
            VenusError::SegmentMapFailed => f.write_str("r9-venus: blob mapping failed"),
            VenusError::InvalidHeader => f.write_str("r9-venus: invalid command header"),
            VenusError::OutOfBounds => f.write_str("r9-venus: out of bounds"),
            VenusError::Unsupported => f.write_str("r9-venus: unsupported request"),
            VenusError::Protocol(e) => write!(f, "r9-venus: {e}"),
        }
    }
}

/// How many times `wait_fence` polls the kernel before refusing.  The
/// kernel side blocks on a real fence; the host mock retires on demand.
pub const FENCE_WAIT_POLLS: usize = 1024;

/// A Venus context.
pub struct GpuContext<T: GpuTransport> {
    pub ctx_id: u32,
    clone: Handle,
    ctl: Handle,
    cmd: Handle,
    blob: Handle,
    fence: Handle,
    transport: RefCell<T>,
    next_obj_id: Cell<u64>,
    next_blob_slot: Cell<u32>,
    cmd_ring: RefCell<Vec<u8>>,
}

impl<T: GpuTransport> GpuContext<T> {
    /// Allocate a kernel context and open its four nodes.
    pub fn open(transport: T) -> Result<Arc<Self>, VenusError> {
        let mut transport = transport;
        let session = transport.open_clone()?;
        let ctl = match transport.open_node(session.ctx_id, Node::Ctl) {
            Ok(handle) => handle,
            Err(e) => {
                transport.close(session.handle);
                return Err(e);
            }
        };
        let cmd = match transport.open_node(session.ctx_id, Node::Cmd) {
            Ok(handle) => handle,
            Err(e) => {
                transport.close(ctl);
                transport.close(session.handle);
                return Err(e);
            }
        };
        let blob = match transport.open_node(session.ctx_id, Node::Blob) {
            Ok(handle) => handle,
            Err(e) => {
                transport.close(cmd);
                transport.close(ctl);
                transport.close(session.handle);
                return Err(e);
            }
        };
        let fence = match transport.open_node(session.ctx_id, Node::Fence) {
            Ok(handle) => handle,
            Err(e) => {
                transport.close(blob);
                transport.close(cmd);
                transport.close(ctl);
                transport.close(session.handle);
                return Err(e);
            }
        };
        let this = Arc::new(Self {
            ctx_id: session.ctx_id,
            clone: session.handle,
            ctl,
            cmd,
            blob,
            fence,
            transport: RefCell::new(transport),
            next_obj_id: Cell::new(100),
            next_blob_slot: Cell::new(1),
            cmd_ring: RefCell::new(Vec::with_capacity(MAX_CMD_BUF)),
        });
        this.write_ctl(b"init capset=venus\n")?;
        Ok(this)
    }

    pub fn ctl_fd(&self) -> Handle {
        self.ctl
    }

    pub(crate) fn blob_fd(&self) -> Handle {
        self.blob
    }

    pub(crate) fn transport(&self) -> &RefCell<T> {
        &self.transport
    }

    /// A monotonically unique Venus object id.
    pub fn alloc_venus_object_id(&self) -> u64 {
        let id = self.next_obj_id.get();
        self.next_obj_id.set(id.wrapping_add(1).max(100));
        id
    }

    pub(crate) fn alloc_blob_slot_id(&self) -> u32 {
        let id = self.next_blob_slot.get();
        self.next_blob_slot.set(id.wrapping_add(1).max(1));
        id
    }

    fn write_ctl(&self, bytes: &[u8]) -> Result<(), VenusError> {
        let mut transport = self.transport.borrow_mut();
        let n = transport.write(self.ctl, bytes)?;
        if n != bytes.len() {
            return Err(VenusError::WriteFailed(n as i32));
        }
        Ok(())
    }

    fn write_fence(&self, bytes: &[u8]) -> Result<(), VenusError> {
        let mut transport = self.transport.borrow_mut();
        let n = transport.write(self.fence, bytes)?;
        if n != bytes.len() {
            return Err(VenusError::WriteFailed(n as i32));
        }
        Ok(())
    }

    fn read_fence(&self) -> Result<(FenceId, FenceId), VenusError> {
        let mut buf = [0u8; 64];
        let mut transport = self.transport.borrow_mut();
        let n = transport.read(self.fence, &mut buf)?;
        if n > buf.len() {
            return Err(VenusError::FenceTimeout);
        }
        let text = core::str::from_utf8(&buf[..n]).map_err(|_| VenusError::FenceTimeout)?;
        let mut words = text.split_ascii_whitespace();
        let completed =
            words.next().and_then(|w| w.parse().ok()).ok_or(VenusError::FenceTimeout)?;
        let last = words.next().and_then(|w| w.parse().ok()).ok_or(VenusError::FenceTimeout)?;
        Ok((completed, last))
    }

    /// Queue an encoded Venus command stream.
    pub fn submit_bytes(&self, encoded: &[u8]) -> Result<(), VenusError> {
        validate_stream(encoded)?;
        let mut ring = self.cmd_ring.borrow_mut();
        if ring.len() + encoded.len() > MAX_CMD_BUF && !ring.is_empty() {
            self.flush_commands_locked(&mut ring)?;
        }
        if encoded.len() > MAX_CMD_BUF {
            return Err(VenusError::OutOfBounds);
        }
        ring.extend_from_slice(encoded);
        Ok(())
    }

    /// Queue a replayed creation packet.  Replay trusts the recorded bytes
    /// (they came from this process's own creation ring), so the known-command
    /// envelope check is intentionally skipped; the kernel still bounds and
    /// aligns every submission.
    pub fn submit_replay_bytes(&self, encoded: &[u8]) -> Result<(), VenusError> {
        if encoded.is_empty() || encoded.len() > MAX_CMD_BUF || !encoded.len().is_multiple_of(4) {
            return Err(VenusError::OutOfBounds);
        }
        let mut ring = self.cmd_ring.borrow_mut();
        if ring.len() + encoded.len() > MAX_CMD_BUF && !ring.is_empty() {
            self.flush_commands_locked(&mut ring)?;
        }
        ring.extend_from_slice(encoded);
        Ok(())
    }

    fn flush_commands_locked(&self, ring: &mut Vec<u8>) -> Result<(), VenusError> {
        if ring.is_empty() {
            return Ok(());
        }
        let mut transport = self.transport.borrow_mut();
        let n = transport.write(self.cmd, ring)?;
        if n != ring.len() {
            return Err(VenusError::WriteFailed(n as i32));
        }
        ring.clear();
        Ok(())
    }

    /// Write one whole submission to `<ctx>/cmd`, its bytes as they are,
    /// and emit it: the kernel answers when the device has taken the whole
    /// submission.  Nothing of [`wire`](crate::wire)'s envelope is checked
    /// — a stream of the wire protocol is its own justification (it is
    /// [`protocol`](crate::protocol)'s to write).
    pub fn submit_whole(&self, submission: &[u8]) -> Result<FenceId, VenusError> {
        if submission.is_empty()
            || submission.len() > MAX_CMD_BUF
            || !submission.len().is_multiple_of(4)
        {
            return Err(VenusError::OutOfBounds);
        }
        {
            let mut transport = self.transport.borrow_mut();
            let n = transport.write(self.cmd, submission)?;
            if n != submission.len() {
                return Err(VenusError::WriteFailed(n as i32));
            }
        }
        self.write_fence(b"emit\n")?;
        let (_, last) = self.read_fence()?;
        Ok(last)
    }
    pub fn flush_commands(&self) -> Result<(), VenusError> {
        let mut ring = self.cmd_ring.borrow_mut();
        self.flush_commands_locked(&mut ring)
    }

    /// Submit the queued stream and return the kernel-assigned fence.
    pub fn flush_and_signal_fence(&self) -> Result<FenceId, VenusError> {
        self.flush_commands()?;
        self.write_fence(b"emit\n")?;
        let (_, last) = self.read_fence()?;
        Ok(last)
    }

    /// Drive a fence to retirement (bounded polling; the kernel blocks).
    pub fn wait_fence(&self, target: FenceId) -> Result<(), VenusError> {
        for _ in 0..FENCE_WAIT_POLLS {
            self.write_fence(format!("wait {target}\n").as_bytes())?;
            let (completed, last) = self.read_fence()?;
            if completed >= target {
                return Ok(());
            }
            if last < target {
                return Err(VenusError::FenceTimeout);
            }
        }
        Err(VenusError::FenceTimeout)
    }

    /// Draw a rectangle of a mapped blob the context owns into the 2D
    /// scanout (`ctl: blit <blob> <x> <y> <w> <h> <scanout-x> <scanout-y>
    /// <stride>`) — the readback a Venus stream's copy leaves for it.  The
    /// blob's bytes are the arch's own scanout format.
    pub fn blit(
        &self,
        blob: GpuResId,
        src: (u32, u32, u32, u32),
        scanout: (u32, u32),
        stride: u32,
    ) -> Result<(), VenusError> {
        let text = format!(
            "blit {} {} {} {} {} {} {} {}\n",
            blob, src.0, src.1, src.2, src.3, scanout.0, scanout.1, stride
        );
        self.write_ctl(text.as_bytes())
    }

    /// Freeze the context for migration (`ctl: freeze`); new submissions
    /// are refused until [`thaw`](Self::thaw).
    pub fn freeze(&self) -> Result<(), VenusError> {
        self.write_ctl(b"freeze\n")
    }

    /// Resume submissions (`ctl: thaw`).
    pub fn thaw(&self) -> Result<(), VenusError> {
        self.write_ctl(b"thaw\n")
    }

    /// Tag an immutable Venti-backed weight blob by its 32-byte BLAKE3 score.
    pub fn tag_venti_score(&self, res_id: GpuResId, score: &[u8; 32]) -> Result<(), VenusError> {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut text = format!("tagventi {res_id} ");
        for &byte in score {
            text.push(HEX[(byte >> 4) as usize] as char);
            text.push(HEX[(byte & 0xF) as usize] as char);
        }
        text.push('\n');
        self.write_ctl(text.as_bytes())
    }

    /// Bind a scanout blob to a `rio` window (`ExternalVenusSurface`).
    pub fn bind_wsys_surface(
        &self,
        res_id: GpuResId,
        wsys_surface_id: u32,
    ) -> Result<(), VenusError> {
        let text = format!("bindwsys {res_id} {wsys_surface_id}\n");
        self.write_ctl(text.as_bytes())
    }

    /// Install one destination `old -> new` resource translation.
    pub fn install_remap(
        &self,
        old_res_id: GpuResId,
        new_res_id: GpuResId,
    ) -> Result<(), VenusError> {
        let text = format!("remap {old_res_id} {new_res_id}\n");
        self.write_ctl(text.as_bytes())
    }

    /// Seed the destination fence watermark (`ctl: setfence`).
    pub fn set_next_fence(&self, next_fence: FenceId) -> Result<(), VenusError> {
        let text = format!("setfence {next_fence}\n");
        self.write_ctl(text.as_bytes())
    }

    /// Allocate one blob through `<ctx>/blob`; the reply is
    /// `gpu_res_id size slot`.
    pub(crate) fn alloc_blob_reply(
        &self,
        slot: u32,
        size: usize,
        usage: BlobUsage,
    ) -> Result<(GpuResId, usize), VenusError> {
        let request = format!("alloc {slot} {size} {}\n", usage.mode_name());
        {
            let mut transport = self.transport.borrow_mut();
            let n = transport.write(self.blob, request.as_bytes())?;
            if n != request.len() {
                return Err(VenusError::BlobAllocFailed);
            }
        }
        let mut reply = [0u8; 64];
        let n = {
            let mut transport = self.transport.borrow_mut();
            transport.read(self.blob, &mut reply).map_err(|_| VenusError::BlobAllocFailed)?
        };
        if n > reply.len() {
            return Err(VenusError::BlobAllocFailed);
        }
        let text = core::str::from_utf8(&reply[..n]).map_err(|_| VenusError::BlobAllocFailed)?;
        let mut words = text.split_ascii_whitespace();
        let resource =
            words.next().and_then(|w| w.parse::<u32>().ok()).ok_or(VenusError::BlobAllocFailed)?;
        if resource == 0 {
            return Err(VenusError::BlobAllocFailed);
        }
        let size = words
            .next()
            .and_then(|w| w.parse::<usize>().ok())
            .ok_or(VenusError::BlobAllocFailed)?;
        if let Some(reply_slot) = words.next()
            && reply_slot.parse::<u32>().ok() != Some(slot)
        {
            let _ = self.free_blob_reply(resource);
            return Err(VenusError::BlobAllocFailed);
        }
        Ok((resource, size))
    }

    pub(crate) fn free_blob_reply(&self, resource: GpuResId) -> Result<(), VenusError> {
        let request = format!("free {resource}\n");
        let mut transport = self.transport.borrow_mut();
        let n = transport.write(self.blob, request.as_bytes())?;
        if n != request.len() {
            return Err(VenusError::BlobAllocFailed);
        }
        Ok(())
    }
}

impl<T: GpuTransport> Drop for GpuContext<T> {
    fn drop(&mut self) {
        let _ = self.write_ctl(b"close\n");
        let mut transport = self.transport.borrow_mut();
        transport.close(self.fence);
        transport.close(self.blob);
        transport.close(self.cmd);
        transport.close(self.ctl);
        transport.close(self.clone);
    }
}
