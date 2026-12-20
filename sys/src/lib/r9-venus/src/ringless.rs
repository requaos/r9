//! A Venus client without a ring (plan 14-02, T7).
//!
//! A batch is one submission: a [`Cs`]'s bytes go to `<ctx>/cmd` and are
//! emitted, and the kernel answers when the host has run them.  The
//! batch's first command names the reply stream — a blob of the host's
//! own shared memory (`alloc … mappable`: `blob_id` 0), which this client
//! allocates at [`Ringless::open`] — and the replies come back through the
//! kernel's `load` on the blob node.  A frame's pixels do the same: the
//! stream copies them into a `VkDeviceMemory` it allocated host-visible,
//! the kernel exports that memory as a blob ([`Ringless::export_memory`]),
//! and the bytes are read with [`Ringless::load`] or drawn into the scanout
//! with [`Ringless::blit`].
//!
//! What the kernel's answer says needs the kernel's context-fenced
//! submission (the Venus `SUBMIT_3D` asks the host for a fence, which the
//! render server retires once the context's thread has run the stream):
//! the host has *executed* the batch's Vulkan calls.  It does not say the
//! GPU has finished the work they queued: a batch that needs that before
//! it is read carries its own wait in the same submission (`vkQueueSubmit`
//! with the fence, then `vkWaitForFences`).  Without the fence the device
//! is answered when the host has forwarded the stream and before any of it
//! has run — the reply blob then holds the previous batch's replies, or
//! zeros.

#![forbid(unsafe_code)]

use alloc::borrow::ToOwned;
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::Cell;

use crate::blob::{BlobUsage, GpuBlob};
use crate::context::{GpuContext, GpuResId, VenusError};
use crate::protocol::{Cs, Reply, read_replies};
use crate::transport::GpuTransport;

/// The most one `load` on the blob node carries (the kernel's cap).
pub const MAX_LOAD: usize = 64 * 1024;

/// The reply stream's room in its blob.
pub const REPLY_BYTES: usize = 64 * 1024;

/// The context, its reply blob and the id numbering.
pub struct Ringless<T: GpuTransport> {
    pub ctx: Arc<GpuContext<T>>,
    pub reply_resource: GpuResId,
    /// The reply blob, held so it lives as long as the client.
    _reply_blob: GpuBlob<T>,
    next_object: Cell<u64>,
}

impl<T: GpuTransport> Ringless<T> {
    /// Open the context and its reply blob.
    pub fn open(transport: T) -> Result<Self, VenusError> {
        let ctx = GpuContext::open(transport)?;
        let reply_blob = GpuBlob::alloc(&ctx, REPLY_BYTES, BlobUsage::HostMappableStaging)?;
        let reply_resource = reply_blob.gpu_res_id;
        Ok(Ringless { ctx, reply_resource, _reply_blob: reply_blob, next_object: Cell::new(1) })
    }

    /// The next object id: nonzero, and never repeated while this client
    /// lives.  A memory's id is also the number the kernel's `export` names
    /// it by, so the numbering stays well inside 32 bits.
    pub fn new_object(&self) -> u64 {
        let id = self.next_object.get();
        self.next_object.set(id + 1);
        id
    }

    /// Begin a batch: its replies go to the reply blob, from its start.
    pub fn batch(&self) -> Cs {
        let mut cs = Cs::new();
        cs.set_reply_stream(self.reply_resource, 0, REPLY_BYTES as u64);
        cs
    }

    /// Send a batch and read its replies, in the batch's order.
    pub fn submit(&self, cs: &Cs) -> Result<Vec<Reply>, VenusError> {
        let bytes = cs.as_bytes().map_err(VenusError::Protocol)?;
        self.ctx.submit_whole(bytes)?;
        let mut replies = vec![0u8; cs.reply_len()];
        self.load(self.reply_resource, 0, &mut replies)?;
        read_replies(cs, &replies).map_err(VenusError::Protocol)
    }

    /// `alloc <memory id> <size> export`: a host-visible `VkDeviceMemory`
    /// the stream allocated, as a blob the kernel maps and reads.
    pub fn export_memory(&self, memory: u64, size: u64) -> Result<GpuResId, VenusError> {
        let id = u32::try_from(memory).map_err(|_| VenusError::OutOfBounds)?;
        let line = self.blob_line(format!("alloc {id} {size} export\n").as_bytes())?;
        Ok(parse_alloc(&line, id)?.0)
    }

    /// `load <resource> <at> <len>`: bytes of a mapped blob the context
    /// owns, as they are.
    pub fn load(&self, resource: GpuResId, at: u64, out: &mut [u8]) -> Result<(), VenusError> {
        let mut done = 0;
        while done < out.len() {
            let len = (out.len() - done).min(MAX_LOAD);
            let request = format!("load {resource} {} {len}\n", at + done as u64);
            {
                let mut transport = self.ctx.transport().borrow_mut();
                let n = transport.write(self.ctx.blob_fd(), request.as_bytes())?;
                if n != request.len() {
                    return Err(VenusError::WriteFailed(n as i32));
                }
            }
            self.read_blob(&mut out[done..done + len])?;
            done += len;
        }
        Ok(())
    }

    /// Draw a rectangle of a mapped blob into the 2D scanout, at a point of
    /// it: the readback of a frame the stream copied into the blob.
    pub fn blit(
        &self,
        blob: GpuResId,
        src: (u32, u32, u32, u32),
        scanout: (u32, u32),
        stride: u32,
    ) -> Result<(), VenusError> {
        self.ctx.blit(blob, src, scanout, stride)
    }

    /// `free <resource>`: the blob leaves, and its aperture range with it.
    pub fn free(&self, resource: GpuResId) -> Result<(), VenusError> {
        let request = format!("free {resource}\n");
        let mut transport = self.ctx.transport().borrow_mut();
        let n = transport.write(self.ctx.blob_fd(), request.as_bytes())?;
        if n != request.len() {
            return Err(VenusError::WriteFailed(n as i32));
        }
        Ok(())
    }

    /// One line asked of the blob node and its one line of answer.
    fn blob_line(&self, request: &[u8]) -> Result<String, VenusError> {
        {
            let mut transport = self.ctx.transport().borrow_mut();
            let n = transport.write(self.ctx.blob_fd(), request)?;
            if n != request.len() {
                return Err(VenusError::WriteFailed(n as i32));
            }
        }
        let mut line = [0u8; 96];
        let mut len = 0;
        while len < line.len() {
            let n = {
                let mut transport = self.ctx.transport().borrow_mut();
                transport.read(self.ctx.blob_fd(), &mut line[len..])?
            };
            if n == 0 || line[len..len + n].contains(&b'\n') {
                len += n;
                break;
            }
            len += n;
        }
        let text = core::str::from_utf8(&line[..len]).map_err(|_| VenusError::BlobAllocFailed)?;
        Ok(text.trim_end().to_owned())
    }

    /// The whole of a reply the blob node holds: `out` is its length.
    fn read_blob(&self, out: &mut [u8]) -> Result<(), VenusError> {
        let mut done = 0;
        while done < out.len() {
            let n = {
                let mut transport = self.ctx.transport().borrow_mut();
                transport.read(self.ctx.blob_fd(), &mut out[done..])?
            };
            if n == 0 {
                return Err(VenusError::ReadFailed(0));
            }
            done += n;
        }
        Ok(())
    }
}

/// The blob node's answer to an alloc: `resource size slot`.
fn parse_alloc(line: &str, slot: u32) -> Result<(GpuResId, usize), VenusError> {
    let mut words = line.split_ascii_whitespace();
    let resource = words
        .next()
        .and_then(|w| w.parse::<u32>().ok())
        .filter(|r| *r != 0)
        .ok_or(VenusError::BlobAllocFailed)?;
    let size =
        words.next().and_then(|w| w.parse::<usize>().ok()).ok_or(VenusError::BlobAllocFailed)?;
    if words.next().and_then(|w| w.parse::<u32>().ok()) != Some(slot) {
        return Err(VenusError::BlobAllocFailed);
    }
    Ok((resource, size))
}
