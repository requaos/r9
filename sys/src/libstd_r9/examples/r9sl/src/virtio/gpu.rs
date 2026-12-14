//! `virtio-gpu` (device id 16): the control queue, with Venus streams
//! forwarded to a [`VenusForwarder`].
//!
//! [`VenusTransportForwarder`] is the real adapter: it opens a
//! `r9-venus` [`GpuContext`] and submits each `SUBMIT_3D` command
//! stream through the host `#G` transport.  Cursor updates are drained
//! without a model because r9SL draws the host cursor itself.

use std::sync::Arc;

use r9_venus::{GpuContext, GpuTransport, VenusError};

use crate::mem::GuestMemory;
use crate::virtio::{VirtQueue, VirtioDevice, VirtioError};

pub const VIRTIO_ID_GPU: u32 = 16;
pub const VIRTIO_GPU_F_VIRGL: u64 = 1 << 0;
pub const VIRTIO_GPU_CMD_GET_DISPLAY_INFO: u32 = 0x0100;
pub const VIRTIO_GPU_CMD_SUBMIT_3D: u32 = 0x0207;
pub const VIRTIO_GPU_RESP_OK_NODATA: u32 = 0x1100;
pub const VIRTIO_GPU_RESP_OK_DISPLAY_INFO: u32 = 0x1101;
pub const VIRTIO_GPU_RESP_ERR_UNSPEC: u32 = 0x1200;
pub const CONTROL_QUEUE: u16 = 0;
pub const CURSOR_QUEUE: u16 = 1;
const HEADER_LEN: usize = 24;
const MAX_SUBMIT: usize = 1 << 20;

/// Where guest Venus command streams are executed.
pub trait VenusForwarder {
    fn submit(&mut self, ctx_id: u32, commands: &[u8]) -> Result<(), VirtioError>;
}

/// A forwarder for a run without graphics.
#[derive(Clone, Copy, Debug, Default)]
pub struct NullForwarder;

impl VenusForwarder for NullForwarder {
    fn submit(&mut self, _ctx_id: u32, _commands: &[u8]) -> Result<(), VirtioError> {
        Err(VirtioError::Unsupported)
    }
}

/// The real `#G` adapter: one Venus context, opened on first use.
pub struct VenusTransportForwarder<T: GpuTransport> {
    transport: Option<T>,
    context: Option<Arc<GpuContext<T>>>,
}

impl<T: GpuTransport> VenusTransportForwarder<T> {
    pub fn new(transport: T) -> Self {
        Self { transport: Some(transport), context: None }
    }

    pub fn context(&self) -> Option<&Arc<GpuContext<T>>> {
        self.context.as_ref()
    }
}

impl<T: GpuTransport> VenusForwarder for VenusTransportForwarder<T> {
    fn submit(&mut self, _ctx_id: u32, commands: &[u8]) -> Result<(), VirtioError> {
        if self.context.is_none() {
            let transport = self.transport.take().ok_or(VirtioError::Unsupported)?;
            let context = GpuContext::open(transport).map_err(venus_error)?;
            self.context = Some(context);
        }
        let context = self.context.as_ref().ok_or(VirtioError::Unsupported)?;
        context.submit_bytes(commands).map_err(venus_error)?;
        context.flush_and_signal_fence().map_err(venus_error)?;
        Ok(())
    }
}

fn venus_error(error: VenusError) -> VirtioError {
    VirtioError::Backend(error.to_string())
}

fn response(kind: u32, fence: u64, ctx_id: u32) -> [u8; HEADER_LEN] {
    let mut out = [0u8; HEADER_LEN];
    out[0..4].copy_from_slice(&kind.to_le_bytes());
    out[8..16].copy_from_slice(&fence.to_le_bytes());
    out[16..20].copy_from_slice(&ctx_id.to_le_bytes());
    out
}

/// The virtio-gpu model.
pub struct Gpu<F: VenusForwarder> {
    forwarder: F,
}

impl<F: VenusForwarder> Gpu<F> {
    pub fn new(forwarder: F) -> Self {
        Self { forwarder }
    }

    pub fn forwarder(&self) -> &F {
        &self.forwarder
    }

    pub fn forwarder_mut(&mut self) -> &mut F {
        &mut self.forwarder
    }

    fn dispatch(&mut self, request: &[u8]) -> (u32, Vec<u8>) {
        if request.len() < HEADER_LEN {
            return (VIRTIO_GPU_RESP_ERR_UNSPEC, Vec::new());
        }
        let command = u32::from_le_bytes([request[0], request[1], request[2], request[3]]);
        let fence = u64::from_le_bytes(request[8..16].try_into().unwrap_or_default());
        let ctx_id = u32::from_le_bytes([request[16], request[17], request[18], request[19]]);
        match command {
            VIRTIO_GPU_CMD_SUBMIT_3D => {
                let result = self.forwarder.submit(ctx_id, &request[HEADER_LEN..]);
                let kind = if result.is_ok() {
                    VIRTIO_GPU_RESP_OK_NODATA
                } else {
                    VIRTIO_GPU_RESP_ERR_UNSPEC
                };
                (kind, response(kind, fence, ctx_id).to_vec())
            }
            VIRTIO_GPU_CMD_GET_DISPLAY_INFO => {
                let mut out = response(VIRTIO_GPU_RESP_OK_DISPLAY_INFO, fence, ctx_id).to_vec();
                out.resize(HEADER_LEN + 16 * 24, 0);
                (VIRTIO_GPU_RESP_OK_DISPLAY_INFO, out)
            }
            _ => {
                let out = response(VIRTIO_GPU_RESP_OK_NODATA, fence, ctx_id).to_vec();
                (VIRTIO_GPU_RESP_OK_NODATA, out)
            }
        }
    }
}

impl<F: VenusForwarder> VirtioDevice for Gpu<F> {
    fn device_id(&self) -> u32 {
        VIRTIO_ID_GPU
    }

    fn device_name(&self) -> &'static str {
        "virtio-gpu"
    }

    fn features(&self) -> u64 {
        (1u64 << 32) | VIRTIO_GPU_F_VIRGL
    }

    fn num_queues(&self) -> u16 {
        2
    }

    fn handle_queue(
        &mut self,
        queue: u16,
        q: &mut VirtQueue,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        match queue {
            CONTROL_QUEUE => {
                while let Some(chain) = q.pop_avail(mem)? {
                    let request = chain.read_all(mem, MAX_SUBMIT)?;
                    let (_, reply) = self.dispatch(&request);
                    if reply.len() as u64 > chain.writable_capacity() {
                        q.complete(mem, chain.head, 0)?;
                        continue;
                    }
                    let written = chain.write_all(mem, &reply)?;
                    q.complete(mem, chain.head, written as u32)?;
                }
                Ok(())
            }
            CURSOR_QUEUE => {
                while let Some(chain) = q.pop_avail(mem)? {
                    q.complete(mem, chain.head, 0)?;
                }
                Ok(())
            }
            _ => Err(VirtioError::MalformedQueue),
        }
    }
}
