//! devip/phyadapt.rs — the smoltcp `Device` adapters (contract §12.1/§12.9).
//!
//! - `LoopbackDev` — a bounded whole-packet loopback: `Medium::Ip` (no
//!   ethernet header on the loopback path), MTU 16384 (devip's loopback
//!   maxtu — contract §10, donor `loopbackmedium.c:11-13`), transmit pushes
//!   onto a bounded queue, receive pops. A full queue drops and counts
//!   packets. Allocation happens during a drive, never in IRQ context.
//! - `ScriptedDev` (cfg(test) only) — the scripted-RX / TX-capture device
//!   the host pins drive (the devether_tests stub discipline): tests push
//!   scripted inbound packets and assert on the captured TX bytes.
//! - `EtherDev` — `Medium::Ethernet` over devether (netif conversations
//!   0x800/0x806/0x86dd merged in arrival order, TX through the registered
//!   tx_post, the /net/arp snoop on both directions).  `ScriptedEtherDev`
//!   (cfg(test)) is its host-pin mirror (whole-frame scripting with
//!   explicit arrival stamps; TX captured; the snoop live).

#![forbid(unsafe_code)]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use smoltcp::phy::{Device, DeviceCapabilities, Medium, RxToken, TxToken};
use smoltcp::time::Instant;

/// devip's loopback maxtu (contract §10; `loopbackmedium.c:11-13`).
pub const LOOPBACK_MTU: usize = 16384;
/// The loopback queue bound in whole packets — the donor's 1 MiB Qmsg
/// queue (`loopbackmedium.c`) at maxtu granularity.  A full queue drops
/// and counts (never grows silently, never blocks the stack).
pub const LOOPBACK_Q_CAP: usize = 64;

/// The fixed loopback Device: a bounded VecDeque of whole packets.
/// Transmit enqueues and receive dequeues in the same synchronous drive.
pub struct LoopbackDev {
    queue: VecDeque<Vec<u8>>,
    /// Packets dropped on a full queue (the donor's qpass-failure arm —
    /// counted, never silent).
    dropped: u64,
}

impl LoopbackDev {
    pub fn new() -> LoopbackDev {
        LoopbackDev { queue: VecDeque::new(), dropped: 0 }
    }

    /// Packets queued for ingress (the seam's drive loop's progress
    /// check): a TX loops the packet INTO the RX queue — egress produces
    /// ingress work, so drive_stack loops until this drains.
    pub fn rx_pending(&self) -> bool {
        !self.queue.is_empty()
    }

    /// Packets dropped when the loopback queue is full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }
}

impl Default for LoopbackDev {
    fn default() -> LoopbackDev {
        LoopbackDev::new()
    }
}

/// A loopback RX token: one owned whole packet.
pub struct LoopRx {
    packet: Vec<u8>,
}

impl RxToken for LoopRx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.packet)
    }
}

/// A loopback TX token: loops the emitted packet back onto the queue.
pub struct LoopTx<'a> {
    queue: &'a mut VecDeque<Vec<u8>>,
    dropped: &'a mut u64,
}

impl TxToken for LoopTx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let n = len.min(LOOPBACK_MTU);
        let mut buf = alloc::vec![0u8; n];
        let r = f(&mut buf);
        if self.queue.len() < LOOPBACK_Q_CAP {
            self.queue.push_back(buf);
        } else {
            *self.dropped += 1;
        }
        r
    }
}

impl Device for LoopbackDev {
    type RxToken<'a> = LoopRx;
    type TxToken<'a> = LoopTx<'a>;

    fn receive(&mut self, _timestamp: Instant) -> Option<(LoopRx, LoopTx<'_>)> {
        let packet = self.queue.pop_front()?;
        Some((LoopRx { packet }, LoopTx { queue: &mut self.queue, dropped: &mut self.dropped }))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<LoopTx<'_>> {
        Some(LoopTx { queue: &mut self.queue, dropped: &mut self.dropped })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = LOOPBACK_MTU;
        // Checksums use the software default.
        caps
    }
}

/// The scripted RX/TX capture Device the host pins drive (devether_tests
/// precedent).  TX frames are CAPTURED into `tx_log` (the pin asserts on
/// the wire bytes); scripted inbound packets are pushed into `rx` by the
/// test.  Allocation per packet is fine here — this device exists only in
/// host test builds.
#[cfg(test)]
pub struct ScriptedDev {
    pub rx: VecDeque<Vec<u8>>,
    pub tx_log: Vec<Vec<u8>>,
}

#[cfg(test)]
impl ScriptedDev {
    pub fn new() -> ScriptedDev {
        ScriptedDev { rx: VecDeque::new(), tx_log: Vec::new() }
    }

    /// Queue a scripted inbound packet (bare IPv4/IPv6 — Medium::Ip).
    pub fn push_rx(&mut self, packet: Vec<u8>) {
        self.rx.push_back(packet);
    }

    /// Scripted packets awaiting ingress (the seam's drive loop's
    /// progress check).
    pub fn rx_pending(&self) -> bool {
        !self.rx.is_empty()
    }
}

#[cfg(test)]
impl Default for ScriptedDev {
    fn default() -> ScriptedDev {
        ScriptedDev::new()
    }
}

/// A scripted RX token: one owned scripted packet.
#[cfg(test)]
pub struct ScriptRx {
    packet: Vec<u8>,
}

#[cfg(test)]
impl RxToken for ScriptRx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.packet)
    }
}

/// A scripted TX token: captures the emitted bytes into the log.
#[cfg(test)]
pub struct ScriptTx<'a> {
    log: &'a mut Vec<Vec<u8>>,
}

#[cfg(test)]
impl TxToken for ScriptTx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut buf = alloc::vec![0u8; len];
        let r = f(&mut buf);
        self.log.push(buf);
        r
    }
}

#[cfg(test)]
impl Device for ScriptedDev {
    type RxToken<'a> = ScriptRx;
    type TxToken<'a> = ScriptTx<'a>;

    fn receive(&mut self, _timestamp: Instant) -> Option<(ScriptRx, ScriptTx<'_>)> {
        let packet = self.rx.pop_front()?;
        Some((ScriptRx { packet }, ScriptTx { log: &mut self.tx_log }))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<ScriptTx<'_>> {
        Some(ScriptTx { log: &mut self.tx_log })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ip;
        caps.max_transmission_unit = LOOPBACK_MTU;
        caps
    }
}

// ---------------------------------------------------------------------------
// `EtherDev`: smoltcp's `Medium::Ethernet` over devether.
//
// CONSTRUCTION (`bind ether <path>`): opens the three netif
// conversations 0x800/0x806/0x86dd against the single published
// virtio-net device via the netif conv machinery (conv_alloc +
// conv_connect per type — NO file walk kernel-side; the donor's
// ethermedium.c chandial triple `path!0x800/0x806/0x86dd` mapped to
// direct calls). The negotiated MAC and the
// driver's tx_post come from devether's published EtherDriverOps.
//
// RECEIVE: merges the three conv queues in ARRIVAL order (the global
// ingress seq stamps, netif.rs) — smoltcp pulls one frame per
// poll_ingress_single.  TRANSMIT: posts whole frames through the
// registered `tx_post`. Since `TxToken::consume` is infallible, a full
// ring stages one frame for retry at the beginning of the next drive.
//
// Both directions feed `arp::snoop_frame`. Snoop TX here so outgoing
// solicitations record WAIT even though netif does not loop TX into RX.
//
// capabilities(): Medium::Ethernet (which switches ON smoltcp's internal
// ARP/NDISC) + MTU 1514 — INCLUDES the 14-byte Ethernet header, excludes
// FCS. The zero-offload mask leaves checksums to software.
// ---------------------------------------------------------------------------

/// The ether MTU (devether's ETHERMAXTU): 1514 — INCLUDES the 14-byte
/// header (contract §10's convention trap).
pub const ETHER_MTU: usize = 1514;

/// The three ether-lane ethertypes (the ethermedium bind dial triple):
/// IPv4, ARP, IPv6.
pub(crate) const ETHER_LANES: [i32; 3] = [0x800, 0x806, 0x86dd];

/// Craft the gratuitous-ARP frame (the donor ethermedium's
/// areg=sendgarp — "whenever a new address is configured onto an
/// Ethernet, an ARP request is sent"; contract §10): a who-has <ip>
/// tell <ip> REQUEST (spa == tpa == the new address), broadcast, from
/// `mac` — via smoltcp's wire codecs (an allowed wire-codec use —
/// never a hand-rolled offset).  Shared by EtherDev (posts) and its
/// scripted mirror (captures); the pin parses the bytes it returns.
pub(crate) fn craft_gratuitous_arp(mac: [u8; 6], ip: [u8; 4]) -> Vec<u8> {
    craft_arp_request(mac, ip, ip)
}

/// Craft an ARP request from `source` for `target` (used to warm a
/// multipath endpoint's L2 neighbor entry before route traffic).
pub(crate) fn craft_arp_request(mac: [u8; 6], source: [u8; 4], target: [u8; 4]) -> Vec<u8> {
    use smoltcp::wire::{
        ArpOperation, ArpPacket, ArpRepr, EthernetAddress, EthernetFrame, EthernetProtocol,
        EthernetRepr, Ipv4Address,
    };
    let repr = ArpRepr::EthernetIpv4 {
        operation: ArpOperation::Request,
        source_hardware_addr: EthernetAddress(mac),
        source_protocol_addr: Ipv4Address::from(source),
        target_hardware_addr: EthernetAddress([0; 6]),
        target_protocol_addr: Ipv4Address::from(target),
    };
    let mut frame = alloc::vec![0u8; 14 + 28];
    let mut ef = EthernetFrame::new_unchecked(&mut frame[..]);
    EthernetRepr {
        src_addr: EthernetAddress(mac),
        dst_addr: EthernetAddress([0xff; 6]),
        ethertype: EthernetProtocol::Arp,
    }
    .emit(&mut ef);
    let mut pkt = ArpPacket::new_unchecked(ef.payload_mut());
    repr.emit(&mut pkt);
    frame
}

/// The ether Device over the netif conversations.
pub struct EtherDev {
    /// The `#l` interface index this adapter is bound to.
    ifindex: usize,
    /// The three conversation ids ([IPv4, ARP, IPv6] lane order).
    convs: [usize; 3],
    /// The negotiated MAC (the Interface's hardware addr + the
    /// gratuitous-ARP sender).
    mac: [u8; 6],
    /// The driver's TX post (the registered EtherDriverOps op).
    tx_post: fn(&[u8]) -> crate::Result<bool>,
    /// One staged TX frame (the ring-full staging — see the header).
    staged: Option<Vec<u8>>,
    /// Frames dropped on a TX-post ERROR (counted, never silent).
    dropped: u64,
}

impl EtherDev {
    /// The ethermedium bind for interface `ifindex`: allocate + connect
    /// the three conversations on that interface and capture its driver
    /// ops.  Errors roll the partial allocation back (a half-bound
    /// adapter never leaks convs).
    pub(crate) fn bind_if(ifindex: usize) -> crate::Result<EtherDev> {
        let ops = crate::devether::driver_ops_if(ifindex)?;
        let mut convs = [0usize; 3];
        let mut n = 0;
        for (i, &etype) in ETHER_LANES.iter().enumerate() {
            match crate::netif::conv_alloc_if(ifindex) {
                Ok(id) => {
                    if let Err(e) = crate::netif::conv_connect_if(ifindex, id, etype) {
                        crate::netif::conv_close_if(ifindex, id);
                        for &id in &convs[..n] {
                            crate::netif::conv_close_if(ifindex, id);
                        }
                        return Err(e);
                    }
                    convs[i] = id;
                    n += 1;
                }
                Err(e) => {
                    for &id in &convs[..n] {
                        crate::netif::conv_close_if(ifindex, id);
                    }
                    return Err(e);
                }
            }
        }
        // Software RX filter needs the IPv6 all-nodes and link-local
        // solicited-node multicast MACs for RA/ND on this interface.
        crate::netif::add_multicast_if(ifindex, [0x33, 0x33, 0, 0, 0, 1]);
        let ll = super::stack::link_local_addr(ops.mac);
        if let Some(g) = crate::netif::multicast_mac(&ll) {
            crate::netif::add_multicast_if(ifindex, g);
        }
        Ok(EtherDev {
            ifindex,
            convs,
            mac: ops.mac,
            tx_post: ops.tx_post,
            staged: None,
            dropped: 0,
        })
    }

    /// The `#l` interface index.
    #[allow(dead_code)]
    pub(crate) fn ifindex(&self) -> usize {
        self.ifindex
    }

    /// The negotiated MAC (the ether core's Config hardware addr).
    pub(crate) fn mac(&self) -> [u8; 6] {
        self.mac
    }
    /// Retry the staged TX frame (drive_stack's top-of-drive call).
    /// Restages on a still-full ring; an error drops + counts.
    pub(crate) fn flush_tx(&mut self) {
        let Some(frame) = self.staged.take() else { return };
        match (self.tx_post)(&frame) {
            Ok(true) => {
                super::ipifc::note_pkt_out(self.ifindex);
                crate::netif::tx_posted_if(self.ifindex);
            }
            Ok(false) => self.staged = Some(frame),
            Err(_) => {
                self.dropped += 1;
                super::ipifc::note_pkt_err_out(self.ifindex);
            }
        }
    }

    /// Frames queued for ingress across the three lanes (the drive
    /// loop's progress check).
    pub(crate) fn rx_pending(&self) -> bool {
        let i = self.ifindex;
        self.convs.iter().any(|&id| crate::netif::head_seq_if(i, id).is_some())
    }

    /// Pop the next frame in ARRIVAL order across the three lanes (the
    /// global ingress stamps — the lane with the smallest head stamp
    /// wins).
    fn pop_merged(&mut self) -> Option<Vec<u8>> {
        let ifindex = self.ifindex;
        let mut best: Option<(usize, u64)> = None;
        for (lane, &id) in self.convs.iter().enumerate() {
            if let Some(seq) = crate::netif::head_seq_if(ifindex, id) {
                if best.map_or(true, |(_, s)| seq < s) {
                    best = Some((lane, seq));
                }
            }
        }
        let (lane, _) = best?;
        let mut buf = alloc::vec![0u8; ETHER_MTU];
        match crate::netif::pop_frame_if(ifindex, self.convs[lane], &mut buf) {

            crate::netif::Pop::Frame(n) => {
                buf.truncate(n as usize);
                Some(buf)
            }
            // Peek and pop take separate guards. Treat an empty or closed
            // conversation at pop time as no available frame.
            _ => None,
        }
    }

    /// Snoop outgoing frames before posting. A full ring stages the frame.
    fn emit(&mut self, frame: Vec<u8>) {
        super::arp::snoop_frame_if(self.ifindex, &frame, true);
        match (self.tx_post)(&frame) {
            Ok(true) => {
                super::ipifc::note_pkt_out(self.ifindex);
                crate::netif::tx_posted_if(self.ifindex);
            }
            Ok(false) => self.staged = Some(frame),
            Err(_) => {
                self.dropped += 1;
                super::ipifc::note_pkt_err_out(self.ifindex);
            }
        }
    }

    /// The gratuitous ARP (the donor ethermedium's `areg = sendgarp`;
    /// contract §10): smoltcp does NOT send one on update_ip_addrs, so
    /// devip crafts it (craft_gratuitous_arp) and emits it through the
    /// driver.  Called on every successful ether-ifc address add
    /// (ipifc.rs's ether arm — via StackDev::send_gratuitous_arp).
    pub(crate) fn send_gratuitous_arp(&mut self, ip: [u8; 4]) {
        let frame = craft_gratuitous_arp(self.mac, ip);
        self.emit(frame);
    }

    pub(crate) fn send_arp_request(&mut self, source: [u8; 4], target: [u8; 4]) {
        let frame = craft_arp_request(self.mac, source, target);
        self.emit(frame);
    }
}

impl Drop for EtherDev {
    /// Unbind drops the adapter after releasing `STACK`. Closing the three
    /// conversations frees their EtherTypes for rebind, drains their queues
    /// and wakes blocked readers to EOF.
    fn drop(&mut self) {
        for &id in &self.convs {
            crate::netif::conv_close_if(self.ifindex, id);
        }
    }
}

/// An ether RX token: one owned whole frame (14-byte header included).
pub struct EtherRx {
    frame: Vec<u8>,
}

impl RxToken for EtherRx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.frame)
    }
}

/// An ether TX token: fills a bounded buffer, snoops TX-side, posts
/// through the driver (a full ring stages — see the module header).
pub struct EtherTx<'a> {
    dev: &'a mut EtherDev,
}

impl TxToken for EtherTx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let n = len.min(ETHER_MTU);
        let mut buf = alloc::vec![0u8; n];
        let r = f(&mut buf);
        self.dev.emit(buf);
        r
    }
}

impl Device for EtherDev {
    type RxToken<'a> = EtherRx;
    type TxToken<'a> = EtherTx<'a>;

    fn receive(&mut self, _timestamp: Instant) -> Option<(EtherRx, EtherTx<'_>)> {
        let frame = self.pop_merged()?;
        // The RX-side snoop (replies/announcements complete the view's
        // WAIT entries) — the frame then flows into smoltcp.
        super::ipifc::note_pkt_in(self.ifindex);
        super::arp::snoop_frame_if(self.ifindex, &frame, false);
        Some((EtherRx { frame }, EtherTx { dev: self }))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<EtherTx<'_>> {
        if self.staged.is_some() {
            // One frame in flight — smoltcp re-attempts the transmit at
            // the next drive (None here leaves the packet queued).
            return None;
        }
        Some(EtherTx { dev: self })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = ETHER_MTU; // INCLUDES the 14-byte header
        caps
    }
}

/// Scripted Ethernet device: Medium::Ethernet frames
/// pushed/popped as WHOLE frames (the 14-byte header included), TX
/// captured, the arp snoop live (the pins assert the view's feed).  The
/// per-lane queues carry explicit seq stamps so the merge-order pin
/// controls arrival order exactly.
#[cfg(test)]
pub struct ScriptedEtherDev {
    /// The `#l` interface index this scripted adapter stands in for.
    pub ifindex: usize,
    /// The three lanes (0x800/0x806/0x86dd order) of (seq, frame).
    pub lanes: [VecDeque<(u64, Vec<u8>)>; 3],
    /// The captured TX frames.
    pub tx_log: Vec<Vec<u8>>,
    /// The scripted MAC.
    pub mac: [u8; 6],
}

#[cfg(test)]
impl ScriptedEtherDev {
    pub fn new(mac: [u8; 6]) -> ScriptedEtherDev {
        ScriptedEtherDev::new_if(0, mac)
    }

    pub fn new_if(ifindex: usize, mac: [u8; 6]) -> ScriptedEtherDev {
        ScriptedEtherDev {
            ifindex,
            lanes: [VecDeque::new(), VecDeque::new(), VecDeque::new()],
            tx_log: Vec::new(),
            mac,
        }
    }

    /// Push a scripted inbound frame on the lane for its ethertype
    /// (non-lane ethertypes park on lane 0 — the pins only steer lanes).
    pub fn push_rx(&mut self, seq: u64, frame: Vec<u8>) {
        let lane = if frame.len() >= 14 {
            match u16::from_be_bytes([frame[12], frame[13]]) {
                0x806 => 1,
                0x86dd => 2,
                _ => 0,
            }
        } else {
            0
        };
        self.lanes[lane].push_back((seq, frame));
    }

    /// Frames queued for ingress (the drive loop's progress check).
    pub fn rx_pending(&self) -> bool {
        self.lanes.iter().any(|q| !q.is_empty())
    }

    /// The scripted gratuitous-ARP (the pin's capture of the ipifc add
    /// arm's emission): snoop TX-side (the production emit's shape),
    /// then capture into tx_log.
    pub fn send_gratuitous_arp(&mut self, ip: [u8; 4]) {
        let frame = craft_gratuitous_arp(self.mac, ip);
        super::arp::snoop_frame_if(self.ifindex, &frame, true);
        super::ipifc::note_pkt_out(self.ifindex);
        self.tx_log.push(frame);
    }

    pub fn send_arp_request(&mut self, source: [u8; 4], target: [u8; 4]) {
        let frame = craft_arp_request(self.mac, source, target);
        super::arp::snoop_frame_if(self.ifindex, &frame, true);
        super::ipifc::note_pkt_out(self.ifindex);
        self.tx_log.push(frame);
    }

    fn pop_merged(&mut self) -> Option<Vec<u8>> {
        let mut best: Option<(usize, u64)> = None;
        for (lane, q) in self.lanes.iter().enumerate() {
            if let Some(&(seq, _)) = q.front() {
                if best.map_or(true, |(_, s)| seq < s) {
                    best = Some((lane, seq));
                }
            }
        }
        let (lane, _) = best?;
        self.lanes[lane].pop_front().map(|(_, f)| f)
    }
}

/// The scripted ether RX token (whole frame).
#[cfg(test)]
pub struct ScriptEtherRx {
    frame: Vec<u8>,
}

#[cfg(test)]
impl RxToken for ScriptEtherRx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        f(&self.frame)
    }
}

/// The scripted ether TX token: snoop TX-side, then capture.
#[cfg(test)]
pub struct ScriptEtherTx<'a> {
    dev: &'a mut ScriptedEtherDev,
}

#[cfg(test)]
impl TxToken for ScriptEtherTx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        let mut buf = alloc::vec![0u8; len];
        let r = f(&mut buf);
        super::arp::snoop_frame_if(self.dev.ifindex, &buf, true);
        super::ipifc::note_pkt_out(self.dev.ifindex);
        self.dev.tx_log.push(buf);
        r
    }
}

#[cfg(test)]
impl Device for ScriptedEtherDev {
    type RxToken<'a> = ScriptEtherRx;
    type TxToken<'a> = ScriptEtherTx<'a>;

    fn receive(&mut self, _timestamp: Instant) -> Option<(ScriptEtherRx, ScriptEtherTx<'_>)> {
        let frame = self.pop_merged()?;
        super::ipifc::note_pkt_in(self.ifindex);
        super::arp::snoop_frame_if(self.ifindex, &frame, false);
        Some((ScriptEtherRx { frame }, ScriptEtherTx { dev: self }))
    }

    fn transmit(&mut self, _timestamp: Instant) -> Option<ScriptEtherTx<'_>> {
        Some(ScriptEtherTx { dev: self })
    }

    fn capabilities(&self) -> DeviceCapabilities {
        let mut caps = DeviceCapabilities::default();
        caps.medium = Medium::Ethernet;
        caps.max_transmission_unit = ETHER_MTU;
        caps
    }
}

/// The seam's concrete device sum (smoltcp's `Device` is not
/// dyn-compatible — GATs — so the mediums unify as an enum, dispatching
/// token types). `ScriptedEtherDev` mirrors `EtherDev` in host tests.
pub enum StackDev {
    Loopback(LoopbackDev),
    Ether(EtherDev),
    #[cfg(test)]
    Scripted(ScriptedDev),
    #[cfg(test)]
    ScriptedEther(ScriptedEtherDev),
}

impl StackDev {
    /// Packets queued for ingress (the drive loop's progress check —
    /// see drive_stack's loopback-feedback note).
    pub fn rx_pending(&self) -> bool {
        match self {
            StackDev::Loopback(dev) => dev.rx_pending(),
            StackDev::Ether(dev) => dev.rx_pending(),
            #[cfg(test)]
            StackDev::Scripted(dev) => dev.rx_pending(),
            #[cfg(test)]
            StackDev::ScriptedEther(dev) => dev.rx_pending(),
        }
    }

    /// The ether adapter's staged-TX retry (a no-op for the other
    /// devices — the loopback never stages; the scripted devices capture
    /// unconditionally).
    pub fn flush_tx(&mut self) {
        if let StackDev::Ether(dev) = self {
            dev.flush_tx();
        }
    }

    /// The gratuitous-ARP emit (the ipifc ether arm's call): ether
    /// devices emit it (post/capture); non-ether devices have no garp
    /// (a no-op — the loopback medium's Medium struct has no areg).
    pub fn send_gratuitous_arp(&mut self, ip: [u8; 4]) {
        match self {
            StackDev::Ether(dev) => dev.send_gratuitous_arp(ip),
            #[cfg(test)]
            StackDev::ScriptedEther(dev) => dev.send_gratuitous_arp(ip),
            _ => {}
        }
    }

    pub fn send_arp_request(&mut self, source: [u8; 4], target: [u8; 4]) {
        match self {
            StackDev::Ether(dev) => dev.send_arp_request(source, target),
            #[cfg(test)]
            StackDev::ScriptedEther(dev) => dev.send_arp_request(source, target),
            _ => {}
        }
    }

    /// The device's MAC (the ipifc `add6` verb's pref2addr source —
    /// ethermedium's EUI-64 derivation); None for non-ether devices (the
    /// loopback medium has no pref2addr — the donor's error arm).
    pub fn mac(&self) -> Option<[u8; 6]> {
        match self {
            StackDev::Ether(dev) => Some(dev.mac()),
            #[cfg(test)]
            StackDev::ScriptedEther(dev) => Some(dev.mac),
            _ => None,
        }
    }
}

/// The unified RX token (enum dispatch — same shape as `StackDev`).
pub enum StackRx {
    Loop(LoopRx),
    Ether(EtherRx),
    #[cfg(test)]
    Script(ScriptRx),
    #[cfg(test)]
    ScriptEther(ScriptEtherRx),
}

impl RxToken for StackRx {
    fn consume<R, F: FnOnce(&[u8]) -> R>(self, f: F) -> R {
        match self {
            StackRx::Loop(rx) => rx.consume(f),
            StackRx::Ether(rx) => rx.consume(f),
            #[cfg(test)]
            StackRx::Script(rx) => rx.consume(f),
            #[cfg(test)]
            StackRx::ScriptEther(rx) => rx.consume(f),
        }
    }
}

/// The unified TX token (enum dispatch).
pub enum StackTx<'a> {
    Loop(LoopTx<'a>),
    Ether(EtherTx<'a>),
    #[cfg(test)]
    Script(ScriptTx<'a>),
    #[cfg(test)]
    ScriptEther(ScriptEtherTx<'a>),
}

impl TxToken for StackTx<'_> {
    fn consume<R, F: FnOnce(&mut [u8]) -> R>(self, len: usize, f: F) -> R {
        match self {
            StackTx::Loop(tx) => tx.consume(len, f),
            StackTx::Ether(tx) => tx.consume(len, f),
            #[cfg(test)]
            StackTx::Script(tx) => tx.consume(len, f),
            #[cfg(test)]
            StackTx::ScriptEther(tx) => tx.consume(len, f),
        }
    }
}

impl Device for StackDev {
    type RxToken<'a> = StackRx;
    type TxToken<'a> = StackTx<'a>;

    fn receive(&mut self, timestamp: Instant) -> Option<(StackRx, StackTx<'_>)> {
        match self {
            StackDev::Loopback(dev) => {
                dev.receive(timestamp).map(|(rx, tx)| (StackRx::Loop(rx), StackTx::Loop(tx)))
            }
            StackDev::Ether(dev) => {
                dev.receive(timestamp).map(|(rx, tx)| (StackRx::Ether(rx), StackTx::Ether(tx)))
            }
            #[cfg(test)]
            StackDev::Scripted(dev) => {
                dev.receive(timestamp).map(|(rx, tx)| (StackRx::Script(rx), StackTx::Script(tx)))
            }
            #[cfg(test)]
            StackDev::ScriptedEther(dev) => {
                dev.receive(timestamp).map(|(rx, tx)| (StackRx::ScriptEther(rx), StackTx::ScriptEther(tx)))
            }
        }
    }

    fn transmit(&mut self, timestamp: Instant) -> Option<StackTx<'_>> {
        match self {
            StackDev::Loopback(dev) => dev.transmit(timestamp).map(StackTx::Loop),
            StackDev::Ether(dev) => dev.transmit(timestamp).map(StackTx::Ether),
            #[cfg(test)]
            StackDev::Scripted(dev) => dev.transmit(timestamp).map(StackTx::Script),
            #[cfg(test)]
            StackDev::ScriptedEther(dev) => dev.transmit(timestamp).map(StackTx::ScriptEther),
        }
    }

    fn capabilities(&self) -> DeviceCapabilities {
        match self {
            StackDev::Loopback(dev) => dev.capabilities(),
            StackDev::Ether(dev) => dev.capabilities(),
            #[cfg(test)]
            StackDev::Scripted(dev) => dev.capabilities(),
            #[cfg(test)]
            StackDev::ScriptedEther(dev) => dev.capabilities(),
        }
    }
}
