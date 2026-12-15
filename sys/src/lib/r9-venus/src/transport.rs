//! The `#G` transport boundary.
//!
//! [`GpuTransport`] is the seam the context/blob code uses; host tests
//! drive an in-memory implementation.  [`FsGpuTransport`] is the real
//! file-backed form over `/dev/gpu/{clone,<ctx>/{ctl,cmd,blob,fence}}`,
//! parameterized by [`FsOps`] so the Plan 9 syscall floor (and the
//! five-argument `segattach_fd`) stays a single audited boundary.

#![forbid(unsafe_code)]

use alloc::format;
use alloc::vec::Vec;

use crate::VenusError;

/// A Plan 9 file descriptor.
pub type Handle = i32;

/// One synthetic `#G` node.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Node {
    Ctl,
    Cmd,
    Blob,
    Fence,
}

impl Node {
    pub const fn name(self) -> &'static str {
        match self {
            Node::Ctl => "ctl",
            Node::Cmd => "cmd",
            Node::Blob => "blob",
            Node::Fence => "fence",
        }
    }
}

/// `clone` returned a context id and its open handle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CloneSession {
    pub ctx_id: u32,
    pub handle: Handle,
}

/// The operations a `#G` transport provides.
pub trait GpuTransport {
    /// Open `/dev/gpu/clone`, read the allocated context id.
    fn open_clone(&mut self) -> Result<CloneSession, VenusError>;
    /// Open one node under an existing context.
    fn open_node(&mut self, ctx_id: u32, node: Node) -> Result<Handle, VenusError>;
    fn read(&mut self, handle: Handle, buf: &mut [u8]) -> Result<usize, VenusError>;
    fn write(&mut self, handle: Handle, buf: &[u8]) -> Result<usize, VenusError>;
    fn close(&mut self, handle: Handle);
    /// The five-argument `segattach_fd(attr, class, va, len, fd)`.
    fn segattach(
        &mut self,
        attr: u32,
        class: &[u8],
        va: usize,
        len: usize,
        fd: Handle,
    ) -> Result<usize, VenusError>;
    fn segdetach(&mut self, addr: usize) -> Result<(), VenusError>;
}

/// The Plan 9 syscall floor `FsGpuTransport` rides.
pub trait FsOps {
    fn open(&mut self, path: &[u8], mode: u32) -> Result<Handle, i32>;
    fn read(&mut self, fd: Handle, buf: &mut [u8]) -> Result<usize, i32>;
    fn write(&mut self, fd: Handle, buf: &[u8]) -> Result<usize, i32>;
    fn close(&mut self, fd: Handle);
    fn segattach_fd(
        &mut self,
        attr: u32,
        class: &[u8],
        va: usize,
        len: usize,
        fd: Handle,
    ) -> Result<usize, i32>;
    fn segdetach(&mut self, addr: usize) -> Result<(), i32>;
}

pub const OREAD: u32 = 0;
pub const OWRITE: u32 = 1;
pub const ORDWR: u32 = 2;

/// The file-backed transport.  `base` is `/dev/gpu` in the kernel; a
/// remote mesh mount can pass its own prefix.
pub struct FsGpuTransport<O: FsOps> {
    ops: O,
    base: Vec<u8>,
}

impl<O: FsOps> FsGpuTransport<O> {
    pub fn new(ops: O) -> Self {
        Self { ops, base: Vec::from(&b"/dev/gpu"[..]) }
    }

    pub fn with_base(ops: O, base: &[u8]) -> Self {
        let mut base = Vec::from(base);
        while base.last() == Some(&b'/') {
            base.pop();
        }
        Self { ops, base }
    }

    pub fn ops(&self) -> &O {
        &self.ops
    }

    pub fn ops_mut(&mut self) -> &mut O {
        &mut self.ops
    }

    fn clone_path(&self) -> Vec<u8> {
        let mut path = self.base.clone();
        path.extend_from_slice(b"/clone\0");
        path
    }

    fn node_path(&self, ctx_id: u32, node: Node) -> Vec<u8> {
        let mut path = self.base.clone();
        path.extend_from_slice(format!("/{ctx_id}/{}", node.name()).as_bytes());
        path.push(0);
        path
    }
}

impl<O: FsOps> GpuTransport for FsGpuTransport<O> {
    fn open_clone(&mut self) -> Result<CloneSession, VenusError> {
        let path = self.clone_path();
        let handle = self.ops.open(&path, ORDWR).map_err(VenusError::OpenFailed)?;
        let mut buf = [0u8; 32];
        let n = match self.ops.read(handle, &mut buf) {
            Ok(n) => n,
            Err(e) => {
                self.ops.close(handle);
                return Err(VenusError::ReadFailed(e));
            }
        };
        if n > buf.len() {
            self.ops.close(handle);
            return Err(VenusError::MalformedContextId);
        }
        let ctx_id = parse_ascii_u32(&buf[..n]).ok_or_else(|| {
            self.ops.close(handle);
            VenusError::MalformedContextId
        })?;
        Ok(CloneSession { ctx_id, handle })
    }

    fn open_node(&mut self, ctx_id: u32, node: Node) -> Result<Handle, VenusError> {
        let path = self.node_path(ctx_id, node);
        let mode = match node {
            Node::Cmd => OWRITE,
            Node::Ctl | Node::Blob | Node::Fence => ORDWR,
        };
        self.ops.open(&path, mode).map_err(VenusError::OpenFailed)
    }

    fn read(&mut self, handle: Handle, buf: &mut [u8]) -> Result<usize, VenusError> {
        self.ops.read(handle, buf).map_err(VenusError::ReadFailed)
    }

    fn write(&mut self, handle: Handle, buf: &[u8]) -> Result<usize, VenusError> {
        self.ops.write(handle, buf).map_err(VenusError::WriteFailed)
    }

    fn close(&mut self, handle: Handle) {
        self.ops.close(handle);
    }

    fn segattach(
        &mut self,
        attr: u32,
        class: &[u8],
        va: usize,
        len: usize,
        fd: Handle,
    ) -> Result<usize, VenusError> {
        if len == 0 {
            return Err(VenusError::OutOfBounds);
        }
        let mut name = Vec::with_capacity(class.len() + 1);
        name.extend_from_slice(class);
        if name.last() != Some(&0) {
            name.push(0);
        }
        self.ops.segattach_fd(attr, &name, va, len, fd).map_err(|_| VenusError::SegmentMapFailed)
    }

    fn segdetach(&mut self, addr: usize) -> Result<(), VenusError> {
        self.ops.segdetach(addr).map_err(|_| VenusError::SegmentMapFailed)
    }
}

pub(crate) fn parse_ascii_u32(buf: &[u8]) -> Option<u32> {
    parse_ascii_u64(buf).and_then(|v| u32::try_from(v).ok())
}

pub(crate) fn parse_ascii_u64(buf: &[u8]) -> Option<u64> {
    let text = core::str::from_utf8(buf).ok()?;
    let token = text.split_ascii_whitespace().next()?;
    token.parse().ok()
}
