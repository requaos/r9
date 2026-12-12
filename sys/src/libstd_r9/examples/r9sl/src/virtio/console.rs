//! `virtio-console` (device id 3): guest TX and RX over two queues.
//!
//! Queue 0 is receive (device writes), queue 1 is transmit (device
//! reads).  [`VecConsole`] keeps a test buffer; [`FileConsole`] writes
//! to the host's `/dev/cons` (or any already-open file).

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::rc::Rc;

use crate::mem::GuestMemory;
use crate::virtio::{VirtQueue, VirtioDevice, VirtioError};

pub const VIRTIO_ID_CONSOLE: u32 = 3;
pub const RX_QUEUE: u16 = 0;
pub const TX_QUEUE: u16 = 1;
const MAX_TX_CHAIN: usize = 1 << 20;

/// Where guest console output goes.
pub trait ConsoleBackend {
    fn write(&mut self, bytes: &[u8]) -> Result<(), VirtioError>;
}

/// An in-memory console output shared with the test or caller.
#[derive(Clone, Default)]
pub struct VecConsole {
    bytes: Rc<RefCell<Vec<u8>>>,
}

impl VecConsole {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn bytes(&self) -> Vec<u8> {
        self.bytes.borrow().clone()
    }

    pub fn clear(&self) {
        self.bytes.borrow_mut().clear();
    }
}

impl ConsoleBackend for VecConsole {
    fn write(&mut self, bytes: &[u8]) -> Result<(), VirtioError> {
        self.bytes.borrow_mut().extend_from_slice(bytes);
        Ok(())
    }
}

/// A console output over an open host file.
pub struct FileConsole {
    file: File,
}

impl FileConsole {
    pub fn open(path: impl AsRef<std::path::Path>) -> std::io::Result<Self> {
        Ok(Self { file: OpenOptions::new().write(true).open(path)? })
    }

    pub fn from_file(file: File) -> Self {
        Self { file }
    }
}

impl ConsoleBackend for FileConsole {
    fn write(&mut self, bytes: &[u8]) -> Result<(), VirtioError> {
        self.file.write_all(bytes).map_err(|e| VirtioError::Backend(e.to_string()))
    }
}

/// The virtio-console model.
pub struct Console<B: ConsoleBackend> {
    backend: B,
    rx: VecDeque<u8>,
}

impl<B: ConsoleBackend> Console<B> {
    pub fn new(backend: B) -> Self {
        Self { backend, rx: VecDeque::new() }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    fn receive(&mut self, q: &mut VirtQueue, mem: &mut dyn GuestMemory) -> Result<(), VirtioError> {
        while !self.rx.is_empty() {
            let Some(chain) = q.pop_avail(mem)? else {
                break;
            };
            let capacity = chain.writable_capacity() as usize;
            let take = capacity.min(self.rx.len());
            let mut bytes = Vec::with_capacity(take);
            for _ in 0..take {
                if let Some(byte) = self.rx.pop_front() {
                    bytes.push(byte);
                }
            }
            let written = chain.write_all(mem, &bytes)?;
            q.complete(mem, chain.head, written as u32)?;
        }
        Ok(())
    }

    fn transmit(
        &mut self,
        q: &mut VirtQueue,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        while let Some(chain) = q.pop_avail(mem)? {
            let bytes = chain.read_all(mem, MAX_TX_CHAIN)?;
            self.backend.write(&bytes)?;
            q.complete(mem, chain.head, bytes.len() as u32)?;
        }
        Ok(())
    }
}

impl<B: ConsoleBackend> VirtioDevice for Console<B> {
    fn device_id(&self) -> u32 {
        VIRTIO_ID_CONSOLE
    }

    fn device_name(&self) -> &'static str {
        "virtio-console"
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
            RX_QUEUE => self.receive(q, mem),
            TX_QUEUE => self.transmit(q, mem),
            _ => Err(VirtioError::MalformedQueue),
        }
    }

    fn inject(&mut self, data: &[u8]) -> Result<(), VirtioError> {
        self.rx.extend(data);
        Ok(())
    }

    fn rx_queue(&self) -> Option<u16> {
        Some(RX_QUEUE)
    }
}
