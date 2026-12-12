//! `virtio-net` (device id 1): guest frames over two queues.
//!
//! Queue 0 is receive and queue 1 is transmit.  A frame is preceded by
//! the 10-byte `virtio_net_hdr`; this model offers no mergeable RX
//! buffers, so the header never grows.  [`VecNet`] records host-bound
//! frames for tests; a `/net/ether0` backend implements [`NetBackend`].

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use crate::mem::GuestMemory;
use crate::virtio::{VirtQueue, VirtioDevice, VirtioError};

pub const VIRTIO_ID_NET: u32 = 1;
pub const VIRTIO_NET_F_MAC: u64 = 1 << 5;
pub const RX_QUEUE: u16 = 0;
pub const TX_QUEUE: u16 = 1;
pub const NET_HEADER_LEN: usize = 10;
const MAX_FRAME: usize = 1 << 20;

/// Where guest frames go on the host.
pub trait NetBackend {
    fn send(&mut self, frame: &[u8]) -> Result<(), VirtioError>;
}

/// An in-memory backend that records every frame the guest sends.
#[derive(Clone, Default)]
pub struct VecNet {
    frames: Rc<RefCell<Vec<Vec<u8>>>>,
}

impl VecNet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn frames(&self) -> Vec<Vec<u8>> {
        self.frames.borrow().clone()
    }
}

impl NetBackend for VecNet {
    fn send(&mut self, frame: &[u8]) -> Result<(), VirtioError> {
        self.frames.borrow_mut().push(frame.to_vec());
        Ok(())
    }
}

/// The virtio-net model.
pub struct Net<B: NetBackend> {
    mac: [u8; 6],
    backend: B,
    rx: VecDeque<Vec<u8>>,
}

impl<B: NetBackend> Net<B> {
    pub fn new(mac: [u8; 6], backend: B) -> Self {
        Self { mac, backend, rx: VecDeque::new() }
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn receive(&mut self, q: &mut VirtQueue, mem: &mut dyn GuestMemory) -> Result<(), VirtioError> {
        while let Some(frame) = self.rx.front() {
            let Some(chain) = q.pop_avail(mem)? else {
                break;
            };
            let needed = NET_HEADER_LEN + frame.len();
            if needed as u64 > chain.writable_capacity() {
                q.complete(mem, chain.head, 0)?;
                continue;
            }
            let mut bytes = vec![0u8; needed];
            bytes[NET_HEADER_LEN..].copy_from_slice(frame);
            let written = chain.write_all(mem, &bytes)?;
            self.rx.pop_front();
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
            let bytes = chain.read_all(mem, MAX_FRAME)?;
            if bytes.len() < NET_HEADER_LEN {
                q.complete(mem, chain.head, 0)?;
                continue;
            }
            self.backend.send(&bytes[NET_HEADER_LEN..])?;
            q.complete(mem, chain.head, bytes.len() as u32)?;
        }
        Ok(())
    }
}

impl<B: NetBackend> VirtioDevice for Net<B> {
    fn device_id(&self) -> u32 {
        VIRTIO_ID_NET
    }

    fn device_name(&self) -> &'static str {
        "virtio-net"
    }

    fn features(&self) -> u64 {
        (1u64 << 32) | VIRTIO_NET_F_MAC
    }

    fn num_queues(&self) -> u16 {
        2
    }

    fn config_len(&self) -> usize {
        6
    }

    fn read_config(&self, offset: usize, out: &mut [u8]) -> Result<(), VirtioError> {
        if offset + out.len() > 6 {
            return Err(VirtioError::BadAccess { gpa: offset as u64, size: out.len() as u8 });
        }
        out.copy_from_slice(&self.mac[offset..offset + out.len()]);
        Ok(())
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
        self.rx.push_back(data.to_vec());
        Ok(())
    }

    fn rx_queue(&self) -> Option<u16> {
        Some(RX_QUEUE)
    }
}
