//! Headers-mode UDP carrier for certified BulkPage multipath.
//!
//! One announced `#I/udp` conversation sends and receives datagrams with the
//! 52-byte `Udphdr` prefix: the prefix names the peer endpoint, while the
//! local address selection keeps each route on its own local endpoint.  The
//! carrier only moves bytes; all authentication and route admission remain in
//! the sealed session and `mesh_route::RouteTable`.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::format;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

use crate::dat::{Chan, OREAD, ORDWR, OWRITE};
use crate::devmnt::MntIo;
use crate::mcslock::{Lock, LockNode};
use crate::mesh::ChanGuard;
use crate::mesh_route::Endpoint;
use crate::Result;

const UDP_HDR_LEN: usize = 52;
const UDP_PAYLOAD_MAX: usize = 64 * 1024;
const UDP_RAW_MAX: usize = UDP_HDR_LEN + UDP_PAYLOAD_MAX;

fn sleep_brief() {
    #[cfg(test)]
    {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    #[cfg(not(test))]
    {
        let _ = crate::kproc::sleep_ms(1);
    }
}

fn parse_datagram(raw: &[u8]) -> Result<(Endpoint, Vec<u8>)> {
    if raw.len() < UDP_HDR_LEN {
        return Err("mesh: short udp datagram");
    }
    let mut addr = [0u8; 16];
    addr.copy_from_slice(&raw[0..16]);
    let port = u16::from_be_bytes([raw[48], raw[49]]);
    if addr == [0u8; 16] || port == 0 {
        return Err("mesh: udp datagram has no source endpoint");
    }
    Ok((Endpoint::new(addr, port), raw[UDP_HDR_LEN..].to_vec()))
}

fn build_datagram(dst: Endpoint, route_id: u8, payload: &[u8]) -> Result<Vec<u8>> {
    if payload.len() > UDP_PAYLOAD_MAX {
        return Err("mesh: udp datagram too large");
    }
    let local = crate::devip::local_source_for_route(&dst.addr, route_id as usize);
    let mut out = Vec::with_capacity(UDP_HDR_LEN + payload.len());
    out.extend_from_slice(&dst.addr);
    out.extend_from_slice(&local);
    out.extend_from_slice(&[0u8; 16]);
    out.extend_from_slice(&dst.port.to_be_bytes());
    out.extend_from_slice(&[0u8; 2]);
    out.extend_from_slice(payload);
    Ok(out)
}

pub(crate) struct UdpWriteShared {
    chan: Chan,
    closed: bool,
}

impl UdpWriteShared {
    fn send(&mut self, dst: Endpoint, route_id: u8, payload: &[u8]) -> Result<()> {
        if self.closed {
            return Err("mesh: udp writer is closed");
        }
        let frame = build_datagram(dst, route_id, payload)?;
        let n = crate::devip::write(&mut self.chan, &frame, u64::MAX)? as usize;
        if n != frame.len() {
            return Err("mesh: short udp write");
        }
        Ok(())
    }

    fn close(&mut self) {
        if !self.closed {
            self.closed = true;
            crate::namec::close_chan(&self.chan);
        }
    }
}

pub(crate) struct UdpClientRead {
    chan: Chan,
    primary: Endpoint,
    raw: Vec<u8>,
    pending: Vec<u8>,
    at: usize,
    src: Option<Endpoint>,
    closed: bool,
}

impl UdpClientRead {
    fn fill(&mut self, timeout_ms: u64) -> Result<bool> {
        if self.closed {
            return Err("mesh: udp reader is closed");
        }
        match crate::devip::udp_read_deadline(&mut self.chan, &mut self.raw, timeout_ms)? {
            None => Ok(false),
            Some(0) => {
                self.closed = true;
                Err("mesh: udp peer closed")
            }
            Some(n) => {
                let n = n as usize;
                let (src, payload) = parse_datagram(&self.raw[..n.min(self.raw.len())])?;
                self.src = Some(src);
                self.pending = payload;
                self.at = 0;
                Ok(true)
            }
        }
    }
}

impl MntIo for UdpClientRead {
    fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
        Err("mesh: the udp read half cannot write")
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        self.read_deadline(buf, 0)
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
        loop {
            if self.at < self.pending.len() {
                let n = (self.pending.len() - self.at).min(buf.len());
                buf[..n].copy_from_slice(&self.pending[self.at..self.at + n]);
                self.at += n;
                if self.at == self.pending.len() {
                    self.pending.clear();
                    self.at = 0;
                }
                return Ok(n as u64);
            }
            if !self.fill(timeout_ms)? {
                return Err("mesh: read timeout");
            }
        }
    }

    fn source_endpoint(&mut self) -> Option<Endpoint> {
        if self.at >= self.pending.len() {
            if !self.fill(0).ok()? {
                return None;
            }
        }
        self.src
    }

    fn poll_idle(&mut self) -> Result<bool> {
        if self.at < self.pending.len() {
            return Ok(true);
        }
        self.fill(1)
    }

    fn primary_peer(&self) -> Option<Endpoint> {
        Some(self.primary)
    }

    fn is_datagram(&self) -> bool {
        true
    }

    fn close_chan(&mut self) {
        if !self.closed {
            self.closed = true;
            crate::namec::close_chan(&self.chan);
        }
    }
}

pub(crate) struct UdpClientWrite {
    shared: Arc<Lock<UdpWriteShared>>,
    primary: Endpoint,
    close_owned: bool,
}

impl MntIo for UdpClientWrite {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        self.write_routed(0, self.primary, buf)
    }

    fn write_routed(&mut self, route_id: u8, endpoint: Endpoint, buf: &[u8]) -> Result<u64> {
        let node = LockNode::new();
        let mut shared = self.shared.lock(&node);
        shared.send(endpoint, route_id, buf)?;
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
        Err("mesh: the udp write half cannot read")
    }

    fn is_datagram(&self) -> bool {
        true
    }

    fn primary_peer(&self) -> Option<Endpoint> {
        Some(self.primary)
    }

    fn close_chan(&mut self) {
        if self.close_owned {
            let node = LockNode::new();
            self.shared.lock(&node).close();
        }
    }
}

/// Open one client headers-mode UDP conversation and its route-capable halves.
pub(crate) fn client_udp(
    endpoints: &[Endpoint],
) -> Result<(Box<dyn MntIo>, Box<dyn MntIo>)> {
    let primary = *endpoints.first().ok_or("mesh: no udp peer endpoint")?;
    let mut resolved: Vec<Endpoint> = Vec::new();
    for (route_id, endpoint) in endpoints.iter().take(crate::mesh_route::MAX_ROUTES).enumerate() {
        let local = crate::devip::local_source_for_route(&endpoint.addr, route_id);
        if local != [0u8; 16] && crate::devip::probe_arp(&local, &endpoint.addr).is_ok() {
            resolved.push(*endpoint);
        }
    }
    for _ in 0..100 {
        if resolved.iter().all(|ep| crate::devip::arp_resolved(&ep.addr)) {
            break;
        }
        sleep_brief();
    }
    let mut clone = ChanGuard::new(super::net_open(b"#I/udp/clone", ORDWR)?);
    let mut nb = [0u8; 16];
    let n = crate::namec::pread(clone.get_mut(), &mut nb, u64::MAX)? as usize;
    let id: u64 = core::str::from_utf8(&nb[..n])
        .map_err(|_| "mesh: bad udp clone number")?
        .trim()
        .parse()
        .map_err(|_| "mesh: bad udp clone number")?;
    crate::devip::write(clone.get_mut(), b"headers\n", u64::MAX)?;
    crate::devip::write(clone.get_mut(), b"announce 0\n", u64::MAX)?;
    let read_path = format!("#I/udp/{id}/data");
    let read = super::net_open(read_path.as_bytes(), OREAD)?;
    let write = super::net_open(read_path.as_bytes(), OWRITE)?;
    drop(clone);
    let shared = Arc::new(Lock::new(
        "mesh-udp-client-write",
        UdpWriteShared { chan: write, closed: false },
    ));
    let reader = Box::new(UdpClientRead {
        chan: read,
        primary,
        raw: vec![0u8; UDP_RAW_MAX],
        pending: Vec::new(),
        at: 0,
        src: None,
        closed: false,
    });
    let writer = Box::new(UdpClientWrite { shared, primary, close_owned: true });
    Ok((reader, writer))
}

pub(crate) struct UdpPeerInbox {
    pub primary: Endpoint,
    inbox: VecDeque<(Endpoint, Vec<u8>)>,
    pub(crate) closed: bool,
}

pub(crate) fn new_peer_state(primary: Endpoint) -> Arc<Lock<UdpPeerInbox>> {
    Arc::new(Lock::new(
        "mesh-udp-peer",
        UdpPeerInbox { primary, inbox: VecDeque::new(), closed: false },
    ))
}

pub(crate) fn peer_push(state: &Arc<Lock<UdpPeerInbox>>, src: Endpoint, payload: Vec<u8>) {
    let node = LockNode::new();
    let mut guard = state.lock(&node);
    if !guard.closed {
        guard.inbox.push_back((src, payload));
    }
}

pub(crate) fn peer_primary(state: &Arc<Lock<UdpPeerInbox>>) -> Endpoint {
    let node = LockNode::new();
    state.lock(&node).primary
}

pub(crate) fn peer_closed(state: &Arc<Lock<UdpPeerInbox>>) -> bool {
    let node = LockNode::new();
    let guard = state.lock(&node);
    guard.closed
}

pub(crate) struct UdpServerRead {
    state: Arc<Lock<UdpPeerInbox>>,
    primary: Endpoint,
    pending: Vec<u8>,
    at: usize,
    src: Option<Endpoint>,
    closed: bool,
}

impl UdpServerRead {
    pub(crate) fn new(state: Arc<Lock<UdpPeerInbox>>) -> UdpServerRead {
        let primary = peer_primary(&state);
        UdpServerRead { state, primary, pending: Vec::new(), at: 0, src: None, closed: false }
    }

    fn pop_datagram(
        &mut self,
        timeout_ms: u64,
    ) -> Result<Option<(Endpoint, Vec<u8>)>> {
        let start = crate::clock::now_ms();
        loop {
            {
                let node = LockNode::new();
                let mut guard = self.state.lock(&node);
                if let Some(item) = guard.inbox.pop_front() {
                    return Ok(Some(item));
                }
                if guard.closed || self.closed {
                    return Err("mesh: udp peer closed");
                }
            }
            if timeout_ms == 0 {
                return Ok(None);
            }
            if crate::clock::now_ms().saturating_sub(start) >= timeout_ms {
                return Ok(None);
            }
            sleep_brief();
        }
    }
}

impl MntIo for UdpServerRead {
    fn write_msg(&mut self, _buf: &[u8]) -> Result<u64> {
        Err("mesh: the udp read half cannot write")
    }

    fn read_some(&mut self, buf: &mut [u8]) -> Result<u64> {
        self.read_deadline(buf, 0)
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<u64> {
        loop {
            if self.at < self.pending.len() {
                let n = (self.pending.len() - self.at).min(buf.len());
                buf[..n].copy_from_slice(&self.pending[self.at..self.at + n]);
                self.at += n;
                if self.at == self.pending.len() {
                    self.pending.clear();
                    self.at = 0;
                }
                return Ok(n as u64);
            }
            match self.pop_datagram(timeout_ms)? {
                None => return Err("mesh: read timeout"),
                Some((src, payload)) => {
                    self.src = Some(src);
                    self.pending = payload;
                    self.at = 0;
                }
            }
        }
    }

    fn source_endpoint(&mut self) -> Option<Endpoint> {
        self.src.or(Some(self.primary))
    }

    fn primary_peer(&self) -> Option<Endpoint> {
        Some(self.primary)
    }

    fn is_datagram(&self) -> bool {
        true
    }

    fn read_datagram(&mut self, timeout_ms: u64) -> Result<Option<(Endpoint, Vec<u8>)>> {
        if self.at < self.pending.len() {
            let rest = self.pending[self.at..].to_vec();
            let src = self.src.unwrap_or(self.primary);
            self.pending.clear();
            self.at = 0;
            return Ok(Some((src, rest)));
        }
        match self.pop_datagram(timeout_ms)? {
            None => Ok(None),
            Some((src, payload)) => {
                self.src = Some(src);
                Ok(Some((src, payload)))
            }
        }
    }

    fn poll_idle(&mut self) -> Result<bool> {
        if self.at < self.pending.len() {
            return Ok(true);
        }
        let node = LockNode::new();
        let guard = self.state.lock(&node);
        Ok(!guard.inbox.is_empty())
    }

    fn close_chan(&mut self) {
        if !self.closed {
            self.closed = true;
            let node = LockNode::new();
            self.state.lock(&node).closed = true;
        }
    }
}

pub(crate) struct UdpServerWrite {
    shared: Arc<Lock<UdpWriteShared>>,
    primary: Endpoint,
}

impl UdpServerWrite {
    pub(crate) fn new(shared: Arc<Lock<UdpWriteShared>>, primary: Endpoint) -> UdpServerWrite {
        UdpServerWrite { shared, primary }
    }
}

impl MntIo for UdpServerWrite {
    fn write_msg(&mut self, buf: &[u8]) -> Result<u64> {
        self.write_routed(0, self.primary, buf)
    }

    fn write_routed(&mut self, route_id: u8, endpoint: Endpoint, buf: &[u8]) -> Result<u64> {
        let node = LockNode::new();
        let mut shared = self.shared.lock(&node);
        shared.send(endpoint, route_id, buf)?;
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, _buf: &mut [u8]) -> Result<u64> {
        Err("mesh: the udp write half cannot read")
    }

    fn is_datagram(&self) -> bool {
        true
    }

    fn primary_peer(&self) -> Option<Endpoint> {
        Some(self.primary)
    }

    fn close_chan(&mut self) {}
}

/// One announced headers-mode UDP listener on `port` (all bound interfaces).
pub(crate) struct UdpListener {
    _announcer: ChanGuard,
    read: Chan,
    raw: Vec<u8>,
    write: Arc<Lock<UdpWriteShared>>,
}

impl UdpListener {
    pub(crate) fn announce(port: u16) -> Result<UdpListener> {
        let mut clone = ChanGuard::new(super::net_open(b"#I/udp/clone", ORDWR)?);
        let mut nb = [0u8; 16];
        let n = crate::namec::pread(clone.get_mut(), &mut nb, u64::MAX)? as usize;
        let id: u64 = core::str::from_utf8(&nb[..n])
            .map_err(|_| "mesh: bad udp clone number")?
            .trim()
            .parse()
            .map_err(|_| "mesh: bad udp clone number")?;
        crate::devip::write(clone.get_mut(), b"headers\n", u64::MAX)?;
        let announce = format!("announce {port}\n");
        crate::devip::write(clone.get_mut(), announce.as_bytes(), u64::MAX)?;
        let path = format!("#I/udp/{id}/data");
        let read = super::net_open(path.as_bytes(), OREAD)?;
        let write = super::net_open(path.as_bytes(), OWRITE)?;
        let write = Arc::new(Lock::new(
            "mesh-udp-listener-write",
            UdpWriteShared { chan: write, closed: false },
        ));
        Ok(UdpListener { _announcer: clone, read, raw: vec![0u8; UDP_RAW_MAX], write })
    }

    pub(crate) fn writer(&self) -> Arc<Lock<UdpWriteShared>> {
        Arc::clone(&self.write)
    }

    pub(crate) fn recv_timeout(&mut self, timeout_ms: u64) -> Result<Option<(Endpoint, Vec<u8>)>> {
        match crate::devip::udp_read_deadline(&mut self.read, &mut self.raw, timeout_ms)? {
            None => Ok(None),
            Some(0) => Err("mesh: udp listener closed"),
            Some(n) => {
                let n = n as usize;
                parse_datagram(&self.raw[..n.min(self.raw.len())]).map(Some)
            }
        }
    }
}

impl Drop for UdpListener {
    fn drop(&mut self) {
        let node = LockNode::new();
        self.write.lock(&node).close();
        crate::namec::close_chan(&self.read);
    }
}
