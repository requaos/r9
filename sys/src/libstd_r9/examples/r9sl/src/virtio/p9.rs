//! `virtio-9p` (device id 9): 9P2000 / 9P2000.L over one queue.
//!
//! Each chain carries one complete 9P message in its readable
//! descriptors and the reply goes back through its writable ones.  The
//! protocol itself belongs to the plugged-in [`P9Backend`];
//! [`ServeP9Backend`] adapts the landed `r9-9p` serve loop.

use r9_9p::{Handler, Msg, Server};

use crate::mem::GuestMemory;
use crate::virtio::{VirtQueue, VirtioDevice, VirtioError};

pub const VIRTIO_ID_9P: u32 = 9;
pub const VIRTIO_9P_MOUNT_TAG: u64 = 1 << 0;
const MAX_MESSAGE: usize = 1 << 20;

/// A host 9P server in request/reply form.
pub trait P9Backend {
    fn handle(&mut self, request: &[u8], reply: &mut Vec<u8>) -> Result<(), String>;
}

/// A [`P9Backend`] over the landed `r9-9p` [`Handler`] and [`Server`].
///
/// The server keeps its fid table across requests, so an attach,
/// walk and read carried by three descriptor chains see the same fids.
pub struct ServeP9Backend<H: Handler> {
    handler: H,
    server: Server<H>,
}

impl<H: Handler> ServeP9Backend<H> {
    pub fn new(handler: H) -> Self {
        Self { handler, server: Server::new() }
    }

    pub fn handler(&self) -> &H {
        &self.handler
    }

    pub fn handler_mut(&mut self) -> &mut H {
        &mut self.handler
    }
}

impl<H: Handler> P9Backend for ServeP9Backend<H> {
    fn handle(&mut self, request: &[u8], reply: &mut Vec<u8>) -> Result<(), String> {
        let (message, used) = Msg::decode(request).ok_or("malformed 9P message")?;
        if used != request.len() {
            return Err("trailing bytes after a 9P message".to_string());
        }
        let answer = self.server.handle(message, &mut self.handler);
        let bytes = answer.to_vec().ok_or("a reply the wire cannot say")?;
        if bytes.len() > self.server.msize() {
            return Err("a reply larger than the negotiated msize".to_string());
        }
        reply.extend_from_slice(&bytes);
        Ok(())
    }
}

fn error_reply(request: &[u8], words: &str) -> Vec<u8> {
    let Some((message, _)) = Msg::decode(request) else {
        return Vec::new();
    };
    Msg::Rerror { tag: message.tag(), ename: words.as_bytes().to_vec() }
        .to_vec()
        .unwrap_or_default()
}

/// The virtio-9p model.
pub struct P9<B: P9Backend> {
    tag: Vec<u8>,
    backend: B,
}

impl<B: P9Backend> P9<B> {
    pub fn new(tag: &[u8], backend: B) -> Self {
        Self { tag: tag.to_vec(), backend }
    }

    pub fn tag(&self) -> &[u8] {
        &self.tag
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }
}

impl<B: P9Backend> VirtioDevice for P9<B> {
    fn device_id(&self) -> u32 {
        VIRTIO_ID_9P
    }

    fn device_name(&self) -> &'static str {
        "virtio-9p"
    }

    fn features(&self) -> u64 {
        (1u64 << 32) | VIRTIO_9P_MOUNT_TAG
    }

    fn num_queues(&self) -> u16 {
        1
    }

    fn config_len(&self) -> usize {
        2 + self.tag.len()
    }

    fn read_config(&self, offset: usize, out: &mut [u8]) -> Result<(), VirtioError> {
        let mut config = Vec::with_capacity(2 + self.tag.len());
        config.extend_from_slice(&(self.tag.len() as u16).to_le_bytes());
        config.extend_from_slice(&self.tag);
        if offset + out.len() > config.len() {
            return Err(VirtioError::BadAccess { gpa: offset as u64, size: out.len() as u8 });
        }
        out.copy_from_slice(&config[offset..offset + out.len()]);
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
            let request = chain.read_all(mem, MAX_MESSAGE)?;
            let mut reply = Vec::new();
            if let Err(words) = self.backend.handle(&request, &mut reply) {
                reply = error_reply(&request, &words);
            } else if reply.len() as u64 > chain.writable_capacity() {
                reply = error_reply(&request, "a reply larger than the chain");
            }
            if reply.is_empty() && chain.writable_capacity() > 0 {
                q.complete(mem, chain.head, 0)?;
                continue;
            }
            let written = chain.write_all(mem, &reply)?;
            q.complete(mem, chain.head, written as u32)?;
        }
        Ok(())
    }
}
