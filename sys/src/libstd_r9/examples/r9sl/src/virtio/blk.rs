//! `virtio-blk` (device id 2): one request queue over a host block
//! backend.
//!
//! A request chain is a 16-byte `virtio_blk_req` header, zero or more
//! data descriptors, and a one-byte status descriptor.  [`MemBlock`]
//! backs tests; [`FileBlock`] is the host file or `#S` slice.

use std::cell::RefCell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::rc::Rc;

use crate::mem::GuestMemory;
use crate::virtio::queue::{Descriptor, write_descriptor};
use crate::virtio::{VirtQueue, VirtioDevice, VirtioError};

pub const VIRTIO_ID_BLOCK: u32 = 2;
pub const VIRTIO_BLK_F_FLUSH: u64 = 1 << 9;
pub const SECTOR_SIZE: u64 = 512;

pub const VIRTIO_BLK_T_IN: u32 = 0;
pub const VIRTIO_BLK_T_OUT: u32 = 1;
pub const VIRTIO_BLK_T_FLUSH: u32 = 4;

pub const VIRTIO_BLK_S_OK: u8 = 0;
pub const VIRTIO_BLK_S_IOERR: u8 = 1;
pub const VIRTIO_BLK_S_UNSUPP: u8 = 2;

const REQUEST_HEADER_LEN: usize = 16;
const MAX_REQUEST: usize = 4 * 1024 * 1024;

/// A host block store.
pub trait BlockBackend {
    fn capacity(&self) -> u64;
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), VirtioError>;
    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), VirtioError>;
    fn flush(&mut self) -> Result<(), VirtioError>;
}

#[derive(Default)]
struct MemState {
    bytes: Vec<u8>,
    flushes: usize,
}

/// An in-memory block store whose handle stays usable after the device
/// has been moved onto the bus.
#[derive(Clone)]
pub struct MemBlock {
    state: Rc<RefCell<MemState>>,
}

impl MemBlock {
    pub fn new(size: usize) -> Self {
        Self { state: Rc::new(RefCell::new(MemState { bytes: vec![0u8; size], flushes: 0 })) }
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.state.borrow().bytes.clone()
    }

    pub fn flush_count(&self) -> usize {
        self.state.borrow().flushes
    }
}

impl BlockBackend for MemBlock {
    fn capacity(&self) -> u64 {
        self.state.borrow().bytes.len() as u64
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), VirtioError> {
        let state = self.state.borrow();
        let start = usize::try_from(offset).map_err(|_| VirtioError::Unsupported)?;
        let end = start.checked_add(buf.len()).ok_or(VirtioError::Unsupported)?;
        let src = state.bytes.get(start..end).ok_or(VirtioError::Unsupported)?;
        buf.copy_from_slice(src);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), VirtioError> {
        let mut state = self.state.borrow_mut();
        let start = usize::try_from(offset).map_err(|_| VirtioError::Unsupported)?;
        let end = start.checked_add(data.len()).ok_or(VirtioError::Unsupported)?;
        let dst = state.bytes.get_mut(start..end).ok_or(VirtioError::Unsupported)?;
        dst.copy_from_slice(data);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), VirtioError> {
        self.state.borrow_mut().flushes += 1;
        Ok(())
    }
}

/// A block store over an open host file.
pub struct FileBlock {
    file: File,
    size: u64,
}

impl FileBlock {
    pub fn open(path: impl AsRef<Path>) -> std::io::Result<Self> {
        let file = File::options().read(true).write(true).open(path)?;
        let size = file.metadata()?.len();
        Ok(Self { file, size: size - size % SECTOR_SIZE })
    }

    pub fn from_file(file: File) -> std::io::Result<Self> {
        let size = file.metadata()?.len();
        Ok(Self { file, size: size - size % SECTOR_SIZE })
    }

    pub fn size(&self) -> u64 {
        self.size
    }
}

impl BlockBackend for FileBlock {
    fn capacity(&self) -> u64 {
        self.size
    }

    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> Result<(), VirtioError> {
        self.file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.file.read_exact(buf))
            .map_err(|e| VirtioError::Backend(e.to_string()))
    }

    fn write_at(&mut self, offset: u64, data: &[u8]) -> Result<(), VirtioError> {
        self.file
            .seek(SeekFrom::Start(offset))
            .and_then(|_| self.file.write_all(data))
            .map_err(|e| VirtioError::Backend(e.to_string()))
    }

    fn flush(&mut self) -> Result<(), VirtioError> {
        self.file.flush().map_err(|e| VirtioError::Backend(e.to_string()))
    }
}

/// The virtio-blk model.
pub struct Blk<B: BlockBackend> {
    backend: B,
}

impl<B: BlockBackend> Blk<B> {
    pub fn new(backend: B) -> Self {
        Self { backend }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    fn status_descriptor(chain: &crate::virtio::Chain) -> Option<Descriptor> {
        chain.descriptors.iter().rev().find(|d| d.is_writable() && d.len >= 1).copied()
    }

    fn run_request(
        &mut self,
        chain: &crate::virtio::Chain,
        mem: &mut dyn GuestMemory,
    ) -> Result<u8, VirtioError> {
        let readable = chain.read_all(mem, MAX_REQUEST)?;
        if readable.len() < REQUEST_HEADER_LEN {
            return Ok(VIRTIO_BLK_S_IOERR);
        }
        let request_type = u32::from_le_bytes([readable[0], readable[1], readable[2], readable[3]]);
        let reserved = u32::from_le_bytes([readable[4], readable[5], readable[6], readable[7]]);
        let sector = u64::from_le_bytes(readable[8..16].try_into().unwrap_or_default());
        if reserved != 0 {
            return Ok(VIRTIO_BLK_S_UNSUPP);
        }
        let offset = match sector.checked_mul(SECTOR_SIZE) {
            Some(offset) => offset,
            None => return Ok(VIRTIO_BLK_S_IOERR),
        };
        match request_type {
            VIRTIO_BLK_T_IN => {
                let data = &readable[REQUEST_HEADER_LEN..];
                if !data.is_empty() {
                    return Ok(VIRTIO_BLK_S_UNSUPP);
                }
                let writable: Vec<Descriptor> = chain
                    .descriptors
                    .iter()
                    .copied()
                    .filter(|d| d.is_writable())
                    .filter(|d| Some(*d) != Self::status_descriptor(chain))
                    .collect();
                let capacity: u64 = writable.iter().map(|d| u64::from(d.len)).sum();
                let capacity = usize::try_from(capacity)
                    .map_err(|_| VirtioError::TooLarge { len: capacity, max: MAX_REQUEST })?;
                if capacity > MAX_REQUEST {
                    return Ok(VIRTIO_BLK_S_IOERR);
                }
                let disk = self.backend.capacity();
                if offset > disk || offset + capacity as u64 > disk {
                    return Ok(VIRTIO_BLK_S_IOERR);
                }
                let mut buf = vec![0u8; capacity];
                if self.backend.read_at(offset, &mut buf).is_err() {
                    return Ok(VIRTIO_BLK_S_IOERR);
                }
                let mut done = 0;
                for descriptor in writable {
                    if done == buf.len() {
                        break;
                    }
                    done += write_descriptor(mem, &descriptor, &buf[done..])?;
                }
                Ok(VIRTIO_BLK_S_OK)
            }
            VIRTIO_BLK_T_OUT => {
                let data = &readable[REQUEST_HEADER_LEN..];
                if data.len() % SECTOR_SIZE as usize != 0 {
                    return Ok(VIRTIO_BLK_S_IOERR);
                }
                let end = match offset.checked_add(data.len() as u64) {
                    Some(end) => end,
                    None => return Ok(VIRTIO_BLK_S_IOERR),
                };
                if end > self.backend.capacity() {
                    return Ok(VIRTIO_BLK_S_IOERR);
                }
                match self.backend.write_at(offset, data) {
                    Ok(()) => Ok(VIRTIO_BLK_S_OK),
                    Err(_) => Ok(VIRTIO_BLK_S_IOERR),
                }
            }
            VIRTIO_BLK_T_FLUSH => match self.backend.flush() {
                Ok(()) => Ok(VIRTIO_BLK_S_OK),
                Err(_) => Ok(VIRTIO_BLK_S_IOERR),
            },
            _ => Ok(VIRTIO_BLK_S_UNSUPP),
        }
    }
}

impl<B: BlockBackend> VirtioDevice for Blk<B> {
    fn device_id(&self) -> u32 {
        VIRTIO_ID_BLOCK
    }

    fn device_name(&self) -> &'static str {
        "virtio-blk"
    }

    fn features(&self) -> u64 {
        (1u64 << 32) | VIRTIO_BLK_F_FLUSH
    }

    fn num_queues(&self) -> u16 {
        1
    }

    fn config_len(&self) -> usize {
        8
    }

    fn read_config(&self, offset: usize, out: &mut [u8]) -> Result<(), VirtioError> {
        let capacity = self.backend.capacity() / SECTOR_SIZE;
        if offset + out.len() > 8 {
            return Err(VirtioError::BadAccess { gpa: offset as u64, size: out.len() as u8 });
        }
        let bytes = capacity.to_le_bytes();
        let available = &bytes[offset..offset + out.len()];
        out.copy_from_slice(available);
        Ok(())
    }

    fn handle_queue(
        &mut self,
        queue: u16,
        q: &mut VirtQueue,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        if queue != 0 {
            return Err(VirtioError::MalformedQueue);
        }
        while let Some(chain) = q.pop_avail(mem)? {
            let status = self.run_request(&chain, mem).unwrap_or(VIRTIO_BLK_S_IOERR);
            if let Some(descriptor) = Self::status_descriptor(&chain) {
                mem.write_u8(descriptor.addr, status)?;
                q.complete(mem, chain.head, 1)?;
            } else {
                q.complete(mem, chain.head, 0)?;
            }
        }
        Ok(())
    }
}

#[doc(hidden)]
pub fn read_sector(backend: &mut dyn BlockBackend, sector: u64) -> Result<Vec<u8>, VirtioError> {
    let mut buf = vec![0u8; SECTOR_SIZE as usize];
    backend.read_at(sector * SECTOR_SIZE, &mut buf)?;
    Ok(buf)
}

#[doc(hidden)]
pub fn write_sector(
    backend: &mut dyn BlockBackend,
    sector: u64,
    data: &[u8],
) -> Result<(), VirtioError> {
    if data.len() != SECTOR_SIZE as usize {
        return Err(VirtioError::Unsupported);
    }
    backend.write_at(sector * SECTOR_SIZE, data)
}
