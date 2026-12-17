//! devvirtioport — the synthetic `#P` VirtIO 1.2 multiport console core.
//! The tree is `/dev/virtio-ports/{ctl, <name>, cc}`: the host
//! announces ports on the control virtqueue, and each announced port becomes
//! a bidirectional byte-stream file. `Chan::dup` calls `ref_open` for open
//! channels so only the last close sends `PORT_OPEN(0)`.
//!
//! The hardware side is a safe [`VirtioPortBackend`] seam: the real driver
//! posts control messages on `vq 2`, sends guest control acks on `vq 3` and
//! moves port bytes through the per-port virtqueues; [`MockVirtioPortBackend`]
//! drives the whole state machine from host tests.  This module therefore
//! carries no dependency on the PCI/MMIO transport.
//!
//! The root directory's qid path is
//! [`QID_PORTS_DIR`], `ctl` is [`QID_PORTS_CTL`], a named port is
//! `QID_PORT_BASE + id` and the `cc` convenience alias is
//! `QID_CC_ALIAS_BIT | id`.

#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::min;

use crate::Result;
use crate::dat::{Chan, OMASK, ORDWR, OREAD, OWRITE, QTDIR, QTFILE, Qid};
use crate::mcslock::{Lock, LockNode};

/// Device-table index for `#P`.
pub const DEV_VIRTIO_PORT: usize = 17;

/// VirtIO device ID 3 (`virtio_console`).
pub const VIRTIO_ID_CONSOLE: u16 = 3;

/// `VIRTIO_CONSOLE_F_SIZE`: the device carries `cols`/`rows`.
pub const VIRTIO_CONSOLE_F_SIZE: u64 = 1 << 0;
/// `VIRTIO_CONSOLE_F_MULTIPORT`: multiport control queues are present.
pub const VIRTIO_CONSOLE_F_MULTIPORT: u64 = 1 << 1;
/// `VIRTIO_F_VERSION_1` (`bit 32`).
pub const VIRTIO_F_VERSION_1: u64 = 1 << 32;

/// The bounded port table size (`virtio_console_config.max_nr_ports`).
pub const MAX_VIRTIO_PORTS: usize = 8;
/// The per-port kernel RX ring capacity.
pub const PORT_RX_RING_CAP: usize = 64 * 1024;
/// The largest single DMA chunk the TX path hands the transport.
pub const DMA_CHUNK_BYTES: usize = 4096;
/// The longest accepted port name.
pub const MAX_PORT_NAME_LEN: usize = 48;

/// The host name that creates the `/dev/virtio-ports/cc` alias.
pub const CC_PORT_NAME: &str = "org.sandia.minimega.cc";
/// The convenience alias the responder opens.
pub const CC_ALIAS_NAME: &str = "cc";

// VirtIO 1.2 §5.3.6 control events.
pub const VIRTIO_CONSOLE_DEVICE_READY: u16 = 0;
pub const VIRTIO_CONSOLE_DEVICE_ADD: u16 = 1;
pub const VIRTIO_CONSOLE_DEVICE_REMOVE: u16 = 2;
pub const VIRTIO_CONSOLE_PORT_READY: u16 = 3;
pub const VIRTIO_CONSOLE_CONSOLE_PORT: u16 = 4;
pub const VIRTIO_CONSOLE_RESIZE: u16 = 5;
pub const VIRTIO_CONSOLE_PORT_OPEN: u16 = 6;
pub const VIRTIO_CONSOLE_PORT_NAME: u16 = 7;

/// The `#P` root directory qid.
pub const QID_PORTS_DIR: u64 = 1;
/// The `ctl` status file qid.
pub const QID_PORTS_CTL: u64 = 2;
/// The first named-port qid (`QID_PORT_BASE + id`).
pub const QID_PORT_BASE: u64 = 0x100;
/// The `cc` alias bit (`QID_CC_ALIAS_BIT | id`).
pub const QID_CC_ALIAS_BIT: u64 = 0x8000;

/// The 12-byte `virtio_console_config` layout.
pub const CONSOLE_CONFIG_LEN: usize = 12;
/// The largest control message the backend seam carries.
pub const MAX_CONTROL_MESSAGE: usize = 256;

/// The port id packed into a qid path, if the path names a port.
pub fn qid_port_id(path: u64) -> Option<u32> {
    if path & QID_CC_ALIAS_BIT != 0 {
        if path & !(QID_CC_ALIAS_BIT | 0xFF) != 0 {
            return None;
        }
        let id = (path & 0xFF) as u32;
        (id < MAX_VIRTIO_PORTS as u32).then_some(id)
    } else if path >= QID_PORT_BASE {
        let id = u32::try_from(path - QID_PORT_BASE).ok()?;
        (id < MAX_VIRTIO_PORTS as u32).then_some(id)
    } else {
        None
    }
}

/// The direct qid of one port.
pub const fn qid_port(port_id: u32) -> u64 {
    QID_PORT_BASE + (port_id as u64 & 0xFF)
}

/// The `cc` alias qid of one port.
pub const fn qid_cc_alias(port_id: u32) -> u64 {
    QID_CC_ALIAS_BIT | (port_id as u64 & 0xFF)
}

/// VirtIO 1.2 §5.3.2 queue mapping with multiport negotiated.
pub const fn queue_pair_for_port(port_id: u32) -> (u16, u16) {
    if port_id == 0 {
        (0, 1)
    } else {
        let base = 2 * (port_id as u16 + 1);
        (base, base + 1)
    }
}

/// Safe 8-byte little-endian codec for `virtio_console_control`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsoleControlHdr {
    pub id: u32,
    pub event: u16,
    pub value: u16,
}

impl ConsoleControlHdr {
    pub const LEN: usize = 8;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[0..4].copy_from_slice(&self.id.to_le_bytes());
        out[4..6].copy_from_slice(&self.event.to_le_bytes());
        out[6..8].copy_from_slice(&self.value.to_le_bytes());
        out
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < Self::LEN {
            return None;
        }
        Some(Self {
            id: u32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            event: u16::from_le_bytes([buf[4], buf[5]]),
            value: u16::from_le_bytes([buf[6], buf[7]]),
        })
    }
}

/// Encode a complete control message (header followed by the event payload).
pub fn encode_control(hdr: ConsoleControlHdr, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ConsoleControlHdr::LEN + payload.len());
    out.extend_from_slice(&hdr.encode());
    out.extend_from_slice(payload);
    out
}

/// Decode a complete control message, returning the header and payload.
pub fn decode_control(buf: &[u8]) -> Option<(ConsoleControlHdr, &[u8])> {
    let hdr = ConsoleControlHdr::decode(buf)?;
    Some((hdr, &buf[ConsoleControlHdr::LEN..]))
}

/// The wire name of one control event.
pub const fn control_event_name(event: u16) -> &'static str {
    match event {
        VIRTIO_CONSOLE_DEVICE_READY => "device-ready",
        VIRTIO_CONSOLE_DEVICE_ADD => "port-add",
        VIRTIO_CONSOLE_DEVICE_REMOVE => "port-remove",
        VIRTIO_CONSOLE_PORT_READY => "port-ready",
        VIRTIO_CONSOLE_CONSOLE_PORT => "console-port",
        VIRTIO_CONSOLE_RESIZE => "resize",
        VIRTIO_CONSOLE_PORT_OPEN => "port-open",
        VIRTIO_CONSOLE_PORT_NAME => "port-name",
        _ => "unknown",
    }
}

/// The 12-byte `virtio_console_config`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ConsoleConfig {
    pub cols: u16,
    pub rows: u16,
    pub max_nr_ports: u32,
    pub emerg_wr: u32,
}

impl ConsoleConfig {
    pub const LEN: usize = CONSOLE_CONFIG_LEN;

    pub fn encode(&self) -> [u8; Self::LEN] {
        let mut out = [0u8; Self::LEN];
        out[0..2].copy_from_slice(&self.cols.to_le_bytes());
        out[2..4].copy_from_slice(&self.rows.to_le_bytes());
        out[4..8].copy_from_slice(&self.max_nr_ports.to_le_bytes());
        out[8..12].copy_from_slice(&self.emerg_wr.to_le_bytes());
        out
    }

    pub fn decode(buf: &[u8]) -> Option<Self> {
        if buf.len() < Self::LEN {
            return None;
        }
        Some(Self {
            cols: u16::from_le_bytes([buf[0], buf[1]]),
            rows: u16::from_le_bytes([buf[2], buf[3]]),
            max_nr_ports: u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]),
            emerg_wr: u32::from_le_bytes([buf[8], buf[9], buf[10], buf[11]]),
        })
    }
}

/// Require `VIRTIO_F_VERSION_1 | VIRTIO_CONSOLE_F_MULTIPORT`; accept `F_SIZE`.
pub fn negotiate_features(device: u64) -> Result<u64> {
    let required = VIRTIO_F_VERSION_1 | VIRTIO_CONSOLE_F_MULTIPORT;
    if device & required != required {
        return Err("devvirtioport: host did not offer multiport console features");
    }
    Ok(required | (device & VIRTIO_CONSOLE_F_SIZE))
}

/// Sanitize a host-supplied port name.  Trailing NULs terminate the name;
/// empty names, `.`, `..`, embedded NULs, `/` and control bytes are refused.
/// Every other byte outside `[A-Za-z0-9._-]` becomes `_`, so a benign
/// QEMU-supplied label never fails the handshake.
pub fn sanitize_port_name(raw: &[u8]) -> Option<String> {
    let mut end = raw.len();
    while end > 0 && raw[end - 1] == 0 {
        end -= 1;
    }
    let name = &raw[..end];
    if name.is_empty() || name.len() > MAX_PORT_NAME_LEN {
        return None;
    }
    if name.contains(&0) || name == b"." || name == b".." {
        return None;
    }
    let mut out = String::with_capacity(name.len());
    for &b in name {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'.' | b'_' | b'-' => out.push(b as char),
            0x00..=0x1f | 0x7f | b'/' => return None,
            _ => out.push('_'),
        }
    }
    if out == "." || out == ".." {
        return None;
    }
    Some(out)
}

/// Whether a bound name also publishes the `cc` alias.
pub fn is_cc_alias(name: &str) -> bool {
    name == CC_PORT_NAME
}

/// Fixed-capacity circular byte buffer avoiding per-packet heap churn in
/// IRQ context.
pub struct PortRxRing {
    buf: Vec<u8>,
    head: usize,
    len: usize,
}

impl PortRxRing {
    pub fn with_capacity(cap: usize) -> Self {
        Self { buf: vec![0u8; cap], head: 0, len: 0 }
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn capacity(&self) -> usize {
        self.buf.len()
    }

    pub fn free_space(&self) -> usize {
        self.buf.len().saturating_sub(self.len)
    }

    pub fn clear(&mut self) {
        self.head = 0;
        self.len = 0;
    }

    /// Append as much of `src` as fits; the return is the byte count taken.
    pub fn push_slice(&mut self, src: &[u8]) -> usize {
        let cap = self.buf.len();
        if cap == 0 {
            return 0;
        }
        let n = min(src.len(), self.free_space());
        let tail = (self.head + self.len) % cap;
        let first = min(n, cap - tail);
        self.buf[tail..tail + first].copy_from_slice(&src[..first]);
        if n > first {
            self.buf[..n - first].copy_from_slice(&src[first..n]);
        }
        self.len += n;
        n
    }

    /// Remove as much as `dst` holds; the return is the byte count moved.
    pub fn pop_slice(&mut self, dst: &mut [u8]) -> usize {
        let cap = self.buf.len();
        if cap == 0 || self.len == 0 {
            return 0;
        }
        let n = min(dst.len(), self.len);
        let first = min(n, cap - self.head);
        dst[..first].copy_from_slice(&self.buf[self.head..self.head + first]);
        if n > first {
            dst[first..n].copy_from_slice(&self.buf[..n - first]);
        }
        self.head = (self.head + n) % cap;
        self.len -= n;
        n
    }
}

/// One row of the bounded port table.
pub struct PortSlot {
    pub id: u32,
    pub active: bool,
    pub is_console: bool,
    pub host_open: bool,
    pub had_host_open: bool,
    pub guest_opens: u32,
    pub name: String,
    pub alias_cc: bool,
    pub rx_ring: PortRxRing,
    pub rx_vq_idx: u16,
    pub tx_vq_idx: u16,
}

impl PortSlot {
    pub fn new(id: u32) -> Self {
        let (rx_vq_idx, tx_vq_idx) = queue_pair_for_port(id);
        Self {
            id,
            active: false,
            is_console: false,
            host_open: false,
            had_host_open: false,
            guest_opens: 0,
            name: String::new(),
            alias_cc: false,
            rx_ring: PortRxRing::with_capacity(PORT_RX_RING_CAP),
            rx_vq_idx,
            tx_vq_idx,
        }
    }

    /// Whether any guest open reference remains.
    pub const fn guest_open(&self) -> bool {
        self.guest_opens > 0
    }

    /// The name the directory publishes (the fallback is `port<id>`).
    pub fn published_name(&self) -> &str {
        if self.name.is_empty() { "unnamed" } else { &self.name }
    }
}

/// One control message a guest sent.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SentControl {
    pub header: ConsoleControlHdr,
    pub payload: Vec<u8>,
}

/// The operations a VirtIO console transport gives the device.  Every method
/// is safe; the driver keeps the DMA rings behind these calls.
pub trait VirtioPortBackend {
    /// Post one control message on the control TX queue (`vq 3`).
    fn send_control(&mut self, hdr: ConsoleControlHdr, payload: &[u8]) -> Result<()>;
    /// Move guest bytes to the host on the port's TX queue.
    fn write_port(&mut self, port_id: u32, data: &[u8]) -> Result<usize>;
    /// Take host bytes from the port's RX queue (0 when none are ready).
    fn read_port(&mut self, port_id: u32, buf: &mut [u8]) -> Result<usize>;
    /// Take one complete control message from the control RX queue
    /// (`vq 2`); `None` when the queue is empty.
    fn recv_control(&mut self, _buf: &mut [u8]) -> Result<Option<usize>> {
        Ok(None)
    }
}

impl<T: VirtioPortBackend + ?Sized> VirtioPortBackend for alloc::boxed::Box<T> {
    fn send_control(&mut self, hdr: ConsoleControlHdr, payload: &[u8]) -> Result<()> {
        (**self).send_control(hdr, payload)
    }
    fn write_port(&mut self, port_id: u32, data: &[u8]) -> Result<usize> {
        (**self).write_port(port_id, data)
    }
    fn read_port(&mut self, port_id: u32, buf: &mut [u8]) -> Result<usize> {
        (**self).read_port(port_id, buf)
    }
    fn recv_control(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
        (**self).recv_control(buf)
    }
}

/// A deterministic in-memory transport for host tests.
#[derive(Default)]
pub struct MockVirtioPortBackend {
    control_in: VecDeque<Vec<u8>>,
    sent: Vec<SentControl>,
    host_input: alloc::collections::BTreeMap<u32, VecDeque<u8>>,
    guest_output: alloc::collections::BTreeMap<u32, Vec<u8>>,
    write_chunks: Vec<usize>,
    refuse_writes: bool,
}

impl MockVirtioPortBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Queue a host→guest control message.
    pub fn push_control(&mut self, hdr: ConsoleControlHdr, payload: &[u8]) {
        self.control_in.push_back(encode_control(hdr, payload));
    }

    /// Queue a host→guest control message with no payload.
    pub fn push_control_event(&mut self, id: u32, event: u16, value: u16) {
        self.push_control(ConsoleControlHdr { id, event, value }, &[]);
    }

    /// Queue host→guest port bytes.
    pub fn push_port_input(&mut self, port_id: u32, data: &[u8]) {
        self.host_input.entry(port_id).or_default().extend(data);
    }

    /// Everything the guest sent on the control queue.
    pub fn sent_controls(&self) -> &[SentControl] {
        &self.sent
    }

    /// Drain the guest's control messages.
    pub fn take_sent_controls(&mut self) -> Vec<SentControl> {
        core::mem::take(&mut self.sent)
    }

    /// The guest's control events as `(id, event, value)` rows.
    pub fn sent_events(&self) -> Vec<(u32, u16, u16)> {
        self.sent.iter().map(|m| (m.header.id, m.header.event, m.header.value)).collect()
    }

    /// The last guest control message, if any.
    pub fn last_control(&self) -> Option<&SentControl> {
        self.sent.last()
    }

    /// Everything the guest wrote to one port.
    pub fn port_output(&self, port_id: u32) -> &[u8] {
        self.guest_output.get(&port_id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// The byte count of every `write_port` call (chunk-boundary pins).
    pub fn write_chunks(&self) -> &[usize] {
        &self.write_chunks
    }

    pub fn clear_port_output(&mut self, port_id: u32) {
        self.guest_output.remove(&port_id);
    }

    /// Make every subsequent `write_port` fail (a host-disconnect test).
    pub fn set_refuse_writes(&mut self, refuse: bool) {
        self.refuse_writes = refuse;
    }
}

impl VirtioPortBackend for MockVirtioPortBackend {
    fn send_control(&mut self, hdr: ConsoleControlHdr, payload: &[u8]) -> Result<()> {
        self.sent.push(SentControl { header: hdr, payload: Vec::from(payload) });
        Ok(())
    }

    fn write_port(&mut self, port_id: u32, data: &[u8]) -> Result<usize> {
        if self.refuse_writes {
            return Err("devvirtioport: host TX queue refused the write");
        }
        self.write_chunks.push(data.len());
        self.guest_output.entry(port_id).or_default().extend_from_slice(data);
        Ok(data.len())
    }

    fn read_port(&mut self, port_id: u32, buf: &mut [u8]) -> Result<usize> {
        let Some(queue) = self.host_input.get_mut(&port_id) else {
            return Ok(0);
        };
        let n = min(buf.len(), queue.len());
        for (slot, byte) in buf.iter_mut().zip(queue.drain(..n)) {
            *slot = byte;
        }
        Ok(n)
    }

    fn recv_control(&mut self, buf: &mut [u8]) -> Result<Option<usize>> {
        let Some(message) = self.control_in.pop_front() else {
            return Ok(None);
        };
        if message.len() > buf.len() {
            return Err("devvirtioport: control message exceeds the receive buffer");
        }
        buf[..message.len()].copy_from_slice(&message);
        Ok(Some(message.len()))
    }
}

/// The synthetic `#P` device.
pub struct VirtioPortDevice<B: VirtioPortBackend> {
    backend: B,
    max_ports: u32,
    cols: u16,
    rows: u16,
    resize_seen: bool,
    ready: bool,
    ports: Vec<PortSlot>,
}

impl<B: VirtioPortBackend> VirtioPortDevice<B> {
    /// A device with the full [`MAX_VIRTIO_PORTS`] table.
    pub fn new(backend: B) -> Result<Self> {
        Self::with_max_ports(backend, MAX_VIRTIO_PORTS as u32)
    }

    /// A device whose config caps `max_nr_ports` (the transport's value).
    pub fn with_max_ports(backend: B, max_ports: u32) -> Result<Self> {
        let max_ports = max_ports.clamp(1, MAX_VIRTIO_PORTS as u32);
        let ports = (0..max_ports).map(PortSlot::new).collect();
        let mut device =
            Self { backend, max_ports, cols: 0, rows: 0, resize_seen: false, ready: false, ports };
        device.send_control_event(0, VIRTIO_CONSOLE_DEVICE_READY, 1, &[])?;
        device.ready = true;
        Ok(device)
    }

    pub fn backend(&self) -> &B {
        &self.backend
    }

    pub fn backend_mut(&mut self) -> &mut B {
        &mut self.backend
    }

    pub fn into_backend(self) -> B {
        self.backend
    }

    pub fn max_ports(&self) -> u32 {
        self.max_ports
    }

    pub fn port_count(&self) -> usize {
        self.ports.iter().filter(|p| p.active).count()
    }

    pub fn port(&self, port_id: u32) -> Option<&PortSlot> {
        self.ports.get(port_id as usize).filter(|p| p.id == port_id && p.active)
    }

    pub fn ports(&self) -> &[PortSlot] {
        &self.ports
    }

    pub fn is_ready(&self) -> bool {
        self.ready
    }

    pub fn cols(&self) -> u16 {
        self.cols
    }

    pub fn rows(&self) -> u16 {
        self.rows
    }

    pub fn console_config(&self) -> ConsoleConfig {
        ConsoleConfig {
            cols: self.cols,
            rows: self.rows,
            max_nr_ports: self.max_ports,
            emerg_wr: 0,
        }
    }

    /// Post one guest control message.
    pub fn send_control_msg(&mut self, hdr: ConsoleControlHdr, payload: &[u8]) -> Result<()> {
        self.backend.send_control(hdr, payload)
    }

    fn send_control_event(
        &mut self,
        id: u32,
        event: u16,
        value: u16,
        payload: &[u8],
    ) -> Result<()> {
        self.send_control_msg(ConsoleControlHdr { id, event, value }, payload)
    }

    /// Drain the control queue and every port's RX queue.
    pub fn poll(&mut self) -> usize {
        const MAX_POLL_CONTROLS: usize = 64;
        let mut handled = 0;
        let mut buf = vec![0u8; MAX_CONTROL_MESSAGE];
        for _ in 0..MAX_POLL_CONTROLS {
            let Ok(Some(n)) = self.backend.recv_control(&mut buf) else {
                break;
            };
            let n = min(n, buf.len());
            let message = Vec::from(&buf[..n]);
            if self.handle_control(&message).is_ok() {
                handled += 1;
            }
        }
        for port_id in 0..self.max_ports {
            let _ = self.pump_port(port_id);
        }
        handled
    }

    /// The spec's boolean form of [`Self::poll`]: whether anything woke.
    pub fn poll_control_and_data(&mut self) -> bool {
        self.poll() > 0
    }

    /// Apply one complete host control message.
    pub fn handle_control(&mut self, bytes: &[u8]) -> Result<u16> {
        let (hdr, payload) = decode_control(bytes).ok_or("devvirtioport: short control message")?;
        let port_id = hdr.id;
        if port_id as usize >= self.ports.len() {
            return Err("devvirtioport: control port id out of range");
        }
        match hdr.event {
            VIRTIO_CONSOLE_DEVICE_READY => {
                self.ready = hdr.value != 0;
            }
            VIRTIO_CONSOLE_DEVICE_ADD => {
                let name_collides = {
                    let cur = &self.ports[port_id as usize].name;
                    !cur.is_empty()
                        && self.ports.iter().any(|p| p.active && p.id != port_id && p.name == *cur)
                };
                if self.ports[port_id as usize].name.is_empty() || name_collides {
                    let mut fallback = format!("port{port_id}");
                    if self.ports.iter().any(|p| p.active && p.id != port_id && p.name == fallback)
                    {
                        fallback = format!("port{port_id}-{port_id}");
                    }
                    let slot = &mut self.ports[port_id as usize];
                    slot.name = fallback;
                    slot.alias_cc = false;
                }
                self.ports[port_id as usize].active = true;
                self.send_control_event(port_id, VIRTIO_CONSOLE_PORT_READY, 1, &[])?;
            }
            VIRTIO_CONSOLE_DEVICE_REMOVE => {
                let slot = &mut self.ports[port_id as usize];
                slot.active = false;
                slot.host_open = false;
                slot.had_host_open = false;
                slot.guest_opens = 0;
                slot.alias_cc = false;
                slot.name.clear();
                slot.rx_ring.clear();
            }
            VIRTIO_CONSOLE_PORT_READY => {}
            VIRTIO_CONSOLE_CONSOLE_PORT => {
                let reply = {
                    let slot = &mut self.ports[port_id as usize];
                    slot.is_console = hdr.value != 0;
                    slot.is_console && slot.guest_open()
                };
                if reply {
                    self.send_control_event(port_id, VIRTIO_CONSOLE_PORT_OPEN, 1, &[])?;
                }
            }
            VIRTIO_CONSOLE_RESIZE => {
                if payload.len() >= 4 {
                    self.cols = u16::from_le_bytes([payload[0], payload[1]]);
                    self.rows = u16::from_le_bytes([payload[2], payload[3]]);
                } else if hdr.value != 0 {
                    self.cols = hdr.value;
                }
                self.resize_seen = true;
            }
            VIRTIO_CONSOLE_PORT_OPEN => {
                let slot = &mut self.ports[port_id as usize];
                if slot.active {
                    slot.host_open = hdr.value != 0;
                    slot.had_host_open |= slot.host_open;
                }
            }
            VIRTIO_CONSOLE_PORT_NAME => {
                let clean =
                    sanitize_port_name(payload).ok_or("devvirtioport: refused port name")?;
                if clean == "ctl" {
                    return Err("devvirtioport: 'ctl' is a reserved port name");
                }
                if self.ports.iter().any(|p| p.active && p.id != port_id && p.name == clean) {
                    return Err("devvirtioport: duplicate port name");
                }
                let slot = &mut self.ports[port_id as usize];
                slot.alias_cc = is_cc_alias(&clean);
                slot.name = clean;
            }
            _ => return Err("devvirtioport: unknown control event"),
        }
        Ok(hdr.event)
    }

    /// Pull queued host bytes into one port's RX ring.
    fn pump_port(&mut self, port_id: u32) -> Result<usize> {
        let Some(slot) = self.ports.get(port_id as usize) else {
            return Ok(0);
        };
        if !slot.active {
            return Ok(0);
        }
        let mut total = 0;
        let mut scratch = [0u8; DMA_CHUNK_BYTES];
        loop {
            let free = self.ports[port_id as usize].rx_ring.free_space();
            if free == 0 {
                break;
            }
            let want = min(free, DMA_CHUNK_BYTES);
            let n = self.backend.read_port(port_id, &mut scratch[..want])?;
            if n == 0 {
                break;
            }
            let n = min(n, want);
            let pushed = self.ports[port_id as usize].rx_ring.push_slice(&scratch[..n]);
            total += pushed;
            if pushed < n {
                break;
            }
        }
        Ok(total)
    }

    /// Pull host bytes for one port and take at most `buf.len()` of them.
    pub fn read_port(&mut self, port_id: u32, buf: &mut [u8]) -> Result<usize> {
        self.pump_port(port_id)?;
        let Some(slot) = self.ports.get_mut(port_id as usize) else {
            return Err("devvirtioport: no such port");
        };
        Ok(slot.rx_ring.pop_slice(buf))
    }

    /// Move guest bytes to the host with the same chunking as [`Self::write`].
    pub fn write_port(&mut self, port_id: u32, data: &[u8]) -> Result<usize> {
        self.write_port_chunk(port_id as usize, data)
    }

    // -- tree ---------------------------------------------------------------

    /// The `#P` root (mounted at `/dev/virtio-ports`).
    pub fn attach(&self) -> Chan {
        let mut c = Chan::new(DEV_VIRTIO_PORT, Qid { path: QID_PORTS_DIR, vers: 0, typ: QTDIR }, 0);
        c.path = Vec::from(&b"#P"[..]);
        c
    }

    /// Resolve a bound name to a port id (direct names first, then `cc`).
    fn resolve_port(&self, name: &[u8]) -> Option<u32> {
        let text = core::str::from_utf8(name).ok()?;
        if let Some(slot) = self.ports.iter().find(|p| p.active && p.name == text) {
            return Some(slot.id);
        }
        if name == CC_ALIAS_NAME.as_bytes()
            && let Some(slot) = self.ports.iter().find(|p| p.active && p.alias_cc)
        {
            return Some(slot.id);
        }
        None
    }

    /// Walk one component of the tree.
    pub fn walk(&self, c: &Chan, name: &[u8]) -> Result<Chan> {
        if c.qid.typ != QTDIR || c.qid.path != QID_PORTS_DIR {
            return Err("devvirtioport: not the virtio-ports directory");
        }
        if name.is_empty() || name.contains(&b'/') {
            return Err("devvirtioport: walk takes a single name component");
        }
        let path = if name == b"ctl" {
            QID_PORTS_CTL
        } else if let Some(port_id) = self.resolve_port(name) {
            if name == CC_ALIAS_NAME.as_bytes()
                && !self.ports.iter().any(|p| p.active && p.name == CC_ALIAS_NAME)
            {
                qid_cc_alias(port_id)
            } else {
                qid_port(port_id)
            }
        } else {
            return Err("devvirtioport: no such port");
        };
        let mut nc = Chan::new(DEV_VIRTIO_PORT, Qid { path, vers: 0, typ: QTFILE }, 0);
        nc.path = c.path.clone();
        nc.path.push(b'/');
        nc.path.extend_from_slice(name);
        Ok(nc)
    }

    /// Open a walked chan.  The first open of a port sends `PORT_OPEN(1)`.
    pub fn open(&mut self, c: &Chan, mode: u32) -> Result<Chan> {
        let access = mode & OMASK;
        if c.qid.typ == QTDIR {
            return if access == OREAD {
                Ok(c.dup())
            } else {
                Err("devvirtioport: directory is read-only")
            };
        }
        if c.qid.path == QID_PORTS_CTL {
            if access != OREAD {
                return Err("devvirtioport: ctl opens OREAD");
            }
            let mut nc = c.dup();
            nc.mode = mode;
            return Ok(nc);
        }
        let port_id = qid_port_id(c.qid.path).ok_or("devvirtioport: not a port")?;
        if self.port(port_id).is_none() {
            return Err("devvirtioport: no such port");
        }
        if !matches!(access, OREAD | OWRITE | ORDWR) {
            return Err("devvirtioport: port opens OREAD, OWRITE or ORDWR");
        }
        let first = {
            let slot = &mut self.ports[port_id as usize];
            let first = slot.guest_opens == 0;
            slot.guest_opens = slot.guest_opens.saturating_add(1);
            first
        };
        if first
            && let Err(e) = self.send_control_event(port_id, VIRTIO_CONSOLE_PORT_OPEN, 1, &[])
        {
            self.ports[port_id as usize].guest_opens =
                self.ports[port_id as usize].guest_opens.saturating_sub(1);
            return Err(e);
        }
        let mut nc = c.dup();
        nc.copen = true;
        nc.mode = mode;
        Ok(nc)
    }

    /// Increment one open guest reference when an already-open port channel is duplicated.
    pub fn ref_open(&mut self, path: u64) {
        let Some(port_id) = qid_port_id(path) else {
            return;
        };
        if let Some(slot) = self.ports.get_mut(port_id as usize)
            && slot.guest_opens > 0
        {
            slot.guest_opens = slot.guest_opens.saturating_add(1);
        }
    }

    /// Close one guest open reference; the last close sends `PORT_OPEN(0)`.
    pub fn close(&mut self, c: &Chan) {
        let Some(port_id) = qid_port_id(c.qid.path) else {
            return;
        };
        let last = {
            let Some(slot) = self.ports.get_mut(port_id as usize) else {
                return;
            };
            if slot.guest_opens == 0 {
                return;
            }
            slot.guest_opens -= 1;
            slot.guest_opens == 0
        };
        if last {
            let _ = self.send_control_event(port_id, VIRTIO_CONSOLE_PORT_OPEN, 0, &[]);
        }
    }

    // -- reads and writes ---------------------------------------------------

    pub fn read(&mut self, c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
        let eff_offset = if offset == u64::MAX { c.offset } else { offset };
        match c.qid.path {
            QID_PORTS_DIR => {
                let listing = self.dir_listing()?;
                let n = copy_window(&listing, buf, eff_offset);
                c.offset = eff_offset.saturating_add(n);
                Ok(n)
            }
            QID_PORTS_CTL => {
                let text = self.ctl_text();
                let n = copy_window(text.as_bytes(), buf, eff_offset);
                c.offset = eff_offset.saturating_add(n);
                Ok(n)
            }
            path => {
                let port_id = qid_port_id(path).ok_or("devvirtioport: not a port")?;
                self.pump_port(port_id)?;
                if self.port(port_id).is_none() {
                    return Ok(0);
                }
                let slot = &mut self.ports[port_id as usize];
                let n = slot.rx_ring.pop_slice(buf);
                if n > 0 {
                    c.offset = c.offset.saturating_add(n as u64);
                    return Ok(n as u64);
                }
                if !slot.host_open {
                    return Ok(0);
                }
                Err("devvirtioport: would block")
            }
        }
    }

    pub fn write(&mut self, c: &mut Chan, buf: &[u8], _offset: u64) -> Result<u64> {
        let port_id = qid_port_id(c.qid.path).ok_or("devvirtioport: not a port")?;
        self.write_port_chunk(port_id as usize, buf).map(|n| n as u64)
    }

    /// Chunked TX: at most [`DMA_CHUNK_BYTES`] reach the transport per call.
    pub fn write_port_chunk(&mut self, port_id: usize, data: &[u8]) -> Result<usize> {
        let Some(slot) = self.ports.get(port_id) else {
            return Err("devvirtioport: no such port");
        };
        if !slot.active {
            return Err("devvirtioport: port removed");
        }
        if !slot.host_open {
            return Err("devvirtioport: host is not connected");
        }
        let port_id = port_id as u32;
        let mut done = 0;
        while done < data.len() {
            let want = min(data.len() - done, DMA_CHUNK_BYTES);
            let wrote = self.backend.write_port(port_id, &data[done..done + want])?;
            if wrote == 0 {
                break;
            }
            let wrote = min(wrote, want);
            done += wrote;
            if wrote < want {
                break;
            }
        }
        Ok(done)
    }

    /// The `/dev/virtio-ports/ctl` status text.
    pub fn ctl_text(&self) -> String {
        let mut out = String::new();
        for slot in self.ports.iter().filter(|p| p.active) {
            out.push_str("port ");
            push_dec(&mut out, slot.id as u64);
            out.push_str(" name=");
            out.push_str(slot.published_name());
            out.push_str(" guest_open=");
            out.push(if slot.guest_open() { '1' } else { '0' });
            out.push_str(" host_open=");
            out.push(if slot.host_open { '1' } else { '0' });
            out.push_str(" rx_queued=");
            push_dec(&mut out, slot.rx_ring.len() as u64);
            out.push('\n');
        }
        if self.resize_seen {
            out.push_str("resize ");
            push_dec(&mut out, self.cols as u64);
            out.push(' ');
            push_dec(&mut out, self.rows as u64);
            out.push('\n');
        }
        out
    }

    fn dir_listing_entries(&self) -> Vec<(&str, u64, u32)> {
        let mut entries = vec![("ctl", QID_PORTS_CTL, 0o444)];
        for slot in self.ports.iter().filter(|p| p.active) {
            entries.push((slot.published_name(), qid_port(slot.id), 0o660));
        }
        if let Some(slot) =
            self.ports.iter().find(|p| p.active && p.alias_cc && p.name != CC_ALIAS_NAME)
        {
            entries.push((CC_ALIAS_NAME, qid_cc_alias(slot.id), 0o660));
        }
        entries
    }

    fn dir_listing(&self) -> Result<Vec<u8>> {
        let entries = self.dir_listing_entries();
        let mut listing = Vec::new();
        for (name, path, mode) in entries {
            let start = listing.len();
            let need = 41 + (2 + name.len()) + 3 * (2 + 6);
            listing.resize(start + need, 0);
            write_stat_record(&mut listing[start..], name.as_bytes(), path, QTFILE, mode)?;
        }
        Ok(listing)
    }

    /// The `stat(5)` record for a chan.
    pub fn stat(&self, c: &Chan, sb: &mut [u8]) -> Result<u64> {
        match c.qid.path {
            QID_PORTS_DIR => {
                write_stat_record(sb, b"virtio-ports", QID_PORTS_DIR, QTDIR, 0x8000_0000 | 0o555)
            }
            QID_PORTS_CTL => write_stat_record(sb, b"ctl", QID_PORTS_CTL, QTFILE, 0o444),
            path => {
                let port_id = qid_port_id(path).ok_or("devvirtioport: not a port")?;
                let Some(slot) = self.port(port_id) else {
                    return Err("devvirtioport: no such port");
                };
                let name = if path & QID_CC_ALIAS_BIT != 0 {
                    CC_ALIAS_NAME
                } else {
                    slot.published_name()
                };
                write_stat_record(sb, name.as_bytes(), path, QTFILE, 0o660)
            }
        }
    }
}

fn push_dec(out: &mut String, value: u64) {
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    let mut value = value;
    loop {
        at -= 1;
        digits[at] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    for &digit in &digits[at..] {
        out.push(digit as char);
    }
}

fn copy_window(bytes: &[u8], buf: &mut [u8], offset: u64) -> u64 {
    let start = usize::try_from(offset).map(|o| min(o, bytes.len())).unwrap_or(bytes.len());
    let n = min(buf.len(), bytes.len() - start);
    buf[..n].copy_from_slice(&bytes[start..start + n]);
    n as u64
}

/// One stat(5) wire record (the devcons/devsrv shape; uid/gid/muid glenda).
fn write_stat_record(sb: &mut [u8], name: &[u8], qid_path: u64, typ: u8, mode: u32) -> Result<u64> {
    let need = 41 + (2 + name.len()) + 3 * (2 + 6);
    if sb.len() < need {
        return Err("devvirtioport: stat buffer too small");
    }
    let mut w = crate::dat::StatWriter::new(sb);
    w.u16(0);
    w.u32(DEV_VIRTIO_PORT as u32);
    w.u8(typ);
    w.u32(0);
    w.u64(qid_path);
    w.u32(mode);
    w.u32(0);
    w.u32(0);
    w.u64(0);
    w.string(name);
    w.string(b"glenda");
    w.string(b"glenda");
    w.string(b"glenda");
    Ok(w.finish())
}

// ---------------------------------------------------------------------------
// The live device: namec's `#P` arms and the arch bind's publication.
// ---------------------------------------------------------------------------

/// The live backend object, type-erased so the portable state machine owns
/// it while the arch's VirtIO seams stay behind [`VirtioPortBackend`].
type LiveBackend = alloc::boxed::Box<dyn VirtioPortBackend>;

static LIVE_PORTS: Lock<Option<VirtioPortDevice<LiveBackend>>> =
    Lock::new("devvirtioport", None);
/// Port bumps from under the fd-group lock: LIVE_PORTS is held across the
/// transport's queue work, so they are queued, not taken under it.
static DEFERRED_REFS: crate::fdgrp::RefQueue = crate::fdgrp::RefQueue::new("vportrefs");

/// Publish the arch's bound console backend as the live `#P` device.  Boot
/// context, once; a second publication is a boot bug.
pub fn publish_live(backend: LiveBackend, max_ports: u32) -> Result<()> {
    let device = VirtioPortDevice::with_max_ports(backend, max_ports)?;
    let node = LockNode::new();
    let mut guard = LIVE_PORTS.lock(&node);
    if guard.is_some() {
        return Err("devvirtioport: live backend published twice");
    }
    *guard = Some(device);
    Ok(())
}

/// Whether a live backend is published.
pub fn live_bound() -> bool {
    let node = LockNode::new();
    LIVE_PORTS.lock(&node).is_some()
}

fn live_device<R>(f: impl FnOnce(&mut VirtioPortDevice<LiveBackend>) -> Result<R>) -> Result<R> {
    let node = LockNode::new();
    let mut guard = LIVE_PORTS.lock(&node);
    let Some(device) = guard.as_mut() else {
        return Err("devvirtioport: no VirtIO console bound (#P)");
    };
    DEFERRED_REFS.apply(|path| device.ref_open(path));
    f(device)
}

/// `#P`'s attach (namec's registry arm).
pub fn attach() -> Result<Chan> {
    live_device(|device| Ok(device.attach()))
}

/// One walk component.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    live_device(|device| device.walk(c, name))
}

/// Open a walked node.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    live_device(|device| device.open(c, mode))
}

/// Read a node at an offset.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    live_device(|device| device.read(c, buf, offset))
}

/// Write a node at an offset.
pub fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    live_device(|device| device.write(c, buf, offset))
}

/// Close one open reference.
pub fn close(c: &Chan) {
    let _ = live_device(|device| {
        device.close(c);
        Ok(())
    });
}

/// Retain one open reference on `Chan::dup` or an fd op's hold (queued:
/// both run under the fd-group spin lock).
pub fn ref_open(path: u64) {
    DEFERRED_REFS.push(path);
}

/// Stat a node.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    live_device(|device| device.stat(c, sb))
}

/// Drain the control and data queues (the IRQ/poll hook).
pub fn poll() -> Result<usize> {
    live_device(|device| Ok(device.poll()))
}

/// The control queues' poll plus one port's RX drain, for the bind probe.
pub fn poll_port(port_id: u32) -> Result<usize> {
    live_device(|device| {
        let n = device.poll();
        let mut scratch = [0u8; DMA_CHUNK_BYTES];
        let mut total = n;
        loop {
            let got = device.read_port(port_id, &mut scratch)?;
            if got == 0 {
                break;
            }
            total += got;
        }
        Ok(total)
    })
}

/// The port id named `cc` (direct name or the minimega alias), if live.
pub fn cc_port() -> Option<u32> {
    let node = LockNode::new();
    let guard = LIVE_PORTS.lock(&node);
    let device = guard.as_ref()?;
    device
        .ports()
        .iter()
        .find(|p| p.active && (p.name == CC_ALIAS_NAME || p.alias_cc))
        .map(|p| p.id)
}

/// The boot gate's `#P/cc` proof: wait for the host to announce the port,
/// open it, then answer `wanted` newline-delimited NDJSON requests with a
/// `PONG` response that echoes the request line (the payload-integrity
/// evidence).  Used only by the dedicated `dev_vport` gate profiles; the
/// loops are bounded so a host-less boot still reaches the idle loop.
pub fn cc_boot_check(arch: &str, wanted: usize) -> Result<()> {
    const WAIT_PORT_SPINS: usize = 50_000_000;
    const WAIT_DATA_SPINS: usize = 50_000_000;
    const AFTER_WANTED_SPINS: usize = 4_000_000;
    const MAX_REQUESTS: usize = 8;

    let port_id = live_device(|device| {
        for _ in 0..WAIT_PORT_SPINS {
            device.poll();
            if let Some(port) = device
                .ports()
                .iter()
                .find(|p| p.active && (p.name == CC_ALIAS_NAME || p.alias_cc))
            {
                return Ok(port.id);
            }
            core::hint::spin_loop();
        }
        Err("devvirtioport: host never announced the cc port")
    })?;
    crate::println!("virtio-port: #P/cc up (port {port_id})");

    live_device(|device| {
        let root = device.attach();
        let name = CC_ALIAS_NAME.as_bytes();
        let walked = device.walk(&root, name)?;
        let mut chan = device.open(&walked, ORDWR)?;
        let host_open = device.port(port_id).is_some_and(|p| p.host_open);
        crate::println!("cc: port {port_id} open (host_open={})", u8::from(host_open));
        let mut served = 0usize;
        let mut line: alloc::vec::Vec<u8> = alloc::vec::Vec::new();
        let mut scratch = [0u8; 512];
        let mut idle = 0usize;
        loop {
            let mut got = false;
            loop {
                match device.read(&mut chan, &mut scratch, 0) {
                    Ok(0) => break,
                    Ok(n) => {
                        got = true;
                        line.extend_from_slice(&scratch[..n as usize]);
                        if line.len() > 4096 {
                            return Err("devvirtioport: NDJSON request exceeds 4 KiB");
                        }
                    }
                    Err("devvirtioport: would block") => break,
                    Err(err) => return Err(err),
                }
            }
            let mut quitting = false;
            while let Some(at) = line.iter().position(|&b| b == b'\n') {
                let request: alloc::vec::Vec<u8> = line.drain(..=at).collect();
                let request = &request[..request.len() - 1];
                if is_quit(request) || served >= MAX_REQUESTS {
                    quitting = true;
                    break;
                }
                let id = ndjson_id(request);
                let reply = ndjson_pong(id, arch, request);
                let mut written = 0usize;
                while written < reply.len() {
                    let n = device.write(&mut chan, &reply[written..], 0)? as usize;
                    if n == 0 {
                        return Err("devvirtioport: port TX made no progress");
                    }
                    written += n;
                }
                crate::println!(
                    "cc: ping id={id} bytes={} reply={}",
                    request.len(),
                    reply.len()
                );
                served += 1;
            }
            if quitting {
                break;
            }
            if got {
                idle = 0;
                continue;
            }
            device.poll();
            idle += 1;
            let limit = if served >= wanted { AFTER_WANTED_SPINS } else { WAIT_DATA_SPINS };
            if idle >= limit {
                if served >= wanted {
                    break;
                }
                return Err("devvirtioport: cc host sent fewer requests than the gate wants");
            }
            core::hint::spin_loop();
        }
        crate::println!("cc: probe served {served} request(s)");
        device.close(&chan);
        Ok(())
    })?;
    Ok(())
}

/// Is this NDJSON request the probe's quit marker?
fn is_quit(request: &[u8]) -> bool {
    request.windows(6).any(|w| w == b"\"quit\"")
}

/// Extract the `"id"` integer from an NDJSON request (0 when absent).
fn ndjson_id(request: &[u8]) -> u64 {
    let needle = b"\"id\"";
    let Some(pos) = request.windows(needle.len()).position(|w| w == needle) else {
        return 0;
    };
    let mut at = pos + needle.len();
    while at < request.len() && request[at].is_ascii_whitespace() {
        at += 1;
    }
    if at >= request.len() || request[at] != b':' {
        return 0;
    }
    at += 1;
    while at < request.len() && request[at].is_ascii_whitespace() {
        at += 1;
    }
    let mut value = 0u64;
    while at < request.len() && request[at].is_ascii_digit() {
        value = value.saturating_mul(10).saturating_add(u64::from(request[at] - b'0'));
        at += 1;
    }
    value
}

/// The NDJSON reply: `{"id":N,"code":0,"stdout":"PONG <arch> <request>\n",
/// "stderr":""}` — the request line is echoed so the host verifies payload
/// integrity byte for byte.
fn ndjson_pong(id: u64, arch: &str, request: &[u8]) -> alloc::vec::Vec<u8> {
    let mut out = alloc::vec::Vec::with_capacity(96 + request.len() * 2);
    out.extend_from_slice(b"{\"id\":");
    let mut digits = [0u8; 20];
    let mut at = digits.len();
    let mut value = id;
    loop {
        at -= 1;
        digits[at] = b'0' + (value % 10) as u8;
        value /= 10;
        if value == 0 {
            break;
        }
    }
    out.extend_from_slice(&digits[at..]);
    out.extend_from_slice(b",\"code\":0,\"stdout\":\"PONG ");
    out.extend_from_slice(arch.as_bytes());
    out.push(b' ');
    for &b in request {
        match b {
            b'"' => out.extend_from_slice(b"\\\""),
            b'\\' => out.extend_from_slice(b"\\\\"),
            b'\n' => out.extend_from_slice(b"\\n"),
            b'\r' => out.extend_from_slice(b"\\r"),
            b'\t' => out.extend_from_slice(b"\\t"),
            0x00..=0x1f => {
                let escaped = alloc::format!("\\u{:04x}", b);
                out.extend_from_slice(escaped.as_bytes());
            }
            _ => out.push(b),
        }
    }
    out.extend_from_slice(b"\\n\",\"stderr\":\"\"}\n");
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn control_header_is_eight_little_endian_bytes() {
        let hdr = ConsoleControlHdr { id: 0x0102_0304, event: 7, value: 0x0A0B };
        let bytes = hdr.encode();
        assert_eq!(bytes, [0x04, 0x03, 0x02, 0x01, 0x07, 0x00, 0x0B, 0x0A]);
        assert_eq!(ConsoleControlHdr::decode(&bytes), Some(hdr));
        assert_eq!(ConsoleControlHdr::decode(&bytes[..7]), None);
    }

    #[test]
    fn queue_mapping_matches_virtio_1_2() {
        assert_eq!(queue_pair_for_port(0), (0, 1));
        assert_eq!(queue_pair_for_port(1), (4, 5));
        assert_eq!(queue_pair_for_port(2), (6, 7));
        assert_eq!(queue_pair_for_port(7), (16, 17));
    }

    #[test]
    fn port_names_refuse_traversal_and_control_bytes() {
        assert_eq_name(b"org.sandia.minimega.cc", "org.sandia.minimega.cc");
        assert_eq!(sanitize_port_name(b"../etc/passwd"), None);
        assert_eq!(sanitize_port_name(b"/bin/rc"), None);
        assert_eq!(sanitize_port_name(b"a\0b"), None);
        assert_eq!(sanitize_port_name(b"a\nb"), None);
        assert_eq!(sanitize_port_name(b"."), None);
        assert_eq!(sanitize_port_name(b".."), None);
        assert_eq!(sanitize_port_name(b""), None);
        assert_eq!(sanitize_port_name(b"ok\0"), Some(String::from("ok")));
    }

    fn assert_eq_name(raw: &[u8], want: &str) {
        assert_eq!(sanitize_port_name(raw).as_deref(), Some(want));
    }

    #[test]
    fn rx_ring_wraps_without_losing_order() {
        let mut ring = PortRxRing::with_capacity(8);
        assert_eq!(ring.push_slice(b"abcdef"), 6);
        let mut out = [0u8; 4];
        assert_eq!(ring.pop_slice(&mut out), 4);
        assert_eq!(&out, b"abcd");
        assert_eq!(ring.push_slice(b"ghijkl"), 6);
        let mut all = [0u8; 8];
        assert_eq!(ring.pop_slice(&mut all), 8);
        assert_eq!(&all, b"efghijkl");
        assert!(ring.is_empty());
    }

    #[test]
    fn handshake_publishes_cc_alias() {
        let mut mock = MockVirtioPortBackend::new();
        mock.push_control_event(1, VIRTIO_CONSOLE_DEVICE_ADD, 0);
        mock.push_control(
            ConsoleControlHdr { id: 1, event: VIRTIO_CONSOLE_PORT_NAME, value: 0 },
            CC_PORT_NAME.as_bytes(),
        );
        let mut dev = VirtioPortDevice::new(mock).expect("device");
        assert_eq!(dev.poll(), 2);
        let events = dev.backend().sent_events();
        assert_eq!(events[0], (0, VIRTIO_CONSOLE_DEVICE_READY, 1));
        assert!(events.contains(&(1, VIRTIO_CONSOLE_PORT_READY, 1)));

        let root = dev.attach();
        let alias = dev.walk(&root, b"cc").expect("cc alias");
        assert_eq!(qid_port_id(alias.qid.path), Some(1));
        assert_eq!(alias.qid.path, qid_cc_alias(1));
        let named = dev.walk(&root, CC_PORT_NAME.as_bytes()).expect("named port");
        assert_eq!(named.qid.path, qid_port(1));
        assert!(dev.walk(&root, b"../etc/passwd").is_err());
    }
}
